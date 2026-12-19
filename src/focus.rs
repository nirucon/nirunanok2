//! Which window has the focus, from NIRUWM's event stream (`niructl
//! subscribe`): the REAPER layer follows REAPER's window. The stream is a
//! pipe in the service's `poll`, so nothing wakes up while the focus stays.

use serde_json::Value;
use std::io::Read;
use std::os::fd::{AsRawFd, RawFd};
use std::process::{Child, ChildStdout, Stdio};

pub struct Focus {
    child: Option<Child>,
    out: Option<ChildStdout>,
    buf: Vec<u8>,
}

/// The class of the focused window from one event line, if it says.
pub fn class_of(line: &str) -> Option<Option<String>> {
    let v: Value = serde_json::from_str(line).ok()?;
    match v.get("event")?.as_str()? {
        "focus" => Some(v.get("class").and_then(|c| c.as_str()).map(String::from)),
        "hello" => {
            let state = v.get("state")?;
            let id = state.get("focused").and_then(|f| f.as_str());
            let class = id.and_then(|id| {
                state
                    .get("windows")?
                    .as_array()?
                    .iter()
                    .find(|w| w.get("id").and_then(|i| i.as_str()) == Some(id))?
                    .get("class")?
                    .as_str()
                    .map(String::from)
            });
            Some(class)
        }
        _ => None,
    }
}

impl Focus {
    pub fn new() -> Focus {
        Focus {
            child: None,
            out: None,
            buf: Vec::new(),
        }
    }

    /// Starts `niructl subscribe` (again). False when it cannot run.
    pub fn start(&mut self) -> bool {
        self.stop();
        let child = crate::env::command("niructl")
            .args(["subscribe", "--events", "focus"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else { return false };
        let out = child.stdout.take();
        if let Some(o) = &out {
            unsafe {
                let fd = o.as_raw_fd();
                let fl = libc::fcntl(fd, libc::F_GETFL);
                libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
            }
        }
        self.child = Some(child);
        self.out = out;
        true
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.out = None;
        self.buf.clear();
    }

    pub fn fd(&self) -> Option<RawFd> {
        self.out.as_ref().map(|o| o.as_raw_fd())
    }

    /// Reads what is waiting: the newest focused class (Some(None) when no
    /// window has the focus), and whether the stream ended.
    pub fn read(&mut self) -> (Option<Option<String>>, bool) {
        let mut latest = None;
        let mut ended = false;
        let Some(out) = self.out.as_mut() else {
            return (None, true);
        };
        let mut chunk = [0u8; 8192];
        loop {
            match out.read(&mut chunk) {
                Ok(0) => {
                    ended = true;
                    break;
                }
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    ended = true;
                    break;
                }
            }
        }
        while let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=i).collect();
            if let Some(c) = class_of(String::from_utf8_lossy(&line).trim()) {
                latest = Some(c);
            }
        }
        if self.buf.len() > 4 << 20 {
            self.buf.clear();
        }
        if ended {
            self.stop();
        }
        (latest, ended)
    }
}

impl Default for Focus {
    fn default() -> Self {
        Focus::new()
    }
}

impl Drop for Focus {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_from_events() {
        let hello = r#"{"event":"hello","state":{"focused":"0x2","windows":[{"id":"0x1","class":"Helium"},{"id":"0x2","class":"REAPER"}]},"version":1}"#;
        assert_eq!(class_of(hello), Some(Some("REAPER".into())));
        let focus =
            r#"{"class":"NIRUTERM","event":"focus","id":"0x3e00000","title":"~","window":1}"#;
        assert_eq!(class_of(focus), Some(Some("NIRUTERM".into())));
        assert_eq!(class_of(r#"{"event":"focus","id":null}"#), Some(None));
        assert_eq!(class_of(r#"{"event":"lock","locked":true}"#), None);
        assert_eq!(class_of("junk"), None);
    }
}
