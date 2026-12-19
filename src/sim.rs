//! A simulated nanoKONTROL2 for tests (`nirunanok2 simulate`): an ALSA
//! sequencer client named like the box that answers the SysEx requests the
//! real one answers, keeps its scene (in a file, like the box's memory), and
//! sends what it is told on standard input:
//!
//! ```text
//! move fader1 100        a fader or knob position
//! press play             a button press (toggle: alternating 127/0;
//!                        momentary: 127 then 0)
//! quit
//! ```
//! It prints `led CC VALUE` for every LED message and `ready CLIENT:PORT`
//! once it runs. `nirunanok2 monitor` prints what arrives on the service's
//! REAPER port (`cc CHANNEL CC VALUE`).

use crate::controls::Control;
use crate::seq::{self, Addr, Event, Seq};
use crate::sysex::{self, Behaviour, Reply, Scene};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;

pub fn simulate(scene_file: Option<PathBuf>) -> i32 {
    let mut seq = match Seq::open("nanoKONTROL2") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("simulate: cannot open the sequencer: {e}");
            return 1;
        }
    };
    let port = match seq.create_port(
        "nanoKONTROL2 _ CTRL",
        seq::CAP_READ | seq::CAP_SUBS_READ | seq::CAP_WRITE | seq::CAP_SUBS_WRITE | seq::CAP_DUPLEX,
        seq::TYPE_MIDI_GENERIC | seq::TYPE_PORT,
    ) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("simulate: cannot create the port: {e}");
            return 1;
        }
    };
    let mut scene = scene_file
        .as_ref()
        .and_then(|f| std::fs::read(f).ok())
        .and_then(|b| Scene::from_bytes(&b))
        .unwrap_or_else(Scene::factory);
    let mut current = scene.clone();
    println!("ready {}:{}", seq.client(), port);
    let _ = std::io::stdout().flush();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let (waker, mut wake_rx) = crate::wake::pair().expect("socketpair");
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(l) = line else { break };
            if tx.send(l).is_err() {
                break;
            }
            waker.wake();
        }
        let _ = tx.send("quit".into());
        waker.wake();
    });
    let mut toggles: HashMap<Control, bool> = HashMap::new();
    let mut asm = sysex::Assembler::default();
    loop {
        let mut fds = [
            libc::pollfd {
                fd: seq.fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_rx.fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
        if fds[1].revents != 0 {
            wake_rx.drain();
            while let Ok(line) = rx.try_recv() {
                let f: Vec<&str> = line.split_whitespace().collect();
                match f.as_slice() {
                    ["quit"] => return 0,
                    ["move", c, v] => {
                        if let (Some(c), Ok(v)) = (Control::from_key(c), v.parse::<u8>()) {
                            let (_, cc, _) = current.assignment(c);
                            let _ =
                                seq.send_cc(port, None, current.global_channel(), cc, v.min(127));
                        }
                    }
                    ["press", c] => {
                        if let Some(c) = Control::from_key(c) {
                            let (_, cc, b) = current.assignment(c);
                            let ch = current.global_channel();
                            match b {
                                Some(Behaviour::Momentary) => {
                                    let _ = seq.send_cc(port, None, ch, cc, 127);
                                    let _ = seq.send_cc(port, None, ch, cc, 0);
                                }
                                _ => {
                                    let on = toggles.entry(c).or_insert(false);
                                    *on = !*on;
                                    let _ =
                                        seq.send_cc(port, None, ch, cc, if *on { 127 } else { 0 });
                                }
                            }
                        }
                    }
                    _ => eprintln!("simulate: ? {line}"),
                }
            }
        }
        if fds[0].revents != 0 {
            let Ok(events) = seq.read_events() else {
                continue;
            };
            for ev in events {
                if std::env::var_os("NIRUNANOK2_DEBUG").is_some() {
                    eprintln!("simulate: {ev:?}");
                }
                match ev {
                    Event::Cc { cc, value, .. } => {
                        println!("led {cc} {value}");
                    }
                    Event::Sysex { source, data } => {
                        for msg in asm.push(&data) {
                            if let Some(answer) =
                                answer(&msg, &mut current, &mut scene, scene_file.as_ref())
                            {
                                if let Err(e) = seq.send_sysex(port, Some(source), &answer) {
                                    eprintln!("simulate: cannot answer: {e}");
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            let _ = std::io::stdout().flush();
        }
    }
}

fn ack(ch: u8, a: u8) -> Vec<u8> {
    vec![
        0xF0,
        0x42,
        0x40 | ch,
        0x00,
        0x01,
        0x13,
        0x00,
        0x5F,
        a,
        0x00,
        0xF7,
    ]
}

/// What the box answers to a message.
fn answer(
    msg: &[u8],
    current: &mut Scene,
    stored: &mut Scene,
    file: Option<&PathBuf>,
) -> Option<Vec<u8>> {
    let ch = current.global_channel();
    if msg == sysex::DEVICE_INQUIRY {
        return Some(vec![
            0xF0, 0x7E, ch, 0x06, 0x02, 0x42, 0x13, 0x01, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00, 0xF7,
        ]);
    }
    // Messages for another global channel are not for this box.
    if msg.len() > 3 && msg[1] == 0x42 && msg[2] != 0x40 | ch {
        return None;
    }
    if msg == sysex::dump_request(ch).as_slice() {
        return Some(sysex::scene_dump(ch, current));
    }
    if msg == sysex::scene_write_request(ch).as_slice() {
        *stored = current.clone();
        if let Some(f) = file {
            let _ = std::fs::write(f, &stored.0);
        }
        return Some(ack(ch, 0x21));
    }
    match sysex::parse(msg) {
        Reply::Scene { scene, .. } => {
            *current = scene;
            Some(ack(ch, 0x23))
        }
        _ if msg.len() > 7 && msg[1] == 0x42 => Some(ack(ch, 0x24)),
        _ => None,
    }
}

/// Prints what arrives on a port named `name` (the service's REAPER port).
pub fn monitor(name: &str) -> i32 {
    let Ok(mut seq) = Seq::open("nirunanok2 monitor") else {
        eprintln!("monitor: cannot open the sequencer");
        return 1;
    };
    let Ok(port) = seq.create_port(
        "in",
        seq::CAP_WRITE | seq::CAP_SUBS_WRITE,
        seq::TYPE_MIDI_GENERIC | seq::TYPE_APPLICATION,
    ) else {
        return 1;
    };
    let me = Addr {
        client: seq.client(),
        port,
    };
    let mut found = name.split_once(':').and_then(|(c, p)| {
        Some(Addr {
            client: c.parse().ok()?,
            port: p.parse().ok()?,
        })
    });
    for _ in 0..50 {
        if found.is_some() {
            break;
        }
        found = seq
            .clients()
            .into_iter()
            .flat_map(|c| seq.ports(c.client))
            .find(|p| p.name == name)
            .map(|p| p.addr);
        if found.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let Some(src) = found else {
        eprintln!("monitor: no port {name:?}");
        return 1;
    };
    if let Err(e) = seq.subscribe(src, me) {
        eprintln!(
            "monitor: cannot subscribe to {}:{}: {e}",
            src.client, src.port
        );
        return 1;
    }
    if std::env::var_os("NIRUNANOK2_DEBUG").is_some() {
        eprintln!(
            "monitor: {}:{} -> {}:{}",
            src.client, src.port, me.client, me.port
        );
    }
    println!("ready");
    let _ = std::io::stdout().flush();
    loop {
        let mut fds = [libc::pollfd {
            fd: seq.fd(),
            events: libc::POLLIN,
            revents: 0,
        }];
        unsafe { libc::poll(fds.as_mut_ptr(), 1, -1) };
        if let Ok(events) = seq.read_events() {
            for ev in events {
                if let Event::Cc {
                    channel, cc, value, ..
                } = ev
                {
                    println!("cc {} {cc} {value}", channel + 1);
                }
            }
            let _ = std::io::stdout().flush();
        }
    }
}
