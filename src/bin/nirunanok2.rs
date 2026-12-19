//! nirunanok2: the settings app of the NIRUX nanoKONTROL2 service, and a few
//! commands for the terminal.

use nirunanok2::{config, ipc, lights, sim};
use serde_json::json;
use std::time::Duration;

const USAGE: &str = "Usage: nirunanok2                 the settings app
       nirunanok2 status          what the service sees (--json for scripts)
       nirunanok2 layer desktop|reaper|auto
       nirunanok2 lights on       status lights: back up the box's scene, then LED mode
                                  External and momentary buttons (checked, restorable)
       nirunanok2 lights restore [FILE]   send a backup back (default: the original)
       nirunanok2 --version";

fn main() {
    // From a terminal over SSH: find the session's service (and display).
    nirunanok2::service::import_session_env();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let code = match a.as_slice() {
        [] => nirunanok2::gui::run(),
        ["--version" | "-V"] => {
            println!("nirunanok2 {}", env!("CARGO_PKG_VERSION"));
            0
        }
        ["--help" | "-h"] => {
            println!("{USAGE}");
            0
        }
        ["status", rest @ ..] => status(rest.contains(&"--json")),
        ["layer", l @ ("desktop" | "reaper" | "auto")] => {
            match ipc::request("layer", json!({ "layer": l }), Duration::from_secs(2)) {
                Ok(v) => {
                    println!("{}", v["layer"].as_str().unwrap_or("?"));
                    0
                }
                Err(e) => fail(&e),
            }
        }
        ["lights", "on"] => {
            let r = lights::activate(&mut lights::ServiceBox, &config::backups_dir(), &mut |s| {
                println!("{s}")
            });
            match r {
                Ok(lights::Done::AlreadyOn) => {
                    println!("The status lights were already on.");
                    0
                }
                Ok(lights::Done::On(p)) => {
                    println!("Status lights on. Backup: {}", p.display());
                    0
                }
                Ok(_) => 0,
                Err(e) => fail(&e),
            }
        }
        ["lights", "restore", rest @ ..] => {
            let file = rest
                .first()
                .map(std::path::PathBuf::from)
                .unwrap_or_else(lights::original_backup);
            match lights::restore(&mut lights::ServiceBox, &file, &mut |s| println!("{s}")) {
                Ok(_) => {
                    println!("Restored {}", file.display());
                    0
                }
                Err(e) => fail(&e),
            }
        }
        ["simulate", rest @ ..] => {
            let file = rest
                .iter()
                .position(|x| *x == "--scene")
                .and_then(|i| rest.get(i + 1))
                .map(std::path::PathBuf::from);
            sim::simulate(file)
        }
        ["monitor", name] => sim::monitor(name),
        _ => {
            eprintln!("{USAGE}");
            2
        }
    };
    std::process::exit(code);
}

fn fail(e: &str) -> i32 {
    eprintln!("nirunanok2: {e}");
    1
}

fn status(as_json: bool) -> i32 {
    let v = match ipc::request("status", json!({}), Duration::from_secs(2)) {
        Ok(v) => v,
        Err(e) => return fail(&e),
    };
    if as_json {
        println!("{v}");
        return 0;
    }
    match v.get("device").filter(|d| !d.is_null()) {
        Some(d) => println!(
            "nanoKONTROL2: connected ({}, port {}), LEDs {}, buttons {}",
            if d["usb"].as_bool() == Some(true) {
                "USB"
            } else {
                "sequencer"
            },
            d["port"].as_str().unwrap_or("?"),
            d["leds"].as_str().unwrap_or("?"),
            d["buttons"].as_str().unwrap_or("?")
        ),
        None => println!("nanoKONTROL2: not connected"),
    }
    println!(
        "layer: {}{}",
        v["layer"].as_str().unwrap_or("?"),
        if v["forced"].as_bool() == Some(true) {
            " (chosen by hand)"
        } else {
            ""
        }
    );
    println!("preset: {}", v["preset"].as_str().unwrap_or("?"));
    println!(
        "REAPER port: {} (\"NIRUX nanoKONTROL2\"), REAPER report: {}",
        v["reaper_port"].as_str().unwrap_or("?"),
        if v["reaper_seen"].as_bool() == Some(true) {
            "yes"
        } else {
            "none yet"
        }
    );
    0
}
