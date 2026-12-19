//! The service's control socket (`$XDG_RUNTIME_DIR/nirunanok2/control.sock`):
//! one JSON object per line each way.
//!
//! Requests (`{"cmd": ...}`):
//! - `status`: the service's state.
//! - `subscribe`: the status, then an event line for every input, LED and
//!   status change on this connection (the settings app's live picture).
//! - `test` with `"on": true|false`: while on (and this connection lives),
//!   the box only shows what it sends; no action runs.
//! - `reload`: read the settings and the preset again.
//! - `layer` with `"layer": "desktop"|"reaper"|"auto"`.
//! - `apps`: the programs that play sound now.
//! - `scene_read`: the box's current scene (hex).
//! - `scene_write` with `"scene": HEX`: load it into the box, store it in the
//!   box's memory, and answer with the scene read back.
//!
//! Answers carry `"ok": true` or `"ok": false, "error": TEXT`.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || s.len() > 8192 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// A connection to the service.
pub struct Client {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
}

impl Client {
    pub fn connect() -> std::io::Result<Client> {
        let stream = UnixStream::connect(crate::config::socket_path())?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        let reader = BufReader::new(stream.try_clone()?);
        Ok(Client { stream, reader })
    }

    pub fn send(&mut self, req: &Value) -> std::io::Result<()> {
        writeln!(self.stream, "{req}")
    }

    /// Reads one line (None at the end or on a timeout).
    pub fn read(&mut self, timeout: Option<Duration>) -> Option<Value> {
        self.stream.set_read_timeout(timeout).ok()?;
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => serde_json::from_str(line.trim()).ok(),
        }
    }

    /// One request and its answer (event lines in between are skipped).
    pub fn call(&mut self, req: Value, timeout: Duration) -> Result<Value, String> {
        self.send(&req).map_err(|e| e.to_string())?;
        let until = std::time::Instant::now() + timeout;
        loop {
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err("the service did not answer".into());
            }
            let v = self.read(Some(left)).ok_or("the service did not answer")?;
            if v.get("ev").is_some() {
                continue;
            }
            if v.get("ok").and_then(|o| o.as_bool()) == Some(false) {
                return Err(v
                    .get("error")
                    .and_then(|e| e.as_str())
                    .unwrap_or("failed")
                    .to_string());
            }
            return Ok(v);
        }
    }

    pub fn into_stream(self) -> UnixStream {
        self.stream
    }
}

/// One request on a fresh connection.
pub fn request(cmd: &str, extra: Value, timeout: Duration) -> Result<Value, String> {
    let mut c =
        Client::connect().map_err(|_| "the nanoKONTROL2 service is not running".to_string())?;
    let mut req = json!({ "cmd": cmd });
    if let (Some(r), Value::Object(e)) = (req.as_object_mut(), extra) {
        r.extend(e);
    }
    c.call(req, timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        let b = vec![0u8, 1, 0x7f, 0xff];
        assert_eq!(hex(&b), "00017fff");
        assert_eq!(unhex("00017fff"), Some(b));
        assert_eq!(unhex("0"), None);
        assert_eq!(unhex("zz"), None);
    }
}
