//! `nirunanok2d`: the service that owns the nanoKONTROL2.
//!
//! One thread runs a `poll` loop over the sequencer, the control socket and
//! its clients, NIRUWM's focus stream, an inotify watch (settings, presets,
//! REAPER's state file) and a wake pipe for the worker threads. With no box
//! connected nothing wakes it up; with a box it wakes for the box's messages
//! (and every few seconds to keep the desktop LEDs right, only when the LEDs
//! are driven).

use crate::actions::{Action, Level, Press};
use crate::config::{self, Layer, Preset, Settings};
use crate::controls::{CcMap, Control, Transport};
use crate::focus::Focus;
use crate::ipc;
use crate::pickup::{Decision, Pickup};
use crate::player::Player;
use crate::reaper::ReaperState;
use crate::seq::{self, Addr, Event, Seq};
use crate::sysex::{self, Behaviour, Reply, Scene};
use crate::system::{Job, LedStates, Outcome, System};
use crate::wake::{self, WakeReceiver};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const PORT_NAME: &str = "NIRUX nanoKONTROL2";
const USB_ID: &str = "0944:0117";
const COMBO_WINDOW: Duration = Duration::from_millis(300);
const LED_POLL: Duration = Duration::from_secs(3);
const MOVE_GAP: Duration = Duration::from_millis(1500);

struct Device {
    addr: Addr,
    name: String,
    usb: bool,
    channel: u8,
    scene: Option<Scene>,
    map: CcMap,
    /// The setup reads (identity, scene) are still running.
    probing: bool,
}

impl Device {
    fn behaviour(&self, c: Control) -> Behaviour {
        // Unknown: the owner's box is in toggle mode, where every message
        // is a press.
        self.scene
            .as_ref()
            .and_then(|s| s.behaviour(c))
            .unwrap_or(Behaviour::Toggle)
    }
    fn leds_external(&self) -> bool {
        self.scene.as_ref().is_some_and(|s| s.led_external())
    }
    fn buttons(&self) -> &'static str {
        buttons_of(self.scene.as_ref())
    }
}

/// "toggle", "momentary", "mixed" or "unknown": the buttons of a scene.
pub fn buttons_of(scene: Option<&Scene>) -> &'static str {
    {
        let Some(s) = scene else { return "unknown" };
        let b: BTreeSet<_> = Control::all()
            .into_iter()
            .filter_map(|c| s.behaviour(c))
            .map(|b| b == Behaviour::Momentary)
            .collect();
        match (b.contains(&true), b.contains(&false)) {
            (true, false) => "momentary",
            (false, true) => "toggle",
            _ => "mixed",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum OpKind {
    /// Setup after the box appears: identity, then the scene.
    Identify,
    ProbeScene,
    Read,
    /// Load a scene, then store it, then read it back.
    WriteLoad(Scene),
    WriteStore(Scene),
    WriteVerify,
}

struct Op {
    kind: OpKind,
    client: Option<u64>,
    deadline: Instant,
}

struct Conn {
    id: u64,
    stream: UnixStream,
    buf: Vec<u8>,
    subscribed: bool,
    test: bool,
}

pub struct Service {
    seq: Seq,
    in_port: u8,
    vport: u8,
    device: Option<Device>,
    settings: Settings,
    preset: Preset,
    focused: Option<String>,
    forced: Option<Layer>,
    layer: Layer,
    pickups: HashMap<(Layer, Control), Pickup>,
    last_move: HashMap<Control, Instant>,
    focus: Focus,
    focus_retry: Option<Instant>,
    system: System,
    player: Option<Player>,
    player_state: crate::player::PlayerState,
    reaper: ReaperState,
    reaper_seen: bool,
    desk: LedStates,
    leds_sent: HashMap<Control, bool>,
    led_poll: Option<Instant>,
    apps: Vec<String>,
    slots: crate::audio::Slots,
    listener: UnixListener,
    conns: Vec<Conn>,
    next_conn: u64,
    ops: Vec<Op>,
    assembler: sysex::Assembler,
    combo: Option<(Transport, Instant)>,
    rescan_at: Option<Instant>,
    wake_rx: WakeReceiver,
    inotify: RawFd,
    signals: RawFd,
    problems: HashMap<String, Instant>,
    quit: bool,
}

fn now() -> Instant {
    Instant::now()
}

/// The box: a USB device with KORG's id, or a client that calls itself
/// nanoKONTROL2 (the simulator and boxes behind other interfaces).
fn find_device(seq: &Seq) -> Option<(Addr, String, bool)> {
    let mut best = None;
    for c in seq.clients() {
        let usb = c.card >= 0
            && std::fs::read_to_string(format!("/proc/asound/card{}/usbid", c.card))
                .is_ok_and(|id| id.trim() == USB_ID);
        if !usb && !c.name.starts_with("nanoKONTROL2") {
            continue;
        }
        let port = seq.ports(c.client).into_iter().find(|p| {
            p.capability & (seq::CAP_READ | seq::CAP_SUBS_READ)
                == seq::CAP_READ | seq::CAP_SUBS_READ
        });
        if let Some(p) = port {
            let cand = (p.addr, c.name.clone(), usb);
            if usb {
                return Some(cand);
            }
            best.get_or_insert(cand);
        }
    }
    best
}

/// Whether a layer change shows a notice: only one made by hand, with the box
/// connected and notices on.
fn layer_notice(notify: bool, connected: bool, manual: bool) -> bool {
    notify && connected && manual
}

fn notify(title: &str, body: &str) {
    let title = title.to_string();
    let body = body.to_string();
    std::thread::spawn(move || {
        let _ = crate::env::command("notify-send")
            .args([
                "-a",
                "nanoKONTROL2",
                "-t",
                "2500",
                "-h",
                "string:x-canonical-private-synchronous:nirunanok2",
                &title,
                &body,
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    });
}

fn log(msg: &str) {
    eprintln!("nirunanok2d: {msg}");
}

fn signal_fd() -> RawFd {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, s);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        libc::signalfd(-1, &set, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC)
    }
}

fn add_watch(fd: RawFd, dir: &std::path::Path) {
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()) else {
        return;
    };
    unsafe {
        libc::inotify_add_watch(
            fd,
            c.as_ptr(),
            libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_DELETE | libc::IN_CREATE,
        );
    }
}

impl Service {
    pub fn new() -> std::io::Result<Service> {
        let mut seq = Seq::open(PORT_NAME)?;
        let in_port = seq.create_port(
            "input",
            seq::CAP_WRITE | seq::CAP_SUBS_WRITE | seq::CAP_NO_EXPORT,
            seq::TYPE_MIDI_GENERIC | seq::TYPE_APPLICATION,
        )?;
        let vport = seq.create_port(
            PORT_NAME,
            seq::CAP_READ
                | seq::CAP_SUBS_READ
                | seq::CAP_WRITE
                | seq::CAP_SUBS_WRITE
                | seq::CAP_DUPLEX,
            // PipeWire gives REAPER (on JACK) only physical ports, and it
            // counts a sequencer port as physical by HARDWARE or PORT: with
            // exactly this type REAPER lists "Midi-Bridge:NIRUX nanoKONTROL2".
            seq::TYPE_MIDI_GENERIC | seq::TYPE_HARDWARE | seq::TYPE_PORT,
        )?;
        let me = Addr {
            client: seq.client(),
            port: in_port,
        };
        seq.subscribe(
            Addr {
                client: seq::CLIENT_SYSTEM,
                port: seq::PORT_SYSTEM_ANNOUNCE,
            },
            me,
        )?;
        let rt = config::runtime_dir();
        std::fs::create_dir_all(&rt)?;
        let _ = std::fs::set_permissions(&rt, std::os::unix::fs::PermissionsExt::from_mode(0o700));
        let sock = config::socket_path();
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock)?;
        listener.set_nonblocking(true)?;
        let _ =
            std::fs::set_permissions(&sock, std::os::unix::fs::PermissionsExt::from_mode(0o600));
        let (waker, wake_rx) = wake::pair()?;
        let inotify = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        let _ = std::fs::create_dir_all(config::presets_dir());
        add_watch(inotify, &config::config_dir());
        add_watch(inotify, &config::presets_dir());
        add_watch(inotify, &rt);
        let settings = Settings::load();
        let preset = Preset::load(&settings.preset);
        let mut s = Service {
            seq,
            in_port,
            vport,
            device: None,
            settings,
            preset,
            focused: None,
            forced: None,
            layer: Layer::Desktop,
            pickups: HashMap::new(),
            last_move: HashMap::new(),
            focus: Focus::new(),
            focus_retry: None,
            system: System::start(waker.clone()),
            player: None,
            player_state: Default::default(),
            reaper: ReaperState::default(),
            reaper_seen: false,
            desk: LedStates::default(),
            leds_sent: HashMap::new(),
            led_poll: None,
            apps: Vec::new(),
            slots: Default::default(),
            listener,
            conns: Vec::new(),
            next_conn: 1,
            ops: Vec::new(),
            assembler: sysex::Assembler::default(),
            combo: None,
            rescan_at: None,
            wake_rx,
            inotify,
            signals: signal_fd(),
            problems: HashMap::new(),
            quit: false,
        };
        WAKER.with(|w| *w.borrow_mut() = Some(waker));
        s.read_reaper_state();
        s.update_named();
        s.scan();
        Ok(s)
    }

    // ── the loop ────────────────────────────────────────────────────────────

    pub fn run(&mut self) -> i32 {
        while !self.quit {
            let mut fds = vec![
                pfd(self.seq.fd()),
                pfd(self.listener.as_raw_fd()),
                pfd(self.wake_rx.fd()),
                pfd(self.inotify),
                pfd(self.signals),
            ];
            let focus_fd = self.focus.fd();
            if let Some(f) = focus_fd {
                fds.push(pfd(f));
            }
            let conn_base = fds.len();
            for c in &self.conns {
                fds.push(pfd(c.stream.as_raw_fd()));
            }
            let timeout = self.next_deadline().map_or(-1, |d| {
                d.saturating_duration_since(now()).as_millis().min(60_000) as i32 + 1
            });
            let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
            if n < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                log("poll failed");
                return 1;
            }
            let ready = |i: usize| fds[i].revents != 0;
            if ready(4) {
                self.on_signal();
            }
            if ready(0) {
                self.on_seq();
            }
            if ready(1) {
                self.accept();
            }
            if ready(2) {
                self.wake_rx.drain();
                self.on_wake();
            }
            if ready(3) {
                self.on_inotify();
            }
            if focus_fd.is_some() && ready(5) {
                self.on_focus();
            }
            let ready_conns: Vec<u64> = (0..self.conns.len())
                .filter(|i| fds.get(conn_base + i).is_some_and(|f| f.revents != 0))
                .map(|i| self.conns[i].id)
                .collect();
            for id in ready_conns {
                self.on_conn(id);
            }
            self.on_timers();
        }
        self.leds_off();
        let _ = std::fs::remove_file(config::socket_path());
        0
    }

    fn next_deadline(&self) -> Option<Instant> {
        let mut d: Vec<Instant> = Vec::new();
        if let Some((_, t)) = self.combo {
            d.push(t + COMBO_WINDOW);
        }
        d.extend(self.ops.iter().map(|o| o.deadline));
        d.extend(self.focus_retry);
        d.extend(self.led_poll);
        d.extend(self.rescan_at);
        d.into_iter().min()
    }

    fn on_timers(&mut self) {
        let t = now();
        if let Some((tr, at)) = self.combo {
            if t >= at + COMBO_WINDOW {
                self.combo = None;
                self.dispatch_press(Control::Transport(tr));
            }
        }
        if self.rescan_at.is_some_and(|r| t >= r) {
            self.rescan_at = None;
            self.scan();
        }
        if self.focus_retry.is_some_and(|r| t >= r) {
            self.focus_retry = None;
            self.start_focus();
        }
        if self.led_poll.is_some_and(|r| t >= r) {
            self.led_poll = None;
            self.system.push(Job::Leds);
            self.arm_led_poll();
        }
        let expired: Vec<usize> = (0..self.ops.len())
            .filter(|&i| t >= self.ops[i].deadline)
            .collect();
        for i in expired.into_iter().rev() {
            let op = self.ops.remove(i);
            self.op_failed(op, "the nanoKONTROL2 did not answer");
        }
    }

    fn on_signal(&mut self) {
        let mut buf = [0u8; 128];
        while unsafe { libc::read(self.signals, buf.as_mut_ptr().cast(), buf.len()) } > 0 {
            let signo = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as i32;
            if signo == libc::SIGHUP {
                self.reload();
            } else {
                self.quit = true;
            }
        }
    }

    fn on_inotify(&mut self) {
        let mut buf = [0u8; 4096];
        let mut reload = false;
        let mut reaper = false;
        loop {
            let n = unsafe { libc::read(self.inotify, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
            let mut at = 0usize;
            while at + 16 <= n as usize {
                let len =
                    u32::from_ne_bytes([buf[at + 12], buf[at + 13], buf[at + 14], buf[at + 15]])
                        as usize;
                let name_bytes = &buf[at + 16..(at + 16 + len).min(n as usize)];
                let end = name_bytes
                    .iter()
                    .position(|&b| b == 0)
                    .unwrap_or(name_bytes.len());
                let name = String::from_utf8_lossy(&name_bytes[..end]);
                if name == "reaper-state" {
                    reaper = true;
                } else if name == "nanokontrol2.toml"
                    || name.ends_with(".toml")
                    || name == "nanokontrol2"
                {
                    reload = true;
                }
                at += 16 + len;
            }
        }
        if reload {
            self.reload();
        }
        if reaper {
            self.read_reaper_state();
            self.refresh_leds();
        }
    }

    fn read_reaper_state(&mut self) {
        match std::fs::read_to_string(config::reaper_state_path())
            .ok()
            .and_then(|t| ReaperState::parse(&t))
        {
            Some(s) => {
                // REAPER's values for soft takeover.
                for i in 0..8u8 {
                    for c in [Control::Fader(i), Control::Knob(i)] {
                        if let (Some(v), Some(p)) =
                            (s.value(c), self.pickups.get_mut(&(Layer::Reaper, c)))
                        {
                            p.set_target(v, self.settings.pickup_window);
                        }
                    }
                }
                self.reaper = s;
                self.reaper_seen = true;
            }
            None => {
                self.reaper = ReaperState::default();
                self.reaper_seen = false;
            }
        }
    }

    fn reload(&mut self) {
        let s = Settings::load();
        let p = Preset::load(&s.preset);
        let changed = s != self.settings || p != self.preset;
        self.settings = s;
        self.preset = p;
        if changed {
            self.pickups.clear();
            self.update_named();
            self.update_layer(false);
            self.refresh_leds();
            self.broadcast_status();
        }
    }

    fn update_named(&mut self) {
        let mut named = Vec::new();
        for m in [&self.preset.desktop, &self.preset.reaper] {
            for a in m.values() {
                if let Action::Level(Level::App(n)) | Action::Press(Press::Mute(Level::App(n))) = a
                {
                    named.push(n.clone());
                }
            }
        }
        self.system.set_named(named);
    }

    // ── the box ─────────────────────────────────────────────────────────────

    fn scan(&mut self) {
        let found = find_device(&self.seq);
        let same = matches!((&found, &self.device), (Some((a, _, _)), Some(d)) if *a == d.addr);
        if same {
            return;
        }
        let me = Addr {
            client: self.seq.client(),
            port: self.in_port,
        };
        if let Some(d) = self.device.take() {
            let _ = self.seq.unsubscribe(d.addr, me);
            let _ = self.seq.unsubscribe(me, d.addr);
            log(&format!("{} went away", d.name));
            self.player = None;
            self.focus.stop();
            self.focus_retry = None;
            self.led_poll = None;
            self.combo = None;
            self.ops.retain(|o| o.client.is_some());
            if self.settings.notify {
                notify("nanoKONTROL2 disconnected", "");
            }
        }
        let Some((addr, name, usb)) = found else {
            self.broadcast_status();
            return;
        };
        if let Err(e) = self.seq.subscribe(addr, me) {
            log(&format!("cannot listen to {name}: {e}"));
            self.rescan_at = Some(now() + Duration::from_secs(2));
            return;
        }
        // A kernel MIDI port opens its output only for a subscriber: without
        // this connection SysEx and LED messages fail with ENODEV.
        if let Err(e) = self.seq.subscribe(me, addr) {
            log(&format!("cannot send to {name}: {e}"));
        }
        log(&format!("{name} at {}:{}", addr.client, addr.port));
        self.device = Some(Device {
            addr,
            name,
            usb,
            channel: 0,
            scene: None,
            map: CcMap::default(),
            probing: true,
        });
        self.leds_sent.clear();
        self.pickups.clear();
        self.player = Some(Player::start(waker()));
        self.start_focus();
        // Read-only setup: who is it (the global channel), then its scene.
        self.start_op(OpKind::Identify, None);
        self.system.push(Job::Apps);
        self.broadcast_status();
    }

    fn start_focus(&mut self) {
        if self.device.is_none() {
            return;
        }
        adopt_session_env();
        if !self.focus.start() {
            // No NIRUWM here (or not yet): the Desktop layer stays.
            self.focus_retry = Some(now() + Duration::from_secs(30));
        }
    }

    fn on_focus(&mut self) {
        let (class, ended) = self.focus.read();
        if let Some(c) = class {
            let was_reaper = self.is_reaper(self.focused.as_deref());
            self.focused = c;
            if self.is_reaper(self.focused.as_deref()) != was_reaper {
                self.forced = None;
            }
            self.update_layer(false);
        }
        if ended {
            self.focus_retry = Some(now() + Duration::from_secs(2));
        }
    }

    /// REAPER or another DAW on the same port (NIRUDAW) has the focus.
    fn is_reaper(&self, class: Option<&str>) -> bool {
        class.is_some_and(|c| {
            self.settings
                .reaper_classes
                .iter()
                .chain(self.settings.daw_classes.iter())
                .any(|r| r == c)
        })
    }

    /// The name of the DAW with the focus, for the notice.
    fn daw_name(&self) -> &'static str {
        match self.focused.as_deref() {
            Some(c) if self.settings.daw_classes.iter().any(|d| d == c) => {
                if c.eq_ignore_ascii_case("nirudaw") {
                    "NIRUDAW"
                } else {
                    "the DAW"
                }
            }
            _ => "REAPER",
        }
    }

    /// `manual`: the user switched (CYCLE + MARKER SET, a LAYER button, the
    /// CLI or the app). A switch that only follows the focus is silent: the
    /// box's lights and the bar already show the layer.
    fn update_layer(&mut self, manual: bool) {
        let auto = if self.settings.auto_layer && self.is_reaper(self.focused.as_deref()) {
            Layer::Reaper
        } else {
            Layer::Desktop
        };
        let layer = self.forced.unwrap_or(auto);
        if layer != self.layer {
            self.layer = layer;
            // The faders stand wherever the other layer left them.
            self.pickups.retain(|(l, _), _| *l == Layer::Reaper);
            for p in self.pickups.values_mut() {
                // REAPER's targets stay known; only the catch is redone.
                if let Some(t) = p.target() {
                    p.reset();
                    p.set_target(t, 0);
                }
            }
            if layer_notice(self.settings.notify, self.device.is_some(), manual) {
                let body = match layer {
                    Layer::Reaper => format!("Faders and buttons control {}", self.daw_name()),
                    Layer::Desktop => "Faders and buttons control the desktop".to_string(),
                };
                notify(&format!("nanoKONTROL2: {} layer", layer.label()), &body);
            }
            self.refresh_leds();
            self.broadcast_status();
        }
    }

    fn on_seq(&mut self) {
        let events = match self.seq.read_events() {
            Ok(e) => e,
            Err(e) => {
                log(&format!("sequencer: {e}"));
                return;
            }
        };
        for ev in events {
            if std::env::var_os("NIRUNANOK2_DEBUG").is_some() {
                log(&format!("{ev:?}"));
            }
            match ev {
                Event::Topology => {
                    // A port appears a moment after its client.
                    self.rescan_at = Some(now() + Duration::from_millis(250));
                }
                Event::Cc {
                    source,
                    channel,
                    cc,
                    value,
                } => {
                    if self.device.as_ref().is_some_and(|d| d.addr == source) {
                        self.on_cc(channel, cc, value);
                    }
                }
                Event::Note {
                    source,
                    channel,
                    note,
                    velocity,
                } => {
                    // A scene that sends notes for buttons: the same as CC.
                    if self.device.as_ref().is_some_and(|d| d.addr == source) {
                        self.on_cc(channel, note, velocity);
                    }
                }
                Event::Sysex { source, data } => {
                    if self.device.as_ref().is_some_and(|d| d.addr == source) {
                        for msg in self.assembler.push(&data) {
                            self.on_sysex(&msg);
                        }
                    }
                }
                Event::Other => {}
            }
        }
    }

    fn on_cc(&mut self, channel: u8, cc: u8, value: u8) {
        let Some(d) = &self.device else { return };
        let Some(control) = d.map.control(channel, cc) else {
            return;
        };
        let behaviour = d.behaviour(control);
        let testing = self.conns.iter().any(|c| c.test);
        if control.is_continuous() {
            self.broadcast(&json!({"ev":"input","control":control.key(),"value":value}));
            if !testing {
                self.on_level(control, value);
            }
            return;
        }
        // Toggle mode: every message is a press (the value only says which
        // half of the toggle). Momentary: the on value is the press.
        let press = match behaviour {
            Behaviour::Toggle => true,
            Behaviour::Momentary => value > 0,
        };
        self.broadcast(&json!({"ev":"press","control":control.key(),"down":press}));
        if !press || testing {
            return;
        }
        if let Control::Transport(t @ (Transport::Cycle | Transport::MarkerSet)) = control {
            match self.combo.take() {
                Some((other, _)) if other != t => {
                    // CYCLE + MARKER SET: switch layer.
                    self.forced = Some(self.layer.other());
                    self.update_layer(true);
                }
                Some((other, _)) => {
                    // The same button twice: the first press counts on its own.
                    self.dispatch_press(Control::Transport(other));
                    self.combo = Some((t, now()));
                }
                None => self.combo = Some((t, now())),
            }
            return;
        }
        self.dispatch_press(control);
    }

    fn action(&self, control: Control) -> Action {
        self.preset.action(self.layer, control).clone()
    }

    fn on_level(&mut self, control: Control, v: u8) {
        let action = self.action(control);
        let layer = self.layer;
        let window = self.settings.pickup_window;
        let fresh = self
            .last_move
            .insert(control, now())
            .is_none_or(|t| t.elapsed() > MOVE_GAP);
        match action {
            Action::Reaper => {
                let p = self.pickups.entry((layer, control)).or_default();
                if p.target().is_none() {
                    if let Some(t) = self.reaper.value(control) {
                        p.set_target(t, window);
                    }
                }
                // Without REAPER's report (an older reaper-suite) there is
                // nothing to wait for: send at once.
                let decision = if self.reaper.value(control).is_none() {
                    Decision::Apply
                } else {
                    p.feed(v, window)
                };
                match decision {
                    Decision::Apply => {
                        let ch = self.settings.reaper_channel - 1;
                        let _ = self
                            .seq
                            .send_cc(self.vport, None, ch, control.factory_cc(), v);
                        self.pickup_event(control, None);
                    }
                    Decision::Hold { target } => self.pickup_event(control, Some(target)),
                    Decision::NeedValue => {}
                }
            }
            Action::Level(level) => {
                let p = self.pickups.entry((layer, control)).or_default();
                if fresh
                    && level != Level::Player
                    && !matches!(level, Level::EqBand(_) | Level::EqPreamp)
                {
                    // A new movement: the value may have changed elsewhere
                    // (keys, another program). Read it again first.
                    p.reset();
                }
                if level == Level::Player {
                    if let Some(pl) = &self.player {
                        let st = pl.state();
                        if st.connected && (fresh || p.target().is_none()) {
                            let t = (st.volume.clamp(0.0, 100.0) / 100.0 * 127.0).round() as u8;
                            p.set_target(t, window);
                        }
                    }
                }
                match p.feed(v, window) {
                    Decision::Apply => {
                        self.pickup_event(control, None);
                        self.set_level(level, v);
                    }
                    Decision::Hold { target } => self.pickup_event(control, Some(target)),
                    Decision::NeedValue => {
                        if level == Level::Player {
                            // NPLAY is not running: nothing to follow.
                            self.problem("NPLAY is not running (open NPLAY or NIRUAMP)");
                        } else {
                            self.system.push(Job::Read(vec![level]));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn pickup_event(&mut self, control: Control, target: Option<u8>) {
        if self.conns.iter().any(|c| c.subscribed) {
            self.broadcast(&json!({"ev":"pickup","control":control.key(),"target":target}));
        }
    }

    fn set_level(&mut self, level: Level, v: u8) {
        if level == Level::Player {
            if let Some(p) = &self.player {
                p.call(
                    "playback.volume",
                    json!({"value": (f32::from(v) / 127.0 * 100.0).round()}),
                );
            }
        } else {
            self.system.push(Job::Set(level, v));
        }
    }

    fn dispatch_press(&mut self, control: Control) {
        match self.action(control) {
            Action::Reaper => {
                let ch = self.settings.reaper_channel - 1;
                let cc = control.factory_cc();
                let _ = self.seq.send_cc(self.vport, None, ch, cc, 127);
                let _ = self.seq.send_cc(self.vport, None, ch, cc, 0);
            }
            Action::Press(Press::Layer) => {
                self.forced = Some(self.layer.other());
                self.update_layer(true);
            }
            Action::Press(p) => {
                let call = match &p {
                    Press::PlayPause => Some(("playback.toggle", json!({}))),
                    Press::Stop => Some(("playback.stop", json!({}))),
                    Press::Next => Some(("playback.next", json!({}))),
                    Press::Previous => Some(("playback.previous", json!({}))),
                    Press::SeekBack => Some(("playback.seek", json!({"delta": -10.0}))),
                    Press::SeekForward => Some(("playback.seek", json!({"delta": 10.0}))),
                    Press::Repeat => Some(("playback.repeat", json!({}))),
                    Press::Shuffle => Some(("playback.shuffle", json!({}))),
                    Press::Mute(Level::Player) => Some(("playback.mute", json!({}))),
                    _ => None,
                };
                if let Some((m, params)) = call {
                    let mut missing = false;
                    if let Some(pl) = &self.player {
                        if !pl.state().connected {
                            pl.poke();
                            missing = true;
                        }
                        pl.call(m, params);
                    }
                    if missing {
                        self.problem("NPLAY is not running (open NPLAY or NIRUAMP)");
                    }
                } else {
                    self.system.push(Job::Press(p));
                }
            }
            Action::Level(_) | Action::None => {}
        }
    }

    /// A problem notice, at most once a minute per text.
    fn problem(&mut self, text: &str) {
        let t = now();
        if self
            .problems
            .get(text)
            .is_some_and(|at| t.duration_since(*at) < Duration::from_secs(60))
        {
            return;
        }
        self.problems.insert(text.to_string(), t);
        log(text);
        notify("nanoKONTROL2", text);
    }

    // ── LEDs ────────────────────────────────────────────────────────────────

    fn led_wanted(&self, control: Control) -> bool {
        let level_muted = |l: &Level| match l {
            Level::Master => self.desk.master_muted,
            Level::Mic => self.desk.mic_muted,
            Level::Player => self.player_state.muted,
            Level::App(n) => self.desk.app_muted.get(n).copied().unwrap_or(false),
            Level::Active(n) => self
                .slots
                .get(*n)
                .and_then(|name| self.desk.app_muted.get(name))
                .copied()
                .unwrap_or(false),
            _ => false,
        };
        match self.preset.action(self.layer, control) {
            Action::Reaper => self.reaper.led(control),
            Action::Press(p) => match p {
                Press::Mute(l) => level_muted(l),
                Press::PlayPause => self.player_state.playing,
                Press::Stop => self.player_state.connected && self.player_state.stopped,
                Press::Dnd => self.desk.dnd,
                Press::NightLightToggle => self.desk.nightlight,
                Press::Dictate => self.desk.dictating,
                Press::Layer => self.layer == Layer::Reaper,
                _ => false,
            },
            _ => false,
        }
    }

    fn drive_leds(&self) -> bool {
        self.settings.leds && self.device.as_ref().is_some_and(|d| d.leds_external())
    }

    fn arm_led_poll(&mut self) {
        self.led_poll =
            (self.drive_leds() && self.layer == Layer::Desktop).then(|| now() + LED_POLL);
    }

    fn refresh_leds(&mut self) {
        let on: Vec<Control> = Control::all()
            .into_iter()
            .filter(|c| c.has_led() && self.led_wanted(*c))
            .collect();
        self.broadcast(&json!({"ev":"leds","on":on.iter().map(|c| c.key()).collect::<Vec<_>>()}));
        if self.led_poll.is_none() {
            self.arm_led_poll();
        }
        if !self.drive_leds() {
            return;
        }
        let Some(d) = &self.device else { return };
        let addr = d.addr;
        let map = d.map.clone();
        let channel = d.channel;
        for c in Control::all().into_iter().filter(|c| c.has_led()) {
            let want = on.contains(&c);
            if self.leds_sent.get(&c) == Some(&want) {
                continue;
            }
            let Some((ch, cc)) = map.cc_of(c) else {
                continue;
            };
            let value = if want { 127 } else { 0 };
            if self
                .seq
                .send_cc(self.in_port, Some(addr), ch.unwrap_or(channel), cc, value)
                .is_ok()
            {
                self.leds_sent.insert(c, want);
            }
        }
    }

    fn leds_off(&mut self) {
        if !self.drive_leds() {
            return;
        }
        let Some(d) = &self.device else { return };
        let (addr, map, channel) = (d.addr, d.map.clone(), d.channel);
        for c in Control::all().into_iter().filter(|c| c.has_led()) {
            if let Some((ch, cc)) = map.cc_of(c) {
                let _ = self
                    .seq
                    .send_cc(self.in_port, Some(addr), ch.unwrap_or(channel), cc, 0);
            }
        }
    }

    // ── workers' results ────────────────────────────────────────────────────

    fn on_wake(&mut self) {
        let mut leds = false;
        if let Some(p) = &self.player {
            let st = p.state();
            if st != self.player_state {
                self.player_state = st;
                leds = true;
            }
        }
        for o in self.system.take_outcomes() {
            match o {
                Outcome::Value(level, v) => {
                    let window = self.settings.pickup_window;
                    for c in Control::all() {
                        if *self.preset.action(self.layer, c) == Action::Level(level.clone()) {
                            self.pickups
                                .entry((self.layer, c))
                                .or_default()
                                .set_target(v, window);
                        }
                    }
                }
                Outcome::Leds(s) => {
                    if s != self.desk {
                        self.desk = s;
                        leds = true;
                    }
                }
                Outcome::Apps(apps, slots) => {
                    if apps != self.apps || slots != self.slots {
                        self.apps = apps;
                        self.slots = slots;
                        self.broadcast(&json!({"ev":"apps","apps":self.apps,"slots":self.slots.0}));
                    }
                }
                Outcome::Problem(text) => self.problem(&text),
            }
        }
        if leds {
            self.refresh_leds();
        }
    }

    // ── SysEx ───────────────────────────────────────────────────────────────

    fn start_op(&mut self, kind: OpKind, client: Option<u64>) {
        let Some(d) = &self.device else {
            if let Some(id) = client {
                self.reply(
                    id,
                    &json!({"ok":false,"error":"no nanoKONTROL2 is connected"}),
                );
            }
            return;
        };
        let (addr, ch) = (d.addr, d.channel);
        let (msg, secs) = match &kind {
            OpKind::Identify => (sysex::DEVICE_INQUIRY.to_vec(), 1),
            OpKind::ProbeScene | OpKind::Read | OpKind::WriteVerify => (sysex::dump_request(ch), 2),
            OpKind::WriteLoad(s) => (sysex::scene_dump(ch, s), 3),
            OpKind::WriteStore(_) => (sysex::scene_write_request(ch), 4),
        };
        if let Err(e) = self.seq.send_sysex(self.in_port, Some(addr), &msg) {
            let op = Op {
                kind,
                client,
                deadline: now(),
            };
            self.op_failed(op, &format!("cannot send to the nanoKONTROL2: {e}"));
            return;
        }
        self.ops.push(Op {
            kind,
            client,
            deadline: now() + Duration::from_secs(secs),
        });
    }

    fn op_failed(&mut self, op: Op, why: &str) {
        match op.kind {
            OpKind::Identify => {
                // Not every box answers an inquiry: try the scene on the
                // factory channel.
                self.start_op(OpKind::ProbeScene, None);
            }
            OpKind::ProbeScene => {
                if let Some(d) = &mut self.device {
                    d.probing = false;
                    log(&format!(
                        "{}: no scene ({why}); factory CC map, toggle buttons",
                        d.name
                    ));
                }
                self.broadcast_status();
            }
            _ => {
                if let Some(id) = op.client {
                    self.reply(id, &json!({"ok":false,"error":why}));
                }
            }
        }
    }

    fn on_sysex(&mut self, msg: &[u8]) {
        let reply = sysex::parse(msg);
        // The oldest operation waiting for this kind of answer.
        let pos = self.ops.iter().position(|o| {
            matches!(
                (&o.kind, &reply),
                (OpKind::Identify, Reply::Identity { .. })
                    | (
                        OpKind::ProbeScene | OpKind::Read | OpKind::WriteVerify,
                        Reply::Scene { .. }
                    )
                    | (OpKind::WriteLoad(_), Reply::LoadOk | Reply::LoadError)
                    | (OpKind::WriteStore(_), Reply::WriteOk | Reply::WriteError)
            )
        });
        let Some(pos) = pos else { return };
        let op = self.ops.remove(pos);
        match (op.kind.clone(), reply) {
            (OpKind::Identify, Reply::Identity { channel, .. }) => {
                if let Some(d) = &mut self.device {
                    d.channel = channel;
                }
                self.start_op(OpKind::ProbeScene, None);
            }
            (OpKind::ProbeScene, Reply::Scene { scene, .. }) => {
                self.take_scene(scene);
            }
            (OpKind::Read, Reply::Scene { scene, .. }) => {
                if let Some(id) = op.client {
                    self.reply(id, &json!({"ok":true,"scene":ipc::hex(&scene.0)}));
                }
            }
            (OpKind::WriteLoad(s), Reply::LoadOk) => {
                self.start_op(OpKind::WriteStore(s), op.client)
            }
            (OpKind::WriteStore(_), Reply::WriteOk) => {
                self.start_op(OpKind::WriteVerify, op.client)
            }
            (OpKind::WriteVerify, Reply::Scene { scene, .. }) => {
                let hex = ipc::hex(&scene.0);
                self.take_scene(scene);
                if let Some(id) = op.client {
                    self.reply(id, &json!({"ok":true,"scene":hex}));
                }
            }
            (OpKind::WriteLoad(_), _) => {
                self.op_failed(op, "the nanoKONTROL2 refused the scene (data error)");
            }
            (OpKind::WriteStore(_), _) => {
                self.op_failed(op, "the nanoKONTROL2 could not store the scene");
            }
            _ => {}
        }
    }

    fn take_scene(&mut self, scene: Scene) {
        let Some(d) = &mut self.device else { return };
        d.probing = false;
        match scene.plausible() {
            Ok(()) => {
                if scene.control_mode() == 0 {
                    d.map = scene.cc_map();
                }
                d.channel = scene.global_channel();
                log(&format!(
                    "{}: scene read: LEDs {}, buttons {}",
                    d.name,
                    if scene.led_external() {
                        "external"
                    } else {
                        "internal"
                    },
                    buttons_of(Some(&scene))
                ));
                d.scene = Some(scene);
            }
            Err(e) => log(&format!(
                "{}: the scene does not look right ({e}); not used",
                d.name
            )),
        }
        self.leds_sent.clear();
        self.refresh_leds();
        self.broadcast_status();
    }

    // ── the control socket ──────────────────────────────────────────────────

    fn accept(&mut self) {
        while let Ok((stream, _)) = self.listener.accept() {
            let _ = stream.set_nonblocking(true);
            self.conns.push(Conn {
                id: self.next_conn,
                stream,
                buf: Vec::new(),
                subscribed: false,
                test: false,
            });
            self.next_conn += 1;
        }
    }

    fn on_conn(&mut self, id: u64) {
        let Some(i) = self.conns.iter().position(|c| c.id == id) else {
            return;
        };
        let mut closed = false;
        let mut chunk = [0u8; 4096];
        loop {
            match self.conns[i].stream.read(&mut chunk) {
                Ok(0) => {
                    closed = true;
                    break;
                }
                Ok(n) => self.conns[i].buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    closed = true;
                    break;
                }
            }
            if self.conns[i].buf.len() > 64 * 1024 {
                closed = true;
                break;
            }
        }
        let mut lines = Vec::new();
        while let Some(p) = self.conns[i].buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.conns[i].buf.drain(..=p).collect();
            lines.push(String::from_utf8_lossy(&line).trim().to_string());
        }
        for l in lines {
            let req: Value = serde_json::from_str(&l).unwrap_or(Value::Null);
            self.request(id, &req);
        }
        if closed {
            self.conns.retain(|c| c.id != id);
        }
    }

    fn status(&self) -> Value {
        let device = self.device.as_ref().map(|d| {
            json!({
                "name": d.name,
                "port": format!("{}:{}", d.addr.client, d.addr.port),
                "usb": d.usb,
                "channel": d.channel + 1,
                "scene": d.scene.is_some(),
                "probing": d.probing,
                "leds": match &d.scene {
                    Some(s) if s.led_external() => "external",
                    Some(_) => "internal",
                    None => "unknown",
                },
                "buttons": d.buttons(),
            })
        });
        json!({
            "ok": true,
            "version": env!("CARGO_PKG_VERSION"),
            "connected": self.device.is_some(),
            "device": device,
            "layer": self.layer.key(),
            "forced": self.forced.is_some(),
            "auto_layer": self.settings.auto_layer,
            "focused": self.focused,
            "preset": self.preset.name,
            "reaper_port": format!("{}:{}", self.seq.client(), self.vport),
            "reaper_seen": self.reaper_seen,
            "test": self.conns.iter().any(|c| c.test),
            "player": self.player_state.connected,
            "apps": self.apps,
            "slots": self.slots.0,
            "drive_leds": self.drive_leds(),
        })
    }

    fn broadcast_status(&mut self) {
        let mut s = self.status();
        s["ev"] = json!("status");
        self.broadcast(&s);
    }

    fn broadcast(&mut self, v: &Value) {
        if !self.conns.iter().any(|c| c.subscribed) {
            return;
        }
        let line = format!("{v}\n");
        self.conns.retain_mut(|c| {
            if !c.subscribed {
                return true;
            }
            // A client that cannot keep up loses events, not the service.
            match c.stream.write_all(line.as_bytes()) {
                Ok(()) => true,
                Err(e) => e.kind() == std::io::ErrorKind::WouldBlock,
            }
        });
    }

    fn reply(&mut self, id: u64, v: &Value) {
        if let Some(c) = self.conns.iter_mut().find(|c| c.id == id) {
            let _ = c.stream.set_nonblocking(false);
            let _ = c.stream.set_write_timeout(Some(Duration::from_millis(500)));
            let _ = writeln!(c.stream, "{v}");
            let _ = c.stream.set_nonblocking(true);
        }
    }

    fn request(&mut self, id: u64, req: &Value) {
        let cmd = req.get("cmd").and_then(|c| c.as_str()).unwrap_or("");
        match cmd {
            "status" => {
                let s = self.status();
                self.reply(id, &s);
            }
            "subscribe" => {
                let s = self.status();
                self.reply(id, &s);
                if let Some(c) = self.conns.iter_mut().find(|c| c.id == id) {
                    c.subscribed = true;
                }
                self.system.push(Job::Apps);
                self.refresh_leds();
            }
            "test" => {
                let on = req.get("on").and_then(|v| v.as_bool()).unwrap_or(false);
                if let Some(c) = self.conns.iter_mut().find(|c| c.id == id) {
                    c.test = on;
                }
                self.reply(id, &json!({"ok":true}));
                self.broadcast_status();
            }
            "reload" => {
                self.reload();
                self.reply(id, &json!({"ok":true}));
            }
            "layer" => {
                match req.get("layer").and_then(|l| l.as_str()) {
                    Some("desktop") => self.forced = Some(Layer::Desktop),
                    Some("reaper") => self.forced = Some(Layer::Reaper),
                    _ => self.forced = None,
                }
                self.update_layer(true);
                self.reply(id, &json!({"ok":true,"layer":self.layer.key()}));
            }
            "apps" => {
                self.system.push(Job::Apps);
                let v = json!({"ok":true,"apps":self.apps,"slots":self.slots.0});
                self.reply(id, &v);
            }
            "scene_read" => self.start_op(OpKind::Read, Some(id)),
            "scene_write" => {
                let scene = req
                    .get("scene")
                    .and_then(|s| s.as_str())
                    .and_then(ipc::unhex)
                    .and_then(|b| Scene::from_bytes(&b));
                match scene {
                    Some(s) => match s.plausible() {
                        Ok(()) => self.start_op(OpKind::WriteLoad(s), Some(id)),
                        Err(e) => self.reply(
                            id,
                            &json!({"ok":false,"error":format!("refused: the scene does not look right ({e})")}),
                        ),
                    },
                    None => self.reply(id, &json!({"ok":false,"error":"not a scene"})),
                }
            }
            _ => self.reply(
                id,
                &json!({"ok":false,"error":format!("unknown request {cmd:?}")}),
            ),
        }
    }
}

/// Takes DISPLAY, XAUTHORITY and the session bus from this user's NIRUWM:
/// a service started over SSH (an update) or left from an earlier login
/// then talks to the session that runs now.
/// The processes of this user named `name`, other than this one.
pub fn processes_named(name: &str) -> Vec<i32> {
    processes(name, false)
}

/// The other instances of this service: processes named `nirunanok2d` of
/// this user with the same HOME (a test with its own HOME is another world).
pub fn other_instances() -> Vec<i32> {
    processes("nirunanok2d", true)
}

fn env_of(pid: i32, key: &str) -> Option<String> {
    let env = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    env.split(|&b| b == 0).find_map(|kv| {
        let kv = String::from_utf8_lossy(kv);
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| v.to_string())
    })
}

fn processes(name: &str, same_home: bool) -> Vec<i32> {
    let home = std::env::var("HOME").ok();
    let uid = unsafe { libc::getuid() };
    let me = std::process::id() as i32;
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in dir.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        if pid == me {
            continue;
        }
        let base = format!("/proc/{pid}");
        if !std::fs::read_to_string(format!("{base}/comm")).is_ok_and(|c| c.trim() == name) {
            continue;
        }
        let owner = std::fs::metadata(&base).map(|m| std::os::unix::fs::MetadataExt::uid(&m));
        if owner.ok() == Some(uid) && (!same_home || env_of(pid, "HOME") == home) {
            out.push(pid);
        }
    }
    out
}

/// The variables of the session that the service and the programs it starts
/// need: the X display, the session bus and, above all, XDG_RUNTIME_DIR
/// (PipeWire's socket for wpctl, NPLAY's and NIRUAMP's sockets).
pub const SESSION_VARS: [&str; 5] = [
    "XDG_RUNTIME_DIR",
    "DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_CURRENT_DESKTOP",
];

/// Run first in main, while the program has one thread: a service started
/// outside the session (by an update over SSH, or from runit) takes the
/// missing session variables from this user's NIRUWM, and XDG_RUNTIME_DIR
/// from /run/user/UID when there is no NIRUWM. Returns the variables that
/// are still missing, for the log.
pub fn import_session_env() -> Vec<&'static str> {
    let wm = processes_named("niruwm")
        .first()
        .and_then(|pid| std::fs::read(format!("/proc/{pid}/environ")).ok())
        .unwrap_or_default();
    let mut from_wm = std::collections::HashMap::new();
    for kv in wm.split(|&b| b == 0) {
        let kv = String::from_utf8_lossy(kv);
        if let Some((k, v)) = kv.split_once('=') {
            if !v.is_empty() {
                from_wm.insert(k.to_string(), v.to_string());
            }
        }
    }
    let mut missing = Vec::new();
    for k in SESSION_VARS {
        if std::env::var_os(k).is_some_and(|v| !v.is_empty()) {
            continue;
        }
        if let Some(v) = from_wm.get(k) {
            std::env::set_var(k, v);
            continue;
        }
        if k == "XDG_RUNTIME_DIR" {
            let run = format!("/run/user/{}", unsafe { libc::getuid() });
            let ours = std::fs::metadata(&run).is_ok_and(|m| {
                std::os::unix::fs::MetadataExt::uid(&m) == unsafe { libc::getuid() }
            });
            if ours {
                std::env::set_var(k, run);
                continue;
            }
        }
        missing.push(k);
    }
    missing
}

pub fn adopt_session_env() {
    let uid = unsafe { libc::getuid() };
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return;
    };
    for e in dir.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let base = format!("/proc/{pid}");
        if !std::fs::read_to_string(format!("{base}/comm")).is_ok_and(|c| c.trim() == "niruwm") {
            continue;
        }
        let owner = std::fs::metadata(&base).map(|m| std::os::unix::fs::MetadataExt::uid(&m));
        if owner.ok() != Some(uid) {
            continue;
        }
        let Ok(env) = std::fs::read(format!("{base}/environ")) else {
            continue;
        };
        let mut found = Vec::new();
        for kv in env.split(|&b| b == 0) {
            let kv = String::from_utf8_lossy(kv);
            if let Some((k, v)) = kv.split_once('=') {
                if matches!(k, "DISPLAY" | "XAUTHORITY" | "DBUS_SESSION_BUS_ADDRESS")
                    && !v.is_empty()
                {
                    found.push((k.to_string(), v.to_string()));
                }
            }
        }
        crate::env::set_session(found);
        return;
    }
}

fn pfd(fd: RawFd) -> libc::pollfd {
    libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    }
}

thread_local! {
    static WAKER: std::cell::RefCell<Option<wake::Waker>> = const { std::cell::RefCell::new(None) };
}

fn waker() -> wake::Waker {
    WAKER
        .with(|w| w.borrow().clone())
        .expect("the waker is set up first")
}

/// The lock that keeps one service per user: (file, pid inside).
pub fn lock_path() -> PathBuf {
    config::runtime_dir().join("service.lock")
}

/// Takes the single-instance lock; Err(pid) when another service holds it.
pub fn take_lock() -> Result<std::fs::File, Option<i32>> {
    let _ = std::fs::create_dir_all(config::runtime_dir());
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path())
        .map_err(|_| None)?;
    let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if r != 0 {
        let pid = std::fs::read_to_string(lock_path())
            .ok()
            .and_then(|s| s.trim().parse().ok());
        return Err(pid);
    }
    let _ = f.set_len(0);
    let _ = (&f).write_all(format!("{}\n", std::process::id()).as_bytes());
    Ok(f)
}

#[cfg(test)]
mod layer_notice_tests {
    use super::layer_notice;

    #[test]
    fn only_a_switch_by_hand_shows_a_notice() {
        assert!(layer_notice(true, true, true));
        // Following the focus (another desktop, another window) is silent.
        assert!(!layer_notice(true, true, false));
        assert!(!layer_notice(false, true, true));
        assert!(!layer_notice(true, false, true));
    }
}
