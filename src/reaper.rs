//! REAPER's side: what reaper-suite's script inside REAPER reports in
//! `$XDG_RUNTIME_DIR/nirunanok2/reaper-state` (written only when something
//! changes), for the LEDs and the faders' soft takeover.
//!
//! ```text
//! v1
//! transport PLAY REC REPEAT
//! track N VOL PAN SOLO MUTE ARM
//! ```
//! PLAY, REC, REPEAT, SOLO, MUTE and ARM are 0 or 1; VOL and PAN are the CC
//! values (0-127) the layout's actions would need for the current volume and
//! pan; N is 1-8.

use crate::controls::{Control, Transport};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Track {
    pub vol: u8,
    pub pan: u8,
    pub solo: bool,
    pub mute: bool,
    pub arm: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReaperState {
    pub playing: bool,
    pub recording: bool,
    pub repeat: bool,
    pub tracks: [Option<Track>; 8],
}

impl ReaperState {
    pub fn parse(text: &str) -> Option<ReaperState> {
        let mut lines = text.lines();
        if lines.next()?.trim() != "v1" {
            return None;
        }
        let mut s = ReaperState::default();
        for line in lines {
            let f: Vec<&str> = line.split_whitespace().collect();
            let bit = |i: usize| f.get(i).is_some_and(|x| *x == "1");
            let num = |i: usize| {
                f.get(i)
                    .and_then(|x| x.parse::<u8>().ok())
                    .map(|v| v.min(127))
            };
            match f.first().copied() {
                Some("transport") => {
                    s.playing = bit(1);
                    s.recording = bit(2);
                    s.repeat = bit(3);
                }
                Some("track") => {
                    let Some(n) = f.get(1).and_then(|x| x.parse::<usize>().ok()) else {
                        continue;
                    };
                    if !(1..=8).contains(&n) {
                        continue;
                    }
                    let (Some(vol), Some(pan)) = (num(2), num(3)) else {
                        continue;
                    };
                    s.tracks[n - 1] = Some(Track {
                        vol,
                        pan,
                        solo: bit(4),
                        mute: bit(5),
                        arm: bit(6),
                    });
                }
                _ => {}
            }
        }
        Some(s)
    }

    /// The value REAPER has for a fader or knob.
    pub fn value(&self, control: Control) -> Option<u8> {
        match control {
            Control::Fader(i) => self.tracks[usize::from(i)].map(|t| t.vol),
            Control::Knob(i) => self.tracks[usize::from(i)].map(|t| t.pan),
            _ => None,
        }
    }

    /// Whether a button's LED is on in REAPER.
    pub fn led(&self, control: Control) -> bool {
        let t = |i: u8| self.tracks[usize::from(i)].unwrap_or_default();
        match control {
            Control::Solo(i) => t(i).solo,
            Control::Mute(i) => t(i).mute,
            Control::Rec(i) => t(i).arm,
            Control::Transport(Transport::Play) => self.playing,
            Control::Transport(Transport::Stop) => !self.playing && !self.recording,
            Control::Transport(Transport::Rec) => self.recording,
            Control::Transport(Transport::Cycle) => self.repeat,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_state_file() {
        let s = ReaperState::parse(
            "v1\ntransport 1 0 1\ntrack 1 100 64 0 1 0\ntrack 3 90 20 1 0 1\ntrack 9 1 1 1 1 1\ntrack x\n",
        )
        .unwrap();
        assert!(s.playing && !s.recording && s.repeat);
        assert_eq!(s.value(Control::Fader(0)), Some(100));
        assert_eq!(s.value(Control::Knob(2)), Some(20));
        assert_eq!(s.value(Control::Fader(1)), None);
        assert!(s.led(Control::Mute(0)));
        assert!(s.led(Control::Solo(2)) && s.led(Control::Rec(2)));
        assert!(s.led(Control::Transport(Transport::Cycle)));
        assert!(!s.led(Control::Transport(Transport::Stop)));
        assert_eq!(ReaperState::parse("v2\n"), None);
    }
}
