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
