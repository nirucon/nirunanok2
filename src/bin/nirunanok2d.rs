//! nirunanok2d: the nanoKONTROL2 service of NIRUX (see the README).

use nirunanok2::service;

const USAGE: &str = "Usage: nirunanok2d [--replace] | --version | --help\n\
The NIRUX nanoKONTROL2 service. It starts with the session (an XDG autostart\n\
entry) and exits at once when one already runs. --replace stops the running\n\
service first (after an update).";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut replace = false;
    for a in &args {
        match a.as_str() {
            "--version" | "-V" => {
                println!("nirunanok2d {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return;
            }
            "--replace" => replace = true,
            _ => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        }
    }
    // Before any thread starts and before any path is computed.
    let missing = service::import_session_env();
    // One service per user, found by its process as well as by its lock: an
    // instance started outside the session may have its lock elsewhere.
    let others = service::other_instances();
    if !others.is_empty() && !replace {
        return;
    }
    if replace {
        for pid in &others {
            unsafe { libc::kill(*pid, libc::SIGTERM) };
        }
        for _ in 0..40 {
            if service::other_instances().is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    let lock = match service::take_lock() {
        Ok(l) => l,
        Err(pid) if replace => {
            if let Some(pid) = pid.filter(|p| *p > 1) {
                unsafe { libc::kill(pid, libc::SIGTERM) };
            }
            let mut got = None;
            for _ in 0..40 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if let Ok(l) = service::take_lock() {
                    got = Some(l);
                    break;
                }
            }
            match got {
                Some(l) => l,
                None => {
                    eprintln!("nirunanok2d: the running service did not stop");
                    std::process::exit(1);
                }
            }
        }
        Err(_) => {
            // One service per user: the other one keeps the box.
            return;
        }
    };
    log_to_file();
    for k in &missing {
        eprintln!(
            "nirunanok2d: {k} is not set and no NIRUWM session was found to take it from; {}",
            if *k == "XDG_RUNTIME_DIR" {
                "volume, NPLAY and NIRUAMP will not work until the service starts with the session"
            } else {
                "programs that need the display or the session bus may fail"
            }
        );
    }
    if let Some(r) = std::env::var_os("XDG_RUNTIME_DIR") {
        eprintln!(
            "nirunanok2d: runtime dir {}",
            std::path::Path::new(&r).display()
        );
    }
    let code = match service::Service::new() {
        Ok(mut s) => s.run(),
        Err(e) => {
            eprintln!("nirunanok2d: cannot start: {e}");
            1
        }
    };
    drop(lock);
    std::process::exit(code);
}

/// Started from the session (no terminal): messages go to
/// ~/.local/state/nirunanok2/service.log, kept under 256 KiB.
fn log_to_file() {
    if unsafe { libc::isatty(2) } == 1 {
        return;
    }
    let dir = std::env::var_os("XDG_STATE_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| nirunanok2::config::home().join(".local/state"))
        .join("nirunanok2");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("service.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = std::fs::rename(&path, dir.join("service.log.1"));
    }
    if let Ok(f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        use std::os::fd::AsRawFd;
        unsafe { libc::dup2(f.as_raw_fd(), 2) };
        eprintln!(
            "nirunanok2d {} started (pid {})",
            env!("CARGO_PKG_VERSION"),
            std::process::id()
        );
    }
}
