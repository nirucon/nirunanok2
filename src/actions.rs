//! What a control does: the action catalogue.
//!
//! Actions are stored as short strings in the presets (`volume:master`,
//! `mute:app:Firefox`, `player:toggle`), so a preset file stays readable and
//! hand-editable.

use crate::controls::{Control, Transport};

/// Something that follows a fader or knob.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Level {
    /// The default output.
    Master,
    /// The default input (microphone).
    Mic,
    /// NPLAY's volume (also what NIRUAMP shows).
    Player,
    /// The streams of one program, by its application name.
    App(String),
    /// The Nth most recent program that plays sound (1-3), not NPLAY.
    Active(u8),
    /// Screen brightness.
    Brightness,
    /// Night light colour temperature (up is warmer).
    NightLight,
    /// A NIRUAMP equalizer band (1-10, 31 Hz to 16 kHz).
    EqBand(u8),
    /// The NIRUAMP equalizer's preamp.
    EqPreamp,
}

/// What a button press does.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Press {
    Mute(Level),
    PlayPause,
    Stop,
    Next,
    Previous,
    SeekBack,
    SeekForward,
    Repeat,
    Shuffle,
    WorkspacePrev,
    WorkspaceNext,
    Workspace(u8),
    Dnd,
    NightLightToggle,
    Dictate,
    /// Switch between the Desktop and REAPER layers.
    Layer,
    /// A program with arguments (no shell).
    Run(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum Action {
    #[default]
    None,
    Level(Level),
    Press(Press),
    /// REAPER layer: send the control to REAPER (the reaper-suite layout).
    Reaper,
}

impl Level {
    fn key(&self) -> String {
        match self {
            Level::Master => "master".into(),
            Level::Mic => "mic".into(),
            Level::Player => "player".into(),
            Level::App(name) => format!("app:{name}"),
            Level::Active(n) => format!("active{n}"),
            Level::Brightness => "brightness".into(),
            Level::NightLight => "nightlight".into(),
            Level::EqBand(n) => format!("eq{n}"),
            Level::EqPreamp => "eq_preamp".into(),
        }
    }

    fn parse(s: &str) -> Option<Level> {
        Some(match s {
            "master" => Level::Master,
            "mic" => Level::Mic,
            "player" => Level::Player,
            "brightness" => Level::Brightness,
            "nightlight" => Level::NightLight,
            "eq_preamp" => Level::EqPreamp,
            _ => {
                if let Some(name) = s.strip_prefix("app:") {
                    let name = name.trim();
                    if name.is_empty() || name.len() > 80 {
                        return None;
                    }
                    Level::App(name.to_string())
                } else if let Some(n) = s.strip_prefix("active") {
                    let n: u8 = n.parse().ok()?;
                    (1..=3).contains(&n).then_some(Level::Active(n))?
                } else if let Some(n) = s.strip_prefix("eq") {
                    let n: u8 = n.parse().ok()?;
                    (1..=10).contains(&n).then_some(Level::EqBand(n))?
                } else {
                    return None;
                }
            }
        })
    }

    pub fn label(&self) -> String {
        match self {
            Level::Master => "Master volume".into(),
            Level::Mic => "Microphone".into(),
            Level::Player => "NPLAY / NIRUAMP".into(),
            Level::App(name) => name.clone(),
            Level::Active(n) => format!("Active app {n}"),
            Level::Brightness => "Brightness".into(),
            Level::NightLight => "Night light".into(),
            Level::EqBand(n) => format!("EQ {}", EQ_BANDS[usize::from(*n) - 1]),
            Level::EqPreamp => "EQ preamp".into(),
        }
    }

    /// A level that has a sound stream that can be muted.
    pub fn mutable(&self) -> bool {
        matches!(
            self,
            Level::Master | Level::Mic | Level::Player | Level::App(_) | Level::Active(_)
        )
    }
}

pub const EQ_BANDS: [&str; 10] = [
    "31 Hz", "62 Hz", "125 Hz", "250 Hz", "500 Hz", "1 kHz", "2 kHz", "4 kHz", "8 kHz", "16 kHz",
];

impl Action {
    pub fn key(&self) -> String {
        match self {
            Action::None => "none".into(),
            Action::Reaper => "reaper".into(),
            Action::Level(l) => format!("volume:{}", l.key()),
            Action::Press(p) => match p {
                Press::Mute(l) => format!("mute:{}", l.key()),
                Press::PlayPause => "player:toggle".into(),
                Press::Stop => "player:stop".into(),
                Press::Next => "player:next".into(),
                Press::Previous => "player:previous".into(),
                Press::SeekBack => "player:seek_back".into(),
                Press::SeekForward => "player:seek_forward".into(),
                Press::Repeat => "player:repeat".into(),
                Press::Shuffle => "player:shuffle".into(),
                Press::WorkspacePrev => "workspace:prev".into(),
                Press::WorkspaceNext => "workspace:next".into(),
                Press::Workspace(n) => format!("workspace:{n}"),
                Press::Dnd => "dnd".into(),
                Press::NightLightToggle => "nightlight:toggle".into(),
                Press::Dictate => "dictate".into(),
                Press::Layer => "layer".into(),
                Press::Run(argv) => format!("run:{}", argv.join(" ")),
            },
        }
    }

    pub fn parse(s: &str) -> Option<Action> {
        let s = s.trim();
        Some(match s {
            "" | "none" => Action::None,
            "reaper" => Action::Reaper,
            "player:toggle" => Action::Press(Press::PlayPause),
            "player:stop" => Action::Press(Press::Stop),
            "player:next" => Action::Press(Press::Next),
            "player:previous" => Action::Press(Press::Previous),
            "player:seek_back" => Action::Press(Press::SeekBack),
            "player:seek_forward" => Action::Press(Press::SeekForward),
            "player:repeat" => Action::Press(Press::Repeat),
            "player:shuffle" => Action::Press(Press::Shuffle),
            "workspace:prev" => Action::Press(Press::WorkspacePrev),
            "workspace:next" => Action::Press(Press::WorkspaceNext),
            "dnd" => Action::Press(Press::Dnd),
            "nightlight:toggle" => Action::Press(Press::NightLightToggle),
            "dictate" => Action::Press(Press::Dictate),
            "layer" => Action::Press(Press::Layer),
            _ => {
                if let Some(l) = s.strip_prefix("volume:") {
                    Action::Level(Level::parse(l)?)
                } else if let Some(l) = s.strip_prefix("mute:") {
                    let l = Level::parse(l)?;
                    if !l.mutable() {
                        return None;
                    }
                    Action::Press(Press::Mute(l))
                } else if let Some(n) = s.strip_prefix("workspace:") {
                    let n: u8 = n.parse().ok()?;
                    (1..=10).contains(&n).then_some(Action::Press(Press::Workspace(n)))?
                } else if let Some(cmd) = s.strip_prefix("run:") {
                    let argv: Vec<String> = cmd.split_whitespace().map(String::from).collect();
                    if argv.is_empty() {
                        return None;
                    }
                    Action::Press(Press::Run(argv))
                } else {
                    return None;
                }
            }
        })
    }

    /// Whether the action fits the control (a level on a fader or knob, a
    /// press on a button; "none" and "reaper" fit everything).
    pub fn fits(&self, control: Control) -> bool {
        match self {
            Action::None | Action::Reaper => true,
            Action::Level(_) => control.is_continuous(),
            Action::Press(_) => !control.is_continuous(),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Action::None => "Nothing".into(),
            Action::Reaper => "REAPER".into(),
            Action::Level(l) => l.label(),
            Action::Press(p) => match p {
                Press::Mute(l) => format!("Mute {}", lower_first(&l.label())),
                Press::PlayPause => "Play / pause".into(),
                Press::Stop => "Stop".into(),
                Press::Next => "Next track".into(),
                Press::Previous => "Previous track".into(),
                Press::SeekBack => "Back 10 s".into(),
                Press::SeekForward => "Forward 10 s".into(),
                Press::Repeat => "Repeat mode".into(),
                Press::Shuffle => "Shuffle mode".into(),
                Press::WorkspacePrev => "Previous workspace".into(),
                Press::WorkspaceNext => "Next workspace".into(),
                Press::Workspace(n) => format!("Workspace {n}"),
                Press::Dnd => "Do not disturb".into(),
                Press::NightLightToggle => "Night light on/off".into(),
                Press::Dictate => "NIRUDICTATE".into(),
                Press::Layer => "Switch layer".into(),
                Press::Run(argv) => format!("Run {}", argv.join(" ")),
            },
        }
    }
}

fn lower_first(s: &str) -> String {
    // "Master volume" -> "master volume", but keep names like NPLAY.
    let mut c = s.chars();
    match (c.next(), c.next()) {
        (Some(a), Some(b)) if a.is_uppercase() && b.is_lowercase() => {
            let mut out = a.to_lowercase().collect::<String>();
            out.push(b);
            out.extend(c);
            out
        }
        _ => s.to_string(),
    }
}

/// A group of the catalogue in the settings app.
pub struct Group {
    pub title: &'static str,
    pub actions: Vec<Action>,
}

/// The catalogue for a control. `apps` are the programs that play sound now
/// (for per-app volume and mute).
pub fn catalogue(control: Control, apps: &[String], reaper_layer: bool) -> Vec<Group> {
    let mut groups = Vec::new();
    if reaper_layer {
        groups.push(Group {
            title: "REAPER",
            actions: vec![Action::Reaper],
        });
    }
    let app_levels = |make: &dyn Fn(Level) -> Action| -> Vec<Action> {
        let mut v: Vec<Action> = (1..=3).map(|n| make(Level::Active(n))).collect();
        v.extend(apps.iter().map(|a| make(Level::App(a.clone()))));
        v
    };
    if control.is_continuous() {
        groups.push(Group {
            title: "Sound",
            actions: vec![
                Action::Level(Level::Master),
                Action::Level(Level::Mic),
                Action::Level(Level::Player),
            ],
        });
        groups.push(Group {
            title: "Apps",
            actions: app_levels(&Action::Level),
        });
        let mut eq = vec![Action::Level(Level::EqPreamp)];
        eq.extend((1..=10).map(|n| Action::Level(Level::EqBand(n))));
        groups.push(Group {
            title: "NIRUAMP equalizer",
            actions: eq,
        });
        groups.push(Group {
            title: "Screen",
            actions: vec![
                Action::Level(Level::Brightness),
                Action::Level(Level::NightLight),
            ],
        });
    } else {
        groups.push(Group {
            title: "NPLAY / NIRUAMP",
            actions: [
                Press::PlayPause,
                Press::Stop,
                Press::Previous,
                Press::Next,
                Press::SeekBack,
                Press::SeekForward,
                Press::Repeat,
                Press::Shuffle,
            ]
            .into_iter()
            .map(Action::Press)
            .collect(),
        });
        groups.push(Group {
            title: "Mute",
            actions: [Level::Master, Level::Mic, Level::Player]
                .into_iter()
                .map(|l| Action::Press(Press::Mute(l)))
                .collect(),
        });
        groups.push(Group {
            title: "Mute apps",
            actions: app_levels(&|l| Action::Press(Press::Mute(l))),
        });
        let mut desk = vec![
            Action::Press(Press::WorkspacePrev),
            Action::Press(Press::WorkspaceNext),
        ];
        desk.extend((1..=9).map(|n| Action::Press(Press::Workspace(n))));
        groups.push(Group {
            title: "Desktop",
            actions: desk,
        });
        groups.push(Group {
            title: "System",
            actions: vec![
                Action::Press(Press::Dnd),
                Action::Press(Press::NightLightToggle),
                Action::Press(Press::Dictate),
                Action::Press(Press::Layer),
            ],
        });
    }
    groups.push(Group {
        title: "Off",
        actions: vec![Action::None],
    });
    groups
}

/// The default Desktop layer (the owner's choice, 2026-12-19).
pub fn default_desktop(control: Control) -> Action {
    use Control::*;
    let level = |l| Action::Level(l);
    let press = |p| Action::Press(p);
    match control {
        Fader(0) => level(Level::Master),
        Fader(1) => level(Level::Mic),
        Fader(2) => level(Level::Player),
        Fader(i @ 3..=5) => level(Level::Active(i - 2)),
        Fader(6) => level(Level::Brightness),
        Fader(7) => level(Level::NightLight),
        // Knobs 1-8: the equalizer from 62 Hz to 8 kHz.
        Knob(i) => level(Level::EqBand(i + 2)),
        Mute(0) => press(Press::Mute(Level::Master)),
        Mute(1) => press(Press::Mute(Level::Mic)),
        Mute(2) => press(Press::Mute(Level::Player)),
        Mute(i @ 3..=5) => press(Press::Mute(Level::Active(i - 2))),
        Transport(t) => match t {
            crate::controls::Transport::Play => press(Press::PlayPause),
            crate::controls::Transport::Stop => press(Press::Stop),
            crate::controls::Transport::Rew => press(Press::Previous),
            crate::controls::Transport::Ff => press(Press::Next),
            crate::controls::Transport::Cycle => press(Press::Repeat),
            crate::controls::Transport::TrackPrev => press(Press::WorkspacePrev),
            crate::controls::Transport::TrackNext => press(Press::WorkspaceNext),
            crate::controls::Transport::MarkerSet => press(Press::Dnd),
            crate::controls::Transport::MarkerPrev => press(Press::SeekBack),
            crate::controls::Transport::MarkerNext => press(Press::SeekForward),
            crate::controls::Transport::Rec => press(Press::Dictate),
        },
        _ => Action::None,
    }
}

/// The default REAPER layer: everything goes to REAPER.
pub fn default_reaper(_control: Control) -> Action {
    Action::Reaper
}

/// What the reaper-suite layout does with a control in REAPER (for the
/// settings app).
pub fn reaper_label(control: Control) -> String {
    match control {
        Control::Fader(i) => format!("Track {} volume", i + 1),
        Control::Knob(i) => format!("Track {} pan", i + 1),
        Control::Solo(i) => format!("Track {} solo", i + 1),
        Control::Mute(i) => format!("Track {} mute", i + 1),
        Control::Rec(i) => format!("Track {} arm", i + 1),
        Control::Transport(t) => match t {
            Transport::Play => "Play".into(),
            Transport::Stop => "Stop".into(),
            Transport::Rew => "Rewind".into(),
            Transport::Ff => "Fast forward".into(),
            Transport::Rec => "Record".into(),
            Transport::Cycle => "Loop (repeat) on/off".into(),
            Transport::TrackPrev => "Previous track".into(),
            Transport::TrackNext => "Next track".into(),
            Transport::MarkerSet => "Insert marker".into(),
            Transport::MarkerPrev => "Previous marker".into(),
            Transport::MarkerNext => "Next marker".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip() {
        let apps = vec!["Firefox".to_string(), "REAPER".to_string()];
        for c in Control::all() {
            for g in catalogue(c, &apps, true) {
                for a in g.actions {
                    assert!(a.fits(c), "{a:?} on {c:?}");
                    assert_eq!(Action::parse(&a.key()), Some(a.clone()), "{}", a.key());
                }
            }
            assert!(default_desktop(c).fits(c));
        }
        assert_eq!(
            Action::parse("run: notify-send hi"),
            Some(Action::Press(Press::Run(vec!["notify-send".into(), "hi".into()])))
        );
        assert_eq!(Action::parse("mute:brightness"), None);
        assert_eq!(Action::parse("volume:eq11"), None);
        assert_eq!(Action::parse("volume:active4"), None);
        assert_eq!(Action::parse("bogus"), None);
    }

    #[test]
    fn owner_default() {
        assert_eq!(default_desktop(Control::Fader(0)).key(), "volume:master");
        assert_eq!(default_desktop(Control::Mute(1)).key(), "mute:mic");
        assert_eq!(default_desktop(Control::Fader(4)).key(), "volume:active2");
        assert_eq!(
            default_desktop(Control::Transport(Transport::Rec)).key(),
            "dictate"
        );
        assert_eq!(
            default_desktop(Control::Transport(Transport::MarkerSet)).key(),
            "dnd"
        );
        assert_eq!(default_desktop(Control::Knob(0)).key(), "volume:eq2");
        assert_eq!(
            Action::Press(Press::Mute(Level::Master)).label(),
            "Mute master volume"
        );
    }
}
