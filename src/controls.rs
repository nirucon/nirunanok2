//! The controls of the KORG nanoKONTROL2 and its factory CC map.

use std::fmt;

/// One physical control.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Control {
    /// Fader 1-8 (index 0-7).
    Fader(u8),
    /// Knob 1-8.
    Knob(u8),
    Solo(u8),
    Mute(u8),
    Rec(u8),
    Transport(Transport),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Transport {
    TrackPrev,
    TrackNext,
    Cycle,
    MarkerSet,
    MarkerPrev,
    MarkerNext,
    Rew,
    Ff,
    Stop,
    Play,
    Rec,
}

impl Transport {
    /// In the order of the box's scene data.
    pub const ALL: [Transport; 11] = [
        Transport::TrackPrev,
        Transport::TrackNext,
        Transport::Cycle,
        Transport::MarkerSet,
        Transport::MarkerPrev,
        Transport::MarkerNext,
        Transport::Rew,
        Transport::Ff,
        Transport::Stop,
        Transport::Play,
        Transport::Rec,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Transport::TrackPrev => "track_prev",
            Transport::TrackNext => "track_next",
            Transport::Cycle => "cycle",
            Transport::MarkerSet => "marker_set",
            Transport::MarkerPrev => "marker_prev",
            Transport::MarkerNext => "marker_next",
            Transport::Rew => "rew",
            Transport::Ff => "ff",
            Transport::Stop => "stop",
            Transport::Play => "play",
            Transport::Rec => "rec",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Transport::TrackPrev => "TRACK <",
            Transport::TrackNext => "TRACK >",
            Transport::Cycle => "CYCLE",
            Transport::MarkerSet => "MARKER SET",
            Transport::MarkerPrev => "MARKER <",
            Transport::MarkerNext => "MARKER >",
            Transport::Rew => "REW",
            Transport::Ff => "FF",
            Transport::Stop => "STOP",
            Transport::Play => "PLAY",
            Transport::Rec => "REC",
        }
    }

    /// The factory CC number.
    pub fn factory_cc(self) -> u8 {
        match self {
            Transport::TrackPrev => 58,
            Transport::TrackNext => 59,
            Transport::Cycle => 46,
            Transport::MarkerSet => 60,
            Transport::MarkerPrev => 61,
            Transport::MarkerNext => 62,
            Transport::Rew => 43,
            Transport::Ff => 44,
            Transport::Stop => 42,
            Transport::Play => 41,
            Transport::Rec => 45,
        }
    }

    pub fn has_led(self) -> bool {
        matches!(
            self,
            Transport::Cycle
                | Transport::Rew
                | Transport::Ff
                | Transport::Stop
                | Transport::Play
                | Transport::Rec
        )
    }
}

impl Control {
    /// Every control: 8 strips (fader, knob, S, M, R), then the transport.
    pub fn all() -> Vec<Control> {
        let mut v = Vec::with_capacity(51);
        for i in 0..8 {
            v.push(Control::Fader(i));
            v.push(Control::Knob(i));
            v.push(Control::Solo(i));
            v.push(Control::Mute(i));
            v.push(Control::Rec(i));
        }
        v.extend(Transport::ALL.iter().map(|&t| Control::Transport(t)));
        v
    }

    /// A fader or knob (an absolute value), not a button.
    pub fn is_continuous(self) -> bool {
        matches!(self, Control::Fader(_) | Control::Knob(_))
    }

    pub fn has_led(self) -> bool {
        match self {
            Control::Solo(_) | Control::Mute(_) | Control::Rec(_) => true,
            Control::Transport(t) => t.has_led(),
            _ => false,
        }
    }

    /// The key in the configuration: `fader1`, `knob3`, `s2`, `m8`, `r1`,
    /// `play`, `track_prev`.
    pub fn key(self) -> String {
        match self {
            Control::Fader(i) => format!("fader{}", i + 1),
            Control::Knob(i) => format!("knob{}", i + 1),
            Control::Solo(i) => format!("s{}", i + 1),
            Control::Mute(i) => format!("m{}", i + 1),
            Control::Rec(i) => format!("r{}", i + 1),
            Control::Transport(t) => t.key().to_string(),
        }
    }

    pub fn from_key(key: &str) -> Option<Control> {
        if let Some(t) = Transport::ALL.iter().find(|t| t.key() == key) {
            return Some(Control::Transport(*t));
        }
        let (prefix, n) = key.split_at(key.find(|c: char| c.is_ascii_digit())?);
        let n: u8 = n.parse().ok()?;
        if !(1..=8).contains(&n) {
            return None;
        }
        let i = n - 1;
        Some(match prefix {
            "fader" => Control::Fader(i),
            "knob" => Control::Knob(i),
            "s" => Control::Solo(i),
            "m" => Control::Mute(i),
            "r" => Control::Rec(i),
            _ => return None,
        })
    }

    /// A short name for the screen: `FADER 1`, `KNOB 3`, `S 2`, `PLAY`.
    pub fn label(self) -> String {
        match self {
            Control::Fader(i) => format!("FADER {}", i + 1),
            Control::Knob(i) => format!("KNOB {}", i + 1),
            Control::Solo(i) => format!("S {}", i + 1),
            Control::Mute(i) => format!("M {}", i + 1),
            Control::Rec(i) => format!("R {}", i + 1),
            Control::Transport(t) => t.label().to_string(),
        }
    }

    /// The factory CC number, which is also what the REAPER port sends.
    pub fn factory_cc(self) -> u8 {
        match self {
            Control::Fader(i) => i,
            Control::Knob(i) => 16 + i,
            Control::Solo(i) => 32 + i,
            Control::Mute(i) => 48 + i,
            Control::Rec(i) => 64 + i,
            Control::Transport(t) => t.factory_cc(),
        }
    }

    pub fn from_factory_cc(cc: u8) -> Option<Control> {
        Some(match cc {
            0..=7 => Control::Fader(cc),
            16..=23 => Control::Knob(cc - 16),
            32..=39 => Control::Solo(cc - 32),
            48..=55 => Control::Mute(cc - 48),
            64..=71 => Control::Rec(cc - 64),
            _ => return Control::all().into_iter().find(|c| c.factory_cc() == cc),
        })
    }
}

impl fmt::Display for Control {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

/// How the box's messages map to controls: the CC numbers (and channel) the
/// box sends. The factory scene is CC on channel 1; a scene read from the box
/// replaces it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CcMap {
    /// (channel 0-15 or None for any, cc) per control, in `Control::all()` order.
    entries: Vec<(Control, Option<u8>, u8)>,
}

impl Default for CcMap {
    fn default() -> Self {
        CcMap {
            entries: Control::all()
                .into_iter()
                .map(|c| (c, None, c.factory_cc()))
                .collect(),
        }
    }
}

impl CcMap {
    pub fn from_entries(entries: Vec<(Control, Option<u8>, u8)>) -> CcMap {
        CcMap { entries }
    }

    pub fn control(&self, channel: u8, cc: u8) -> Option<Control> {
        self.entries
            .iter()
            .find(|(_, ch, n)| *n == cc && ch.is_none_or(|c| c == channel))
            .map(|(c, _, _)| *c)
    }

    /// The CC (and channel) that addresses a control's LED.
    pub fn cc_of(&self, control: Control) -> Option<(Option<u8>, u8)> {
        self.entries
            .iter()
            .find(|(c, _, _)| *c == control)
            .map(|(_, ch, n)| (*ch, *n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip() {
        let all = Control::all();
        assert_eq!(all.len(), 51);
        for c in all {
            assert_eq!(Control::from_key(&c.key()), Some(c), "{c:?}");
            assert_eq!(Control::from_factory_cc(c.factory_cc()), Some(c));
        }
        assert_eq!(Control::from_key("fader9"), None);
        assert_eq!(Control::from_key("x1"), None);
    }

    #[test]
    fn captured_map() {
        // The owner's box, captured 2026-12-19.
        let m = CcMap::default();
        assert_eq!(m.control(0, 0), Some(Control::Fader(0)));
        assert_eq!(m.control(0, 23), Some(Control::Knob(7)));
        assert_eq!(m.control(0, 39), Some(Control::Solo(7)));
        assert_eq!(m.control(0, 48), Some(Control::Mute(0)));
        assert_eq!(m.control(0, 71), Some(Control::Rec(7)));
        assert_eq!(m.control(0, 41), Some(Control::Transport(Transport::Play)));
        assert_eq!(m.control(0, 46), Some(Control::Transport(Transport::Cycle)));
        assert_eq!(
            m.control(0, 62),
            Some(Control::Transport(Transport::MarkerNext))
        );
        assert_eq!(m.control(0, 100), None);
    }
}
