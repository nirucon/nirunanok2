//! The session's environment for the programs the service starts.
//!
//! A service started over SSH (by an update) or left from an earlier login
//! takes DISPLAY, XAUTHORITY and the session bus from the running NIRUWM
//! (`service::adopt_session_env`). They are kept here and given to each
//! program it starts, instead of changing its own environment while other
//! threads start programs.

use std::process::Command;
use std::sync::RwLock;

static SESSION: RwLock<Vec<(String, String)>> = RwLock::new(Vec::new());

pub fn set_session(vars: Vec<(String, String)>) {
    if let Ok(mut s) = SESSION.write() {
        *s = vars;
    }
}

/// A command with the session's environment.
pub fn command(program: &str) -> Command {
    let mut c = Command::new(program);
    if let Ok(s) = SESSION.read() {
        for (k, v) in s.iter() {
            c.env(k, v);
        }
    }
    c
}
