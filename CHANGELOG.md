# Changelog

## 0.2.1 (2026-12-28)

- The layer follows the focus silently: switching desktops or windows no
  longer shows a notice each time (the box's lights and the bar show the
  layer). A layer changed by hand (CYCLE + MARKER SET, a LAYER button,
  `nirunanok2 layer`, the app) and the box coming or going still show one.

## 0.2.0 (2026-12-21)

- NIRUDAW focus mode: while NIRUDAW has the focus the box is in the REAPER
  layer, so NIRUDAW 1.0.2 and later reads the "NIRUX nanoKONTROL2" port just
  as REAPER does. New setting `daw_classes` (default `["nirudaw"]`); the
  notice names the DAW.

## 0.1.3 (2026-12-19)

- `nirunanok2` (status, layer, lights and the app) also takes the session's
  environment, so `nirunanok2 status` over SSH finds the session's service.

## 0.1.2 (2026-12-19)

- A service started outside the session (an update over SSH, runit) takes
  XDG_RUNTIME_DIR, DISPLAY, XAUTHORITY and the session bus from this user's
  NIRUWM before it starts, and XDG_RUNTIME_DIR from /run/user/UID without
  NIRUWM. Before, volume, NPLAY, NIRUAMP's equalizer and the night light
  failed in such a service.
- One service per user, found by its process too: a second start exits, and
  `--replace` stops an instance whatever runtime directory it uses.
- The log says which runtime directory the service uses, and what is missing
  when it cannot find the session.

## 0.1.1 (2026-12-19)

- The REAPER port is a hardware-type sequencer port, so PipeWire offers it
  to REAPER on JACK as "Midi-Bridge:NIRUX nanoKONTROL2" (an application
  port was not listed).

## 0.1.0 (2026-12-19)

- First release: the nanoKONTROL2 service `nirunanok2d` (Desktop and REAPER
  layers, soft takeover, CYCLE + MARKER SET switches layer, hotplug, the box's
  scene read at connect, LEDs from the desktop and REAPER) and the settings app
  `nirunanok2` (a live picture of the box, the action catalogue, presets, test
  mode, Status lights with backup and restore).
