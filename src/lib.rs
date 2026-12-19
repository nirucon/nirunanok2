//! NIRUNANOK2: the KORG nanoKONTROL2 on NIRUX.
//!
//! `nirunanok2d` (the service) owns the box: the Desktop layer runs NIRUX
//! actions, the REAPER layer forwards the box to the ALSA sequencer port
//! "NIRUX nanoKONTROL2" while REAPER has the focus. `nirunanok2` is the
//! settings app (and a few commands).

pub mod actions;
pub mod audio;
pub mod config;
pub mod controls;
pub mod env;
pub mod focus;
pub mod gui;
pub mod ipc;
pub mod lights;
pub mod pickup;
pub mod player;
pub mod reaper;
pub mod seq;
pub mod service;
pub mod sim;
pub mod sysex;
pub mod system;
pub mod wake;
