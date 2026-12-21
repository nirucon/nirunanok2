# NIRUNANOK2

The KORG nanoKONTROL2 on NIRUX: eight faders, eight knobs and 35 buttons for
the desktop, and a REAPER or NIRUDAW controller while one of them has the focus.

**Status: beta** · Part of the [NIRUX](https://github.com/nirucon/nirux) suite · [MIT License](LICENSE)

## What it does

- **Desktop layer.** The faders set the master volume, the microphone, NPLAY
  (and so NIRUAMP), the three programs that play sound most recently,
  the screen brightness and the night light. The knobs move NIRUAMP's
  equalizer. The M buttons mute, the transport plays NPLAY, TRACK < > change
  workspace, MARKER SET is Do not disturb and REC starts NIRUDICTATE. Every
  control can do something else: the settings app has a catalogue.
- **REAPER layer.** While a REAPER window has the focus, the box talks to
  REAPER through the ALSA sequencer port **NIRUX nanoKONTROL2** (REAPER sees it
  through PipeWire). reaper-suite brings the layout: faders are the volume of
  tracks 1 to 8, knobs their pan, S/M/R solo, mute and record arm, the
  transport is REAPER's, CYCLE turns loop recording on and off, TRACK < >
  select tracks and the MARKER buttons set and find markers.
  REAPER has to use JACK as its audio system (PipeWire's JACK, as on NIRUX
  studio setups): with ALSA as audio system REAPER only opens raw MIDI
  devices and does not see the port. `reaper-suite --nanok2 status` tells.
- **NIRUDAW too.** While NIRUDAW (nirux-audio) has the focus the box is in the
  same layer and NIRUDAW reads the same port: faders, knobs, S/M/R, the
  transport, CYCLE, the markers and TRACK < > drive NIRUDAW the way they drive
  REAPER. `daw_classes` in `settings.toml` lists such programs by window
  class (default `["nirudaw"]`; an empty list turns it off).
- **CYCLE + MARKER SET** switches layer by hand (until the focus moves between
  REAPER and another program).
- **Soft takeover.** A fader or knob takes over a value only once it has
  reached it, in both layers: the volume never jumps.
- **Status lights.** With one button in the app the box's LEDs show what is
  muted, what plays, which REAPER tracks are soloed, muted and armed, and
  REAPER's transport. The box keeps a backup of its old setup, and Restore puts
  it back.
- **Any computer.** The service runs on every NIRUX computer and finds the box
  when it is plugged in, so it can move between computers. `nirux sync`
  (item `nanok2`) carries the presets along.

## The settings app

`nirunanok2` (NIRUNANOK2 in the launcher) shows a picture of the box that
moves with it. Click a control, pick what it does. Tabs for the Desktop and
REAPER layers, presets you can save, rename and switch, and Restore default.
Test mode shows what the box sends without doing anything.

Keys: Tab (or 1 and 2) switches tab, Enter changes the selected control, `p` presets, `l` status lights, `t` test mode, Esc closes, Ctrl+Q quits.

## Install

On NIRUX: `nirux extras install nirunanok2`. The service then starts with the
session (`~/.config/autostart/nirunanok2d.desktop`) and after every update.

## Commands

```sh
nirunanok2                    # the settings app
nirunanok2 status             # what the service sees (--json for scripts)
nirunanok2 layer reaper       # or desktop, or auto
nirunanok2 lights on          # status lights (checked, with a backup)
nirunanok2 lights restore     # the box's original setup back
nirunanok2d                   # the service (started by the session)
nirunanok2d --replace         # restart it (after an update)
```

## Files

| Path | What |
| --- | --- |
| `~/.config/nirux/nanokontrol2.toml` | Settings and the active preset |
| `~/.config/nirux/nanokontrol2/NAME.toml` | Presets (Default is built in) |
| `~/.config/nirux/nanokontrol2/backups/` | The box's scene before Status lights (`original.syx`, the first one, is never overwritten) |
| `$XDG_RUNTIME_DIR/nirunanok2/control.sock` | The service's control socket |
| `$XDG_RUNTIME_DIR/nirunanok2/reaper-state` | REAPER's state, written by reaper-suite's script inside REAPER |
| `~/.local/state/nirunanok2/service.log` | The service's log |

## How it works

- **One process, one loop.** The service speaks to the ALSA sequencer with
  the kernel's own interface (no libasound, so both programs are static) and
  waits in a single `poll` for the box, NIRUWM's focus events, its control
  socket and file changes. Without a box it never wakes up.
- **The box is read, not guessed.** When the box appears the service asks it
  who it is and reads its scene (SysEx, read only): the CC numbers, the global
  channel, whether buttons toggle or are momentary and where the LEDs come
  from. A box in toggle mode sends 127 and 0 on alternate presses, so every
  message counts as a press; a momentary box sends 127 on press and 0 on
  release.
- **Desktop actions** go through NIRUX's own tools (`wpctl`, `niructl`,
  NPLAY's control socket, NIRUAMP's equalizer helper, `nirudictate`), on two
  worker threads that only send a fader's newest position.
- **REAPER** gets every message on channel 16 with the box's factory CC
  numbers, whatever the box sends; a button press is CC 127 then CC 0. REAPER's
  state comes back through a small file that reaper-suite's script writes
  when something changes.
- **Status lights** change two things in the box's scene and nothing else: LED
  mode External and momentary buttons. The scene is read, backed up, changed,
  stored, read back and compared byte by byte; any other answer puts the
  backup back. The SysEx format is KORG's "nanoKONTROL2 MIDI Implementation".

## Build and test

```sh
cargo build --release
cargo test
tests/sim.sh       # the service against a simulated box (needs /dev/snd/seq)
tests/xvfb.sh      # the settings app in a private Xvfb
```

`nirunanok2 simulate` is the simulated box: an ALSA sequencer client that
answers like a nanoKONTROL2 and takes `move fader1 100` and `press play` on
standard input.
