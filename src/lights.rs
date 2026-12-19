//! "Status lights": let the service light the box's LEDs.
//!
//! The box lights its buttons itself unless its scene says LED mode
//! External; and in toggle mode a button's light only shows every other
//! press. Turning the status lights on therefore changes two things in the
//! box's scene, and nothing else: LED mode External and every button
//! momentary. The steps, each checked:
//!
//! 1. read the scene (it must look like a scene in CC mode);
//! 2. save it to a backup file (the first one ever is kept as `original.syx`);
//! 3. change only the LED mode and the buttons' behaviour;
//! 4. send it, have the box store it, read it back and compare byte by byte;
//! 5. if the box answers anything else, the backup goes back at once.
//!
//! Restore sends a backup back the same way.

use crate::config::{self, Settings};
use crate::ipc;
use crate::sysex::{self, Reply, Scene};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How the service is reached (the real socket, or a test double).
pub trait Box2 {
    fn read(&mut self) -> Result<Scene, String>;
    fn write(&mut self, scene: &Scene) -> Result<Scene, String>;
}

/// Through the service's control socket.
pub struct ServiceBox;

impl Box2 for ServiceBox {
    fn read(&mut self) -> Result<Scene, String> {
        let v = ipc::request("scene_read", json!({}), Duration::from_secs(5))?;
        v.get("scene")
            .and_then(|s| s.as_str())
            .and_then(ipc::unhex)
            .and_then(|b| Scene::from_bytes(&b))
            .ok_or_else(|| "the service sent no scene".to_string())
    }

    fn write(&mut self, scene: &Scene) -> Result<Scene, String> {
        let v = ipc::request(
            "scene_write",
            json!({"scene": ipc::hex(&scene.0)}),
            Duration::from_secs(15),
        )?;
        v.get("scene")
            .and_then(|s| s.as_str())
            .and_then(ipc::unhex)
            .and_then(|b| Scene::from_bytes(&b))
            .ok_or_else(|| "the service sent no scene back".to_string())
    }
}

#[derive(Debug, PartialEq)]
pub enum Done {
    /// The LEDs were already driven from outside and the buttons momentary.
    AlreadyOn,
    /// Changed; the backup is here.
    On(PathBuf),
    Restored,
}

pub fn original_backup() -> PathBuf {
    config::backups_dir().join("original.syx")
}

fn save_backup(dir: &Path, scene: &Scene) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let bytes = sysex::scene_dump(scene.global_channel(), scene);
    let stamp = chrono_stamp();
    let path = dir.join(format!("scene-{stamp}.syx"));
    std::fs::write(&path, &bytes).map_err(|e| format!("cannot write the backup: {e}"))?;
    let orig = dir.join("original.syx");
    if !orig.exists() {
        std::fs::write(&orig, &bytes).map_err(|e| format!("cannot write the backup: {e}"))?;
    }
    // Read it back: a backup that does not parse is no backup.
    let back = load_backup(&path)?;
    if back != *scene {
        return Err("the backup file did not read back the same".into());
    }
    Ok(path)
}

pub fn load_backup(path: &Path) -> Result<Scene, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    match sysex::parse(&bytes) {
        Reply::Scene { scene, .. } => Ok(scene),
        _ => Err(format!("{} is not a nanoKONTROL2 scene", path.display())),
    }
}

fn chrono_stamp() -> String {
    // YYYYmmdd-HHMMSS in local time without a date library.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}

/// Turns the status lights on. `step` hears what happens.
pub fn activate(
    b: &mut dyn Box2,
    backups: &Path,
    step: &mut dyn FnMut(&str),
) -> Result<Done, String> {
    step("Reading the scene from the nanoKONTROL2");
    let current = b.read()?;
    current.plausible().map_err(|e| {
        format!("the scene does not look like a nanoKONTROL2 scene ({e}); nothing was changed")
    })?;
    if current.control_mode() != 0 {
        return Err("the nanoKONTROL2 is in a DAW mode, not CC mode (hold SET MARKER + CYCLE while plugging it in to choose CC mode); nothing was changed".into());
    }
    let wanted = current.with_external_leds();
    if wanted == current {
        return Ok(Done::AlreadyOn);
    }
    step("Saving a backup of the scene");
    let backup = save_backup(backups, &current)?;
    // Only the LED mode and the buttons' behaviour may differ.
    let allowed = Scene::led_change_positions();
    if current.diff(&wanted).iter().any(|i| !allowed.contains(i)) {
        return Err("internal check failed; nothing was changed".into());
    }
    step("Sending the new scene");
    let back = match b.write(&wanted) {
        Ok(s) => s,
        Err(e) => {
            step("The box did not take it; putting the backup back");
            let _ = b.write(&current);
            return Err(format!("{e}; the backup was sent back"));
        }
    };
    step("Checking what the box stored");
    if back != wanted {
        let _ = b.write(&current);
        return Err(format!(
            "the box stored something else ({} bytes differ); the backup was sent back",
            back.diff(&wanted).len()
        ));
    }
    let mut s = Settings::load();
    if !s.leds {
        s.leds = true;
        let _ = s.save();
    }
    Ok(Done::On(backup))
}

/// Sends a backup back to the box.
pub fn restore(
    b: &mut dyn Box2,
    backup: &Path,
    step: &mut dyn FnMut(&str),
) -> Result<Done, String> {
    let scene = load_backup(backup)?;
    scene
        .plausible()
        .map_err(|e| format!("the backup does not look right ({e}); nothing was changed"))?;
    step("Sending the backup to the nanoKONTROL2");
    let back = b.write(&scene)?;
    step("Checking what the box stored");
    if back != scene {
        return Err(format!(
            "the box stored something else ({} bytes differ)",
            back.diff(&scene).len()
        ));
    }
    Ok(Done::Restored)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box in memory that can misbehave.
    struct Fake {
        scene: Scene,
        writes: usize,
        corrupt: bool,
        refuse: bool,
    }

    impl Box2 for Fake {
        fn read(&mut self) -> Result<Scene, String> {
            Ok(self.scene.clone())
        }
        fn write(&mut self, s: &Scene) -> Result<Scene, String> {
            self.writes += 1;
            if self.refuse && self.writes == 1 {
                return Err("data error".into());
            }
            self.scene = s.clone();
            if self.corrupt && self.writes == 1 {
                self.scene.0[300] ^= 1;
            }
            Ok(self.scene.clone())
        }
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nirunanok2-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn turns_on_saves_and_restores() {
        let dir = tmp("on");
        std::env::set_var("XDG_CONFIG_HOME", dir.join("cfg"));
        let factory = Scene::factory();
        let mut b = Fake {
            scene: factory.clone(),
            writes: 0,
            corrupt: false,
            refuse: false,
        };
        let mut steps = Vec::new();
        let done = activate(&mut b, &dir, &mut |s| steps.push(s.to_string())).unwrap();
        let Done::On(path) = done else { panic!() };
        assert!(b.scene.led_external());
        assert_eq!(load_backup(&path).unwrap(), factory);
        assert_eq!(load_backup(&dir.join("original.syx")).unwrap(), factory);
        assert_eq!(
            activate(&mut b, &dir, &mut |_| {}).unwrap(),
            Done::AlreadyOn
        );
        assert_eq!(
            restore(&mut b, &dir.join("original.syx"), &mut |_| {}).unwrap(),
            Done::Restored
        );
        assert_eq!(b.scene, factory);
        assert!(steps.len() >= 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_wrong_answer_puts_the_backup_back() {
        let dir = tmp("bad");
        let factory = Scene::factory();
        let mut b = Fake {
            scene: factory.clone(),
            writes: 0,
            corrupt: true,
            refuse: false,
        };
        assert!(activate(&mut b, &dir, &mut |_| {}).is_err());
        assert_eq!(b.scene, factory);
        let mut b = Fake {
            scene: factory.clone(),
            writes: 0,
            corrupt: false,
            refuse: true,
        };
        assert!(activate(&mut b, &dir, &mut |_| {}).is_err());
        assert_eq!(b.scene, factory);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strange_scenes_are_left_alone() {
        let dir = tmp("strange");
        let mut s = Scene::factory();
        s.0[1] = 3; // Live mode
        let mut b = Fake {
            scene: s.clone(),
            writes: 0,
            corrupt: false,
            refuse: false,
        };
        assert!(activate(&mut b, &dir, &mut |_| {}).is_err());
        assert_eq!(b.writes, 0);
        let mut s = Scene::factory();
        s.0[18] = 0; // implausible
        let mut b = Fake {
            scene: s,
            writes: 0,
            corrupt: false,
            refuse: false,
        };
        assert!(activate(&mut b, &dir, &mut |_| {}).is_err());
        assert_eq!(b.writes, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
