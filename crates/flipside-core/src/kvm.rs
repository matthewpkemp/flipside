//! High-level KVM controller shared by the CLI and the COSMIC applet.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::monitor::{discover, input_name, Capabilities, Monitor, KNOWN_INPUTS, VCP_INPUT};
use crate::{Error, Result};

fn xdg(var: &str, fallback: &str) -> PathBuf {
    let base = std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(fallback)
        });
    let dir = base.join("flipside");
    // The project used to be called dellkvm: carry its settings over once.
    let old = base.join("dellkvm");
    if !dir.exists() && old.is_dir() {
        let _ = fs::rename(&old, &dir);
    }
    dir
}

pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config")
}
pub fn cache_dir() -> PathBuf {
    xdg("XDG_CACHE_HOME", ".cache")
}

/// `~/.config/flipside/config.toml`
///
/// ```toml
/// monitor = "ABC1234"                  # serial/model/connector/bus to target
/// cycle   = ["HDMI-1", "Thunderbolt"]  # what `switch next` toggles between
/// local_input = "HDMI-1"              # this machine's input (auto from the connector)
/// [labels]
/// "HDMI-1" = "Linux"
/// "Thunderbolt" = "Mac"
/// [audio]                              # used by `flipside daemon`
/// follow_kvm = true                    # move sound with the KVM
/// monitor_sink = "hdmi"                # substring of the sink name/description
/// local_sink = "analog"                # where sound goes while the KVM is away
/// poll_seconds = 2
/// [idle]                               # dim before the desktop blanks
/// dim_after_minutes = 10               # 0 = off
/// dim_brightness = 20                  # percent
/// fade_seconds = 3
/// ```
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub monitor: Option<String>,
    pub cycle: Vec<String>,
    pub labels: BTreeMap<String, String>,
    pub local_input: Option<String>,
    /// Re-apply the display arrangement after PBP changes (COSMIC). Default on.
    pub restore_layout: Option<bool>,
    pub audio: AudioConfig,
    pub idle: IdleConfig,
}

/// `[idle]`: dim the monitor (over DDC) when this machine has been idle, as a
/// gentle step before the desktop blanks the screen. Used by `flipside daemon`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct IdleConfig {
    /// Minutes of idle before dimming; 0 turns the dimmer off.
    pub dim_after_minutes: f64,
    /// Brightness while dimmed, in percent of the monitor's maximum.
    pub dim_brightness: u16,
    /// How long the fade down takes. Coming back is always instant.
    pub fade_seconds: f64,
}

impl Default for IdleConfig {
    fn default() -> Self {
        Self {
            dim_after_minutes: 10.0,
            dim_brightness: 20,
            fade_seconds: 3.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    pub follow_kvm: bool,
    pub monitor_sink: Option<String>,
    pub local_sink: Option<String>,
    pub poll_seconds: u64,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            follow_kvm: true,
            monitor_sink: None,
            local_sink: None,
            poll_seconds: 2,
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        config_dir().join("config.toml")
    }
    pub fn load() -> Result<Self> {
        match fs::read_to_string(Self::path()) {
            Ok(s) => toml::from_str(&s).map_err(|e| Error::Config(e.to_string())),
            Err(_) => Ok(Self::default()),
        }
    }
}

fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '-' | '_' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Accept `0x1b`, `27`, `USB-C`, `hdmi1`, `dp`, `tb`, or a configured label.
pub fn parse_input(token: &str, available: &[u8], cfg: &Config) -> Result<u8> {
    let mut t = token.trim().to_string();
    if let Some((name, _)) = cfg.labels.iter().find(|(_, l)| l.eq_ignore_ascii_case(&t)) {
        t = name.clone();
    }
    let num = if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u8::from_str_radix(h, 16).ok()
    } else {
        t.parse::<u8>().ok()
    };
    if let Some(v) = num {
        return Ok(v);
    }
    let n = norm(&t);
    let n = match n.as_str() {
        "dp" | "dp1" => "displayport1".to_string(),
        "dp2" => "displayport2".to_string(),
        "hdmi" => "hdmi1".to_string(),
        "tb" | "tb4" => "thunderbolt".to_string(),
        "typec" | "usbc1" => "usbc".to_string(),
        _ => n,
    };
    let mut matches: Vec<u8> = KNOWN_INPUTS
        .iter()
        .copied()
        .filter(|&v| norm(&input_name(v)) == n)
        .collect();
    if n == "usbc" || n == "thunderbolt" {
        // USB-C and Thunderbolt are used interchangeably across Dell models.
        for v in [0x19, 0x1B, 0x13] {
            if !matches.contains(&v) {
                matches.push(v);
            }
        }
    }
    matches
        .iter()
        .copied()
        .find(|v| available.contains(v))
        .or_else(|| matches.first().copied())
        .ok_or_else(|| Error::UnknownInput(token.to_string()))
}

pub struct Kvm {
    pub monitor: Monitor,
    pub config: Config,
    caps: Option<Capabilities>,
}

impl Kvm {
    pub fn new(monitor: Monitor, config: Config) -> Self {
        Self {
            monitor,
            config,
            caps: None,
        }
    }

    /// Pick a monitor by selector (or config, or first Dell, or first found).
    pub fn find(selector: Option<&str>, config: Config) -> Result<Self> {
        let mons = discover();
        if mons.is_empty() {
            return Err(Error::NoMonitor);
        }
        let sel = selector
            .map(str::to_owned)
            .or_else(|| config.monitor.clone());
        let mon = if let Some(sel) = sel {
            let s = sel.to_lowercase();
            mons.into_iter()
                .find(|m| {
                    [
                        m.id().to_lowercase(),
                        m.connector.to_lowercase(),
                        m.bus.to_string(),
                    ]
                    .contains(&s)
                        || m.name().to_lowercase().contains(&s)
                })
                .ok_or(Error::NoMatch(sel))?
        } else {
            let idx = mons.iter().position(Monitor::is_dell).unwrap_or(0);
            mons.into_iter().nth(idx).unwrap()
        };
        Ok(Self::new(mon, config))
    }

    pub fn with_capabilities(mut self, caps: Capabilities) -> Self {
        self.caps = Some(caps);
        self
    }

    fn caps_cache(&self) -> PathBuf {
        self.monitor.cache_file("caps")
    }

    /// Capabilities, cached on disk (reading them over DDC takes ~1 s).
    pub fn capabilities(&mut self, refresh: bool) -> Result<&Capabilities> {
        if refresh || self.caps.is_none() {
            let cached = (!refresh)
                .then(|| fs::read_to_string(self.caps_cache()).ok())
                .flatten();
            let raw = match cached {
                Some(raw) if !raw.is_empty() => raw,
                _ => {
                    let raw = self.monitor.open()?.capabilities()?;
                    let _ = fs::create_dir_all(cache_dir());
                    let _ = fs::write(self.caps_cache(), &raw);
                    raw
                }
            };
            self.caps = Some(Capabilities::parse(&raw));
        }
        Ok(self.caps.as_ref().unwrap())
    }

    /// Inputs the monitor advertises (falls back to common Dell ones).
    pub fn inputs(&mut self) -> Vec<u8> {
        match self.capabilities(false) {
            Ok(c) if !c.inputs().is_empty() => c.inputs().to_vec(),
            _ => vec![0x0F, 0x11, 0x19, 0x1B],
        }
    }

    pub fn label(&self, v: u8) -> String {
        let n = input_name(v);
        self.config.labels.get(&n).cloned().unwrap_or(n)
    }

    pub fn current_input(&self) -> Result<u8> {
        // Dell puts junk in the high byte; the input is the low byte.
        Ok((self.monitor.open()?.get_vcp(VCP_INPUT)?.current & 0xFF) as u8)
    }

    /// Switch input. With `verify`, poll until the monitor reports it — the
    /// KVM's USB re-enumeration makes DDC flaky for a moment right after.
    pub fn switch(&self, value: u8, verify: bool) -> Result<bool> {
        let mut d = self.monitor.open()?;
        d.set_vcp(VCP_INPUT, value as u16)?;
        if !verify {
            return Ok(true);
        }
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            sleep(Duration::from_millis(500));
            if let Ok(v) = d.get_vcp(VCP_INPUT) {
                if (v.current & 0xFF) as u8 == value {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub fn cycle_list(&mut self) -> Result<Vec<u8>> {
        let avail = self.inputs();
        if self.config.cycle.is_empty() {
            return Ok(avail);
        }
        self.config
            .cycle
            .clone()
            .iter()
            .map(|t| parse_input(t, &avail, &self.config))
            .collect()
    }

    pub fn next_input(&mut self) -> Result<u8> {
        let order = self.cycle_list()?;
        let cur = self.current_input().ok();
        Ok(match cur.and_then(|c| order.iter().position(|&v| v == c)) {
            Some(i) => order[(i + 1) % order.len()],
            None => order
                .iter()
                .copied()
                .find(|&v| Some(v) != cur)
                .unwrap_or(order[0]),
        })
    }

    /// Resolve `next`/`toggle` or any input token.
    pub fn resolve(&mut self, token: &str) -> Result<u8> {
        match token.to_lowercase().as_str() {
            "next" | "toggle" | "other" => self.next_input(),
            _ => {
                let avail = self.inputs();
                parse_input(token, &avail, &self.config)
            }
        }
    }

    // -- continuous controls (brightness, contrast, volume) -----------------

    /// Whether the monitor advertises a feature. Dell scalers answer reads of
    /// unsupported codes with junk, so trust the capabilities string.
    pub fn supports(&mut self, f: Feature) -> bool {
        self.capabilities(false)
            .map(|c| c.vcp.contains_key(&f.code()))
            .unwrap_or(false)
    }

    pub fn has_volume(&mut self) -> bool {
        self.supports(Feature::Volume)
    }

    fn mute_cache(&self) -> PathBuf {
        self.monitor.cache_file("volume")
    }

    /// Last non-zero volume, used to restore after an emulated mute.
    fn saved_volume(&self) -> Option<u16> {
        fs::read_to_string(self.mute_cache())
            .ok()?
            .trim()
            .parse()
            .ok()
            .filter(|&v| v > 0)
    }

    fn save_volume(&self, level: u16) {
        if level > 0 {
            let _ = fs::create_dir_all(cache_dir());
            let _ = fs::write(self.mute_cache(), level.to_string());
        }
    }

    pub fn level(&mut self, f: Feature) -> Result<Level> {
        if !self.supports(f) {
            return Err(Error::Unsupported(f.code()));
        }
        let v = self.monitor.open()?.get_vcp(f.code())?;
        let max = if v.maximum == 0 { 100 } else { v.maximum };
        let saved = (f == Feature::Volume)
            .then(|| self.saved_volume())
            .flatten();
        Ok(Level {
            feature: f,
            level: v.current.min(max),
            max,
            saved,
        })
    }

    /// Apply a change and return the result. Mute is emulated for volume
    /// (the U4025QW has no VCP 0x8D): it stores the level and sets 0.
    pub fn change_level(&mut self, f: Feature, change: LevelChange) -> Result<Level> {
        let cur = self.level(f)?;
        let restore = || self.saved_volume().unwrap_or(cur.max / 4).max(1);
        let target = match change {
            LevelChange::Set(v) => v.min(cur.max),
            LevelChange::Up(d) => cur.level.saturating_add(d).min(cur.max),
            LevelChange::Down(d) => cur.level.saturating_sub(d),
            LevelChange::Mute | LevelChange::Unmute | LevelChange::ToggleMute
                if f != Feature::Volume =>
            {
                return Err(Error::Protocol(format!("{} has no mute", f.name())));
            }
            LevelChange::Mute => 0,
            LevelChange::Unmute => restore(),
            LevelChange::ToggleMute if cur.level == 0 => restore(),
            LevelChange::ToggleMute => 0,
        };
        if f == Feature::Volume {
            // Remember the level we are leaving so unmute can come back to it.
            self.save_volume(if target == 0 { cur.level } else { target });
        }
        self.monitor.open()?.set_vcp(f.code(), target)?;
        let saved = (f == Feature::Volume)
            .then(|| self.saved_volume())
            .flatten();
        Ok(Level {
            level: target,
            saved,
            ..cur
        })
    }

    /// Write a level without reading first (fades, restores). `value` is
    /// clamped to the advertised range only by the monitor.
    pub fn set_level(&mut self, f: Feature, value: u16) -> Result<()> {
        if !self.supports(f) {
            return Err(Error::Unsupported(f.code()));
        }
        self.monitor.open()?.set_vcp(f.code(), value)
    }

    pub fn volume(&mut self) -> Result<Level> {
        self.level(Feature::Volume)
    }

    pub fn change_volume(&mut self, change: LevelChange) -> Result<Level> {
        self.change_level(Feature::Volume, change)
    }

    // -- picture modes (VCP 0xDC display mode, 0x14 color preset) -------------

    /// The (value, name) pairs the monitor advertises for a mode feature.
    pub fn modes(&mut self, m: ModeFeature) -> Vec<(u8, String)> {
        let vals = self
            .capabilities(false)
            .ok()
            .and_then(|c| c.vcp.get(&m.code()).cloned())
            .unwrap_or_default();
        vals.into_iter().map(|v| (v, m.value_name(v))).collect()
    }

    pub fn mode(&mut self, m: ModeFeature) -> Result<u8> {
        if self.modes(m).is_empty() {
            return Err(Error::Unsupported(m.code()));
        }
        Ok((self.monitor.open()?.get_vcp(m.code())?.current & 0xFF) as u8)
    }

    pub fn set_mode(&mut self, m: ModeFeature, value: u8) -> Result<()> {
        let modes = self.modes(m);
        if !modes.iter().any(|(v, _)| *v == value) {
            let names: Vec<_> = modes.iter().map(|(_, n)| n.as_str()).collect();
            return Err(Error::Protocol(format!(
                "{} 0x{value:02X} not offered by this monitor (has: {})",
                m.name(),
                names.join(", ")
            )));
        }
        self.monitor.open()?.set_vcp(m.code(), value as u16)
    }

    /// Accept a name ("movie", "6500k", "user 1") or a number.
    pub fn parse_mode(&mut self, m: ModeFeature, token: &str) -> Result<u8> {
        if let Some(v) = parse_num(token) {
            return Ok(v);
        }
        let n = norm(token);
        self.modes(m)
            .into_iter()
            .find(|(_, name)| norm(name) == n)
            .map(|(v, _)| v)
            .ok_or_else(|| Error::Protocol(format!("unknown {} '{token}'", m.name())))
    }

    // -- picture-by-picture (VCP 0xE9 layout, 0xE8 second input) -------------

    /// Layouts the monitor advertises, PIP included (see `set_pbp`).
    pub fn pbp_layouts(&mut self) -> Vec<(u8, String)> {
        self.modes(ModeFeature::Pbp)
    }

    pub fn has_pbp(&mut self) -> bool {
        self.pbp_layouts().iter().any(|(v, _)| *v != 0)
    }

    pub fn pbp(&mut self) -> Result<Pbp> {
        if !self.has_pbp() {
            return Err(Error::Unsupported(VCP_PXP_MODE));
        }
        // Right after a layout change the scaler is busy re-syncing and DDC
        // replies come back garbled for a few seconds: be patient.
        let mut last = None;
        for attempt in 0..6 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(700));
            }
            let read = || -> Result<Pbp> {
                let mut d = self.monitor.open()?;
                let layout = (d.get_vcp(VCP_PXP_MODE)?.current & 0xFF) as u8;
                let second = (d.get_vcp(VCP_PXP_INPUT)?.current & 0xFF) as u8;
                let main = (d.get_vcp(VCP_INPUT)?.current & 0xFF) as u8;
                Ok(Pbp {
                    layout,
                    second,
                    main,
                })
            };
            match read() {
                Ok(p) => return Ok(p),
                Err(e @ (Error::Protocol(_) | Error::Io(_))) => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| Error::Protocol("no reply".into())))
    }

    /// Poll a VCP until its low byte reads `want` (the monitor re-modes for
    /// a few seconds, during which reads time out or return stale values).
    fn wait_for(&self, code: u8, want: u8, timeout: Duration) -> Result<bool> {
        let start = Instant::now();
        while start.elapsed() < timeout {
            std::thread::sleep(Duration::from_millis(500));
            if let Ok(v) = self.monitor.open()?.get_vcp(code) {
                if (v.current & 0xFF) as u8 == want {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Set the PBP layout (0 = off). Returns false if the monitor ignored it:
    /// the U4025QW advertises PIP (0x01/0x02) but silently refuses it, and
    /// refuses some layout-to-layout moves (0x22 -> 0x27) that work from off.
    pub fn set_pbp(&mut self, layout: u8) -> Result<bool> {
        let offered = self.pbp_layouts();
        if !offered.iter().any(|(v, _)| *v == layout) {
            let names: Vec<_> = offered.iter().map(|(_, n)| n.as_str()).collect();
            return Err(Error::Protocol(format!(
                "layout 0x{layout:02X} not offered by this monitor (has: {})",
                names.join(", ")
            )));
        }
        let cur = self.pbp()?.layout;
        if cur == layout {
            return Ok(true);
        }
        self.monitor.open()?.set_vcp(VCP_PXP_MODE, layout as u16)?;
        if self.wait_for(VCP_PXP_MODE, layout, Duration::from_secs(6))? {
            return Ok(true);
        }
        if cur != 0 && layout != 0 {
            // Retry by way of off.
            self.monitor.open()?.set_vcp(VCP_PXP_MODE, 0)?;
            self.wait_for(VCP_PXP_MODE, 0, Duration::from_secs(6))?;
            self.monitor.open()?.set_vcp(VCP_PXP_MODE, layout as u16)?;
            return self.wait_for(VCP_PXP_MODE, layout, Duration::from_secs(6));
        }
        Ok(false)
    }

    /// `set_pbp` plus putting the desktop's display arrangement back
    /// afterwards (COSMIC; see `layout`). Returns (accepted, note).
    pub fn change_pbp(&mut self, layout: u8) -> Result<(bool, Option<String>)> {
        let was_off = !self.pbp()?.on();
        let guard = if self.config.restore_layout.unwrap_or(true) && self.affects_this_machine() {
            crate::layout::begin(&self.monitor.id(), &self.monitor.connector, was_off)
        } else {
            None
        };
        let ok = self.set_pbp(layout)?;
        let note = match guard {
            Some(g) if ok => g.finish(layout == 0),
            _ => None,
        };
        Ok((ok, note))
    }

    /// Whether this computer's link is involved (the monitor is lit by it as
    /// the main or second input), i.e. whether PBP re-modes our display.
    fn affects_this_machine(&mut self) -> bool {
        let Some(local) = self.local_input() else {
            return true;
        };
        match self.pbp() {
            Ok(p) => p.main == local || p.second == local,
            Err(_) => true,
        }
    }

    /// Choose what the second PBP window shows. It can't be the main input.
    pub fn set_pbp_input(&mut self, input: u8) -> Result<()> {
        let main = self.current_input()?;
        if input == main {
            return Err(Error::Protocol(format!(
                "{} is already the main input; pick a different one for the second window",
                self.label(input)
            )));
        }
        if !self.inputs().contains(&input) {
            return Err(Error::UnknownInput(format!("0x{input:02X}")));
        }
        self.monitor.open()?.set_vcp(VCP_PXP_INPUT, input as u16)?;
        if !self.wait_for(VCP_PXP_INPUT, input, Duration::from_secs(4))? {
            return Err(Error::Protocol(format!(
                "monitor didn't accept {} as the second input",
                self.label(input)
            )));
        }
        Ok(())
    }

    /// `on` / `off` / `50/50` / `80/20` / a layout name / a number.
    pub fn parse_pbp(&mut self, token: &str) -> Result<u8> {
        let t = token.trim().to_lowercase().replace([' ', '-', ':'], "");
        let alias = match t.as_str() {
            "off" | "none" | "0" => Some(0x00),
            "on" | "50/50" | "5050" | "split" | "sidebyside" => Some(0x24),
            "80/20" | "8020" => Some(0x28),
            "75/25" | "7525" => Some(0x2A),
            "25/75" | "2575" => Some(0x29),
            "20/80" | "2080" => Some(0x27),
            "pip" | "pipsmall" => Some(0x01),
            "piplarge" => Some(0x02),
            _ => None,
        };
        match alias {
            Some(v) => Ok(v),
            None => self.parse_mode(ModeFeature::Pbp, token),
        }
    }

    // -- which input is this machine? -----------------------------------------

    /// The input this computer is plugged into: `local_input` from the config,
    /// else derived from the DRM connector (HDMI-A-2 -> HDMI-2). A DP
    /// connector can be a DP cable or USB-C alt mode, so it is only trusted
    /// when the monitor offers exactly one of those.
    pub fn local_input(&mut self) -> Option<u8> {
        let avail = self.inputs();
        if let Some(t) = self.config.local_input.clone() {
            return parse_input(&t, &avail, &self.config).ok();
        }
        let conn = self.monitor.connector.to_uppercase();
        let idx: u8 = conn
            .rsplit('-')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(1);
        if conn.starts_with("HDMI") {
            let v = 0x10 + idx.clamp(1, 2);
            return avail.contains(&v).then_some(v).or(Some(0x11));
        }
        if conn.starts_with("DP") {
            return dp_local_input(&self.monitor.adapter_name(), &avail);
        }
        None
    }
}

/// Which monitor input a DisplayPort connector is on. Intel names the AUX
/// channel of a USB-C/Thunderbolt port "AUX USBC1/DDI TC1/PHY TC1", which
/// points at the monitor's one USB-C/Thunderbolt input. Without that evidence
/// only an unambiguous answer counts: guessing wrong would send audio away and
/// skip dimming while the monitor is showing this computer.
pub(crate) fn dp_local_input(adapter: &str, avail: &[u8]) -> Option<u8> {
    let unique = |set: &[u8]| {
        let v: Vec<u8> = avail.iter().copied().filter(|x| set.contains(x)).collect();
        (v.len() == 1).then(|| v[0])
    };
    let a = adapter.to_uppercase();
    if a.contains("USBC") || a.contains("DDI TC") {
        if let Some(v) = unique(&[0x19, 0x1B, 0x13]) {
            return Some(v);
        }
    }
    unique(&[0x0F, 0x10, 0x13, 0x19, 0x1B])
}

fn parse_num(t: &str) -> Option<u8> {
    let t = t.trim();
    match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(h) => u8::from_str_radix(h, 16).ok(),
        None => t.parse().ok(),
    }
}

/// Continuous VCP controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Feature {
    Brightness,
    Contrast,
    Volume,
}

impl Feature {
    pub const ALL: [Feature; 3] = [Feature::Brightness, Feature::Contrast, Feature::Volume];

    pub fn code(self) -> u8 {
        match self {
            Feature::Brightness => 0x10,
            Feature::Contrast => 0x12,
            Feature::Volume => 0x62,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Feature::Brightness => "brightness",
            Feature::Contrast => "contrast",
            Feature::Volume => "volume",
        }
    }
}

/// Enumerated VCP controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModeFeature {
    /// VCP 0xDC: Dell's preset modes (Standard / Movie / Game on the U4025QW).
    DisplayMode,
    /// VCP 0x14: color temperature / user color presets.
    ColorPreset,
    /// VCP 0xE9 (Dell): picture-by-picture / picture-in-picture layout.
    Pbp,
}

impl ModeFeature {
    pub fn code(self) -> u8 {
        match self {
            ModeFeature::DisplayMode => 0xDC,
            ModeFeature::ColorPreset => 0x14,
            ModeFeature::Pbp => VCP_PXP_MODE,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            ModeFeature::DisplayMode => "display mode",
            ModeFeature::ColorPreset => "color preset",
            ModeFeature::Pbp => "PBP layout",
        }
    }
    /// MCCS 2.2 value names.
    pub fn value_name(self, v: u8) -> String {
        let n = match (self, v) {
            (ModeFeature::DisplayMode, 0x00) => "Standard",
            (ModeFeature::DisplayMode, 0x01) => "Productivity",
            (ModeFeature::DisplayMode, 0x02) => "Mixed",
            (ModeFeature::DisplayMode, 0x03) => "Movie",
            (ModeFeature::DisplayMode, 0x04) => "User",
            (ModeFeature::DisplayMode, 0x05) => "Game",
            (ModeFeature::DisplayMode, 0x06) => "Sports",
            (ModeFeature::DisplayMode, 0x07) => "Professional",
            (ModeFeature::ColorPreset, 0x01) => "sRGB",
            (ModeFeature::ColorPreset, 0x02) => "Native",
            (ModeFeature::ColorPreset, 0x03) => "4000K",
            (ModeFeature::ColorPreset, 0x04) => "5000K",
            (ModeFeature::ColorPreset, 0x05) => "6500K",
            (ModeFeature::ColorPreset, 0x06) => "7500K",
            (ModeFeature::ColorPreset, 0x07) => "8200K",
            (ModeFeature::ColorPreset, 0x08) => "9300K",
            (ModeFeature::ColorPreset, 0x09) => "10000K",
            (ModeFeature::ColorPreset, 0x0A) => "11500K",
            (ModeFeature::ColorPreset, 0x0B) => "User 1",
            (ModeFeature::ColorPreset, 0x0C) => "User 2",
            (ModeFeature::ColorPreset, 0x0D) => "User 3",
            // Dell PxP, from U4025QW measurements: the main input's width
            // share is what the link re-modes to (5120 wide panel).
            (ModeFeature::Pbp, 0x00) => "Off",
            (ModeFeature::Pbp, 0x01) => "PIP small",
            (ModeFeature::Pbp, 0x02) => "PIP large",
            (ModeFeature::Pbp, 0x21) => "Multi-window A",
            (ModeFeature::Pbp, 0x22) => "Multi-window B",
            (ModeFeature::Pbp, 0x24) => "50/50",
            (ModeFeature::Pbp, 0x27) => "20/80",
            (ModeFeature::Pbp, 0x28) => "80/20",
            (ModeFeature::Pbp, 0x29) => "25/75",
            (ModeFeature::Pbp, 0x2A) => "75/25",
            _ => return format!("0x{v:02X}"),
        };
        n.to_string()
    }
}

/// Dell picture-by-picture: 0xE9 layout (0 = off).
pub const VCP_PXP_MODE: u8 = 0xE9;
/// Dell picture-by-picture: 0xE8 input shown in the second window.
pub const VCP_PXP_INPUT: u8 = 0xE8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pbp {
    pub layout: u8,
    /// Input in the second window.
    pub second: u8,
    /// Main (left) window: the regular input, which the KVM's USB follows.
    pub main: u8,
}

impl Pbp {
    pub fn on(&self) -> bool {
        self.layout != 0
    }
}

/// The value of a continuous control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    pub feature: Feature,
    pub level: u16,
    pub max: u16,
    /// Volume only: the level that unmute would restore.
    pub saved: Option<u16>,
}

pub type Volume = Level;

impl Level {
    pub fn muted(&self) -> bool {
        self.feature == Feature::Volume && self.level == 0
    }
    pub fn percent(&self) -> u16 {
        (self.level as u32 * 100 / self.max.max(1) as u32) as u16
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelChange {
    Set(u16),
    Up(u16),
    Down(u16),
    Mute,
    Unmute,
    ToggleMute,
}

pub type VolumeChange = LevelChange;

/// `30`, `30%`, `+5`, `-5`, `mute`, `unmute`, `toggle`.
pub fn parse_level(s: &str) -> Result<LevelChange> {
    let t = s.trim().to_lowercase();
    let bad = || {
        Error::Protocol(format!(
            "bad value '{s}' (use 0-100, +N, -N, mute, unmute, toggle)"
        ))
    };
    Ok(match t.as_str() {
        "mute" | "off" => LevelChange::Mute,
        "unmute" | "on" => LevelChange::Unmute,
        "toggle" => LevelChange::ToggleMute,
        _ if t.starts_with('+') => LevelChange::Up(t[1..].parse().map_err(|_| bad())?),
        _ if t.starts_with('-') => LevelChange::Down(t[1..].parse().map_err(|_| bad())?),
        _ => LevelChange::Set(t.trim_end_matches('%').parse().map_err(|_| bad())?),
    })
}

pub fn parse_volume(s: &str) -> Result<LevelChange> {
    parse_level(s)
}
