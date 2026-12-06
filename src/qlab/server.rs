//! The sockets OSC is heard on: UDP, and TCP on the same port number with
//! SLIP framing (QLab's way, and Companion's QLab module's default). The
//! threads only read and write: what a message means and what to answer is
//! worked out on the main thread (`qlab::run`).
//!
//! TCP is small and bounded: at most `MAX_CONNECTIONS` at once (another is
//! closed at once), each with a reader thread and a writer thread whose queue
//! holds `QUEUE` packets; a client that doesn't read its replies fills it and
//! is closed rather than holding anything up. A packet is at most
//! `qlab::MAX_FRAME`.

use super::{Incoming, Peer, Unslip, messages, slip};
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// TCP clients at once.
pub const MAX_CONNECTIONS: usize = 16;
/// Packets waiting to be written to one TCP client.
pub const QUEUE: usize = 1024;
/// How often the threads look whether they were asked to stop.
const POLL: Duration = Duration::from_millis(200);

/// What the sockets hand the main thread.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Message(Incoming),
    /// A TCP client closed its connection (or was closed).
    Closed(Peer),
}

struct Connection {
    stream: TcpStream,
    out: Sender<Vec<u8>>,
}

type Connections = Arc<Mutex<HashMap<u64, Connection>>>;

pub struct OscServer {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    udp: UdpSocket,
    connections: Connections,
    /// The UDP port it listens on.
    pub port: u16,
    /// The TCP port, or why there is none.
    pub tcp: Result<u16, String>,
}

impl OscServer {
    /// Listen on `port` (0: any free port; TCP then takes the same number if it can).
    pub fn start(
        port: u16,
        tx: Sender<Event>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<OscServer, String> {
        let udp = UdpSocket::bind(("0.0.0.0", port)).map_err(|e| e.to_string())?;
        udp.set_read_timeout(Some(POLL))
            .map_err(|e| e.to_string())?;
        let port = udp.local_addr().map_err(|e| e.to_string())?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let connections: Connections = Arc::default();
        let mut threads = Vec::new();
        let reader = udp.try_clone().map_err(|e| e.to_string())?;
        let (stop2, tx2, wake2) = (stop.clone(), tx.clone(), wake.clone());
        threads.push(
            std::thread::Builder::new()
                .name("osc-udp".into())
                .spawn(move || {
                    let _said = crate::crash::OnPanic(|| {
                        log::error!("OSC: the UDP listener stopped after a fault");
                    });
                    let mut buf = vec![0u8; 65536];
                    while !stop2.load(Ordering::Relaxed) {
                        let Ok((n, from)) = reader.recv_from(&mut buf) else {
                            continue;
                        };
                        let got = messages(&buf[..n]);
                        if got.is_empty() {
                            continue;
                        }
                        for (address, args) in got {
                            let _ = tx2.send(Event::Message(Incoming {
                                peer: Peer::Udp(from),
                                address,
                                args,
                            }));
                        }
                        wake2();
                    }
                })
                .map_err(|e| e.to_string())?,
        );
        let tcp = match TcpListener::bind(("0.0.0.0", port)) {
            Ok(listener) => {
                let tcp_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
                let (stop2, conns) = (stop.clone(), connections.clone());
                listener.set_nonblocking(true).map_err(|e| e.to_string())?;
                threads.push(
                    std::thread::Builder::new()
                        .name("osc-tcp".into())
                        .spawn(move || accept(listener, stop2, conns, tx, wake))
                        .map_err(|e| e.to_string())?,
                );
                Ok(tcp_port)
            }
            Err(e) => Err(e.to_string()),
        };
        Ok(OscServer {
            stop,
            threads,
            udp,
            connections,
            port,
            tcp,
        })
    }

    /// Send `packet` to `peer`: a datagram back to a UDP sender, or a frame
    /// on its TCP connection (queued; a connection whose queue is full is
    /// closed).
    pub fn send(&self, peer: Peer, packet: &[u8]) -> Result<(), String> {
        match peer {
            Peer::Udp(addr) => self
                .udp
                .send_to(packet, addr)
                .map(|_| ())
                .map_err(|e| format!("to {addr} ({} bytes): {e}", packet.len())),
            Peer::Tcp(id) => {
                let mut conns = self.connections.lock();
                let Some(c) = conns.get(&id) else {
                    return Err("its connection has closed".into());
                };
                match c.out.try_send(slip(packet)) {
                    Ok(()) => Ok(()),
                    Err(TrySendError::Full(_)) => {
                        let _ = c.stream.shutdown(Shutdown::Both);
                        conns.remove(&id);
                        Err("it isn't reading its replies: its connection was closed".into())
                    }
                    Err(TrySendError::Disconnected(_)) => {
                        conns.remove(&id);
                        Err("its connection has closed".into())
                    }
                }
            }
        }
    }

    /// TCP clients connected now.
    #[cfg(test)]
    pub fn connections(&self) -> usize {
        self.connections.lock().len()
    }
}

impl Drop for OscServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for (_, c) in self.connections.lock().drain() {
            let _ = c.stream.shutdown(Shutdown::Both);
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn accept(
    listener: TcpListener,
    stop: Arc<AtomicBool>,
    conns: Connections,
    tx: Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let _said = crate::crash::OnPanic(|| {
        log::error!("OSC: the TCP listener stopped after a fault");
    });
    let next = AtomicU64::new(1);
    while !stop.load(Ordering::Relaxed) {
        let stream = match listener.accept() {
            Ok((s, _)) => s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        if conns.lock().len() >= MAX_CONNECTIONS {
            log::warn!("OSC: a TCP client was turned away ({MAX_CONNECTIONS} are connected)");
            let _ = stream.shutdown(Shutdown::Both);
            continue;
        }
        let id = next.fetch_add(1, Ordering::Relaxed);
        if let Err(e) = serve(id, stream, &stop, &conns, &tx, &wake) {
            log::warn!("OSC: a TCP client couldn't be served: {e}");
            conns.lock().remove(&id);
        }
    }
}

/// Start the reader and writer of connection `id`.
fn serve(
    id: u64,
    stream: TcpStream,
    stop: &Arc<AtomicBool>,
    conns: &Connections,
    tx: &Sender<Event>,
    wake: &Arc<dyn Fn() + Send + Sync>,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(POLL))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let (out, queue): (Sender<Vec<u8>>, Receiver<Vec<u8>>) = bounded(QUEUE);
    let mut writer = stream.try_clone()?;
    let kept = stream.try_clone()?;
    conns.lock().insert(id, Connection { stream: kept, out });
    std::thread::Builder::new()
        .name("osc-tcp-out".into())
        .spawn(move || {
            let _said =
                crate::crash::OnPanic(|| log::error!("OSC: a TCP writer stopped after a fault"));
            for frame in queue {
                if writer.write_all(&frame).is_err() {
                    let _ = writer.shutdown(Shutdown::Both);
                    break;
                }
            }
        })?;
    let (stop, conns, tx, wake) = (stop.clone(), conns.clone(), tx.clone(), wake.clone());
    let mut reader = stream;
    std::thread::Builder::new()
        .name("osc-tcp-in".into())
        .spawn(move || {
            let _said =
                crate::crash::OnPanic(|| log::error!("OSC: a TCP reader stopped after a fault"));
            let mut unslip = Unslip::default();
            let mut buf = vec![0u8; 16384];
            let peer = Peer::Tcp(id);
            while !stop.load(Ordering::Relaxed) {
                let n = match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        // Closed from our side (a full queue, a stop)?
                        if !conns.lock().contains_key(&id) {
                            break;
                        }
                        continue;
                    }
                    Err(_) => break,
                };
                let mut any = false;
                for packet in unslip.push(&buf[..n]) {
                    for (address, args) in messages(&packet) {
                        any = true;
                        let _ = tx.send(Event::Message(Incoming {
                            peer,
                            address,
                            args,
                        }));
                    }
                }
                if any {
                    wake();
                }
            }
            if let Some(c) = conns.lock().remove(&id) {
                let _ = c.stream.shutdown(Shutdown::Both);
            }
            let _ = tx.send(Event::Closed(peer));
            wake();
        })?;
    Ok(())
}
