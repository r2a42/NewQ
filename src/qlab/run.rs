//! Running the QLab-shaped OSC on the main thread: each message is asked
//! (`qlab::ask`), done or answered, and the reply sent back to whoever sent
//! it; the clients that asked for updates are told of changes at most every
//! `UPDATE_EVERY`, and a UDP client quiet for `SILENCE` is forgotten.

use super::{
    Ask, Clients, Incoming, Peer, UPDATE_EVERY, Watch, World, always_answered, answer, ask,
    cues_named, reply, updates, watch, workspace_id,
};
use crate::engine::Engine;
use crate::remote::Command;
use crate::show::Show;
use crate::ui::UiState;
use serde_json::json;
use std::collections::HashSet;
use std::time::Instant;

/// Where replies and updates go: `(peer, packet)`, an error when it couldn't.
pub type Sender<'a> = &'a mut dyn FnMut(Peer, &[u8]) -> Result<(), String>;

/// The clients and what they were last told.
#[derive(Default)]
pub struct Qlab {
    pub clients: Clients,
    watch: Option<Watch>,
    last: Option<Instant>,
    /// Clients a send failed to, said once each.
    warned: HashSet<Peer>,
}

/// Whether the stored show may change here: not in Show mode, nor in a test's copy.
pub fn may_edit(st: &UiState) -> bool {
    !st.show_mode && !st.test_locked
}

impl Qlab {
    fn send(&mut self, send: Sender, peer: Peer, packet: &[u8]) -> bool {
        match send(peer, packet) {
            Ok(()) => true,
            Err(e) => {
                if self.warned.insert(peer) {
                    log::warn!("OSC: a reply couldn't be sent {e}");
                }
                false
            }
        }
    }

    /// A TCP client went away.
    pub fn closed(&mut self, peer: Peer) {
        self.clients.forget(peer);
        self.warned.remove(&peer);
    }

    /// Act on one message and answer it.
    #[allow(clippy::too_many_arguments)]
    pub fn handle(
        &mut self,
        m: Incoming,
        show: &mut Show,
        engine: &mut Engine,
        st: &mut UiState,
        port: u16,
        now: Instant,
        send: Sender,
    ) {
        let client = self.clients.heard(m.peer, now);
        let ws = workspace_id(st.show_path.as_deref(), &show.name);
        let Some(a) = ask(&m.address, &m.args) else {
            if client.always_reply {
                let r = reply(
                    &ws,
                    &m.address,
                    Err("NewQ doesn't know this address".into()),
                );
                self.send(send, m.peer, &r);
            } else {
                log::debug!("OSC: {} isn't known", m.address);
            }
            return;
        };
        if matches!(a, Ask::Set { .. }) {
            log::trace!("OSC: {} {:?}", m.address, m.args);
        } else {
            log::info!("OSC: {} {:?}", m.address, m.args);
        }
        let mut answered = always_answered(&a);
        let result = match &a {
            Ask::Updates(Some(on)) => {
                client.updates = *on;
                Ok(None)
            }
            Ask::Updates(None) => Ok(Some(json!(client.updates))),
            Ask::AlwaysReply(on) => {
                client.always_reply = *on;
                answered = *on;
                Ok(None)
            }
            Ask::Disconnect => {
                self.clients.forget(m.peer);
                Ok(None)
            }
            Ask::KeepAlive => Ok(None),
            Ask::Do(cmd) => {
                crate::ui::run_remote(cmd.clone(), show, engine, st);
                Ok(None)
            }
            Ask::ListGo(list) => match show.list_ids().iter().position(|l| l == list) {
                Some(i) => {
                    crate::ui::run_remote(Command::GoList(i as u32 + 1), show, engine, st);
                    Ok(None)
                }
                None => Err(format!("there is no cue list L{list}")),
            },
            Ask::TogglePause => {
                let cmd = if engine.paused {
                    Command::Resume
                } else {
                    Command::Pause
                };
                crate::ui::run_remote(cmd, show, engine, st);
                Ok(None)
            }
            Ask::Set {
                cue,
                sets,
                relative,
            } => self.set(show, engine, st, cue, sets, *relative),
            _ => {
                let mut w = World {
                    show,
                    engine,
                    selected: st.selected,
                    show_mode: st.show_mode,
                    workspace: &ws,
                    port,
                };
                match answer(&a, &mut w) {
                    Some(r) => r.map(Some),
                    None => Ok(None),
                }
            }
        };
        let always = self.clients.get(m.peer).is_some_and(|c| c.always_reply);
        if answered || always {
            let packet = reply(&ws, &m.address, result);
            if !self.send(send, m.peer, &packet) && matches!(m.peer, Peer::Udp(_)) {
                // Most likely too big for a datagram (a long `/cueLists`).
                let small = reply(
                    &ws,
                    &m.address,
                    Err("the answer is too big for UDP: connect over TCP".into()),
                );
                let _ = send(m.peer, &small);
            }
        }
    }

    /// Values from outside: on every cue `cue` names.
    fn set(
        &mut self,
        show: &mut Show,
        engine: &mut Engine,
        st: &mut UiState,
        cue: &str,
        sets: &[(crate::show::ValueTarget, f32)],
        relative: bool,
    ) -> Result<Option<serde_json::Value>, String> {
        let ids = {
            let w = World {
                show,
                engine,
                selected: st.selected,
                show_mode: st.show_mode,
                workspace: "",
                port: 0,
            };
            cues_named(&w, cue)
        };
        if ids.is_empty() {
            let why = format!("there is no cue {cue}");
            engine.log(format!("OSC: {why}"));
            return Err(why);
        }
        let edit = may_edit(st);
        let mut last = Ok(None);
        for id in ids {
            for (target, v) in sets {
                match crate::outside::set(show, engine, id, *target, *v, relative, edit) {
                    Ok(done) => last = Ok(Some(json!(done.value))),
                    Err(e) => {
                        let number = show.cue(id).map(|c| c.number.clone()).unwrap_or_default();
                        let why = format!("cue {number}: {e}");
                        engine.log(format!("OSC: {why}"));
                        last = Err(why);
                    }
                }
            }
        }
        st.json_stale = true;
        last
    }

    /// Tell the subscribed clients what changed, and forget the silent ones.
    pub fn tick(
        &mut self,
        show: &Show,
        engine: &mut Engine,
        st: &UiState,
        port: u16,
        now: Instant,
        send: Sender,
    ) {
        for gone in self.clients.drop_silent(now) {
            log::info!("OSC: {gone:?} was silent for a minute and is no longer told of changes");
            self.warned.remove(&gone);
        }
        let to = self.clients.subscribed();
        if to.is_empty() {
            self.watch = None;
            return;
        }
        if self
            .last
            .is_some_and(|t| now.saturating_duration_since(t) < UPDATE_EVERY)
        {
            return;
        }
        self.last = Some(now);
        let ws = workspace_id(st.show_path.as_deref(), &show.name);
        let w = World {
            show,
            engine,
            selected: st.selected,
            show_mode: st.show_mode,
            workspace: &ws,
            port,
        };
        let seen = watch(&w);
        let out = updates(&ws, self.watch.as_ref(), &seen);
        self.watch = Some(seen);
        for peer in to {
            for packet in &out {
                if !self.send(send, peer, packet) {
                    break;
                }
            }
        }
    }
}
