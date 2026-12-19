//! The nanoKONTROL2's System Exclusive messages and its scene data.
//!
//! From KORG's "nanoKONTROL2 MIDI Implementation" (revision 1.00):
//!
//! - Every KORG message starts `F0 42 4g 00 01 13 00` (g: the global MIDI
//!   channel, 0-15).
//! - `1F 10 00` asks for the current scene, `1F 11 00` writes the current
//!   scene into the box's memory. The box answers `5F 23 00` (data loaded),
//!   `5F 24 00` (data error), `5F 21 00` (written) or `5F 22 00` (write
//!   error).
//! - The scene itself travels as `7F 7F 02 03 05 40` and 388 bytes: 339 bytes
//!   of scene data in KORG's 7-bit form (each group of seven bytes is sent as
//!   one byte with their top bits, bit i for byte i, then the seven bytes
//!   without them).
//! - The scene (339 bytes): 0 global channel, 1 control mode (0 is CC mode),
//!   2 LED mode (0 internal, 1 external), then eight groups of 31 bytes from
//!   byte 3 (channel, then slider, knob, solo, mute and rec in six bytes each),
//!   251 the transport channel and the eleven transport buttons in six bytes
//!   each from 252, in the order of `Transport::ALL`. A button's six bytes:
//!   assign type (0 none, 1 CC, 2 note), behaviour (0 momentary, 1 toggle),
//!   number, off value, on value, reserved.

use crate::controls::{CcMap, Control, Transport};

pub const SCENE_LEN: usize = 339;
const ENCODED_LEN: usize = 388;
const DUMP_HEAD: [u8; 6] = [0x7F, 0x7F, 0x02, 0x03, 0x05, 0x40];

pub const LED_MODE: usize = 2;
pub const CONTROL_MODE: usize = 1;
pub const GLOBAL_CHANNEL: usize = 0;
pub const TRANSPORT_CHANNEL: usize = 251;

pub const DEVICE_INQUIRY: [u8; 6] = [0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7];

fn header(channel: u8) -> [u8; 7] {
    [0xF0, 0x42, 0x40 | (channel & 15), 0x00, 0x01, 0x13, 0x00]
}

fn command(channel: u8, body: &[u8]) -> Vec<u8> {
    let mut m = header(channel).to_vec();
    m.extend_from_slice(body);
    m.push(0xF7);
    m
}

pub fn dump_request(channel: u8) -> Vec<u8> {
    command(channel, &[0x1F, 0x10, 0x00])
}

pub fn scene_write_request(channel: u8) -> Vec<u8> {
    command(channel, &[0x1F, 0x11, 0x00])
}

pub fn scene_dump(channel: u8, scene: &Scene) -> Vec<u8> {
    let mut body = DUMP_HEAD.to_vec();
    body.extend(encode7(&scene.0));
    command(channel, &body)
}

/// Seven-bit form: per seven bytes, one byte of top bits, then the bytes.
pub fn encode7(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 7 * 8 + 8);
    for chunk in data.chunks(7) {
        let mut msb = 0u8;
        for (i, b) in chunk.iter().enumerate() {
            msb |= (b >> 7) << i;
        }
        out.push(msb);
        out.extend(chunk.iter().map(|b| b & 0x7F));
    }
    out
}

pub fn decode7(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 8 * 7 + 7);
    for chunk in data.chunks(8) {
        let msb = chunk[0];
        for (i, b) in chunk[1..].iter().enumerate() {
            out.push((b & 0x7F) | (((msb >> i) & 1) << 7));
        }
    }
    out
}

/// What a whole SysEx message from the box says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// The answer to a device inquiry: a KORG nanoKONTROL2 on this global
    /// channel, with its firmware version bytes.
    Identity {
        channel: u8,
        version: [u8; 4],
    },
    Scene {
        channel: u8,
        scene: Scene,
    },
    LoadOk,
    LoadError,
    WriteOk,
    WriteError,
    Other,
}

pub fn parse(msg: &[u8]) -> Reply {
    if msg.len() >= 15
        && msg[0] == 0xF0
        && msg[1] == 0x7E
        && msg[3] == 0x06
        && msg[4] == 0x02
        && msg[5] == 0x42
        && msg[6] == 0x13
        && msg[7] == 0x01
    {
        return Reply::Identity {
            channel: msg[2] & 15,
            version: [msg[10], msg[11], msg[12], msg[13]],
        };
    }
    if msg.len() < 11
        || msg[0] != 0xF0
        || msg[1] != 0x42
        || msg[2] & 0xF0 != 0x40
        || msg[3..7] != [0x00, 0x01, 0x13, 0x00]
        || *msg.last().unwrap_or(&0) != 0xF7
    {
        return Reply::Other;
    }
    let channel = msg[2] & 15;
    let body = &msg[7..msg.len() - 1];
    match body {
        [0x5F, 0x23, 0x00] => Reply::LoadOk,
        [0x5F, 0x24, 0x00] => Reply::LoadError,
        [0x5F, 0x21, 0x00] => Reply::WriteOk,
        [0x5F, 0x22, 0x00] => Reply::WriteError,
        _ if body.len() == DUMP_HEAD.len() + ENCODED_LEN && body[..6] == DUMP_HEAD => {
            let data = decode7(&body[6..]);
            if data.len() < SCENE_LEN {
                return Reply::Other;
            }
            Reply::Scene {
                channel,
                scene: Scene(data[..SCENE_LEN].to_vec()),
            }
        }
        _ => Reply::Other,
    }
}

/// Collects SysEx pieces into whole messages (F0 ... F7).
#[derive(Default)]
pub struct Assembler {
    buf: Vec<u8>,
}

impl Assembler {
    pub fn push(&mut self, piece: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for &b in piece {
            if b == 0xF0 {
                self.buf.clear();
            }
            if self.buf.is_empty() && b != 0xF0 {
                continue;
            }
            self.buf.push(b);
            if b == 0xF7 {
                out.push(std::mem::take(&mut self.buf));
            } else if self.buf.len() > 4096 {
                self.buf.clear();
            }
        }
        out
    }
}

/// A button's behaviour in the scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behaviour {
    Momentary,
    Toggle,
}

/// The 339 bytes of a scene.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scene(pub Vec<u8>);

/// Where a control's bytes are in the scene: the first byte of its six
/// (assign type), and the channel byte that applies to it.
fn offsets(control: Control) -> (usize, usize) {
    let group = |i: u8| 3 + 31 * usize::from(i);
    match control {
        Control::Fader(i) => (group(i) + 1, group(i)),
        Control::Knob(i) => (group(i) + 7, group(i)),
        Control::Solo(i) => (group(i) + 13, group(i)),
        Control::Mute(i) => (group(i) + 19, group(i)),
        Control::Rec(i) => (group(i) + 25, group(i)),
        Control::Transport(t) => {
            let k = Transport::ALL.iter().position(|x| *x == t).unwrap_or(0);
            (252 + 6 * k, TRANSPORT_CHANNEL)
        }
    }
}

impl Scene {
    pub fn from_bytes(b: &[u8]) -> Option<Scene> {
        (b.len() == SCENE_LEN).then(|| Scene(b.to_vec()))
    }

    /// The factory scene of a box in CC mode (what the simulator starts
    /// from, and what the tests compare against).
    pub fn factory() -> Scene {
        let mut s = vec![0u8; SCENE_LEN];
        s[GLOBAL_CHANNEL] = 0;
        s[CONTROL_MODE] = 0;
        s[LED_MODE] = 0;
        for c in Control::all() {
            let (at, ch) = offsets(c);
            s[ch] = 16; // follow the global channel
            s[at] = 1;
            if c.is_continuous() {
                s[at + 2] = c.factory_cc();
                s[at + 3] = 0;
                s[at + 4] = 127;
            } else {
                s[at + 1] = 1; // toggle, as the owner's box is set
                s[at + 2] = c.factory_cc();
                s[at + 3] = 0;
                s[at + 4] = 127;
            }
        }
        Scene(s)
    }

    pub fn led_external(&self) -> bool {
        self.0[LED_MODE] == 1
    }

    pub fn control_mode(&self) -> u8 {
        self.0[CONTROL_MODE]
    }

    pub fn global_channel(&self) -> u8 {
        self.0[GLOBAL_CHANNEL] & 15
    }

    fn channel_of(&self, at: usize) -> u8 {
        match self.0[at] {
            16 => self.global_channel(),
            c => c & 15,
        }
    }

    /// Assign type, number and behaviour of a control.
    pub fn assignment(&self, control: Control) -> (u8, u8, Option<Behaviour>) {
        let (at, _) = offsets(control);
        let behaviour = (!control.is_continuous()).then(|| {
            if self.0[at + 1] == 0 {
                Behaviour::Momentary
            } else {
                Behaviour::Toggle
            }
        });
        (self.0[at], self.0[at + 2], behaviour)
    }

    pub fn behaviour(&self, control: Control) -> Option<Behaviour> {
        self.assignment(control).2
    }

    /// The scene looks like what the box sends in CC mode: every control
    /// assigned as CC (buttons may also be notes), numbers and channels in
    /// range, the known values in their ranges. A scene that fails this is
    /// never changed.
    pub fn plausible(&self) -> Result<(), String> {
        if self.0.len() != SCENE_LEN {
            return Err(format!("{} bytes instead of {SCENE_LEN}", self.0.len()));
        }
        if self.0[GLOBAL_CHANNEL] > 15 {
            return Err("the global channel is out of range".into());
        }
        if self.0[CONTROL_MODE] > 5 {
            return Err("the control mode is out of range".into());
        }
        if self.0[LED_MODE] > 1 {
            return Err("the LED mode is out of range".into());
        }
        for c in Control::all() {
            let (at, ch) = offsets(c);
            if self.0[ch] > 16 {
                return Err(format!("{c}: channel out of range"));
            }
            let assign = self.0[at];
            let max_assign = if c.is_continuous() { 1 } else { 2 };
            if assign > max_assign {
                return Err(format!("{c}: assign type {assign} is unknown"));
            }
            if !c.is_continuous() && self.0[at + 1] > 1 {
                return Err(format!("{c}: behaviour {} is unknown", self.0[at + 1]));
            }
            if self.0[at + 2] > 127 || self.0[at + 3] > 127 || self.0[at + 4] > 127 {
                return Err(format!("{c}: a value is out of range"));
            }
        }
        // Two controls that send the same CC on the same channel would mean
        // the offsets are not what we think.
        let mut seen = std::collections::HashSet::new();
        for c in Control::all() {
            let (at, ch) = offsets(c);
            if self.0[at] == 0 {
                continue;
            }
            if !seen.insert((self.channel_of(ch), self.0[at], self.0[at + 2])) {
                return Err(format!("{c}: the same message as another control"));
            }
        }
        Ok(())
    }

    /// What the box sends for each control, for the service.
    pub fn cc_map(&self) -> CcMap {
        CcMap::from_entries(
            Control::all()
                .into_iter()
                .filter_map(|c| {
                    let (at, ch) = offsets(c);
                    (self.0[at] == 1).then(|| (c, Some(self.channel_of(ch)), self.0[at + 2]))
                })
                .collect(),
        )
    }

    /// The same scene with LEDs driven from outside and every button
    /// momentary. Nothing else changes.
    pub fn with_external_leds(&self) -> Scene {
        let mut s = self.clone();
        s.0[LED_MODE] = 1;
        for c in Control::all().into_iter().filter(|c| !c.is_continuous()) {
            let (at, _) = offsets(c);
            s.0[at + 1] = 0;
        }
        s
    }

    /// The bytes where two scenes differ.
    pub fn diff(&self, other: &Scene) -> Vec<usize> {
        self.0
            .iter()
            .zip(other.0.iter())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| i)
            .collect()
    }

    /// The positions `with_external_leds` may change.
    pub fn led_change_positions() -> Vec<usize> {
        let mut v = vec![LED_MODE];
        for c in Control::all().into_iter().filter(|c| !c.is_continuous()) {
            v.push(offsets(c).0 + 1);
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seven_bit_round_trip_and_size() {
        let data: Vec<u8> = (0..SCENE_LEN).map(|i| (i * 37 % 256) as u8).collect();
        let enc = encode7(&data);
        assert_eq!(enc.len(), ENCODED_LEN);
        assert!(enc.iter().all(|b| *b < 128));
        assert_eq!(decode7(&enc), data);
        // Bit i of the first byte is the top bit of byte i.
        assert_eq!(encode7(&[0x80, 0, 0x81]), vec![0b101, 0, 0, 1]);
    }

    #[test]
    fn messages() {
        assert_eq!(
            dump_request(0),
            vec![0xF0, 0x42, 0x40, 0x00, 0x01, 0x13, 0x00, 0x1F, 0x10, 0x00, 0xF7]
        );
        assert_eq!(scene_write_request(3)[2], 0x43);
        let s = Scene::factory();
        let m = scene_dump(0, &s);
        assert_eq!(m.len(), 7 + 6 + 388 + 1);
        assert_eq!(
            parse(&m),
            Reply::Scene {
                channel: 0,
                scene: s
            }
        );
        assert_eq!(
            parse(&[0xF0, 0x42, 0x40, 0x00, 0x01, 0x13, 0x00, 0x5F, 0x23, 0x00, 0xF7]),
            Reply::LoadOk
        );
        assert_eq!(
            parse(&[0xF0, 0x7E, 0x00, 0x06, 0x02, 0x42, 0x13, 0x01, 0x00, 0x00, 1, 0, 2, 0, 0xF7]),
            Reply::Identity {
                channel: 0,
                version: [1, 0, 2, 0]
            }
        );
        assert_eq!(parse(&[0xF0, 0x41, 0xF7]), Reply::Other);
    }

    #[test]
    fn factory_scene_is_plausible_and_matches_the_capture() {
        let s = Scene::factory();
        s.plausible().unwrap();
        let expected = CcMap::from_entries(
            Control::all()
                .into_iter()
                .map(|c| (c, Some(0), c.factory_cc()))
                .collect(),
        );
        assert_eq!(s.cc_map(), expected);
        assert_eq!(s.behaviour(Control::Solo(0)), Some(Behaviour::Toggle));
        // Known offsets from KORG's table.
        assert_eq!(s.0[3 + 3], 0); // group 1 slider CC
        assert_eq!(s.0[3 + 9], 16); // group 1 knob CC
        assert_eq!(s.0[3 + 15], 32); // group 1 solo CC
        assert_eq!(s.0[3 + 31 + 21], 49); // group 2 mute CC
        assert_eq!(s.0[220 + 27], 71); // group 8 rec CC
        assert_eq!(s.0[252 + 2], 58); // prev track
        assert_eq!(s.0[306 + 2], 41); // play
        assert_eq!(s.0[312 + 2], 45); // rec
    }

    #[test]
    fn external_leds_changes_only_the_allowed_bytes() {
        let s = Scene::factory();
        let e = s.with_external_leds();
        assert!(e.led_external());
        assert_eq!(
            e.behaviour(Control::Transport(Transport::Play)),
            Some(Behaviour::Momentary)
        );
        let allowed = Scene::led_change_positions();
        for i in s.diff(&e) {
            assert!(allowed.contains(&i), "byte {i} changed");
        }
        assert_eq!(s.diff(&e).len(), 1 + 24 + 11);
        e.plausible().unwrap();
    }

    #[test]
    fn implausible_scenes_are_refused() {
        let mut s = Scene::factory();
        s.0[3 + 15] = 0; // solo 1 now sends what fader 1 sends
        assert!(s.plausible().is_err());
        let mut s = Scene::factory();
        s.0[LED_MODE] = 7;
        assert!(s.plausible().is_err());
        assert!(Scene::from_bytes(&[0; 10]).is_none());
    }

    #[test]
    fn assembler_joins_pieces() {
        let mut a = Assembler::default();
        assert!(a.push(&[0xF0, 0x42, 1]).is_empty());
        let out = a.push(&[2, 0xF7, 0x99, 0xF0, 0xF7]);
        assert_eq!(out, vec![vec![0xF0, 0x42, 1, 2, 0xF7], vec![0xF0, 0xF7]]);
    }

    /// The owner's box (firmware 3.0.1.0), read on 2026-12-19: factory CC
    /// mode, toggle buttons, LEDs internal.
    #[test]
    fn the_real_box() {
        let hex = include_str!("../tests/fixtures/owner-scene.hex").trim();
        let bytes = crate::ipc::unhex(hex).unwrap();
        let real = Scene::from_bytes(&bytes).unwrap();
        real.plausible().unwrap();
        assert_eq!(real.cc_map(), Scene::factory().cc_map());
        assert!(!real.led_external());
        assert_eq!(real.behaviour(Control::Rec(7)), Some(Behaviour::Toggle));
        let msg = scene_dump(0, &real);
        assert_eq!(
            parse(&msg),
            Reply::Scene {
                channel: 0,
                scene: real.clone()
            }
        );
        let ext = real.with_external_leds();
        assert_eq!(real.diff(&ext).len(), 1 + 24 + 11);
        // Only the custom DAW block differs from our idea of the factory.
        assert!(real
            .diff(&Scene::factory())
            .iter()
            .all(|i| (318..339).contains(i)));
    }
}
