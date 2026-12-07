//! The sockets OSC is heard on: UDP, and TCP on the same port number with
//! SLIP framing (QLab's way, and Companion's QLab module's default). The
//! threads only read and write: what a message means and what to answer is
//! worked out on the main thread (`qlab::run`).
//!
//! What reaches the main thread is bounded: a queue of `INBOX` messages,
//! past which a message is dropped and counted (`dropped`, said on the OSC
//! page), and `PER_PASS` taken a pass.
//!
//! TCP is small and bounded: at most `MAX_CONNECTIONS` at once (another is
//! closed at once), each with a reader thread and a writer thread whose queue
//! holds at most `QUEUED_BYTES`; a client that doesn't read its replies fills
//! it and is closed rather than holding anything up. A connection silent for
//! `IDLE` that hasn't asked for updates is closed (a half-open one, its
//! computer gone, would hold a place for ever). A packet is at most
//! `qlab::MAX_FRAME`.

use super::{Incoming, Peer, Unslip, messages, slip};
use crossbeam_channel::{Receiver, Sender, TrySendError, unbounded};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// TCP clients at once.
pub const MAX_CONNECTIONS: usize = 16;
/// Bytes waiting to be written to one TCP client.
pub const QUEUED_BYTES: usize = 4 * 1024 * 1024;
/// Messages waiting for the main thread.
pub const INBOX: usize = 4096;
/// Messages the main thread takes a pass (the rest the next).
pub const PER_PASS: usize = 256;
/// A TCP connection silent this long, with no updates asked for, is closed.
pub const IDLE: Duration = Duration::from_secs(300);
/// How often the threads look whether they were asked to stop.
const POLL: Duration = Duration::from_millis(200);

/// TCP connections are numbered across servers (a server started again
/// after a settings change doesn't reuse a number a client is known by).
static NEXT_TCP: AtomicU64 = AtomicU64::new(1);

/// What the sockets hand the main thread.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Message(Incoming),
    /// A TCP client closed its connection (or was closed).
    Closed(Peer),
}

/// The queue to the main thread, and what was dropped from it when full.
#[derive(Clone)]
pub struct Inbox {
    tx: Sender<Event>,
    pub dropped: Arc<AtomicU64>,
}

impl Inbox {
    /// A bounded queue (`INBOX`) and its other end.
    pub fn new() -> (Inbox, Receiver<Event>) {
        let (tx, rx) = crossbeam_channel::bounded(INBOX);
        (
            Inbox {
                tx,
                dropped: Arc::default(),
            },
            rx,
        )
    }

    fn message(&self, m: Incoming) -> bool {
        match self.tx.try_send(Event::Message(m)) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    #[cfg(test)]
    pub fn message_for_test(&self, m: Incoming) -> bool {
        self.message(m)
    }

    /// A connection's end is never dropped: its client would be kept.
    fn closed(&self, peer: Peer) {
        let _ = self
            .tx
            .send_timeout(Event::Closed(peer), Duration::from_secs(2));
    }
}

/// What the main thread takes a pass: at most `PER_PASS`, the rest left waiting.
pub fn take_pass(rx: &Receiver<Event>) -> Vec<Event> {
    rx.try_iter().take(PER_PASS).collect()
}

struct Connection {
    stream: TcpStream,
    out: Sender<Vec<u8>>,
    queued: Arc<AtomicUsize>,
    /// It asked for updates: not closed for being silent.
    kept: Arc<AtomicBool>,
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
    /// Listen on `port` (0: any free port; TCP then takes the same number if
    /// it is free, else any).
    pub fn start(
        port: u16,
        inbox: Inbox,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<OscServer, String> {
        let any = port == 0;
        let udp = UdpSocket::bind(("0.0.0.0", port)).map_err(|e| e.to_string())?;
        udp.set_read_timeout(Some(POLL))
            .map_err(|e| e.to_string())?;
        let port = udp.local_addr().map_err(|e| e.to_string())?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let connections: Connections = Arc::default();
        let mut threads = Vec::new();
        let reader = udp.try_clone().map_err(|e| e.to_string())?;
        let (stop2, inbox2, wake2) = (stop.clone(), inbox.clone(), wake.clone());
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
                            inbox2.message(Incoming {
                                peer: Peer::Udp(from),
                                address,
                                args,
                            });
                        }
                        wake2();
                    }
                })
                .map_err(|e| e.to_string())?,
        );
        let listener = TcpListener::bind(("0.0.0.0", port)).or_else(|e| {
            if any {
                TcpListener::bind(("0.0.0.0", 0))
            } else {
                Err(e)
            }
        });
        let tcp = match listener {
            Ok(listener) => {
                let tcp_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
                let (stop2, conns) = (stop.clone(), connections.clone());
                listener.set_nonblocking(true).map_err(|e| e.to_string())?;
                threads.push(
                    std::thread::Builder::new()
                        .name("osc-tcp".into())
                        .spawn(move || accept(listener, stop2, conns, inbox, wake))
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
    /// on its TCP connection (queued; a connection with `QUEUED_BYTES`
    /// waiting is closed).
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
                let frame = slip(packet);
                let len = frame.len();
                if c.queued.load(Ordering::Relaxed) + len > QUEUED_BYTES {
                    let _ = c.stream.shutdown(Shutdown::Both);
                    conns.remove(&id);
                    return Err("it isn't reading its replies: its connection was closed".into());
                }
                c.queued.fetch_add(len, Ordering::Relaxed);
                if c.out.send(frame).is_err() {
                    conns.remove(&id);
                    return Err("its connection has closed".into());
                }
                Ok(())
            }
        }
    }

    /// A TCP client asked for updates (or no longer): not closed for silence.
    pub fn keep(&self, peer: Peer, kept: bool) {
        if let Peer::Tcp(id) = peer
            && let Some(c) = self.connections.lock().get(&id)
        {
            c.kept.store(kept, Ordering::Relaxed);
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
    inbox: Inbox,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let _said = crate::crash::OnPanic(|| {
        log::error!("OSC: the TCP listener stopped after a fault");
    });
    while !stop.load(Ordering::Relaxed) {
        let stream = match listener.accept() {
            Ok((s, _)) => s,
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
        let id = NEXT_TCP.fetch_add(1, Ordering::Relaxed);
        if let Err(e) = serve(id, stream, &stop, &conns, &inbox, &wake, IDLE) {
            log::warn!("OSC: a TCP client couldn't be served: {e}");
            conns.lock().remove(&id);
        }
    }
}

/// Start the reader and writer of connection `id`, closed after `idle` of
/// silence unless kept.
fn serve(
    id: u64,
    stream: TcpStream,
    stop: &Arc<AtomicBool>,
    conns: &Connections,
    inbox: &Inbox,
    wake: &Arc<dyn Fn() + Send + Sync>,
    idle: Duration,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(POLL))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let (out, queue): (Sender<Vec<u8>>, Receiver<Vec<u8>>) = unbounded();
    let mut writer = stream.try_clone()?;
    let queued = Arc::new(AtomicUsize::new(0));
    let kept = Arc::new(AtomicBool::new(false));
    conns.lock().insert(
        id,
        Connection {
            stream: stream.try_clone()?,
            out,
            queued: queued.clone(),
            kept: kept.clone(),
        },
    );
    std::thread::Builder::new()
        .name("osc-tcp-out".into())
        .spawn(move || {
            let _said =
                crate::crash::OnPanic(|| log::error!("OSC: a TCP writer stopped after a fault"));
            for frame in queue {
                let wrote = writer.write_all(&frame);
                queued.fetch_sub(frame.len(), Ordering::Relaxed);
                if wrote.is_err() {
                    let _ = writer.shutdown(Shutdown::Both);
                    break;
                }
            }
        })?;
    let (stop, conns, inbox, wake) = (stop.clone(), conns.clone(), inbox.clone(), wake.clone());
    let mut reader = stream;
    std::thread::Builder::new()
        .name("osc-tcp-in".into())
        .spawn(move || {
            let _said =
                crate::crash::OnPanic(|| log::error!("OSC: a TCP reader stopped after a fault"));
            let mut unslip = Unslip::default();
            let mut buf = vec![0u8; 16384];
            let peer = Peer::Tcp(id);
            let mut heard = Instant::now();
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
                        if heard.elapsed() >= idle && !kept.load(Ordering::Relaxed) {
                            log::info!("OSC: a TCP client silent for {idle:?} was closed");
                            break;
                        }
                        continue;
                    }
                    Err(_) => break,
                };
                heard = Instant::now();
                let mut any = false;
                for packet in unslip.push(&buf[..n]) {
                    for (address, args) in messages(&packet) {
                        any |= inbox.message(Incoming {
                            peer,
                            address,
                            args,
                        });
                    }
                }
                if any {
                    wake();
                }
            }
            if let Some(c) = conns.lock().remove(&id) {
                let _ = c.stream.shutdown(Shutdown::Both);
            }
            inbox.closed(peer);
            wake();
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_connection_is_closed_unless_kept_and_ids_go_on_across_servers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (inbox, rx) = Inbox::new();
        let stop = Arc::new(AtomicBool::new(false));
        let conns: Connections = Arc::default();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let _a = TcpStream::connect(addr).unwrap();
        let (s, _) = listener.accept().unwrap();
        let idle = Duration::from_millis(300);
        serve(1, s, &stop, &conns, &inbox, &wake, idle).unwrap();
        let _b = TcpStream::connect(addr).unwrap();
        let (s, _) = listener.accept().unwrap();
        serve(2, s, &stop, &conns, &inbox, &wake, idle).unwrap();
        conns.lock()[&2].kept.store(true, Ordering::Relaxed);
        // The silent one is closed, said as closed; the kept one stays.
        let got = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(got, Event::Closed(Peer::Tcp(1)));
        assert!(conns.lock().contains_key(&2));
        stop.store(true, Ordering::Relaxed);
        let a = NEXT_TCP.fetch_add(1, Ordering::Relaxed);
        let b = NEXT_TCP.fetch_add(1, Ordering::Relaxed);
        assert!(b > a);
    }

    #[test]
    fn a_full_inbox_drops_and_counts_but_never_a_close() {
        let (inbox, rx) = Inbox::new();
        let m = || Incoming {
            peer: Peer::Tcp(1),
            address: "/go".into(),
            args: Vec::new(),
        };
        for _ in 0..INBOX + 5 {
            inbox.message(m());
        }
        assert_eq!(inbox.dropped.load(Ordering::Relaxed), 5);
        let first = rx.recv().unwrap();
        assert_eq!(first, Event::Message(m()));
        inbox.closed(Peer::Tcp(1));
        assert_eq!(rx.len(), INBOX, "the close went in");
    }

    #[test]
    fn a_client_that_doesnt_read_is_closed_by_the_bytes_waiting() {
        let (inbox, _rx) = Inbox::new();
        let server = OscServer::start(0, inbox, Arc::new(|| {})).unwrap();
        let port = server.tcp.clone().unwrap();
        let _client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let t0 = Instant::now();
        while server.connections() == 0 {
            assert!(t0.elapsed() < Duration::from_secs(10), "never connected");
            std::thread::sleep(Duration::from_millis(5));
        }
        let id = *server.connections.lock().keys().next().unwrap();
        let big = vec![7u8; 64 * 1024];
        let mut closed = false;
        for _ in 0..(QUEUED_BYTES / big.len()) * 4 {
            if server.send(Peer::Tcp(id), &big).is_err() {
                closed = true;
                break;
            }
        }
        assert!(closed, "a client that reads nothing is let go");
        assert_eq!(server.connections(), 0);
    }
}
