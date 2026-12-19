//! The settings app: a live picture of the nanoKONTROL2, the actions of
//! each control per layer, presets, test mode and the status lights.
//!
//! The picture follows the service's event stream (`subscribe` on the
//! control socket, read on a thread); everything the app changes is written
//! to the preset files, which the service reads again by itself.

use crate::actions::{self, Action};
use crate::config::{self, Layer, Preset, Settings, DEFAULT_PRESET};
use crate::controls::{Control, Transport};
use crate::{ipc, lights};
use nirukit::canvas::{Canvas, Rect};
use nirukit::shell::{self, Frame, KeyEv, Mouse, Redraw};
use nirukit::text::{Size, Text};
use nirukit::theme::{blend, Palette, Theme};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CLAIM: &str = "_NIRUNANOK2_RUNNING";
const FLASH: Duration = Duration::from_millis(220);

/// What the event thread and the workers send to the window.
enum Msg {
    Event(Value),
    Connected(bool),
    Step(String),
    Done(Result<String, String>),
}

#[derive(Clone, Debug, PartialEq)]
enum Hit {
    Tab(Layer),
    Control(Control),
    Change,
    Pick(Action),
    Close,
    PresetMenu,
    PresetPick(String),
    SaveAs,
    Rename,
    Delete,
    DeleteYes,
    RestoreDefault,
    Lights,
    LightsYes,
    Restore,
    RestoreYes,
    NameOk,
    ToggleAuto,
    ToggleNotify,
    ToggleTest,
    Nothing,
}

#[derive(Clone, Debug, PartialEq)]
enum NameMode {
    SaveAs,
    Rename,
}

#[derive(Clone, Debug, PartialEq)]
enum Modal {
    None,
    Picker(Control),
    Presets,
    Name(NameMode, String),
    ConfirmDelete,
    ConfirmLights,
    ConfirmRestore,
    Working {
        title: String,
        lines: Vec<String>,
        result: Option<Result<String, String>>,
    },
}

pub struct App {
    w: i32,
    h: i32,
    pal: Palette,
    base_px: f32,
    sans: Option<Text>,
    tab: Layer,
    selected: Control,
    modal: Modal,
    settings: Settings,
    preset: Preset,
    presets: Vec<String>,
    // Live state from the service.
    online: bool,
    status: Value,
    values: HashMap<Control, u8>,
    flash: HashMap<Control, Instant>,
    pickup: HashMap<Control, u8>,
    leds: HashSet<Control>,
    apps: Vec<String>,
    slots: Vec<Option<String>>,
    test: bool,
    writer: Arc<Mutex<Option<UnixStream>>>,
    rx: Receiver<Msg>,
    tx: Sender<Msg>,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    /// The keyboard's choice in the picker.
    pick: usize,
    note: Option<(String, Instant)>,
    quit: bool,
    title: String,
}

fn spawn_events(tx: Sender<Msg>, writer: Arc<Mutex<Option<UnixStream>>>) {
    let waker = shell::waker();
    std::thread::Builder::new()
        .name("events".into())
        .spawn(move || loop {
            match ipc::Client::connect() {
                Ok(mut c) => {
                    if c.send(&json!({"cmd":"subscribe"})).is_ok() {
                        if let Ok(mut w) = writer.lock() {
                            *w = None;
                        }
                        let _ = tx.send(Msg::Connected(true));
                        waker.wake();
                        let mut first = true;
                        while let Some(v) = c.read(None) {
                            if first {
                                first = false;
                                let _ = tx.send(Msg::Event(json!({"ev":"status","status":v})));
                            } else {
                                let _ = tx.send(Msg::Event(v));
                            }
                            waker.wake();
                        }
                        if let Ok(mut w) = writer.lock() {
                            *w = None;
                        }
                        let _ = tx.send(Msg::Connected(false));
                        waker.wake();
                    }
                    let _ = c;
                }
                Err(_) => {
                    let _ = tx.send(Msg::Connected(false));
                    waker.wake();
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        })
        .ok();
}

/// The short name of an action for the picture.
fn short(a: &Action, c: Control, layer: Layer) -> String {
    use actions::{Level, Press};
    match a {
        Action::None => "".into(),
        Action::Reaper if layer == Layer::Reaper => match c {
            Control::Fader(i) => format!("Track {} vol", i + 1),
            Control::Knob(i) => format!("Track {} pan", i + 1),
            _ => actions::reaper_label(c),
        },
        Action::Reaper => "REAPER".into(),
        Action::Level(l) => match l {
            Level::Master => "Master".into(),
            Level::Mic => "Mic".into(),
            Level::Player => "NPLAY".into(),
            Level::App(n) => n.clone(),
            Level::Active(n) => format!("App {n}"),
            Level::Brightness => "Brightness".into(),
            Level::NightLight => "Night light".into(),
            Level::EqBand(n) => actions::EQ_BANDS[usize::from(*n) - 1].into(),
            Level::EqPreamp => "Preamp".into(),
        },
        Action::Press(p) => match p {
            Press::Mute(l) => format!("Mute {}", short(&Action::Level(l.clone()), c, layer)),
            Press::PlayPause => "Play/pause".into(),
            Press::Stop => "Stop".into(),
            Press::Next => "Next".into(),
            Press::Previous => "Previous".into(),
            Press::SeekBack => "-10 s".into(),
            Press::SeekForward => "+10 s".into(),
            Press::Repeat => "Repeat".into(),
            Press::Shuffle => "Shuffle".into(),
            Press::WorkspacePrev => "Workspace <".into(),
            Press::WorkspaceNext => "Workspace >".into(),
            Press::Workspace(n) => format!("Workspace {n}"),
            Press::Dnd => "Do not disturb".into(),
            Press::NightLightToggle => "Night light".into(),
            Press::Dictate => "Dictate".into(),
            Press::Layer => "Layer".into(),
            Press::Run(argv) => argv.first().cloned().unwrap_or_default(),
        },
    }
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub fn new() -> App {
        let (tx, rx) = mpsc::channel();
        let writer = Arc::new(Mutex::new(None));
        spawn_events(tx.clone(), writer.clone());
        let settings = Settings::load();
        let preset = Preset::load(&settings.preset);
        App {
            w: 1200,
            h: 760,
            pal: nirukit::theme::load(None).palette,
            base_px: 14.0,
            sans: nirukit::look::sans().ok(),
            tab: Layer::Desktop,
            selected: Control::Fader(0),
            modal: Modal::None,
            presets: Preset::list(),
            settings,
            preset,
            online: false,
            status: Value::Null,
            values: HashMap::new(),
            flash: HashMap::new(),
            pickup: HashMap::new(),
            leds: HashSet::new(),
            apps: Vec::new(),
            slots: Vec::new(),
            test: false,
            writer,
            rx,
            tx,
            hits: Vec::new(),
            hover: None,
            pick: 0,
            note: None,
            quit: false,
            title: "nanoKONTROL2".into(),
        }
    }

    /// The layer the service plays now.
    fn live_layer(&self) -> Layer {
        match self.status.get("layer").and_then(|l| l.as_str()) {
            Some("reaper") => Layer::Reaper,
            _ => Layer::Desktop,
        }
    }

    fn connected(&self) -> bool {
        self.online && self.status.get("connected").and_then(|c| c.as_bool()) == Some(true)
    }

    fn on_event(&mut self, v: Value) {
        let ev = v.get("ev").and_then(|e| e.as_str()).unwrap_or("");
        let key = |v: &Value| {
            v.get("control")
                .and_then(|c| c.as_str())
                .and_then(Control::from_key)
        };
        match ev {
            "status" => {
                let s = v.get("status").cloned().unwrap_or(v.clone());
                if let Some(a) = s.get("apps").and_then(|a| a.as_array()) {
                    self.apps = a
                        .iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect();
                }
                if let Some(a) = s.get("slots").and_then(|a| a.as_array()) {
                    self.slots = a.iter().map(|x| x.as_str().map(String::from)).collect();
                }
                if s.get("layer") != self.status.get("layer") {
                    // Soft takeover is per layer: the other layer's marks go.
                    self.pickup.clear();
                }
                if s.get("preset").and_then(|p| p.as_str()) != Some(self.preset.name.as_str()) {
                    self.reload_files();
                }
                self.status = s;
            }
            "input" => {
                if let (Some(c), Some(val)) = (key(&v), v.get("value").and_then(|x| x.as_u64())) {
                    self.values.insert(c, val.min(127) as u8);
                }
            }
            "press" => {
                if let Some(c) = key(&v) {
                    if v.get("down").and_then(|d| d.as_bool()) == Some(true) {
                        self.flash.insert(c, Instant::now());
                    }
                }
            }
            "pickup" => {
                if let Some(c) = key(&v) {
                    match v.get("target").and_then(|t| t.as_u64()) {
                        Some(t) => {
                            self.pickup.insert(c, t.min(127) as u8);
                        }
                        None => {
                            self.pickup.remove(&c);
                        }
                    }
                }
            }
            "leds" => {
                self.leds = v
                    .get("on")
                    .and_then(|o| o.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().and_then(Control::from_key))
                            .collect()
                    })
                    .unwrap_or_default();
            }
            "apps" => {
                if let Some(a) = v.get("apps").and_then(|a| a.as_array()) {
                    self.apps = a
                        .iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect();
                }
                if let Some(a) = v.get("slots").and_then(|a| a.as_array()) {
                    self.slots = a.iter().map(|x| x.as_str().map(String::from)).collect();
                }
            }
            _ => {}
        }
    }

    fn reload_files(&mut self) {
        self.settings = Settings::load();
        self.preset = Preset::load(&self.settings.preset);
        self.presets = Preset::list();
    }

    fn tell_service(&self) {
        std::thread::spawn(|| {
            let _ = ipc::request("reload", json!({}), Duration::from_secs(2));
        });
    }

    fn noted(&mut self, s: &str) {
        self.note = Some((s.to_string(), Instant::now()));
    }

    /// Activates a preset by name and tells the service.
    fn use_preset(&mut self, name: &str) {
        self.settings.preset = name.to_string();
        if let Err(e) = self.settings.save() {
            self.noted(&format!("Could not save the settings: {e}"));
        }
        self.preset = Preset::load(name);
        self.presets = Preset::list();
        self.tell_service();
    }

    fn free_name(&self, base: &str) -> String {
        let list = Preset::list();
        if !list.iter().any(|n| n == base) {
            return base.to_string();
        }
        (2..)
            .map(|i| format!("{base} {i}"))
            .find(|n| !list.contains(n))
            .unwrap_or_else(|| base.into())
    }

    fn set_action(&mut self, control: Control, action: Action) {
        if self.preset.name == DEFAULT_PRESET {
            // Default stays as it is: the change goes into a copy.
            let name = self.free_name("My preset");
            self.preset.name = name.clone();
            self.preset.set(self.tab, control, action);
            if let Err(e) = self.preset.save() {
                self.noted(&format!("Could not save the preset: {e}"));
                return;
            }
            self.use_preset(&name);
            self.noted(&format!("Default is read-only: saved as \"{name}\""));
        } else {
            self.preset.set(self.tab, control, action);
            if let Err(e) = self.preset.save() {
                self.noted(&format!("Could not save the preset: {e}"));
                return;
            }
            self.tell_service();
        }
    }

    fn send_test(&mut self, on: bool) {
        // Test mode lives on its own connection, held while it is on.
        if let Ok(mut w) = self.writer.lock() {
            if on {
                if let Ok(mut c) = ipc::Client::connect() {
                    if c.call(json!({"cmd":"test","on":true}), Duration::from_secs(2))
                        .is_ok()
                    {
                        *w = Some(c.into_stream());
                        self.test = true;
                        return;
                    }
                }
                self.test = false;
            } else {
                if let Some(mut s) = w.take() {
                    let _ = writeln!(s, "{}", json!({"cmd":"test","on":false}));
                }
                self.test = false;
            }
        }
    }

    fn run_lights(&mut self, restore: bool) {
        let title = if restore {
            "Restoring the box's scene"
        } else {
            "Turning the status lights on"
        };
        self.modal = Modal::Working {
            title: title.into(),
            lines: Vec::new(),
            result: None,
        };
        let tx = self.tx.clone();
        let waker = shell::waker();
        std::thread::spawn(move || {
            let step_tx = tx.clone();
            let mut step = |s: &str| {
                let _ = step_tx.send(Msg::Step(s.to_string()));
                waker.wake();
            };
            let r = if restore {
                lights::restore(
                    &mut lights::ServiceBox,
                    &lights::original_backup(),
                    &mut step,
                )
                .map(|_| {
                    "The box has its original scene again. Its buttons work as before.".to_string()
                })
            } else {
                lights::activate(&mut lights::ServiceBox, &config::backups_dir(), &mut step).map(|d| match d {
                    lights::Done::AlreadyOn => "The status lights were already on.".to_string(),
                    lights::Done::On(p) => format!(
                        "Status lights on. The LEDs now show mute, solo, arm and play states. Backup: {}",
                        p.display()
                    ),
                    lights::Done::Restored => String::new(),
                })
            };
            let _ = tx.send(Msg::Done(r));
            waker.wake();
        });
    }

    fn act(&mut self, h: Hit) {
        match h {
            Hit::Tab(l) => {
                self.tab = l;
            }
            Hit::Control(c) => {
                if self.selected == c {
                    self.open_picker(c);
                }
                self.selected = c;
            }
            Hit::Change => self.open_picker(self.selected),
            Hit::Pick(a) => {
                if let Modal::Picker(c) = self.modal {
                    self.set_action(c, a);
                }
                self.modal = Modal::None;
            }
            Hit::Close => self.modal = Modal::None,
            Hit::PresetMenu => {
                self.presets = Preset::list();
                self.modal = if self.modal == Modal::Presets {
                    Modal::None
                } else {
                    Modal::Presets
                };
            }
            Hit::PresetPick(n) => {
                self.use_preset(&n);
                self.modal = Modal::None;
            }
            Hit::SaveAs => {
                let n = self.free_name(if self.preset.name == DEFAULT_PRESET {
                    "My preset"
                } else {
                    &self.preset.name
                });
                self.modal = Modal::Name(NameMode::SaveAs, n);
            }
            Hit::Rename => {
                if self.preset.name != DEFAULT_PRESET {
                    self.modal = Modal::Name(NameMode::Rename, self.preset.name.clone());
                }
            }
            Hit::Delete => {
                if self.preset.name != DEFAULT_PRESET {
                    self.modal = Modal::ConfirmDelete;
                }
            }
            Hit::DeleteYes => {
                let old = self.preset.name.clone();
                let _ = Preset::delete(&old);
                self.use_preset(DEFAULT_PRESET);
                self.noted(&format!("Deleted \"{old}\""));
                self.modal = Modal::None;
            }
            Hit::RestoreDefault => {
                self.use_preset(DEFAULT_PRESET);
                self.noted("Default is active again (your presets are kept)");
            }
            Hit::NameOk => self.name_ok(),
            Hit::Lights => self.modal = Modal::ConfirmLights,
            Hit::LightsYes => self.run_lights(false),
            Hit::Restore => self.modal = Modal::ConfirmRestore,
            Hit::RestoreYes => self.run_lights(true),
            Hit::ToggleAuto => {
                self.settings.auto_layer = !self.settings.auto_layer;
                let _ = self.settings.save();
                self.tell_service();
            }
            Hit::ToggleNotify => {
                self.settings.notify = !self.settings.notify;
                let _ = self.settings.save();
                self.tell_service();
            }
            Hit::ToggleTest => {
                let on = !self.test;
                self.send_test(on);
            }
            Hit::Nothing => {}
        }
    }

    /// The picker's choices in order.
    fn choices(&self, c: Control) -> Vec<Action> {
        actions::catalogue(c, &self.apps, self.tab == Layer::Reaper)
            .into_iter()
            .flat_map(|g| g.actions)
            .collect()
    }

    fn open_picker(&mut self, c: Control) {
        let cur = self.preset.action(self.tab, c).clone();
        self.pick = self.choices(c).iter().position(|a| *a == cur).unwrap_or(0);
        self.modal = Modal::Picker(c);
    }

    fn name_ok(&mut self) {
        let Modal::Name(mode, text) = self.modal.clone() else {
            return;
        };
        let name = text.trim().to_string();
        if !config::valid_name(&name) || name == DEFAULT_PRESET {
            self.noted("Use letters, digits, spaces, - _ . + ( ); not \"Default\"");
            return;
        }
        match mode {
            NameMode::SaveAs => {
                if Preset::path(&name).exists() && name != self.preset.name {
                    self.noted("A preset with that name exists");
                    return;
                }
                let mut p = self.preset.clone();
                p.name = name.clone();
                if let Err(e) = p.save() {
                    self.noted(&format!("Could not save: {e}"));
                    return;
                }
                self.use_preset(&name);
                self.noted(&format!("Saved \"{name}\""));
            }
            NameMode::Rename => {
                if name != self.preset.name {
                    if let Err(e) = Preset::rename(&self.preset.name, &name) {
                        self.noted(&format!("Could not rename: {e}"));
                        return;
                    }
                }
                self.use_preset(&name);
                self.noted(&format!("Renamed to \"{name}\""));
            }
        }
        self.modal = Modal::None;
    }
}

// ── drawing ─────────────────────────────────────────────────────────────────

/// A choice in the picker: where, what, its words.
type Chip = (Rect, Action, String);

struct P<'a> {
    cv: &'a mut Canvas,
    t: &'a mut Text,
    pal: &'a Palette,
    s: f32,
    px: f32,
    hits: &'a mut Vec<(Rect, Hit)>,
    hover: Option<&'a Hit>,
}

impl P<'_> {
    fn sz(&self, k: f32) -> Size {
        self.t.size((self.px * k).round())
    }
    fn u(&self, v: f32) -> i32 {
        (v * self.s).round() as i32
    }
    fn text(&mut self, x: i32, y: i32, s: &str, k: f32, color: u32) -> i32 {
        let size = self.sz(k);
        self.t.draw(self.cv, x, y, s, size, color)
    }
    fn width(&mut self, s: &str, k: f32) -> i32 {
        let size = self.sz(k);
        self.t.width(s, size)
    }
    fn line_h(&self, k: f32) -> i32 {
        self.sz(k).height
    }
    fn centred(&mut self, r: Rect, s: &str, k: f32, color: u32) {
        let size = self.sz(k);
        let s = self.t.ellipsize(s, size, r.w.max(1));
        let w = self.t.width(&s, size);
        let y = r.y + (r.h - size.height) / 2;
        self.t
            .draw(self.cv, r.x + (r.w - w) / 2, y, &s, size, color);
    }
    fn rr(&mut self, r: Rect, rad: f32, color: u32, alpha: f32) {
        self.cv.round_rect_aa(
            r.x as f32,
            r.y as f32,
            r.w as f32,
            r.h as f32,
            rad * self.s,
            color,
            alpha,
        );
    }
    /// A rounded outline: a ring of `width` between two rounded rects.
    fn outline(&mut self, r: Rect, rad: f32, color: u32, bg: u32) {
        self.rr(r, rad, color, 1.0);
        let i = self.u(1.0).max(1);
        self.rr(r.inset(i), (rad - 1.0).max(0.0), bg, 1.0);
    }
    fn hit(&mut self, r: Rect, h: Hit) {
        self.hits.push((r, h));
    }
    fn hovered(&self, h: &Hit) -> bool {
        self.hover == Some(h)
    }
    /// A button with a label; `strong` is the main action of a group.
    fn button(&mut self, r: Rect, label: &str, h: Hit, strong: bool, enabled: bool) {
        let pal = self.pal;
        let hov = enabled && self.hovered(&h);
        let (bg, fg) = if !enabled {
            (blend(pal.surface, pal.border, 0.35), pal.disabled)
        } else if strong {
            (
                if hov {
                    blend(pal.accent, pal.foreground, 0.15)
                } else {
                    pal.accent
                },
                if pal.light { 0xffffff } else { pal.background },
            )
        } else {
            (
                if hov {
                    blend(pal.panel, pal.foreground, 0.08)
                } else {
                    pal.panel
                },
                pal.foreground,
            )
        };
        self.rr(r, 7.0, bg, 1.0);
        if !strong && enabled {
            let b = if hov { pal.accent } else { pal.border };
            self.outline(r, 7.0, b, bg);
        }
        self.centred(r, label, 0.95, fg);
        if enabled {
            self.hit(r, h);
        }
    }
    fn checkbox(&mut self, x: i32, y: i32, label: &str, on: bool, h: Hit) -> i32 {
        let pal = self.pal;
        let b = self.u(16.0);
        let lh = self.line_h(1.0);
        let by = y + (lh - b) / 2;
        let r = Rect::new(x, by, b, b);
        if on {
            self.rr(r, 4.0, pal.accent, 1.0);
            let s = self.s;
            let c = if pal.light { 0xffffff } else { pal.background };
            let (x0, y0) = (x as f32, by as f32);
            self.cv.line_aa(
                (x0 + 4.0 * s, y0 + 8.5 * s),
                (x0 + 7.0 * s, y0 + 11.5 * s),
                2.0 * s,
                c,
            );
            self.cv.line_aa(
                (x0 + 7.0 * s, y0 + 11.5 * s),
                (x0 + 12.5 * s, y0 + 5.0 * s),
                2.0 * s,
                c,
            );
        } else {
            let col = if self.hovered(&h) {
                pal.accent
            } else {
                pal.border
            };
            self.outline(r, 4.0, col, pal.surface);
        }
        let tw = self.text(x + b + self.u(10.0), y, label, 1.0, pal.foreground);
        let total = b + self.u(10.0) + tw;
        self.hit(Rect::new(x, y - self.u(3.0), total, lh + self.u(6.0)), h);
        total
    }
}

fn knob(p: &mut P, cx: f32, cy: f32, r: f32, value: Option<u8>, lit: bool, sel: bool) {
    let pal = p.pal;
    let s = p.s;
    // The ring the value travels on, -135 to +135 degrees.
    let steps = 40;
    let a0 = -225f32.to_radians();
    let span = 270f32.to_radians();
    let ring = r + 6.0 * s;
    let v = value.map(|v| f32::from(v) / 127.0);
    for i in 0..steps {
        let t0 = i as f32 / steps as f32;
        let t1 = (i + 1) as f32 / steps as f32;
        let (b0, b1) = (a0 + span * t0, a0 + span * t1);
        let on = v.is_some_and(|v| t1 <= v + 1e-3);
        let col = if on {
            pal.accent
        } else {
            blend(pal.panel, pal.border, 0.9)
        };
        p.cv.line_aa(
            (cx + ring * b0.cos(), cy - ring * b0.sin()),
            (cx + ring * b1.cos(), cy - ring * b1.sin()),
            2.6 * s,
            col,
        );
    }
    let body = if lit {
        blend(pal.surface, pal.accent, 0.25)
    } else {
        blend(pal.background, pal.surface, 0.6)
    };
    if sel {
        p.cv.round_rect_aa(
            cx - r - 3.0 * s,
            cy - r - 3.0 * s,
            2.0 * r + 6.0 * s,
            2.0 * r + 6.0 * s,
            r + 3.0 * s,
            pal.accent,
            0.9,
        );
    }
    p.cv.round_rect_aa(
        cx - r,
        cy - r,
        2.0 * r,
        2.0 * r,
        r,
        blend(pal.border, pal.foreground, 0.15),
        1.0,
    );
    p.cv.round_rect_aa(
        cx - r + 1.5 * s,
        cy - r + 1.5 * s,
        2.0 * r - 3.0 * s,
        2.0 * r - 3.0 * s,
        r,
        body,
        1.0,
    );
    let a = a0 + span * v.unwrap_or(0.5);
    let ind = if value.is_some() {
        pal.foreground
    } else {
        pal.muted
    };
    p.cv.line_aa(
        (cx + r * 0.2 * a.cos(), cy - r * 0.2 * a.sin()),
        (cx + r * 0.78 * a.cos(), cy - r * 0.78 * a.sin()),
        2.4 * s,
        ind,
    );
}

/// Fills a triangle with anti-aliased edges (4x4 samples a pixel).
fn triangle(cv: &mut Canvas, t: [(f32, f32); 3], color: u32) {
    let x0 = t.iter().map(|p| p.0).fold(f32::MAX, f32::min).floor() as i32;
    let x1 = t.iter().map(|p| p.0).fold(f32::MIN, f32::max).ceil() as i32;
    let y0 = t.iter().map(|p| p.1).fold(f32::MAX, f32::min).floor() as i32;
    let y1 = t.iter().map(|p| p.1).fold(f32::MIN, f32::max).ceil() as i32;
    let (w, h) = (x1 - x0, y1 - y0);
    if w <= 0 || h <= 0 {
        return;
    }
    let edge = |a: (f32, f32), b: (f32, f32), x: f32, y: f32| {
        (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0)
    };
    let area = edge(t[0], t[1], t[2].0, t[2].1);
    let mut cov = vec![0u8; (w * h) as usize];
    for py in 0..h {
        for px in 0..w {
            let mut n = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let x = (x0 + px) as f32 + (sx as f32 + 0.5) / 4.0;
                    let y = (y0 + py) as f32 + (sy as f32 + 0.5) / 4.0;
                    let e = [
                        edge(t[0], t[1], x, y) * area,
                        edge(t[1], t[2], x, y) * area,
                        edge(t[2], t[0], x, y) * area,
                    ];
                    if e.iter().all(|v| *v >= 0.0) {
                        n += 1;
                    }
                }
            }
            cov[(py * w + px) as usize] = (n * 255 / 16) as u8;
        }
    }
    cv.mask(x0, y0, w, h, &cov, color);
}

/// What is printed on a transport button.
#[derive(Clone, Copy)]
enum Icon {
    Prev,
    Next,
    Rew,
    Ff,
    Stop,
    Play,
    Rec,
    Word(&'static str),
}

impl Icon {
    fn draw(self, p: &mut P, r: Rect, color: u32) {
        let s = p.s;
        let (cx, cy) = ((r.x + r.w / 2) as f32, (r.y + r.h / 2) as f32);
        let k = 5.0 * s;
        let left = |p: &mut P, x: f32| {
            triangle(
                p.cv,
                [(x + k, cy - k), (x + k, cy + k), (x - k * 0.6, cy)],
                color,
            )
        };
        let right = |p: &mut P, x: f32| {
            triangle(
                p.cv,
                [(x - k, cy - k), (x - k, cy + k), (x + k * 0.6, cy)],
                color,
            )
        };
        match self {
            Icon::Prev => left(p, cx - k * 0.2),
            Icon::Next => right(p, cx + k * 0.2),
            Icon::Rew => {
                left(p, cx - k * 0.9);
                left(p, cx + k * 0.7);
            }
            Icon::Ff => {
                right(p, cx - k * 0.7);
                right(p, cx + k * 0.9);
            }
            Icon::Play => right(p, cx + k * 0.3),
            Icon::Stop => p.cv.round_rect_aa(
                cx - k * 0.9,
                cy - k * 0.9,
                k * 1.8,
                k * 1.8,
                1.5 * s,
                color,
                1.0,
            ),
            Icon::Rec => {
                p.cv.round_rect_aa(cx - k, cy - k, 2.0 * k, 2.0 * k, k, color, 1.0)
            }
            Icon::Word(w) => p.centred(r, w, 0.68, color),
        }
    }
}

/// A small button of the box: `lit` is its LED, `flash` a press just now.
fn pad(p: &mut P, r: Rect, label: &str, lit: bool, flash: f32, sel: bool) {
    let pal = p.pal;
    if sel {
        p.rr(r.inset(-p.u(3.0)), 7.0, pal.accent, 0.9);
        p.rr(r.inset(-p.u(1.0)), 5.0, pal.background, 1.0);
    }
    let base = blend(pal.background, pal.surface, 0.7);
    let led = blend(pal.accent, 0xffffff, 0.12);
    let mut col = if lit { led } else { base };
    if flash > 0.0 {
        col = blend(col, pal.foreground, 0.55 * flash);
    }
    p.rr(r, 5.0, blend(pal.border, pal.foreground, 0.1), 1.0);
    let i = p.u(1.0).max(1);
    p.rr(r.inset(i), 4.0, col, 1.0);
    if lit {
        // A soft glow around a lit LED.
        let g = p.u(4.0);
        p.rr(r.inset(-g), 9.0, pal.accent, 0.18);
        p.rr(r.inset(i), 4.0, col, 1.0);
    }
    let fg = if lit || flash > 0.3 {
        if pal.light {
            0xffffff
        } else {
            pal.background
        }
    } else {
        pal.muted
    };
    p.centred(r, label, 0.78, fg);
}

fn fader(p: &mut P, slot: Rect, value: Option<u8>, ghost: Option<u8>, sel: bool) {
    let pal = p.pal;
    let s = p.s;
    let cap_h = p.u(26.0);
    let cap_w = (slot.w as f32 * 0.9) as i32;
    let track_w = p.u(6.0).max(3);
    let tx = slot.x + (slot.w - track_w) / 2;
    let travel = slot.h - cap_h;
    let y_of = |v: u8| slot.y + travel - (travel as f32 * f32::from(v) / 127.0).round() as i32;
    // Scale ticks.
    for i in 0..=10 {
        let y = slot.y + cap_h / 2 + travel * i / 10;
        let wtick = if i % 5 == 0 { p.u(9.0) } else { p.u(5.0) };
        p.cv.fill(
            Rect::new(
                slot.x + slot.w / 2 - cap_w / 2 - wtick - p.u(3.0),
                y,
                wtick,
                p.u(1.0).max(1),
            ),
            blend(pal.panel, pal.border, 0.9),
        );
    }
    p.rr(
        Rect::new(
            tx,
            slot.y + cap_h / 2 - p.u(2.0),
            track_w,
            travel + p.u(4.0),
        ),
        3.0,
        pal.background,
        1.0,
    );
    if let Some(v) = value {
        let y = y_of(v) + cap_h / 2;
        p.rr(
            Rect::new(tx, y, track_w, slot.y + cap_h / 2 + travel - y + p.u(2.0)),
            3.0,
            pal.accent,
            0.85,
        );
    }
    if let Some(g) = ghost {
        let y = y_of(g);
        let r = Rect::new(slot.x + (slot.w - cap_w) / 2, y, cap_w, cap_h);
        p.rr(r, 5.0, pal.warning, 0.9);
        p.rr(r.inset(p.u(2.0)), 4.0, pal.background, 1.0);
        p.centred(r, "here", 0.62, pal.warning);
    }
    let v = value.unwrap_or(0);
    let y = y_of(v);
    let r = Rect::new(slot.x + (slot.w - cap_w) / 2, y, cap_w, cap_h);
    if sel {
        p.rr(r.inset(-p.u(3.0)), 7.0, pal.accent, 0.9);
    }
    p.rr(r, 5.0, blend(pal.border, pal.foreground, 0.25), 1.0);
    p.rr(
        r.inset(p.u(1.0).max(1)),
        4.0,
        blend(pal.surface, pal.foreground, 0.12),
        1.0,
    );
    let gy = (r.y + r.h / 2) as f32;
    p.cv.line_aa(
        ((r.x + p.u(5.0)) as f32, gy),
        ((r.right() - p.u(5.0)) as f32, gy),
        2.0 * s,
        if value.is_some() {
            pal.foreground
        } else {
            pal.muted
        },
    );
}

impl App {
    fn flash_of(&self, c: Control) -> f32 {
        self.flash
            .get(&c)
            .map(|t| 1.0 - (t.elapsed().as_secs_f32() / FLASH.as_secs_f32()).min(1.0))
            .unwrap_or(0.0)
    }

    fn label_of(&self, c: Control) -> String {
        let a = self.preset.action(self.tab, c);
        let mut s = short(a, c, self.tab);
        if let Action::Level(actions::Level::Active(n))
        | Action::Press(actions::Press::Mute(actions::Level::Active(n))) = a
        {
            if let Some(Some(name)) = self.slots.get(usize::from(*n) - 1) {
                s = format!("{s}: {name}");
            }
        }
        s
    }

    /// The box, drawn into `r` (its outline keeps the real box's shape).
    fn draw_box(&self, p: &mut P, r: Rect) {
        let pal = p.pal;
        // Body with a soft shadow.
        p.rr(
            Rect::new(r.x, r.y + p.u(6.0), r.w, r.h),
            16.0,
            0x000000,
            0.22,
        );
        p.rr(r, 16.0, blend(pal.border, pal.foreground, 0.08), 1.0);
        let body_col = blend(pal.surface, pal.panel, 0.5);
        p.rr(r.inset(p.u(1.5).max(1)), 15.0, body_col, 1.0);
        let pad_in = p.u(22.0);
        let inner = r.inset(pad_in);
        let tw = (inner.w as f32 * 0.27) as i32;
        let gap = p.u(26.0);
        let strips = Rect::new(inner.x + tw + gap, inner.y, inner.w - tw - gap, inner.h);
        // Divider between transport and strips.
        p.cv.fill(
            Rect::new(
                inner.x + tw + gap / 2,
                inner.y + p.u(4.0),
                p.u(1.0).max(1),
                inner.h - p.u(8.0),
            ),
            blend(body_col, pal.border, 0.8),
        );
        let connected = self.connected();
        // Name plate.
        let name = "nanoKONTROL2";
        p.text(inner.x, inner.y - p.u(2.0), name, 1.05, pal.foreground);
        let nw = p.width(name, 1.05);
        p.text(
            inner.x + nw + p.u(8.0),
            inner.y + p.u(1.0),
            "NIRUX",
            0.75,
            pal.accent,
        );

        // Transport block, laid out like the box: TRACK < >, then CYCLE and
        // MARKER SET < >, then the five transport buttons along the bottom.
        let lab = p.line_h(0.72);
        let g = p.u(10.0);
        let bw = (tw - 3 * g) / 4;
        let bh = p.u(26.0);
        let col_x = |i: i32| inner.x + i * (bw + g);
        let cell = |p: &mut P, br: Rect, c: Control, icon: Icon, label_w: i32| {
            pad(
                p,
                br,
                "",
                self.leds.contains(&c),
                self.flash_of(c),
                self.selected == c,
            );
            let lit = self.leds.contains(&c) || self.flash_of(c) > 0.3;
            let fg = if lit {
                if pal.light {
                    0xffffff
                } else {
                    pal.background
                }
            } else {
                blend(pal.muted, pal.foreground, 0.35)
            };
            icon.draw(p, br, fg);
            let l = self.label_of(c);
            let lr = Rect::new(
                br.x + (br.w - label_w) / 2,
                br.bottom() + p.u(5.0),
                label_w,
                lab,
            );
            p.centred(lr, &l, 0.72, pal.muted);
            p.hit(
                Rect::new(br.x, br.y, br.w, br.h + lab + p.u(6.0)),
                Hit::Control(c),
            );
        };
        let small = p.line_h(0.66);
        let row1 = inner.y + p.u(44.0) + small;
        p.text(col_x(0), row1 - small - p.u(5.0), "TRACK", 0.66, pal.muted);
        cell(
            p,
            Rect::new(col_x(0), row1, bw, bh),
            Control::Transport(Transport::TrackPrev),
            Icon::Prev,
            bw + g,
        );
        cell(
            p,
            Rect::new(col_x(1), row1, bw, bh),
            Control::Transport(Transport::TrackNext),
            Icon::Next,
            bw + g,
        );
        let row2 = row1 + bh + lab + p.u(20.0) + small;
        p.text(col_x(1), row2 - small - p.u(5.0), "MARKER", 0.66, pal.muted);
        cell(
            p,
            Rect::new(col_x(0), row2, bw, bh),
            Control::Transport(Transport::Cycle),
            Icon::Word("CYCLE"),
            bw + g,
        );
        cell(
            p,
            Rect::new(col_x(1), row2, bw, bh),
            Control::Transport(Transport::MarkerSet),
            Icon::Word("SET"),
            bw + g,
        );
        cell(
            p,
            Rect::new(col_x(2), row2, bw, bh),
            Control::Transport(Transport::MarkerPrev),
            Icon::Prev,
            bw + g,
        );
        cell(
            p,
            Rect::new(col_x(3), row2, bw, bh),
            Control::Transport(Transport::MarkerNext),
            Icon::Next,
            bw + g,
        );
        // The big transport row sits low, level with the strips' R buttons.
        let tbw = (tw - 4 * g) / 5;
        let tbh = p.u(34.0);
        let row3 = (inner.bottom() - tbh - lab - p.u(10.0)).max(row2 + bh + lab + p.u(24.0));
        for (i, (t, icon)) in [
            (Transport::Rew, Icon::Rew),
            (Transport::Ff, Icon::Ff),
            (Transport::Stop, Icon::Stop),
            (Transport::Play, Icon::Play),
            (Transport::Rec, Icon::Rec),
        ]
        .into_iter()
        .enumerate()
        {
            let x = inner.x + i as i32 * (tbw + g);
            let c = Control::Transport(t);
            // Labels alternate in two lines so long names fit.
            let br = Rect::new(x, row3, tbw, tbh);
            pad(
                p,
                br,
                "",
                self.leds.contains(&c),
                self.flash_of(c),
                self.selected == c,
            );
            let lit = self.leds.contains(&c) || self.flash_of(c) > 0.3;
            let fg = if lit {
                if pal.light {
                    0xffffff
                } else {
                    pal.background
                }
            } else if t == Transport::Rec {
                blend(pal.error, pal.muted, 0.3)
            } else {
                blend(pal.muted, pal.foreground, 0.35)
            };
            icon.draw(p, br, fg);
            let l = self.label_of(c);
            let ly = br.bottom() + p.u(5.0);
            let lw = tbw + g;
            let lr = Rect::new(br.x + (br.w - lw) / 2, ly, lw, lab);
            p.centred(lr, &l, 0.72, pal.muted);
            p.hit(
                Rect::new(br.x, br.y, br.w, br.h + lab + p.u(6.0)),
                Hit::Control(c),
            );
        }

        // Eight strips.
        let sw = strips.w / 8;
        for i in 0..8u8 {
            let x = strips.x + i32::from(i) * sw;
            let col = Rect::new(x, strips.y, sw, strips.h);
            // Strip number.
            p.centred(
                Rect::new(col.x, col.y - p.u(4.0), col.w, p.line_h(0.7)),
                &format!("{}", i + 1),
                0.7,
                pal.muted,
            );
            let kc = Control::Knob(i);
            let kr = (sw as f32 * 0.2).min(p.u(22.0) as f32);
            let kcx = (col.x + col.w / 2) as f32;
            let kcy = (col.y + p.u(20.0)) as f32 + kr + 6.0 * p.s;
            knob(
                p,
                kcx,
                kcy,
                kr,
                self.values.get(&kc).copied().filter(|_| connected),
                false,
                self.selected == kc,
            );
            let kl = self.label_of(kc);
            let kly = (kcy + kr + 10.0 * p.s) as i32;
            p.centred(
                Rect::new(col.x + p.u(2.0), kly, col.w - p.u(4.0), lab),
                &kl,
                0.72,
                pal.muted,
            );
            p.hit(
                Rect::new(
                    col.x,
                    col.y + p.u(14.0),
                    col.w,
                    kly + lab - col.y - p.u(14.0),
                ),
                Hit::Control(kc),
            );
            // Buttons left, fader right.
            let top = kly + lab + p.u(14.0);
            let bot = col.bottom() - lab - p.u(8.0);
            let bwid = (sw as f32 * 0.36) as i32;
            let bhh = p.u(24.0).min((bot - top - p.u(24.0)) / 3);
            let bx = col.x + p.u(6.0);
            let gapb = ((bot - top) - 3 * bhh) / 3;
            for (k, (c, l)) in [
                (Control::Solo(i), "S"),
                (Control::Mute(i), "M"),
                (Control::Rec(i), "R"),
            ]
            .into_iter()
            .enumerate()
            {
                let y = top + p.u(4.0) + k as i32 * (bhh + gapb);
                let br = Rect::new(bx, y, bwid, bhh);
                pad(
                    p,
                    br,
                    l,
                    self.leds.contains(&c),
                    self.flash_of(c),
                    self.selected == c,
                );
                p.hit(br.inset(-p.u(3.0)), Hit::Control(c));
            }
            let fc = Control::Fader(i);
            let fx = bx + bwid + p.u(6.0);
            let slot = Rect::new(fx, top, col.right() - p.u(4.0) - fx, bot - top);
            fader(
                p,
                slot,
                self.values.get(&fc).copied().filter(|_| connected),
                self.pickup
                    .get(&fc)
                    .copied()
                    .filter(|_| connected && self.live_layer() == self.tab),
                self.selected == fc,
            );
            p.hit(slot, Hit::Control(fc));
            let fl = self.label_of(fc);
            let fcol = if fl.is_empty() {
                pal.muted
            } else {
                pal.foreground
            };
            p.centred(
                Rect::new(col.x + p.u(1.0), col.bottom() - lab, col.w - p.u(2.0), lab),
                &fl,
                0.78,
                fcol,
            );
        }
    }

    fn draw_main(&mut self, cv: &mut Canvas, t: &mut Text) {
        let pal = self.pal.clone();
        let s = nirukit::look::scale();
        let mut hits = Vec::new();
        let hover = self.hover.clone();
        let mut p = P {
            cv,
            t,
            pal: &pal,
            s,
            px: self.base_px * s,
            hits: &mut hits,
            hover: hover.as_ref(),
        };
        let (w, h) = (self.w, self.h);
        p.cv.fill(Rect::new(0, 0, w, h), pal.background);
        let m = p.u(28.0);

        // Header: title and the state of things.
        let y0 = p.u(20.0);
        p.text(m, y0, "nanoKONTROL2", 1.6, pal.foreground);
        let tw = p.width("nanoKONTROL2", 1.6);
        p.text(
            m + tw + p.u(12.0),
            y0 + p.line_h(1.6) - p.line_h(0.9) - p.u(2.0),
            "NIRUNANOK2",
            0.9,
            pal.muted,
        );
        // Chips, right aligned.
        let mut chips: Vec<(String, u32)> = Vec::new();
        if !self.online {
            chips.push(("Service not running".into(), pal.error));
        } else if self.connected() {
            chips.push(("Connected".into(), pal.success));
            let layer = match self.status.get("layer").and_then(|l| l.as_str()) {
                Some("reaper") => "REAPER layer",
                _ => "Desktop layer",
            };
            let how = if self.status.get("forced").and_then(|f| f.as_bool()) == Some(true) {
                "chosen"
            } else {
                "auto"
            };
            chips.push((format!("{layer} ({how})"), pal.accent));
            let leds = self
                .status
                .pointer("/device/leds")
                .and_then(|l| l.as_str())
                .unwrap_or("unknown");
            chips.push((
                format!("LEDs {leds}"),
                if leds == "external" {
                    pal.success
                } else {
                    pal.muted
                },
            ));
        } else {
            chips.push(("Connect the nanoKONTROL2".into(), pal.warning));
        }
        if self.test {
            chips.push(("TEST MODE".into(), pal.warning));
        }
        let mut cx = w - m;
        let ch = p.line_h(0.85) + p.u(12.0);
        let cy = y0 + (p.line_h(1.6) - ch) / 2;
        for (label, col) in chips.iter().rev() {
            let lw = p.width(label, 0.85) + p.u(30.0);
            cx -= lw;
            let r = Rect::new(cx, cy, lw, ch);
            p.rr(
                r,
                ch as f32 / 2.0 / s,
                blend(pal.background, *col, 0.16),
                1.0,
            );
            p.cv.round_rect_aa(
                (r.x + p.u(11.0)) as f32,
                (r.y + r.h / 2 - p.u(3.0)) as f32,
                6.0 * s,
                6.0 * s,
                3.0 * s,
                *col,
                1.0,
            );
            p.text(
                r.x + p.u(22.0),
                r.y + (ch - p.line_h(0.85)) / 2,
                label,
                0.85,
                pal.foreground,
            );
            cx -= p.u(8.0);
        }

        // Toolbar: tabs, preset.
        let ty = y0 + p.line_h(1.6) + p.u(22.0);
        let th = p.u(34.0);
        let mut x = m;
        let tabs_bg = Rect::new(m, ty, p.u(260.0), th);
        p.rr(tabs_bg, 9.0, pal.surface, 1.0);
        let tw2 = (tabs_bg.w - p.u(8.0)) / 2;
        for (i, l) in [Layer::Desktop, Layer::Reaper].into_iter().enumerate() {
            let r = Rect::new(
                m + p.u(4.0) + i as i32 * tw2,
                ty + p.u(4.0),
                tw2,
                th - p.u(8.0),
            );
            let on = self.tab == l;
            if on {
                p.rr(r, 7.0, pal.accent, 1.0);
            } else if p.hovered(&Hit::Tab(l)) {
                p.rr(r, 7.0, pal.panel, 1.0);
            }
            let fg = if on {
                if pal.light {
                    0xffffff
                } else {
                    pal.background
                }
            } else {
                pal.foreground
            };
            p.centred(r, l.label(), 0.95, fg);
            p.hit(r, Hit::Tab(l));
        }
        x += tabs_bg.w + p.u(18.0);
        let _ = x;
        // Preset selector on the right.
        let bw = p.u(110.0);
        let gapb = p.u(8.0);
        let mut bx = w - m;
        let is_default = self.preset.name == DEFAULT_PRESET;
        for (label, hit, en) in [
            ("Restore default", Hit::RestoreDefault, !is_default),
            ("Delete", Hit::Delete, !is_default),
            ("Rename", Hit::Rename, !is_default),
            ("Save as", Hit::SaveAs, true),
        ] {
            let lw = (p.width(label, 0.95) + p.u(28.0)).max(p.u(72.0));
            bx -= lw;
            p.button(Rect::new(bx, ty, lw, th), label, hit, false, en);
            bx -= gapb;
        }
        let sel_w = p.u(230.0);
        bx -= sel_w;
        let sel = Rect::new(bx, ty, sel_w, th);
        let hov = p.hovered(&Hit::PresetMenu);
        p.rr(sel, 8.0, if hov { pal.panel } else { pal.surface }, 1.0);
        p.outline(
            sel,
            8.0,
            if hov || self.modal == Modal::Presets {
                pal.accent
            } else {
                pal.border
            },
            if hov { pal.panel } else { pal.surface },
        );
        p.text(
            sel.x + p.u(12.0),
            sel.y + (th - p.line_h(0.95)) / 2,
            "Preset",
            0.8,
            pal.muted,
        );
        let pw = p.width("Preset", 0.8);
        let name_r = Rect::new(sel.x + p.u(20.0) + pw, sel.y, sel.w - pw - p.u(48.0), th);
        let size = p.sz(0.95);
        let nm = p.t.ellipsize(&self.preset.name, size, name_r.w);
        p.t.draw(
            p.cv,
            name_r.x,
            sel.y + (th - size.height) / 2,
            &nm,
            size,
            pal.foreground,
        );
        // A chevron.
        let (vx, vy) = ((sel.right() - p.u(18.0)) as f32, (sel.y + th / 2) as f32);
        p.cv.line_aa(
            (vx - 4.5 * s, vy - 2.0 * s),
            (vx, vy + 2.5 * s),
            1.8 * s,
            pal.muted,
        );
        p.cv.line_aa(
            (vx, vy + 2.5 * s),
            (vx + 4.5 * s, vy - 2.0 * s),
            1.8 * s,
            pal.muted,
        );
        p.hit(sel, Hit::PresetMenu);
        let _ = bw;

        // The box.
        let by = ty + th + p.u(26.0);
        let bottom_h = p.u(196.0);
        let avail_h = h - by - bottom_h - p.u(34.0);
        let bw_box = w - 2 * m;
        let box_h = avail_h.min((bw_box as f32 / 2.8) as i32).max(p.u(330.0));
        let box_r = Rect::new(m, by, bw_box, box_h);
        self.draw_box(&mut p, box_r);

        // Bottom: the selected control, then status lights and settings.
        let cy2 = box_r.bottom() + p.u(26.0);
        let card_h = h - cy2 - p.u(24.0);
        let gap = p.u(20.0);
        let lw = (w - 2 * m - gap) * 11 / 20;
        let left = Rect::new(m, cy2, lw, card_h);
        let right = Rect::new(m + lw + gap, cy2, w - 2 * m - lw - gap, card_h);
        for c in [left, right] {
            p.rr(c, 12.0, pal.surface, 1.0);
        }
        // Selected control.
        let c = self.selected;
        let pad_x = p.u(20.0);
        let mut y = left.y + p.u(16.0);
        p.text(
            left.x + pad_x,
            y,
            &format!("{}  ·  {}", c.label(), self.tab.label()),
            0.8,
            pal.muted,
        );
        y += p.line_h(0.8) + p.u(6.0);
        let action = self.preset.action(self.tab, c).clone();
        let mut alabel = if action == Action::Reaper {
            format!("REAPER: {}", actions::reaper_label(c))
        } else {
            action.label()
        };
        if let Action::Level(actions::Level::Active(n))
        | Action::Press(actions::Press::Mute(actions::Level::Active(n))) = &action
        {
            alabel = match self.slots.get(usize::from(*n) - 1) {
                Some(Some(name)) => format!("{alabel} (now {name})"),
                _ => format!("{alabel} (no program plays sound)"),
            };
        }
        p.text(left.x + pad_x, y, &alabel, 1.35, pal.foreground);
        y += p.line_h(1.35) + p.u(10.0);
        let hint = if !self.online {
            "The service is not running. The picture comes alive when it runs.".to_string()
        } else if !self.connected() {
            "Connect the nanoKONTROL2 to see it move here.".to_string()
        } else if c.is_continuous() {
            match self.values.get(&c) {
                Some(v) if self.connected() => match self.pickup.get(&c) {
                    Some(t) => format!("Position {v}. Soft takeover: move it to {t} (the yellow mark) to take over."),
                    None => format!("Position {v} of 127."),
                },
                _ => "Move it on the box to see it here.".into(),
            }
        } else if c.has_led() {
            "Press it on the box to see it here. Its light shows the state when status lights are on.".into()
        } else {
            "Press it on the box to see it here. This button has no light.".into()
        };
        let size = p.sz(0.9);
        for line in
            p.t.wrap(&hint, size, left.w - 2 * pad_x)
                .into_iter()
                .take(2)
        {
            p.t.draw(p.cv, left.x + pad_x, y, &line, size, pal.muted);
            y += size.height + p.u(2.0);
        }
        // The same control on the other layer.
        let other = self.tab.other();
        let oa = self.preset.action(other, c);
        let olabel = if *oa == Action::Reaper {
            actions::reaper_label(c)
        } else {
            oa.label()
        };
        y += p.u(6.0);
        let ow = p.text(
            left.x + pad_x,
            y,
            &format!("{} layer:", other.label()),
            0.85,
            pal.muted,
        );
        p.text(
            left.x + pad_x + ow + p.u(6.0),
            y,
            &olabel,
            0.85,
            pal.foreground,
        );
        let bh = p.u(34.0);
        let br = Rect::new(
            left.x + pad_x,
            left.bottom() - bh - p.u(16.0),
            p.u(170.0),
            bh,
        );
        p.button(br, "Change action", Hit::Change, true, true);
        let tip = "Click a control in the picture, then Change (or click it again)";
        let tipw = left.right() - br.right() - p.u(36.0);
        let size = p.sz(0.8);
        let tip = p.t.ellipsize(tip, size, tipw);
        p.t.draw(
            p.cv,
            br.right() + p.u(16.0),
            br.y + (bh - size.height) / 2,
            &tip,
            size,
            pal.muted,
        );

        // Status lights + settings.
        let mut y = right.y + p.u(16.0);
        let rx = right.x + pad_x;
        p.text(rx, y, "Status lights", 0.8, pal.muted);
        y += p.line_h(0.8) + p.u(4.0);
        let conn_now = self.connected();
        let ext = self.status.pointer("/device/leds").and_then(|l| l.as_str()) == Some("external");
        let desc = if !conn_now {
            "Connect the nanoKONTROL2 to change its lights. Let the buttons light up with what they control; a backup is kept and Restore puts it back."
        } else if ext {
            "On: the service lights the buttons (mute, solo, arm, play, rec, dictation)."
        } else {
            "Let the buttons light up with what they control. Changes the box's LED mode; a backup is kept and Restore undoes it."
        };
        let size = p.sz(0.9);
        for line in
            p.t.wrap(desc, size, right.w - 2 * pad_x)
                .into_iter()
                .take(3)
        {
            p.t.draw(p.cv, rx, y, &line, size, pal.foreground);
            y += size.height + p.u(2.0);
        }
        y += p.u(10.0);
        let conn = self.connected();
        let b1 = Rect::new(rx, y, p.u(200.0), bh);
        if ext {
            let d = p.u(8.0);
            p.cv.round_rect_aa(
                b1.x as f32,
                (b1.y + (bh - d) / 2) as f32,
                d as f32,
                d as f32,
                d as f32 / 2.0,
                pal.success,
                1.0,
            );
            p.text(
                b1.x + d + p.u(10.0),
                b1.y + (bh - p.line_h(0.95)) / 2,
                "Status lights are on",
                0.95,
                pal.foreground,
            );
        } else {
            p.button(b1, "Turn on status lights", Hit::Lights, true, conn);
        }
        let has_backup = lights::original_backup().exists();
        let b2 = Rect::new(b1.right() + p.u(10.0), y, p.u(110.0), bh);
        p.button(b2, "Restore", Hit::Restore, false, conn && has_backup);
        y += bh + p.u(18.0);
        let auto = self.settings.auto_layer;
        let note = self.settings.notify;
        let test = self.test;
        // The switches flow in rows; the footer only when there is room.
        let row_h = p.line_h(1.0) + p.u(10.0);
        let mut x = rx;
        for (label, on, hit) in [
            ("REAPER layer when REAPER has focus", auto, Hit::ToggleAuto),
            ("Notices", note, Hit::ToggleNotify),
            ("Test mode (nothing runs)", test, Hit::ToggleTest),
        ] {
            let need = p.u(26.0) + p.width(label, 1.0);
            if x > rx && x + need > right.right() - pad_x {
                x = rx;
                y += row_h;
            }
            x += p.checkbox(x, y, label, on, hit) + p.u(24.0);
        }
        y += row_h;
        let foot = "CYCLE + MARKER SET switches layer. In REAPER: the reaper-suite layout.";
        let size = p.sz(0.78);
        let fy = right.bottom() - size.height - p.u(12.0);
        if y <= fy {
            let foot = p.t.ellipsize(foot, size, right.w - 2 * pad_x);
            p.t.draw(p.cv, rx, fy, &foot, size, pal.muted);
        }

        // A note in the toolbar, between the tabs and the preset.
        if let Some((n, _)) = &self.note {
            let size = p.sz(0.9);
            let room = (sel.x - p.u(16.0)) - (tabs_bg.right() + p.u(16.0));
            let n = p.t.ellipsize(n, size, room - p.u(32.0));
            let nw = p.t.width(&n, size) + p.u(32.0);
            let r = Rect::new(tabs_bg.right() + p.u(16.0) + (room - nw) / 2, ty, nw, th);
            let n = &n;
            p.rr(r, 9.0, pal.panel, 1.0);
            p.outline(r, 9.0, pal.accent, pal.panel);
            p.t.draw(
                p.cv,
                r.x + p.u(16.0),
                r.y + (r.h - size.height) / 2,
                n,
                size,
                pal.foreground,
            );
        }

        self.draw_modal(&mut p);
        self.hits = hits;
    }

    fn modal_frame(&self, p: &mut P, mw: i32, mh: i32, title: &str) -> Rect {
        let pal = p.pal;
        p.cv.tint(Rect::new(0, 0, self.w, self.h), 0x000000, 140);
        let r = Rect::new((self.w - mw) / 2, (self.h - mh) / 2, mw, mh);
        p.rr(
            Rect::new(r.x, r.y + p.u(8.0), r.w, r.h),
            16.0,
            0x000000,
            0.3,
        );
        p.rr(r, 14.0, pal.border, 1.0);
        p.rr(r.inset(p.u(1.0).max(1)), 13.0, pal.surface, 1.0);
        // Clicks inside the dialog never fall through to what is under it.
        p.hit(r, Hit::Nothing);
        p.text(
            r.x + p.u(24.0),
            r.y + p.u(20.0),
            title,
            1.25,
            pal.foreground,
        );
        r
    }

    fn draw_modal(&self, p: &mut P) {
        let pal = p.pal;
        let bh = p.u(34.0);
        match &self.modal {
            Modal::None => {}
            Modal::Picker(c) => {
                let groups = actions::catalogue(*c, &self.apps, self.tab == Layer::Reaper);
                let current = self.preset.action(self.tab, *c).clone();
                let mw = (self.w - p.u(120.0)).min(p.u(880.0));
                let inner_w = mw - p.u(48.0);
                // Measure: chips flow in rows per group.
                let chip_h = p.u(32.0);
                let gap = p.u(8.0);
                let mut layout: Vec<(&str, Vec<Chip>)> = Vec::new();
                let mut y = 0;
                for g in &groups {
                    y += p.line_h(0.8) + p.u(8.0);
                    let mut x = 0;
                    let mut row = Vec::new();
                    for a in &g.actions {
                        let label = if *a == Action::Reaper {
                            format!("REAPER: {}", actions::reaper_label(*c))
                        } else {
                            a.label()
                        };
                        let cw = p.width(&label, 0.92) + p.u(28.0);
                        if x > 0 && x + cw > inner_w {
                            x = 0;
                            y += chip_h + gap;
                        }
                        row.push((Rect::new(x, y, cw, chip_h), a.clone(), label));
                        x += cw + gap;
                    }
                    y += chip_h + p.u(16.0);
                    layout.push((g.title, row));
                }
                let head = p.u(64.0);
                let mh = (head + y + p.u(64.0)).min(self.h - p.u(40.0));
                let r = self.modal_frame(
                    p,
                    mw,
                    mh,
                    &format!("{}  ·  {} layer", c.label(), self.tab.label()),
                );
                let ox = r.x + p.u(24.0);
                let oy = r.y + head;
                let mut ix = 0usize;
                for (title, row) in layout {
                    if let Some((first, ..)) = row.first() {
                        let ty = oy + first.y - p.line_h(0.8) - p.u(8.0);
                        if ty + p.line_h(0.8) < r.bottom() - p.u(56.0) {
                            p.text(ox, ty, title, 0.8, pal.muted);
                        }
                    }
                    for (rr, a, label) in row {
                        let rr = Rect::new(ox + rr.x, oy + rr.y, rr.w, rr.h);
                        if rr.bottom() > r.bottom() - p.u(56.0) {
                            ix += 1;
                            continue;
                        }
                        let on = a == current;
                        let focus = ix == self.pick;
                        ix += 1;
                        if focus {
                            p.rr(rr.inset(-p.u(3.0)), 10.0, pal.accent, 0.55);
                        }
                        let h = Hit::Pick(a.clone());
                        let hov = p.hovered(&h);
                        let bg = if on {
                            pal.accent
                        } else if hov {
                            blend(pal.panel, pal.foreground, 0.08)
                        } else {
                            pal.panel
                        };
                        p.rr(rr, 8.0, bg, 1.0);
                        if hov && !on {
                            p.outline(rr, 8.0, pal.accent, bg);
                        }
                        let fg = if on {
                            if pal.light {
                                0xffffff
                            } else {
                                pal.background
                            }
                        } else {
                            pal.foreground
                        };
                        p.centred(rr, &label, 0.92, fg);
                        p.hit(rr, h);
                    }
                }
                let cr = Rect::new(
                    r.right() - p.u(24.0) - p.u(100.0),
                    r.bottom() - bh - p.u(16.0),
                    p.u(100.0),
                    bh,
                );
                p.button(cr, "Close", Hit::Close, false, true);
                let hint = if self.preset.name == DEFAULT_PRESET {
                    "Default is read-only: a change is saved as a new preset"
                } else {
                    "Arrows choose, Enter takes it, Esc closes"
                };
                p.text(
                    r.x + p.u(24.0),
                    cr.y + (bh - p.line_h(0.8)) / 2,
                    hint,
                    0.8,
                    pal.muted,
                );
            }
            Modal::Presets => {
                // A drop-down under the selector (found among the hits).
                let anchor = self
                    .hits
                    .iter()
                    .find(|(_, h)| *h == Hit::PresetMenu)
                    .map(|(r, _)| *r)
                    .unwrap_or(Rect::new(self.w / 2, 100, p.u(230.0), bh));
                let ih = p.u(34.0);
                let r = Rect::new(
                    anchor.x,
                    anchor.bottom() + p.u(6.0),
                    anchor.w,
                    ih * self.presets.len() as i32 + p.u(12.0),
                );
                p.rr(
                    Rect::new(r.x, r.y + p.u(6.0), r.w, r.h),
                    10.0,
                    0x000000,
                    0.3,
                );
                p.rr(r, 10.0, pal.border, 1.0);
                p.rr(r.inset(p.u(1.0).max(1)), 9.0, pal.panel, 1.0);
                p.hit(r, Hit::Nothing);
                for (i, n) in self.presets.iter().enumerate() {
                    let ir = Rect::new(
                        r.x + p.u(6.0),
                        r.y + p.u(6.0) + i as i32 * ih,
                        r.w - p.u(12.0),
                        ih,
                    );
                    let h = Hit::PresetPick(n.clone());
                    let on = *n == self.preset.name;
                    if on {
                        p.rr(ir, 7.0, blend(pal.panel, pal.accent, 0.35), 1.0);
                    } else if p.hovered(&h) {
                        p.rr(ir, 7.0, blend(pal.panel, pal.foreground, 0.08), 1.0);
                    }
                    let label = if n == DEFAULT_PRESET {
                        "Default (built in)".to_string()
                    } else {
                        n.clone()
                    };
                    p.text(
                        ir.x + p.u(12.0),
                        ir.y + (ih - p.line_h(0.95)) / 2,
                        &label,
                        0.95,
                        pal.foreground,
                    );
                    p.hit(ir, h);
                }
            }
            Modal::Name(mode, text) => {
                let title = match mode {
                    NameMode::SaveAs => "Save preset as",
                    NameMode::Rename => "Rename preset",
                };
                let r = self.modal_frame(p, p.u(460.0), p.u(200.0), title);
                let fr = Rect::new(r.x + p.u(24.0), r.y + p.u(70.0), r.w - p.u(48.0), p.u(38.0));
                p.rr(fr, 8.0, pal.accent, 1.0);
                p.rr(fr.inset(p.u(1.5).max(1)), 7.0, pal.background, 1.0);
                let tw = p.text(
                    fr.x + p.u(12.0),
                    fr.y + (fr.h - p.line_h(1.0)) / 2,
                    text,
                    1.0,
                    pal.foreground,
                );
                p.cv.fill(
                    Rect::new(
                        fr.x + p.u(13.0) + tw,
                        fr.y + p.u(9.0),
                        p.u(2.0),
                        fr.h - p.u(18.0),
                    ),
                    pal.accent,
                );
                let ok = Rect::new(
                    r.right() - p.u(24.0) - p.u(100.0),
                    r.bottom() - bh - p.u(18.0),
                    p.u(100.0),
                    bh,
                );
                p.button(ok, "Save", Hit::NameOk, true, true);
                p.button(
                    Rect::new(ok.x - p.u(110.0), ok.y, p.u(100.0), bh),
                    "Cancel",
                    Hit::Close,
                    false,
                    true,
                );
            }
            Modal::ConfirmDelete => {
                let r = self.modal_frame(p, p.u(460.0), p.u(190.0), "Delete preset?");
                p.text(
                    r.x + p.u(24.0),
                    r.y + p.u(66.0),
                    &format!(
                        "\"{}\" is removed; Default becomes active.",
                        self.preset.name
                    ),
                    0.95,
                    pal.foreground,
                );
                let ok = Rect::new(
                    r.right() - p.u(24.0) - p.u(100.0),
                    r.bottom() - bh - p.u(18.0),
                    p.u(100.0),
                    bh,
                );
                p.button(ok, "Delete", Hit::DeleteYes, true, true);
                p.button(
                    Rect::new(ok.x - p.u(110.0), ok.y, p.u(100.0), bh),
                    "Cancel",
                    Hit::Close,
                    false,
                    true,
                );
            }
            Modal::ConfirmLights | Modal::ConfirmRestore => {
                let restore = self.modal == Modal::ConfirmRestore;
                let (title, body, yes, hit) = if restore {
                    (
                        "Restore the box's scene?",
                        "Sends the backup taken before the status lights were turned on back to the nanoKONTROL2 and stores it in the box. The box lights its own buttons again and the buttons work as before.",
                        "Restore",
                        Hit::RestoreYes,
                    )
                } else {
                    (
                        "Turn on status lights?",
                        "The service reads the scene from the nanoKONTROL2 and saves a backup file. Then it changes two things in the box, nothing else: the LED mode becomes External (the service lights the buttons: mute, solo, arm, play, rec) and every button becomes momentary. The box stores it, the service reads it back and compares every byte; if anything differs, the backup goes back at once. Restore undoes it at any time.",
                        "Turn on",
                        Hit::LightsYes,
                    )
                };
                let mw = p.u(600.0);
                let size = p.sz(0.95);
                let lines = p.t.wrap(body, size, mw - p.u(48.0));
                let mh = p.u(140.0) + lines.len() as i32 * (size.height + p.u(3.0));
                let r = self.modal_frame(p, mw, mh, title);
                let mut y = r.y + p.u(62.0);
                for l in lines {
                    p.t.draw(p.cv, r.x + p.u(24.0), y, &l, size, pal.foreground);
                    y += size.height + p.u(3.0);
                }
                let ok = Rect::new(
                    r.right() - p.u(24.0) - p.u(120.0),
                    r.bottom() - bh - p.u(18.0),
                    p.u(120.0),
                    bh,
                );
                p.button(ok, yes, hit, true, true);
                p.button(
                    Rect::new(ok.x - p.u(110.0), ok.y, p.u(100.0), bh),
                    "Cancel",
                    Hit::Close,
                    false,
                    true,
                );
            }
            Modal::Working {
                title,
                lines,
                result,
            } => {
                let mw = p.u(600.0);
                let size = p.sz(0.95);
                let mut body: Vec<(String, u32)> = lines
                    .iter()
                    .map(|l| (format!("·  {l}"), pal.muted))
                    .collect();
                match result {
                    Some(Ok(t)) => body.extend(
                        p.t.wrap(t, size, mw - p.u(48.0))
                            .into_iter()
                            .map(|l| (l, pal.success)),
                    ),
                    Some(Err(e)) => body.extend(
                        p.t.wrap(&format!("Not done: {e}"), size, mw - p.u(48.0))
                            .into_iter()
                            .map(|l| (l, pal.error)),
                    ),
                    None => body.push(("Working...".into(), pal.foreground)),
                }
                let mh = p.u(130.0) + body.len() as i32 * (size.height + p.u(4.0));
                let r = self.modal_frame(p, mw, mh, title);
                let mut y = r.y + p.u(62.0);
                for (l, c) in body {
                    p.t.draw(p.cv, r.x + p.u(24.0), y, &l, size, c);
                    y += size.height + p.u(4.0);
                }
                if result.is_some() {
                    let ok = Rect::new(
                        r.right() - p.u(24.0) - p.u(100.0),
                        r.bottom() - bh - p.u(18.0),
                        p.u(100.0),
                        bh,
                    );
                    p.button(ok, "Close", Hit::Close, true, true);
                }
            }
        }
    }
}

impl shell::App for App {
    fn paint(&mut self, f: &mut Frame) {
        let mut own = self.sans.take();
        match own.as_mut() {
            Some(t) => self.draw_main(f.cv, t),
            None => self.draw_main(f.cv, f.text),
        }
        self.sans = own;
    }

    fn dirty(&mut self, _out: &mut Vec<Rect>) {}

    fn resize(&mut self, w: i32, h: i32) {
        self.w = w;
        self.h = h;
    }

    fn prepare(&mut self, _text: &mut Text, theme: &Theme) {
        self.pal = theme.palette.clone();
        self.base_px = theme.font_px.clamp(11.0, 22.0);
    }

    fn key(&mut self, k: &KeyEv) -> Redraw {
        const ESC: u32 = 0xff1b;
        const TAB: u32 = 0xff09;
        const LTAB: u32 = 0xfe20;
        const RET: u32 = 0xff0d;
        const KP_RET: u32 = 0xff8d;
        const BS: u32 = 0xff08;
        if k.ctrl && (k.base == u32::from('q') || k.sym == u32::from('q')) {
            self.quit = true;
            return Redraw::None;
        }
        if let Modal::Name(mode, text) = &self.modal {
            let (mode, mut text) = (mode.clone(), text.clone());
            match k.sym {
                ESC => self.modal = Modal::None,
                RET | KP_RET => {
                    self.name_ok();
                    return Redraw::Full;
                }
                BS => {
                    text.pop();
                    self.modal = Modal::Name(mode, text);
                }
                _ => {
                    if let Some(c) = k.ch.filter(|c| !c.is_control()) {
                        if text.chars().count() < 40 {
                            text.push(c);
                        }
                        self.modal = Modal::Name(mode, text);
                    }
                }
            }
            return Redraw::Full;
        }
        if let Modal::Picker(c) = self.modal {
            const LEFT: u32 = 0xff51;
            const UP: u32 = 0xff52;
            const RIGHT: u32 = 0xff53;
            const DOWN: u32 = 0xff54;
            let n = self.choices(c).len().max(1);
            match k.sym {
                LEFT | UP => self.pick = (self.pick + n - 1) % n,
                RIGHT | DOWN | TAB => self.pick = (self.pick + 1) % n,
                RET | KP_RET => {
                    if let Some(a) = self.choices(c).get(self.pick).cloned() {
                        self.act(Hit::Pick(a));
                    }
                }
                ESC => self.modal = Modal::None,
                _ => return Redraw::None,
            }
            return Redraw::Full;
        }
        match k.sym {
            ESC => {
                if self.modal != Modal::None {
                    if !matches!(self.modal, Modal::Working { result: None, .. }) {
                        self.modal = Modal::None;
                    }
                } else {
                    return Redraw::None;
                }
            }
            RET | KP_RET if self.modal != Modal::None => match &self.modal {
                Modal::ConfirmLights => self.act(Hit::LightsYes),
                Modal::ConfirmRestore => self.act(Hit::RestoreYes),
                Modal::ConfirmDelete => self.act(Hit::DeleteYes),
                Modal::Working {
                    result: Some(_), ..
                } => self.modal = Modal::None,
                _ => return Redraw::None,
            },
            TAB | LTAB => self.tab = self.tab.other(),
            RET | KP_RET if self.modal == Modal::None => self.open_picker(self.selected),
            _ => match k.ch {
                Some('1') => self.tab = Layer::Desktop,
                Some('2') => self.tab = Layer::Reaper,
                Some('p') => self.act(Hit::PresetMenu),
                Some('l') if self.modal == Modal::None && self.connected() => self.act(Hit::Lights),
                Some('t') => {
                    let on = !self.test;
                    self.send_test(on);
                }
                _ => return Redraw::None,
            },
        }
        Redraw::Full
    }

    fn mouse(&mut self, m: Mouse) -> Redraw {
        match m {
            Mouse::Press { x, y, button } => {
                if button != 1 {
                    return Redraw::None;
                }
                let hit = self
                    .hits
                    .iter()
                    .rev()
                    .find(|(r, _)| r.contains(x, y))
                    .map(|(_, h)| h.clone());
                match hit {
                    Some(h) => {
                        // A working dialog closes only when it is done.
                        if let Modal::Working { result: None, .. } = self.modal {
                            return Redraw::None;
                        }
                        self.act(h)
                    }
                    None => {
                        if !matches!(
                            self.modal,
                            Modal::None | Modal::Working { result: None, .. }
                        ) {
                            self.modal = Modal::None;
                        }
                    }
                }
                Redraw::Full
            }
            Mouse::Motion { x, y } => {
                let h = self
                    .hits
                    .iter()
                    .rev()
                    .find(|(r, _)| r.contains(x, y))
                    .map(|(_, h)| h.clone());
                let h = h.filter(|h| *h != Hit::Nothing);
                if h != self.hover {
                    self.hover = h;
                    Redraw::Full
                } else {
                    Redraw::None
                }
            }
            Mouse::Leave => {
                if self.hover.take().is_some() {
                    Redraw::Full
                } else {
                    Redraw::None
                }
            }
        }
    }

    fn poll(&mut self) -> Redraw {
        let mut any = false;
        while let Ok(m) = self.rx.try_recv() {
            any = true;
            match m {
                Msg::Event(v) => self.on_event(v),
                Msg::Connected(on) => {
                    if !on {
                        self.status = Value::Null;
                        self.values.clear();
                        self.pickup.clear();
                        self.leds.clear();
                        self.test = false;
                    }
                    self.online = on;
                }
                Msg::Step(s) => {
                    if let Modal::Working { lines, .. } = &mut self.modal {
                        lines.push(s);
                    }
                }
                Msg::Done(r) => {
                    if let Modal::Working { result, .. } = &mut self.modal {
                        *result = Some(r);
                    }
                    self.reload_files();
                }
            }
        }
        if any {
            Redraw::Full
        } else {
            Redraw::None
        }
    }

    fn next_tick(&self) -> Option<Instant> {
        let mut t: Option<Instant> = self
            .flash
            .values()
            .map(|at| *at + FLASH)
            .min()
            .map(|d| d.min(Instant::now() + Duration::from_millis(33)));
        if let Some((_, at)) = &self.note {
            let d = *at + Duration::from_secs(4);
            t = Some(t.map_or(d, |x| x.min(d)));
        }
        t
    }

    fn tick(&mut self) -> Redraw {
        self.flash.retain(|_, t| t.elapsed() < FLASH);
        if self
            .note
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= Duration::from_secs(4))
        {
            self.note = None;
        }
        Redraw::Full
    }

    fn visible(&mut self, _v: bool) {}

    fn title(&self) -> &str {
        &self.title
    }

    fn wants_quit(&self) -> bool {
        self.quit
    }

    fn files_changed(&mut self) -> Redraw {
        self.reload_files();
        Redraw::Full
    }

    fn quit(&mut self) {
        self.send_test(false);
    }
}

/// The icon's pixels (the same as assets/nirunanok2.svg).
const ICON: [&str; 16] = [
    "................",
    "................",
    "................",
    "BBBBBBBBBBBBBBBB",
    "BDDDDDDDDDDDDDDB",
    "BDWWDWWDDYDYDYDB",
    "BDDDDDDDDDDDDDDB",
    "BDDDDDDDDTDADTDB",
    "BDDDDDDDDADADTDB",
    "BDDDDDDDDADTDADB",
    "BDWDWDRDDTDTDADB",
    "BDDDDDDDDTDTDTDB",
    "BDDDDDDDDDDDDDDB",
    "BBBBBBBBBBBBBBBB",
    "................",
    "................",
];

fn icon_colour(c: u8) -> u32 {
    match c {
        b'B' => 0xff3b3a36,
        b'D' => 0xff101418,
        b'W' => 0xffe5e5e5,
        b'Y' => 0xfff2c12e,
        b'A' => 0xff8fbf7f,
        b'R' => 0xffd77a7a,
        b'T' => 0xff4a4f55,
        _ => 0,
    }
}

/// The window icon at 32 and 64 pixels, from the pixel art.
fn icons(_: &Palette) -> shell::Icons {
    [2u32, 4]
        .into_iter()
        .map(|k| {
            let n = 16 * k;
            let px = (0..n * n)
                .map(|i| icon_colour(ICON[(i / n / k) as usize].as_bytes()[(i % n / k) as usize]))
                .collect();
            (n, n, px)
        })
        .collect()
}

pub fn run() -> i32 {
    let started = Instant::now();
    nirukit::app::init("nirunanok2");
    let (c, screen_no) = match x11rb::connect(None) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("nirunanok2: cannot open the display: {e}");
            return 1;
        }
    };
    if std::env::var_os("NIRUNANOK2_MULTI").is_none()
        && nirukit::x::raise_running(&c, screen_no, CLAIM, shell::request_prop(), "")
    {
        return 0;
    }
    let (sw, sh) = nirukit::x::screen_of(&c, screen_no);
    let w = (sw * 78 / 100).clamp(1040, 1360).min(sw.max(640)) as u16;
    let h = (sh * 82 / 100).clamp(700, 880).min(sh.max(480)) as u16;
    let mut a = App::new();
    let opts = shell::Opts {
        title: "nanoKONTROL2",
        class: "nirunanok2\0NIRUNANOK2",
        size: (w, h),
        pos: ((sw - i32::from(w)) / 2, (sh - i32::from(h)) / 2),
        min: (960, 660),
        kind: nirukit::x::Kind::Normal,
        icon: icons,
        watch: vec![config::config_dir(), config::presets_dir()],
        claim: Some(CLAIM),
        conn: Some((c, screen_no)),
    };
    match shell::run(&mut a, opts, started) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("nirunanok2: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::Control;

    #[test]
    fn every_choice_has_a_short_name() {
        for c in Control::all() {
            for layer in [Layer::Desktop, Layer::Reaper] {
                let apps = vec!["Helium".to_string()];
                for g in actions::catalogue(c, &apps, layer == Layer::Reaper) {
                    for a in g.actions {
                        let s = short(&a, c, layer);
                        assert_eq!(s.is_empty(), a == Action::None, "{a:?} on {c:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn icon_is_square_and_opaque_where_drawn() {
        assert!(ICON.iter().all(|r| r.len() == 16));
        let all = icons(&nirukit::theme::load(None).palette);
        assert_eq!(all.len(), 2);
        for (w, h, px) in all {
            assert_eq!((w * h) as usize, px.len());
            assert!(px.iter().any(|p| *p >> 24 == 0xff));
        }
    }
}
