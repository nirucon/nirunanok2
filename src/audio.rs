//! Sound streams and devices through PipeWire's own tools (`wpctl`,
//! `pw-dump`), the same tools NIRUX uses elsewhere.

use serde_json::Value;
use std::process::{Command, Stdio};

/// A program that plays sound, with its stream nodes.
#[derive(Clone, Debug, PartialEq)]
pub struct AppStreams {
    pub name: String,
    pub nodes: Vec<u32>,
    /// Volume as wpctl shows it (1.0 = 100 %), of the first stream.
    pub volume: f32,
    pub muted: bool,
    pub running: bool,
    /// The newest node id (a later stream has a higher id).
    pub newest: u32,
}

/// Programs whose streams are NPLAY's own players or NIRUX's helpers: they
/// are not "active apps" (NPLAY has its own fader).
fn is_player(name: &str, binary: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let b = binary.to_ascii_lowercase();
    matches!(n.as_str(), "nplay" | "niruspot" | "niruamp")
        || matches!(b.as_str(), "nplay" | "niruspot" | "niruamp")
        || n.starts_with("niruamp")
        || name.starts_with("NPLAY")
}

fn prop<'a>(props: &'a Value, key: &str) -> Option<&'a str> {
    props.get(key).and_then(|v| v.as_str())
}

/// Parses `pw-dump` output into programs that have output streams.
pub fn parse_pw_dump(text: &str) -> Vec<AppStreams> {
    let Ok(Value::Array(objects)) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let mut apps: Vec<AppStreams> = Vec::new();
    for o in &objects {
        if o.get("type").and_then(|t| t.as_str()) != Some("PipeWire:Interface:Node") {
            continue;
        }
        let Some(info) = o.get("info") else { continue };
        let props = info.get("props").cloned().unwrap_or(Value::Null);
        if prop(&props, "media.class") != Some("Stream/Output/Audio") {
            continue;
        }
        if props.get("nplay.stream").is_some() || props.get("niruamp.eq").is_some() {
            continue;
        }
        let name = prop(&props, "application.name")
            .or_else(|| prop(&props, "node.name"))
            .unwrap_or("")
            .trim()
            .to_string();
        let binary = prop(&props, "application.process.binary").unwrap_or("");
        if name.is_empty() || is_player(&name, binary) || name.starts_with("niruamp_eq") {
            continue;
        }
        let id = o.get("id").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let running = info.get("state").and_then(|s| s.as_str()) == Some("running");
        let (volume, muted) = info
            .get("params")
            .and_then(|p| p.get("Props"))
            .and_then(|p| p.as_array())
            .and_then(|a| {
                a.iter().find_map(|p| {
                    let vols = p.get("channelVolumes")?.as_array()?;
                    let lin: Vec<f64> = vols.iter().filter_map(|v| v.as_f64()).collect();
                    let avg = lin.iter().sum::<f64>() / lin.len().max(1) as f64;
                    let mute = p.get("mute").and_then(|m| m.as_bool()).unwrap_or(false);
                    // wpctl shows the cube root of the linear gain.
                    Some((avg.max(0.0).cbrt() as f32, mute))
                })
            })
            .unwrap_or((1.0, false));
        if let Some(a) = apps.iter_mut().find(|a| a.name == name) {
            a.nodes.push(id);
            a.running |= running;
            if id > a.newest {
                a.newest = id;
            }
        } else {
            apps.push(AppStreams {
                name,
                nodes: vec![id],
                volume,
                muted,
                running,
                newest: id,
            });
        }
    }
    // Playing first, then the newest.
    apps.sort_by(|a, b| b.running.cmp(&a.running).then(b.newest.cmp(&a.newest)));
    apps
}

pub fn list_apps() -> Vec<AppStreams> {
    let out = Command::new("pw-dump")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(o) if o.status.success() => parse_pw_dump(&String::from_utf8_lossy(&o.stdout)),
        _ => Vec::new(),
    }
}

/// Keeps "active app 1-3" on the same program while it plays, and fills
/// free slots with the newest programs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Slots(pub [Option<String>; 3]);

impl Slots {
    pub fn update(&mut self, apps: &[AppStreams], named: &[String]) {
        for s in &mut self.0 {
            if s.as_ref()
                .is_some_and(|n| !apps.iter().any(|a| &a.name == n))
            {
                *s = None;
            }
        }
        for i in 0..3 {
            if self.0[i].is_some() {
                continue;
            }
            let pick = apps
                .iter()
                .find(|a| {
                    !self.0.iter().flatten().any(|n| n == &a.name) && !named.contains(&a.name)
                })
                .map(|a| a.name.clone());
            self.0[i] = pick;
        }
    }

    pub fn get(&self, n: u8) -> Option<&str> {
        self.0.get(usize::from(n).wrapping_sub(1))?.as_deref()
    }
}

/// `wpctl get-volume TARGET`: (volume, muted).
pub fn parse_wpctl_volume(text: &str) -> Option<(f32, bool)> {
    let rest = text.trim().strip_prefix("Volume:")?.trim();
    let num = rest.split_whitespace().next()?;
    Some((num.parse().ok()?, rest.contains("[MUTED]")))
}

pub fn get_volume(target: &str) -> Option<(f32, bool)> {
    let out = Command::new("wpctl")
        .args(["get-volume", target])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    parse_wpctl_volume(&String::from_utf8_lossy(&out.stdout))
}

pub const SINK: &str = "@DEFAULT_AUDIO_SINK@";
pub const SOURCE: &str = "@DEFAULT_AUDIO_SOURCE@";

/// Fader position (0-127) to a volume (0.0-1.0) and back.
pub fn volume_of(v: u8) -> f32 {
    f32::from(v) / 127.0
}

pub fn cc_of_volume(vol: f32) -> u8 {
    (vol.clamp(0.0, 1.0) * 127.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = r#"[
      {"id": 30, "type": "PipeWire:Interface:Node", "info": {"state": "running",
        "props": {"media.class": "Audio/Sink", "node.name": "alsa_output"}}},
      {"id": 81, "type": "PipeWire:Interface:Node", "info": {"state": "running",
        "props": {"media.class": "Stream/Output/Audio", "application.name": "Firefox"},
        "params": {"Props": [{"channelVolumes": [0.125, 0.125], "mute": false}]}}},
      {"id": 95, "type": "PipeWire:Interface:Node", "info": {"state": "idle",
        "props": {"media.class": "Stream/Output/Audio", "application.name": "Signal"}}},
      {"id": 99, "type": "PipeWire:Interface:Node", "info": {"state": "running",
        "props": {"media.class": "Stream/Output/Audio", "application.name": "mpv",
                  "application.process.binary": "mpv", "nplay.stream": "1"}}},
      {"id": 120, "type": "PipeWire:Interface:Node", "info": {"state": "running",
        "props": {"media.class": "Stream/Output/Audio", "application.name": "Firefox"}}},
      {"id": 7, "type": "PipeWire:Interface:Client", "info": {}}
    ]"#;

    #[test]
    fn programs_from_pw_dump() {
        let apps = parse_pw_dump(DUMP);
        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Firefox", "Signal"]);
        assert_eq!(apps[0].nodes, [81, 120]);
        assert!((apps[0].volume - 0.5).abs() < 1e-4);
        assert!(parse_pw_dump("garbage").is_empty());
    }

    #[test]
    fn slots_stay_put() {
        let apps = parse_pw_dump(DUMP);
        let mut s = Slots::default();
        s.update(&apps, &[]);
        assert_eq!(s.get(1), Some("Firefox"));
        assert_eq!(s.get(2), Some("Signal"));
        assert_eq!(s.get(3), None);
        // Signal goes away, a new program comes: Firefox keeps slot 1.
        let mut later = apps.clone();
        later.retain(|a| a.name == "Firefox");
        later.insert(
            0,
            AppStreams {
                name: "Discord".into(),
                nodes: vec![200],
                volume: 1.0,
                muted: false,
                running: true,
                newest: 200,
            },
        );
        s.update(&later, &[]);
        assert_eq!(s.get(1), Some("Firefox"));
        assert_eq!(s.get(2), Some("Discord"));
        // A program bound by name elsewhere is not a slot.
        let mut s2 = Slots::default();
        s2.update(&apps, &["Firefox".to_string()]);
        assert_eq!(s2.get(1), Some("Signal"));
    }

    #[test]
    fn wpctl() {
        assert_eq!(parse_wpctl_volume("Volume: 0.40\n"), Some((0.40, false)));
        assert_eq!(
            parse_wpctl_volume("Volume: 0.40 [MUTED]\n"),
            Some((0.40, true))
        );
        assert_eq!(parse_wpctl_volume("nope"), None);
        assert_eq!(cc_of_volume(volume_of(90)), 90);
    }
}
