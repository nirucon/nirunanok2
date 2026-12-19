//! The desktop side: what the Desktop layer's actions do, and reading back
//! the values and states they change. Everything that starts a program runs
//! on two worker threads, so the service's loop never waits; a fader that
//! moves faster than the programs answer only sends its newest position.

use crate::actions::{Level, Press};
use crate::audio::{self, AppStreams, Slots};
use crate::wake::Waker;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    Set(Level, u8),
    Press(Press),
    /// Read these levels' current values (for soft takeover).
    Read(Vec<Level>),
    /// Read the states the LEDs show.
    Leds,
    /// Look at the programs that play sound again.
    Apps,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LedStates {
    pub master_muted: bool,
    pub mic_muted: bool,
    pub app_muted: HashMap<String, bool>,
    pub dnd: bool,
    pub nightlight: bool,
    pub dictating: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Value(Level, u8),
    Leds(LedStates),
    Apps(Vec<String>, Slots),
    /// Something did not work; shown once as a notice.
    Problem(String),
}

struct Shared {
    queue: VecDeque<Job>,
    outcomes: Vec<Outcome>,
    apps: Vec<AppStreams>,
    apps_read: Option<Instant>,
    slots: Slots,
    named: Vec<String>,
    eq: Option<Eq>,
    /// Levels a worker is setting now: a newer value waits for it, so two
    /// workers never race on one level.
    busy: Vec<Level>,
    quit: bool,
}

pub struct System {
    shared: Arc<(Mutex<Shared>, Condvar)>,
}

impl System {
    pub fn start(waker: Waker) -> System {
        let shared = Arc::new((
            Mutex::new(Shared {
                queue: VecDeque::new(),
                outcomes: Vec::new(),
                apps: Vec::new(),
                apps_read: None,
                slots: Slots::default(),
                named: Vec::new(),
                eq: None,
                busy: Vec::new(),
                quit: false,
            }),
            Condvar::new(),
        ));
        for i in 0..2 {
            let s = shared.clone();
            let w = waker.clone();
            std::thread::Builder::new()
                .name(format!("exec{i}"))
                .stack_size(512 * 1024)
                .spawn(move || worker(s, w))
                .ok();
        }
        System { shared }
    }

    /// Queues a job; a newer `Set` of the same level replaces a queued one.
    pub fn push(&self, job: Job) {
        let (m, cv) = &*self.shared;
        let Ok(mut s) = m.lock() else { return };
        if let Job::Set(level, v) = &job {
            if let Some(Job::Set(_, old)) = s
                .queue
                .iter_mut()
                .find(|j| matches!(j, Job::Set(l, _) if l == level))
            {
                *old = *v;
                return;
            }
        }
        if s.queue
            .iter()
            .any(|j| *j == job && !matches!(j, Job::Press(_)))
        {
            return;
        }
        s.queue.push_back(job);
        cv.notify_one();
    }

    pub fn take_outcomes(&self) -> Vec<Outcome> {
        let (m, _) = &*self.shared;
        m.lock()
            .map(|mut s| std::mem::take(&mut s.outcomes))
            .unwrap_or_default()
    }

    /// Programs bound by name in the preset (never an "active app" slot).
    pub fn set_named(&self, named: Vec<String>) {
        let (m, _) = &*self.shared;
        if let Ok(mut s) = m.lock() {
            s.named = named;
        }
    }
}

impl Drop for System {
    fn drop(&mut self) {
        let (m, cv) = &*self.shared;
        if let Ok(mut s) = m.lock() {
            s.quit = true;
        }
        cv.notify_all();
    }
}

fn worker(shared: Arc<(Mutex<Shared>, Condvar)>, waker: Waker) {
    let (m, cv) = &*shared;
    loop {
        let job = {
            let Ok(mut s) = m.lock() else { return };
            loop {
                if s.quit {
                    return;
                }
                let busy = s.busy.clone();
                let next = s
                    .queue
                    .iter()
                    .position(|j| !matches!(j, Job::Set(l, _) if busy.contains(l)));
                if let Some(j) = next.and_then(|i| s.queue.remove(i)) {
                    if let Job::Set(l, _) = &j {
                        s.busy.push(l.clone());
                    }
                    break j;
                }
                s = match cv.wait(s) {
                    Ok(s) => s,
                    Err(_) => return,
                };
            }
        };
        let level = match &job {
            Job::Set(l, _) => Some(l.clone()),
            _ => None,
        };
        let out = run_job(&shared, job);
        if let Ok(mut s) = m.lock() {
            if let Some(l) = level {
                s.busy.retain(|b| *b != l);
                cv.notify_all();
            }
            if !out.is_empty() {
                s.outcomes.extend(out);
            }
        }
        waker.wake();
    }
}

/// The programs that play sound, read again when older than a second.
fn apps(shared: &Arc<(Mutex<Shared>, Condvar)>, fresh: bool) -> (Vec<AppStreams>, Slots) {
    let (m, _) = &**shared;
    if let Ok(s) = m.lock() {
        if !fresh
            && s.apps_read
                .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return (s.apps.clone(), s.slots.clone());
        }
    }
    let list = audio::list_apps();
    let Ok(mut s) = m.lock() else {
        return (list, Slots::default());
    };
    let named = s.named.clone();
    s.slots.update(&list, &named);
    s.apps = list.clone();
    s.apps_read = Some(Instant::now());
    (list, s.slots.clone())
}

fn app_for(shared: &Arc<(Mutex<Shared>, Condvar)>, level: &Level) -> Option<AppStreams> {
    let (list, slots) = apps(shared, false);
    let name = match level {
        Level::App(n) => n.clone(),
        Level::Active(n) => slots.get(*n)?.to_string(),
        _ => return None,
    };
    list.into_iter().find(|a| a.name == name)
}

fn run(argv: &[&str]) -> bool {
    crate::env::command(argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn output(argv: &[&str]) -> Option<String> {
    let o = crate::env::command(argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Night light: fader down is daylight (6500 K), up is warm (2500 K).
pub fn kelvin_of(v: u8) -> u32 {
    let k = 6500.0 - f32::from(v) / 127.0 * 4000.0;
    ((k / 50.0).round() * 50.0) as u32
}

pub fn cc_of_kelvin(k: u32) -> u8 {
    let k = k.clamp(2500, 6500) as f32;
    ((6500.0 - k) / 4000.0 * 127.0).round() as u8
}

fn vol(v: u8) -> String {
    format!("{:.3}", audio::volume_of(v))
}

fn run_job(shared: &Arc<(Mutex<Shared>, Condvar)>, job: Job) -> Vec<Outcome> {
    match job {
        Job::Set(level, v) => {
            let ok = match &level {
                Level::Master => run(&["wpctl", "set-volume", audio::SINK, &vol(v)]),
                Level::Mic => run(&["wpctl", "set-volume", audio::SOURCE, &vol(v)]),
                Level::App(_) | Level::Active(_) => match app_for(shared, &level) {
                    Some(a) => a
                        .nodes
                        .iter()
                        .all(|n| run(&["wpctl", "set-volume", &n.to_string(), &vol(v)])),
                    None => true,
                },
                Level::Brightness => {
                    let pct = (u32::from(v) * 100 + 63) / 127;
                    run(&["niructl", "brightness", "set", &pct.to_string()])
                }
                Level::NightLight => run(&[
                    "niructl",
                    "nightlight",
                    "temperature",
                    &kelvin_of(v).to_string(),
                ]),
                Level::EqBand(_) | Level::EqPreamp => return eq_set(shared, &level, v),
                // NPLAY goes through its socket on the main thread.
                Level::Player => true,
            };
            if ok {
                Vec::new()
            } else {
                vec![Outcome::Problem(format!(
                    "{} could not be set",
                    level.label()
                ))]
            }
        }
        Job::Press(p) => press(shared, p),
        Job::Read(levels) => levels
            .into_iter()
            .filter_map(|l| read_level(shared, &l).map(|v| Outcome::Value(l, v)))
            .collect(),
        Job::Leds => vec![Outcome::Leds(read_leds(shared))],
        Job::Apps => {
            let (list, slots) = apps(shared, true);
            vec![Outcome::Apps(
                list.into_iter().map(|a| a.name).collect(),
                slots,
            )]
        }
    }
}

fn press(shared: &Arc<(Mutex<Shared>, Condvar)>, p: Press) -> Vec<Outcome> {
    let ok = match &p {
        Press::Mute(Level::Master) => run(&["wpctl", "set-mute", audio::SINK, "toggle"]),
        Press::Mute(Level::Mic) => {
            run(&["niructl", "audio", "mic-mute", "toggle"])
                || run(&["wpctl", "set-mute", audio::SOURCE, "toggle"])
        }
        Press::Mute(l @ (Level::App(_) | Level::Active(_))) => match app_for(shared, l) {
            Some(a) => {
                let to = if a.muted { "0" } else { "1" };
                let ok = a
                    .nodes
                    .iter()
                    .all(|n| run(&["wpctl", "set-mute", &n.to_string(), to]));
                // The cached state is stale now.
                let (m, _) = &**shared;
                if let Ok(mut s) = m.lock() {
                    s.apps_read = None;
                }
                ok
            }
            None => true,
        },
        Press::Mute(_) => true,
        Press::WorkspacePrev => run(&["niructl", "do", "tag_prev"]),
        Press::WorkspaceNext => run(&["niructl", "do", "tag_next"]),
        Press::Workspace(n) => run(&["niructl", "tag", &n.to_string()]),
        Press::Dnd => run(&["niructl", "dnd", "toggle"]),
        Press::NightLightToggle => run(&["niructl", "nightlight", "toggle"]),
        Press::Dictate => run(&["nirudictate", "toggle"]),
        Press::Run(argv) => crate::env::command(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|mut c| {
                // Reaped on a thread of its own: it may run for long.
                std::thread::spawn(move || c.wait());
            })
            .is_ok(),
        // The player buttons go to NPLAY's socket on the main thread.
        _ => true,
    };
    let mut out = Vec::new();
    if !ok {
        out.push(Outcome::Problem(format!(
            "{} did not work",
            crate::actions::Action::Press(p.clone()).label()
        )));
    }
    // A press changes what the LEDs show.
    if matches!(
        p,
        Press::Mute(_) | Press::Dnd | Press::NightLightToggle | Press::Dictate
    ) {
        std::thread::sleep(Duration::from_millis(120));
        out.push(Outcome::Leds(read_leds(shared)));
    }
    out
}

fn read_level(shared: &Arc<(Mutex<Shared>, Condvar)>, l: &Level) -> Option<u8> {
    match l {
        Level::Master => audio::get_volume(audio::SINK).map(|(v, _)| audio::cc_of_volume(v)),
        Level::Mic => audio::get_volume(audio::SOURCE).map(|(v, _)| audio::cc_of_volume(v)),
        Level::App(_) | Level::Active(_) => {
            app_for(shared, l).map(|a| audio::cc_of_volume(a.volume))
        }
        Level::Brightness => {
            let s = output(&["niructl", "brightness", "status"])?;
            let pct: u32 = s.trim().trim_end_matches('%').parse().ok()?;
            Some(((pct.min(100) * 127 + 50) / 100) as u8)
        }
        Level::NightLight => {
            let s = output(&["niructl", "nightlight", "status"])?;
            let k = s
                .lines()
                .find_map(|l| l.trim().strip_prefix("current:"))?
                .split_whitespace()
                .next()?
                .parse()
                .ok()?;
            Some(cc_of_kelvin(k))
        }
        Level::EqBand(_) | Level::EqPreamp => {
            let (m, _) = &**shared;
            let mut s = m.lock().ok()?;
            let eq = s.eq.get_or_insert_with(Eq::load);
            Some(eq.cc(l))
        }
        Level::Player => None,
    }
}

fn read_leds(shared: &Arc<(Mutex<Shared>, Condvar)>) -> LedStates {
    let (list, _) = apps(shared, true);
    LedStates {
        master_muted: audio::get_volume(audio::SINK).is_some_and(|(_, m)| m),
        mic_muted: audio::get_volume(audio::SOURCE).is_some_and(|(_, m)| m),
        app_muted: list.iter().map(|a| (a.name.clone(), a.muted)).collect(),
        dnd: output(&["niructl", "dnd", "status"]).is_some_and(|s| s.trim() == "dnd on"),
        nightlight: output(&["niructl", "nightlight", "status"]).is_some_and(|s| {
            s.lines()
                .find_map(|l| l.trim().strip_prefix("current:"))
                .and_then(|k| k.split_whitespace().next()?.parse::<u32>().ok())
                .is_some_and(|k| k < 6400)
        }),
        dictating: dictating(),
    }
}

fn dictating() -> bool {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_default();
    std::fs::read_to_string(base.join("nirudictate/state.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("state").and_then(|s| s.as_str()).map(String::from))
        .is_some_and(|s| s != "idle")
}

// ── NIRUAMP's equalizer ─────────────────────────────────────────────────────

/// The equalizer the knobs move, sent to NIRUAMP's helper (`niruamp
/// eq-host`, socket `$XDG_RUNTIME_DIR/niruamp/eq.sock`). It starts from
/// what NIRUAMP saved; NIRUAMP's own saved setting is not changed.
#[derive(Clone, Debug, PartialEq)]
pub struct Eq {
    pub enabled: bool,
    pub preamp: f32,
    pub bands: [f32; 10],
}

impl Eq {
    pub fn load() -> Eq {
        let path = crate::config::home().join(".config/niruamp/config.toml");
        let text = std::fs::read_to_string(path).unwrap_or_default();
        Eq::parse(&text)
    }

    pub fn parse(text: &str) -> Eq {
        let mut eq = Eq {
            enabled: false,
            preamp: 0.0,
            bands: [0.0; 10],
        };
        let Ok(t) = text.parse::<toml::Table>() else {
            return eq;
        };
        let Some(e) = t.get("eq").and_then(|v| v.as_table()) else {
            return eq;
        };
        let num = |v: &toml::Value| v.as_float().or_else(|| v.as_integer().map(|i| i as f64));
        eq.enabled = e.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
        eq.preamp = e.get("preamp").and_then(num).unwrap_or(0.0) as f32;
        if let Some(b) = e.get("bands").and_then(|v| v.as_array()) {
            for (i, v) in b.iter().take(10).enumerate() {
                eq.bands[i] = num(v).unwrap_or(0.0) as f32;
            }
        }
        eq
    }

    /// -12 to +12 dB on a knob (preamp -12 to +6), centre 0 dB.
    pub fn cc(&self, l: &Level) -> u8 {
        match l {
            Level::EqPreamp => {
                (((self.preamp + 12.0) / 18.0 * 127.0).round()).clamp(0.0, 127.0) as u8
            }
            Level::EqBand(n) => {
                let db = self.bands[usize::from(*n) - 1];
                (((db + 12.0) / 24.0 * 127.0).round()).clamp(0.0, 127.0) as u8
            }
            _ => 0,
        }
    }

    pub fn set(&mut self, l: &Level, v: u8) {
        let x = f32::from(v) / 127.0;
        match l {
            Level::EqPreamp => self.preamp = (x * 18.0 - 12.0 * 1.0).clamp(-12.0, 6.0),
            Level::EqBand(n) => {
                // A detent around the middle makes 0 dB easy to find.
                let mut db = x * 24.0 - 12.0;
                if db.abs() < 0.3 {
                    db = 0.0;
                }
                self.bands[usize::from(*n) - 1] = (db * 10.0).round() / 10.0;
            }
            _ => {}
        }
        self.enabled = true;
    }

    pub fn json(&self) -> String {
        serde_json::json!({
            "enabled": self.enabled,
            "preamp": (self.preamp * 10.0).round() / 10.0,
            "bands": self.bands,
            "preset": "custom",
        })
        .to_string()
    }
}

fn eq_socket() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("niruamp/eq.sock")
}

fn eq_send(line: &str) -> std::io::Result<()> {
    use std::io::{BufRead, BufReader, Write};
    let mut s = std::os::unix::net::UnixStream::connect(eq_socket())?;
    s.set_read_timeout(Some(Duration::from_secs(8)))?;
    s.set_write_timeout(Some(Duration::from_secs(2)))?;
    writeln!(s, "{line}")?;
    let mut reply = String::new();
    BufReader::new(s).read_line(&mut reply)?;
    Ok(())
}

fn eq_set(shared: &Arc<(Mutex<Shared>, Condvar)>, l: &Level, v: u8) -> Vec<Outcome> {
    let line = {
        let (m, _) = &**shared;
        let Ok(mut s) = m.lock() else {
            return Vec::new();
        };
        let eq = s.eq.get_or_insert_with(Eq::load);
        eq.set(l, v);
        eq.json()
    };
    if eq_send(&line).is_ok() {
        return Vec::new();
    }
    // The helper is not running: start it (NIRUAMP does the same) and try
    // again for a few seconds.
    if crate::env::command("niruamp")
        .arg("eq-host")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut c| {
            std::thread::spawn(move || c.wait());
        })
        .is_err()
    {
        return vec![Outcome::Problem(
            "NIRUAMP is not installed (its equalizer moves with the knobs)".into(),
        )];
    }
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(150));
        if eq_send(&line).is_ok() {
            return Vec::new();
        }
    }
    vec![Outcome::Problem("NIRUAMP's equalizer did not start".into())]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn night_light_scale() {
        assert_eq!(kelvin_of(0), 6500);
        assert_eq!(kelvin_of(127), 2500);
        assert_eq!(cc_of_kelvin(kelvin_of(64)), 64);
        assert_eq!(cc_of_kelvin(9000), 0);
    }

    #[test]
    fn equalizer() {
        let mut eq = Eq::parse(
            "[eq]\nenabled = false\npreamp = -3.0\nbands = [0, 1.5, 0, 0, 0, 0, 0, 0, 0, -12]\n",
        );
        assert_eq!(eq.bands[1], 1.5);
        assert_eq!(eq.cc(&Level::EqBand(10)), 0);
        eq.set(&Level::EqBand(2), 64);
        assert_eq!(eq.bands[1], 0.0, "the detent at the middle");
        assert!(eq.enabled);
        eq.set(&Level::EqBand(3), 127);
        assert_eq!(eq.bands[2], 12.0);
        let j: serde_json::Value = serde_json::from_str(&eq.json()).unwrap();
        assert_eq!(j["bands"][2], 12.0);
        assert_eq!(Eq::parse("x = ["), Eq::parse(""));
    }

    #[test]
    fn queued_sets_coalesce() {
        let (w, _r) = crate::wake::pair().unwrap();
        let sys = System {
            shared: Arc::new((
                Mutex::new(Shared {
                    queue: VecDeque::new(),
                    outcomes: Vec::new(),
                    apps: Vec::new(),
                    apps_read: None,
                    slots: Slots::default(),
                    named: Vec::new(),
                    eq: None,
                    busy: Vec::new(),
                    quit: true,
                }),
                Condvar::new(),
            )),
        };
        drop(w);
        sys.push(Job::Set(Level::Master, 1));
        sys.push(Job::Set(Level::Mic, 5));
        sys.push(Job::Set(Level::Master, 9));
        sys.push(Job::Leds);
        sys.push(Job::Leds);
        let q = sys.shared.0.lock().unwrap().queue.clone();
        assert_eq!(
            q,
            [
                Job::Set(Level::Master, 9),
                Job::Set(Level::Mic, 5),
                Job::Leds
            ]
        );
    }
}
