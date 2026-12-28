//! Settings and presets.
//!
//! `~/.config/nirux/nanokontrol2.toml` holds the settings and the name of the
//! active preset; each preset is a file in `~/.config/nirux/nanokontrol2/`
//! (`NAME.toml`) with a `[desktop]` and a `[reaper]` table of
//! `control = "action"` lines. "Default" is built in and never written. Both
//! paths are part of `nirux sync` (item `nanok2`), so a box that moves to
//! another computer behaves the same there.

use crate::actions::{self, Action};
use crate::controls::Control;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const DEFAULT_PRESET: &str = "Default";

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub preset: String,
    /// Switch to the REAPER layer when a REAPER window has the focus.
    pub auto_layer: bool,
    /// Window classes that count as REAPER.
    pub reaper_classes: Vec<String>,
    /// Other DAWs that read the "NIRUX nanoKONTROL2" port the way REAPER
    /// does (NIRUDAW): while one has the focus the box drives it, not the
    /// desktop.
    pub daw_classes: Vec<String>,
    /// A short notice when you change the layer by hand or the box comes and
    /// goes (a change that follows the focus is silent).
    pub notify: bool,
    /// The MIDI channel (1-16) of the REAPER port.
    pub reaper_channel: u8,
    /// Drive the box's LEDs (needs the LED mode External, see Status lights).
    pub leds: bool,
    /// How close (0-127) a fader must come to the current value before it
    /// takes over (soft takeover).
    pub pickup_window: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            preset: DEFAULT_PRESET.into(),
            auto_layer: true,
            reaper_classes: vec!["REAPER".into()],
            daw_classes: vec!["nirudaw".into()],
            notify: true,
            reaper_channel: 16,
            leds: true,
            pickup_window: 3,
        }
    }
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".config"))
        .join("nirux")
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub fn settings_path() -> PathBuf {
    config_dir().join("nanokontrol2.toml")
}

pub fn presets_dir() -> PathBuf {
    config_dir().join("nanokontrol2")
}

/// Where the box's scene backups go (with the presets, so they move along).
pub fn backups_dir() -> PathBuf {
    presets_dir().join("backups")
}

pub fn runtime_dir() -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(format!("/tmp/nirunanok2-{}", unsafe { libc::getuid() })));
    base.join("nirunanok2")
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join("control.sock")
}

/// REAPER's state, written by reaper-suite's script inside REAPER.
pub fn reaper_state_path() -> PathBuf {
    runtime_dir().join("reaper-state")
}

impl Settings {
    pub fn load() -> Settings {
        Settings::load_from(&settings_path())
    }

    pub fn load_from(path: &Path) -> Settings {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        Settings::parse(&text)
    }

    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        let Ok(table) = text.parse::<toml::Table>() else {
            return s;
        };
        if let Some(v) = table.get("preset").and_then(|v| v.as_str()) {
            if valid_name(v) {
                s.preset = v.to_string();
            }
        }
        if let Some(v) = table.get("auto_layer").and_then(|v| v.as_bool()) {
            s.auto_layer = v;
        }
        if let Some(v) = table.get("notify").and_then(|v| v.as_bool()) {
            s.notify = v;
        }
        if let Some(v) = table.get("leds").and_then(|v| v.as_bool()) {
            s.leds = v;
        }
        if let Some(v) = table.get("reaper_channel").and_then(|v| v.as_integer()) {
            if (1..=16).contains(&v) {
                s.reaper_channel = v as u8;
            }
        }
        if let Some(v) = table.get("pickup_window").and_then(|v| v.as_integer()) {
            s.pickup_window = v.clamp(0, 20) as u8;
        }
        if let Some(v) = table.get("daw_classes").and_then(|v| v.as_array()) {
            // An empty list is allowed: no other DAW.
            s.daw_classes = v
                .iter()
                .filter_map(|x| x.as_str())
                .filter(|x| !x.is_empty())
                .map(String::from)
                .collect();
        }
        if let Some(v) = table.get("reaper_classes").and_then(|v| v.as_array()) {
            let list: Vec<String> = v
                .iter()
                .filter_map(|x| x.as_str())
                .filter(|x| !x.is_empty())
                .map(String::from)
                .collect();
            if !list.is_empty() {
                s.reaper_classes = list;
            }
        }
        s
    }

    pub fn to_toml(&self) -> String {
        let classes: Vec<String> = self
            .reaper_classes
            .iter()
            .map(|c| format!("\"{}\"", escape(c)))
            .collect();
        let daws: Vec<String> = self
            .daw_classes
            .iter()
            .map(|c| format!("\"{}\"", escape(c)))
            .collect();
        format!(
            "# NIRUNANOK2: the KORG nanoKONTROL2 on NIRUX. Edit with the app\n\
             # (nirunanok2) or by hand; the service reads it again at once.\n\
             preset = \"{}\"\n\
             # Switch to the REAPER layer while REAPER has the focus.\n\
             auto_layer = {}\n\
             reaper_classes = [{}]\n\
             # Other DAWs that read the same port while they have the focus (NIRUDAW).\n\
             daw_classes = [{}]\n\
             # A short notice when you change the layer by hand or the box comes or goes.\n\
             notify = {}\n\
             # The MIDI channel of the \"NIRUX nanoKONTROL2\" port (reaper-suite expects 16).\n\
             reaper_channel = {}\n\
             # Drive the LEDs (after Status lights in the app).\n\
             leds = {}\n\
             # Soft takeover: how close a fader must come to the value first (0-20).\n\
             pickup_window = {}\n",
            escape(&self.preset),
            self.auto_layer,
            classes.join(", "),
            daws.join(", "),
            self.notify,
            self.reaper_channel,
            self.leds,
            self.pickup_window
        )
    }

    pub fn save(&self) -> std::io::Result<()> {
        write_atomic(&settings_path(), &self.to_toml())
    }
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// A preset name: letters, digits, space, dash, underscore, dot; no path.
pub fn valid_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty()
        && n.len() <= 40
        && n == name
        && !n.starts_with('.')
        && n.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | '+' | '(' | ')'))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Layer {
    Desktop,
    Reaper,
}

impl Layer {
    pub fn key(self) -> &'static str {
        match self {
            Layer::Desktop => "desktop",
            Layer::Reaper => "reaper",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Layer::Desktop => "Desktop",
            Layer::Reaper => "REAPER",
        }
    }
    pub fn other(self) -> Layer {
        match self {
            Layer::Desktop => Layer::Reaper,
            Layer::Reaper => Layer::Desktop,
        }
    }
}

/// Both layers' actions for every control.
#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    pub desktop: BTreeMap<Control, Action>,
    pub reaper: BTreeMap<Control, Action>,
}

impl Preset {
    pub fn default_preset() -> Preset {
        Preset {
            name: DEFAULT_PRESET.into(),
            desktop: Control::all()
                .into_iter()
                .map(|c| (c, actions::default_desktop(c)))
                .collect(),
            reaper: Control::all()
                .into_iter()
                .map(|c| (c, actions::default_reaper(c)))
                .collect(),
        }
    }

    pub fn action(&self, layer: Layer, control: Control) -> &Action {
        let map = match layer {
            Layer::Desktop => &self.desktop,
            Layer::Reaper => &self.reaper,
        };
        map.get(&control).unwrap_or(&Action::None)
    }

    pub fn set(&mut self, layer: Layer, control: Control, action: Action) {
        if !action.fits(control) {
            return;
        }
        if layer == Layer::Desktop && action == Action::Reaper {
            return;
        }
        match layer {
            Layer::Desktop => self.desktop.insert(control, action),
            Layer::Reaper => self.reaper.insert(control, action),
        };
    }

    /// A preset file; controls it does not name keep the default action.
    pub fn parse(name: &str, text: &str) -> Preset {
        let mut p = Preset::default_preset();
        p.name = name.to_string();
        let Ok(table) = text.parse::<toml::Table>() else {
            return p;
        };
        for layer in [Layer::Desktop, Layer::Reaper] {
            let Some(t) = table.get(layer.key()).and_then(|v| v.as_table()) else {
                continue;
            };
            for (k, v) in t {
                let (Some(c), Some(a)) = (Control::from_key(k), v.as_str().and_then(Action::parse))
                else {
                    continue;
                };
                p.set(layer, c, a);
            }
        }
        p
    }

    pub fn to_toml(&self) -> String {
        let mut out = format!(
            "# NIRUNANOK2 preset \"{}\": control = \"action\" for each layer.\n",
            escape(&self.name)
        );
        for (layer, map) in [
            (Layer::Desktop, &self.desktop),
            (Layer::Reaper, &self.reaper),
        ] {
            out.push_str(&format!("\n[{}]\n", layer.key()));
            for c in Control::all() {
                let a = map.get(&c).cloned().unwrap_or_default();
                out.push_str(&format!("{} = \"{}\"\n", c.key(), escape(&a.key())));
            }
        }
        out
    }

    pub fn path(name: &str) -> PathBuf {
        presets_dir().join(format!("{name}.toml"))
    }

    /// The preset with this name (Default when the file is missing).
    pub fn load(name: &str) -> Preset {
        if name == DEFAULT_PRESET || !valid_name(name) {
            return Preset::default_preset();
        }
        match std::fs::read_to_string(Preset::path(name)) {
            Ok(text) => Preset::parse(name, &text),
            Err(_) => Preset::default_preset(),
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        if self.name == DEFAULT_PRESET || !valid_name(&self.name) {
            return Err(std::io::Error::other("this preset cannot be saved"));
        }
        write_atomic(&Preset::path(&self.name), &self.to_toml())
    }

    /// The presets on disk, Default first.
    pub fn list() -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(presets_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                (p.extension()? == "toml")
                    .then(|| p.file_stem()?.to_str().map(String::from))
                    .flatten()
            })
            .filter(|n| valid_name(n) && n != DEFAULT_PRESET)
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        names.insert(0, DEFAULT_PRESET.into());
        names
    }

    pub fn delete(name: &str) -> std::io::Result<()> {
        if name == DEFAULT_PRESET || !valid_name(name) {
            return Ok(());
        }
        std::fs::remove_file(Preset::path(name))
    }

    pub fn rename(old: &str, new: &str) -> std::io::Result<()> {
        if old == DEFAULT_PRESET || !valid_name(new) || new == DEFAULT_PRESET {
            return Err(std::io::Error::other("this name cannot be used"));
        }
        if Preset::path(new).exists() {
            return Err(std::io::Error::other("a preset with that name exists"));
        }
        let mut p = Preset::load(old);
        p.name = new.to_string();
        p.save()?;
        std::fs::remove_file(Preset::path(old))
    }
}

pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{Level, Press};

    #[test]
    fn settings_round_trip_and_bad_values() {
        let s = Settings {
            preset: "Studio night".into(),
            reaper_channel: 3,
            reaper_classes: vec!["REAPER".into(), "Reaper".into()],
            ..Default::default()
        };
        assert_eq!(Settings::parse(&s.to_toml()), s);
        // A file from 0.1 (no daw_classes) gets NIRUDAW; an empty list
        // turns it off.
        let old = Settings::parse("reaper_classes = [\"REAPER\"]\n");
        assert_eq!(old.daw_classes, vec!["nirudaw".to_string()]);
        let none = Settings {
            daw_classes: Vec::new(),
            ..Default::default()
        };
        assert_eq!(
            Settings::parse(&none.to_toml()).daw_classes,
            Vec::<String>::new()
        );
        let bad = Settings::parse("preset = \"../x\"\nreaper_channel = 40\nauto_layer = 1\n");
        assert_eq!(bad, Settings::default());
        assert_eq!(Settings::parse("not toml ["), Settings::default());
    }

    #[test]
    fn preset_round_trip_and_partial_files() {
        let mut p = Preset::default_preset();
        p.name = "Mine".into();
        p.set(
            Layer::Desktop,
            Control::Fader(0),
            Action::Level(Level::App("Firefox".into())),
        );
        p.set(
            Layer::Reaper,
            Control::Fader(7),
            Action::Level(Level::Master),
        );
        // A press does not fit a fader, REAPER does not exist on the desktop.
        p.set(
            Layer::Desktop,
            Control::Fader(1),
            Action::Press(Press::Stop),
        );
        p.set(Layer::Desktop, Control::Fader(2), Action::Reaper);
        assert_eq!(
            p.action(Layer::Desktop, Control::Fader(1)).key(),
            "volume:mic"
        );
        assert_eq!(
            p.action(Layer::Desktop, Control::Fader(2)).key(),
            "volume:player"
        );
        let back = Preset::parse("Mine", &p.to_toml());
        assert_eq!(back, p);
        let partial = Preset::parse(
            "P",
            "[desktop]\nplay = \"player:next\"\nbogus = \"x\"\nfader1 = \"nope\"\n",
        );
        assert_eq!(
            partial.action(Layer::Desktop, Control::Fader(0)).key(),
            "volume:master"
        );
        assert_eq!(
            partial
                .action(
                    Layer::Desktop,
                    Control::Transport(crate::controls::Transport::Play)
                )
                .key(),
            "player:next"
        );
    }

    #[test]
    fn names() {
        assert!(valid_name("Studio 2"));
        assert!(!valid_name("../etc"));
        assert!(!valid_name(" lead"));
        assert!(!valid_name(".hidden"));
        assert!(!valid_name(""));
        assert!(!valid_name("a/b"));
    }
}
