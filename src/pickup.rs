//! Soft takeover (pickup): a fader or knob only takes over a value once it
//! has reached it, so moving a fader that stands elsewhere never makes the
//! volume jump.

/// What to do with one fader message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Use the value.
    Apply,
    /// Not caught yet: the value is at `target`.
    Hold { target: u8 },
    /// The current value is not known yet; ask for it and wait.
    NeedValue,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Pickup {
    /// The value the controlled thing has (0-127), when known.
    target: Option<u8>,
    /// The last position of the fader.
    last: Option<u8>,
    caught: bool,
}

impl Pickup {
    /// The thing was changed elsewhere (or read for the first time).
    pub fn set_target(&mut self, value: u8, window: u8) {
        self.target = Some(value);
        if let Some(p) = self.last {
            if p.abs_diff(value) > window {
                self.caught = false;
            }
        } else {
            self.caught = false;
        }
    }

    /// Forget the value (another layer took over the fader).
    pub fn reset(&mut self) {
        self.target = None;
        self.caught = false;
    }

    pub fn target(&self) -> Option<u8> {
        self.target
    }

    pub fn caught(&self) -> bool {
        self.caught
    }

    /// The fader moved to `v`.
    pub fn feed(&mut self, v: u8, window: u8) -> Decision {
        let last = self.last.replace(v);
        if self.caught {
            self.target = Some(v);
            return Decision::Apply;
        }
        let Some(t) = self.target else {
            return Decision::NeedValue;
        };
        let near = v.abs_diff(t) <= window;
        // A quick move can jump over the value between two messages.
        let crossed = last.is_some_and(|p| (p < t && v > t) || (p > t && v < t));
        if near || crossed {
            self.caught = true;
            self.target = Some(v);
            Decision::Apply
        } else {
            Decision::Hold { target: t }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_until_the_fader_reaches_the_value() {
        let mut p = Pickup::default();
        assert_eq!(p.feed(10, 3), Decision::NeedValue);
        p.set_target(80, 3);
        assert_eq!(p.feed(20, 3), Decision::Hold { target: 80 });
        assert_eq!(p.feed(60, 3), Decision::Hold { target: 80 });
        assert_eq!(p.feed(78, 3), Decision::Apply);
        assert_eq!(p.feed(90, 3), Decision::Apply);
        assert_eq!(p.target(), Some(90));
    }

    #[test]
    fn a_jump_over_the_value_catches_it() {
        let mut p = Pickup::default();
        p.set_target(64, 2);
        assert_eq!(p.feed(40, 2), Decision::Hold { target: 64 });
        assert_eq!(p.feed(90, 2), Decision::Apply);
    }

    #[test]
    fn an_outside_change_lets_go_only_when_far() {
        let mut p = Pickup::default();
        p.set_target(50, 3);
        assert_eq!(p.feed(50, 3), Decision::Apply);
        // Our own echo, or a change within the window, keeps it caught.
        p.set_target(52, 3);
        assert!(p.caught());
        // The volume keys moved it far away: pick up again.
        p.set_target(100, 3);
        assert!(!p.caught());
        assert_eq!(p.feed(51, 3), Decision::Hold { target: 100 });
        p.reset();
        assert_eq!(p.feed(51, 3), Decision::NeedValue);
    }
}
