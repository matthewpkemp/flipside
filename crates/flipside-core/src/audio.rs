//! Move system audio between the monitor (HDMI/DP) and local outputs, by
//! driving `pactl` (works with PipeWire's pulse server and PulseAudio).

use std::process::Command;

use serde::Deserialize;

use crate::kvm::AudioConfig;
use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The monitor's speakers (HDMI / DisplayPort audio).
    Monitor,
    /// Laptop speakers, headphones, USB or Bluetooth: anything not the monitor.
    Local,
}

impl Route {
    pub fn name(self) -> &'static str {
        match self {
            Route::Monitor => "monitor",
            Route::Local => "local",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Sink {
    pub index: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
}

impl Sink {
    fn haystack(&self) -> String {
        format!("{} {}", self.name, self.description).to_lowercase()
    }
    pub fn is_display(&self) -> bool {
        let h = self.haystack();
        h.contains("hdmi") || h.contains("displayport") || h.contains("iec958-dp")
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Card {
    name: String,
    #[serde(default)]
    active_profile: Option<String>,
    #[serde(default)]
    profiles: std::collections::BTreeMap<String, Profile>,
}

#[derive(Debug, Clone, Deserialize)]
struct Profile {
    #[serde(default)]
    priority: u64,
    #[serde(default = "yes")]
    available: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
struct SinkInput {
    index: u32,
    sink: u32,
}

fn pactl(args: &[&str]) -> Result<String> {
    let out = Command::new("pactl")
        .args(args)
        .output()
        .map_err(|e| Error::Protocol(format!("can't run pactl ({e}); install pulseaudio-utils")))?;
    if !out.status.success() {
        return Err(Error::Protocol(format!(
            "pactl {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn pactl_json<T: for<'de> Deserialize<'de>>(what: &str) -> Result<T> {
    let raw = pactl(&["--format=json", "list", what])?;
    serde_json::from_str(&raw).map_err(|e| Error::Protocol(format!("pactl list {what}: {e}")))
}

pub fn sinks() -> Result<Vec<Sink>> {
    pactl_json("sinks")
}

pub fn default_sink() -> Result<String> {
    Ok(pactl(&["get-default-sink"])?.trim().to_string())
}

fn matches(s: &Sink, pattern: &str) -> bool {
    s.haystack().contains(&pattern.to_lowercase())
}

/// Pick the sink for a route: the configured pattern, else a heuristic.
pub fn pick(sinks: &[Sink], route: Route, cfg: &AudioConfig) -> Option<Sink> {
    let pattern = match route {
        Route::Monitor => cfg.monitor_sink.as_deref(),
        Route::Local => cfg.local_sink.as_deref(),
    };
    if let Some(p) = pattern {
        return sinks.iter().find(|s| matches(s, p)).cloned();
    }
    match route {
        Route::Monitor => sinks.iter().find(|s| s.is_display()).cloned(),
        Route::Local => {
            let local: Vec<&Sink> = sinks.iter().filter(|s| !s.is_display()).collect();
            ["analog", "speaker", "headphone"]
                .iter()
                .find_map(|k| local.iter().find(|s| s.haystack().contains(k)))
                .or(local.first())
                .map(|s| (*s).clone())
        }
    }
}

/// If no sink fits the route, switch a sound card to its best profile that
/// has both a display output and an analog one (falling back to one that has
/// the output we need). Returns true if a profile changed.
fn enable_profile_for(route: Route) -> Result<bool> {
    let cards: Vec<Card> = pactl_json("cards")?;
    let want = |p: &str| match route {
        Route::Monitor => p.contains("output:hdmi") || p.contains("output:iec958-dp"),
        Route::Local => p.contains("output:analog"),
    };
    for card in cards {
        let mut best: Option<(&String, u64, bool)> = None;
        for (name, prof) in &card.profiles {
            if !prof.available || !want(name) {
                continue;
            }
            let both = name.contains("output:analog") && name.contains("output:hdmi");
            let better = match best {
                None => true,
                Some((_, pr, b)) => (both, prof.priority) > (b, pr),
            };
            if better {
                best = Some((name, prof.priority, both));
            }
        }
        if let Some((name, _, _)) = best {
            if card.active_profile.as_deref() != Some(name.as_str()) {
                pactl(&["set-card-profile", &card.name, name])?;
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Make `route` the default output and move every playing stream to it.
/// Returns a one-line description of what happened.
pub fn route_to(route: Route, cfg: &AudioConfig) -> Result<String> {
    let mut all = sinks()?;
    let mut target = pick(&all, route, cfg);
    if target.is_none() && enable_profile_for(route)? {
        std::thread::sleep(std::time::Duration::from_millis(500));
        all = sinks()?;
        target = pick(&all, route, cfg);
    }
    let Some(sink) = target else {
        return Err(Error::Protocol(format!(
            "no {} audio output found",
            route.name()
        )));
    };
    let current = default_sink().unwrap_or_default();
    if current != sink.name {
        pactl(&["set-default-sink", &sink.name])?;
    }
    let inputs: Vec<SinkInput> = pactl_json("sink-inputs").unwrap_or_default();
    let mut moved = 0;
    for i in inputs.iter().filter(|i| i.sink != sink.index) {
        if pactl(&["move-sink-input", &i.index.to_string(), &sink.name]).is_ok() {
            moved += 1;
        }
    }
    let what = if sink.description.is_empty() {
        &sink.name
    } else {
        &sink.description
    };
    Ok(if current == sink.name && moved == 0 {
        format!("audio already on {what}")
    } else {
        format!("audio -> {what} ({moved} stream(s) moved)")
    })
}

/// Which route the current default sink belongs to, if any.
pub fn current_route(cfg: &AudioConfig) -> Result<(Route, String)> {
    let all = sinks()?;
    let def = default_sink()?;
    let sink = all.iter().find(|s| s.name == def).cloned();
    let desc = sink
        .as_ref()
        .map(|s| s.description.clone())
        .unwrap_or(def.clone());
    let is_monitor = match &cfg.monitor_sink {
        Some(p) => sink.as_ref().is_some_and(|s| matches(s, p)),
        None => sink.as_ref().is_some_and(Sink::is_display),
    };
    Ok((
        if is_monitor {
            Route::Monitor
        } else {
            Route::Local
        },
        desc,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink(i: u32, name: &str, desc: &str) -> Sink {
        Sink {
            index: i,
            name: name.into(),
            description: desc.into(),
        }
    }

    #[test]
    fn picks_sinks_by_heuristic_and_config() {
        let s = vec![
            sink(1, "bluez_output.AA", "Headset"),
            sink(
                2,
                "alsa_output.pci-0000_00_1f.3.hdmi-stereo",
                "Built-in Audio Digital Stereo (HDMI)",
            ),
            sink(
                3,
                "alsa_output.pci-0000_00_1f.3.analog-stereo",
                "Built-in Audio Analog Stereo",
            ),
        ];
        let cfg = AudioConfig::default();
        assert_eq!(pick(&s, Route::Monitor, &cfg).unwrap().index, 2);
        assert_eq!(pick(&s, Route::Local, &cfg).unwrap().index, 3);
        let cfg = AudioConfig {
            local_sink: Some("headset".into()),
            ..Default::default()
        };
        assert_eq!(pick(&s, Route::Local, &cfg).unwrap().index, 1);
        let only_hdmi = vec![s[1].clone()];
        assert!(pick(&only_hdmi, Route::Local, &AudioConfig::default()).is_none());
    }
}
