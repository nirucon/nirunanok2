//! NPLAY (and through it NIRUAMP) over NPLAY's local control socket
//! (`$XDG_RUNTIME_DIR/nplay/control.sock`, JSON-RPC lines, docs/PROTOCOL.md
//! in the nplay repository). One connection, subscribed to state changes, so
//! the PLAY LED and the fader's soft takeover follow NPLAY without polling.

use crate::wake::Waker;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayerState {
    pub connected: bool,
    pub playing: bool,
    pub stopped: bool,
    /// 0-150 as NPLAY counts.
    pub volume: f32,
    pub muted: bool,
}

pub enum Cmd {
    Call(&'static str, Value),
    /// Try to connect now (a button was pressed).
    Poke,
    Quit,
}

pub struct Player {
    tx: Sender<Cmd>,
    state: Arc<Mutex<PlayerState>>,
}

pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("NPLAY_SERVICE_SOCKET") {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("nplay").join("control.sock")
}

impl Player {
    pub fn start(waker: Waker) -> Player {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(PlayerState::default()));
        let shared = state.clone();
        std::thread::Builder::new()
            .name("nplay".into())
            .stack_size(256 * 1024)
            .spawn(move || run(rx, shared, waker))
            .ok();
        Player { tx, state }
    }

    pub fn state(&self) -> PlayerState {
        self.state.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn call(&self, method: &'static str, params: Value) {
        let _ = self.tx.send(Cmd::Call(method, params));
    }

    pub fn poke(&self) {
        let _ = self.tx.send(Cmd::Poke);
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Quit);
    }
}

fn update(state: &Arc<Mutex<PlayerState>>, waker: &Waker, f: impl FnOnce(&mut PlayerState)) {
    if let Ok(mut s) = state.lock() {
        let before = s.clone();
        f(&mut s);
        if *s != before {
            waker.wake();
        }
    }
}

fn apply_playback(s: &mut PlayerState, pb: &Value) {
    if let Some(st) = pb.get("status").and_then(|v| v.as_str()) {
        s.playing = st == "playing" || st == "loading";
        s.stopped = matches!(st, "idle" | "stopped");
    }
    if let Some(v) = pb.get("volume").and_then(|v| v.as_f64()) {
        s.volume = v as f32;
    }
    if let Some(m) = pb.get("muted").and_then(|v| v.as_bool()) {
        s.muted = m;
    }
}

fn run(rx: Receiver<Cmd>, state: Arc<Mutex<PlayerState>>, waker: Waker) {
    let mut next_id = 10u64;
    let mut last_try = Instant::now() - Duration::from_secs(60);
    let mut queued: Vec<(&'static str, Value)> = Vec::new();
    loop {
        // Not connected: wait for a command (then try at once) or retry now
        // and then.
        let stream = if last_try.elapsed() > Duration::from_secs(2) || !queued.is_empty() {
            last_try = Instant::now();
            UnixStream::connect(socket_path()).ok()
        } else {
            None
        };
        let Some(stream) = stream else {
            update(&state, &waker, |s| *s = PlayerState::default());
            queued.clear();
            match rx.recv_timeout(Duration::from_secs(15)) {
                Ok(Cmd::Call(m, p)) => queued.push((m, p)),
                Ok(Cmd::Poke) => last_try = Instant::now() - Duration::from_secs(60),
                Err(RecvTimeoutError::Timeout) => {}
                Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => return,
            }
            continue;
        };
        let mut writer = match stream.try_clone() {
            Ok(w) => w,
            Err(_) => continue,
        };
        let hello = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "client":{"name":"nirunanok2","version":env!("CARGO_PKG_VERSION")},
            "protocol_versions":[1]}});
        let sub = json!({"jsonrpc":"2.0","id":2,"method":"state.subscribe","params":{}});
        if writeln!(writer, "{hello}\n{sub}").is_err() {
            continue;
        }
        let reader_state = state.clone();
        let reader_waker = waker.clone();
        let reader = std::thread::Builder::new()
            .name("nplay-read".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let r = BufReader::new(stream);
                for line in r.lines() {
                    let Ok(line) = line else { break };
                    let Ok(v) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    let pb = v
                        .pointer("/result/playback")
                        .or_else(|| v.pointer("/params/playback"))
                        .or_else(|| v.pointer("/params/snapshot/playback"))
                        .cloned();
                    update(&reader_state, &reader_waker, |s| {
                        s.connected = true;
                        if let Some(pb) = pb {
                            apply_playback(s, &pb);
                        }
                    });
                }
                update(&reader_state, &reader_waker, |s| s.connected = false);
            })
            .ok();
        for (m, p) in queued.drain(..) {
            next_id += 1;
            let _ = writeln!(
                writer,
                "{}",
                json!({"jsonrpc":"2.0","id":next_id,"method":m,"params":p})
            );
        }
        // Connected: send commands until the connection goes.
        loop {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Cmd::Call(m, p)) => {
                    next_id += 1;
                    let req = json!({"jsonrpc":"2.0","id":next_id,"method":m,"params":p});
                    if writeln!(writer, "{req}").is_err() {
                        queued.push((m, p));
                        break;
                    }
                }
                Ok(Cmd::Poke) => {}
                Ok(Cmd::Quit) => {
                    let _ = writer.shutdown(std::net::Shutdown::Both);
                    return;
                }
                Err(RecvTimeoutError::Timeout) => {
                    if reader.as_ref().is_some_and(|r| r.is_finished()) {
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if reader.as_ref().is_some_and(|r| r.is_finished()) {
                break;
            }
        }
        let _ = writer.shutdown(std::net::Shutdown::Both);
        last_try = Instant::now() - Duration::from_secs(60);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_fields() {
        let mut s = PlayerState::default();
        apply_playback(
            &mut s,
            &json!({"status":"playing","volume":80.0,"muted":true}),
        );
        assert!(s.playing && s.muted && !s.stopped);
        assert_eq!(s.volume, 80.0);
        apply_playback(&mut s, &json!({"status":"stopped"}));
        assert!(!s.playing && s.stopped);
    }
}
