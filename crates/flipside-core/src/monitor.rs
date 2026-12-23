//! Monitor discovery (DRM connector → i2c bus), EDID and MCCS capability parsing.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::ddc::Ddc;
use crate::Result;

pub const VCP_INPUT: u8 = 0x60;
pub const VCP_VOLUME: u8 = 0x62;

/// MCCS input source values, plus the ones Dell scalers use for USB-C/TB.
pub fn input_name(v: u8) -> String {
    match v {
        0x01 => "VGA-1",
        0x02 => "VGA-2",
        0x03 => "DVI-1",
        0x04 => "DVI-2",
        0x05 => "Composite-1",
        0x06 => "Composite-2",
        0x07 => "S-Video-1",
        0x08 => "S-Video-2",
        0x0C => "Component-1",
        0x0D => "Component-2",
        0x0E => "Component-3",
        0x0F => "DisplayPort-1",
        0x10 => "DisplayPort-2",
        0x11 => "HDMI-1",
        0x12 => "HDMI-2",
        0x13 => "USB-C-3",     // Dell (some models)
        0x19 => "Thunderbolt", // Dell: TB4 / USB-C upstream (U4025QW, U3224KB…)
        0x1B => "USB-C",       // Dell: USB-C upstream (U27/U34 series)
        _ => return format!("Input-0x{v:02X}"),
    }
    .to_string()
}

pub const KNOWN_INPUTS: &[u8] = &[
    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x0C, 0x0D, 0x0E, 0x0F, 0x10, 0x11, 0x12, 0x13,
    0x19, 0x1B,
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Edid {
    pub manufacturer: String,
    pub product_code: u16,
    pub serial: String,
    pub model: String,
}

impl Edid {
    pub fn parse(d: &[u8]) -> Option<Self> {
        if d.len() < 128 || d[..8] != [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0] {
            return None;
        }
        let m = u16::from_be_bytes([d[8], d[9]]);
        let manufacturer = [10u16, 5, 0]
            .iter()
            .map(|s| (((m >> s) & 0x1F) as u8 + 64) as char)
            .collect();
        let mut e = Edid {
            manufacturer,
            product_code: u16::from_le_bytes([d[10], d[11]]),
            ..Default::default()
        };
        for blk in d[54..126].chunks(18) {
            if blk[0] == 0 && blk[1] == 0 {
                let raw = &blk[5..18];
                let end = raw.iter().position(|&b| b == b'\n').unwrap_or(raw.len());
                // EDID text comes from the monitor: keep printable ASCII only, so
                // it can't smuggle terminal escape sequences into our output.
                let text: String = raw[..end]
                    .iter()
                    .filter(|b| b.is_ascii_graphic() || **b == b' ')
                    .map(|&b| b as char)
                    .collect();
                let text = text.trim().to_string();
                match blk[3] {
                    0xFC => e.model = text,
                    0xFF => e.serial = text,
                    _ => {}
                }
            }
        }
        Some(e)
    }
}

/// Parsed MCCS capability string.
#[derive(Debug, Clone, Default)]
pub struct Capabilities {
    pub raw: String,
    pub model: String,
    pub mccs_version: String,
    pub vcp: BTreeMap<u8, Vec<u8>>,
}

fn section<'a>(raw: &'a str, key: &str) -> Option<&'a str> {
    let start = raw.find(&format!("{key}("))? + key.len() + 1;
    let mut depth = 1;
    for (i, ch) in raw[start..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&raw[start..start + i]);
                }
            }
            _ => {}
        }
    }
    None
}

fn hex_pairs(s: &str) -> Vec<u8> {
    let h: Vec<u8> = s.bytes().filter(u8::is_ascii_hexdigit).collect();
    h.as_chunks::<2>()
        .0
        .iter()
        .filter_map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok())
        .collect()
}

impl Capabilities {
    pub fn parse(raw: &str) -> Self {
        let mut c = Capabilities {
            raw: raw.to_string(),
            ..Default::default()
        };
        c.model = section(raw, "model").unwrap_or_default().to_string();
        c.mccs_version = section(raw, "mccs_ver").unwrap_or_default().to_string();
        if let Some(v) = section(raw, "vcp") {
            let b = v.as_bytes();
            let mut i = 0;
            let mut last: Option<u8> = None;
            while i < b.len() {
                if b[i] == b'(' {
                    let mut depth = 1;
                    let mut j = i + 1;
                    while j < b.len() && depth > 0 {
                        depth += match b[j] {
                            b'(' => 1,
                            b')' => -1,
                            _ => 0,
                        };
                        j += 1;
                    }
                    if let Some(code) = last {
                        // Values are 2-hex-digit tokens separated by spaces.
                        let inner = &v[i + 1..j.saturating_sub(1)];
                        let vals = inner.split_whitespace().flat_map(hex_pairs).collect();
                        c.vcp.insert(code, vals);
                    }
                    i = j;
                } else if i + 1 < b.len()
                    && b[i].is_ascii_hexdigit()
                    && b[i + 1].is_ascii_hexdigit()
                {
                    let code = u8::from_str_radix(&v[i..i + 2], 16).unwrap();
                    c.vcp.entry(code).or_default();
                    last = Some(code);
                    i += 2;
                } else {
                    i += 1;
                }
            }
        }
        c
    }

    pub fn inputs(&self) -> &[u8] {
        self.vcp.get(&VCP_INPUT).map(Vec::as_slice).unwrap_or(&[])
    }
}

#[derive(Debug, Clone)]
pub struct Monitor {
    pub bus: u32,
    pub connector: String,
    pub edid: Edid,
}

impl Monitor {
    pub fn is_dell(&self) -> bool {
        self.edid.manufacturer == "DEL"
    }
    pub fn name(&self) -> String {
        if self.edid.model.is_empty() {
            format!("{} {:04X}", self.edid.manufacturer, self.edid.product_code)
        } else {
            self.edid.model.clone()
        }
    }
    pub fn id(&self) -> String {
        if self.edid.serial.is_empty() {
            format!("bus{}", self.bus)
        } else {
            self.edid.serial.clone()
        }
    }
    /// This monitor's file in the cache directory. The serial comes from the
    /// monitor's EDID, so it's reduced to characters that are safe in a file name.
    pub fn cache_file(&self, ext: &str) -> PathBuf {
        crate::kvm::cache_dir().join(format!("{}.{ext}", file_safe(&self.id())))
    }
    /// The kernel's name for this monitor's i2c adapter, e.g.
    /// "AUX USBC1/DDI TC1/PHY TC1" or "i915 gmbus tc3".
    pub fn adapter_name(&self) -> String {
        fs::read_to_string(format!("/sys/bus/i2c/devices/i2c-{}/name", self.bus))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }
    pub fn open(&self) -> Result<Ddc> {
        Ddc::open_bus(self.bus)
    }
}

impl std::fmt::Display for Monitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} [{}] on {} (/dev/i2c-{})",
            self.name(),
            self.id(),
            self.connector,
            self.bus
        )
    }
}

/// Letters, digits, `-` and `_` kept; everything else becomes `_`.
pub(crate) fn file_safe(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Whether an i2c adapter belongs to a display controller (a PCI device of
/// class 0x03xxxx). Nothing else is ever opened: the motherboard SMBus carries
/// the RAM's SPD EEPROMs at address 0x50, the same address as a monitor's EDID.
fn is_display_adapter(bus: u32) -> bool {
    let Ok(mut p) = fs::canonicalize(format!("/sys/bus/i2c/devices/i2c-{bus}")) else {
        return false;
    };
    while p.pop() && p.starts_with("/sys/devices") {
        if let Ok(class) = fs::read_to_string(p.join("class")) {
            return class.trim().starts_with("0x03");
        }
    }
    false
}

fn bus_from_link(p: &Path) -> Option<u32> {
    let real = fs::canonicalize(p).ok()?;
    real.file_name()?
        .to_str()?
        .strip_prefix("i2c-")?
        .parse()
        .ok()
}

fn connector_monitors() -> Vec<Monitor> {
    let mut out = Vec::new();
    let Ok(dir) = fs::read_dir("/sys/class/drm") else {
        return out;
    };
    let mut conns: Vec<_> = dir.flatten().map(|e| e.path()).collect();
    conns.sort();
    for conn in conns {
        let Some(fname) = conn.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        let Some((card, connector)) = fname.split_once('-') else {
            continue;
        };
        if !card.starts_with("card") {
            continue;
        }
        if fs::read_to_string(conn.join("status"))
            .map(|s| s.trim() != "connected")
            .unwrap_or(true)
        {
            continue;
        }
        let Some(edid) = fs::read(conn.join("edid"))
            .ok()
            .and_then(|d| Edid::parse(&d))
        else {
            continue;
        };
        let bus = bus_from_link(&conn.join("ddc")).or_else(|| {
            // DP connectors on some drivers expose the AUX adapter as a child dir.
            fs::read_dir(&conn)
                .ok()?
                .flatten()
                .find_map(|e| e.file_name().to_str()?.strip_prefix("i2c-")?.parse().ok())
        });
        if let Some(bus) = bus {
            out.push(Monitor {
                bus,
                connector: connector.to_string(),
                edid,
            });
        }
    }
    out
}

/// Fallback: probe display-controller i2c adapters for an EDID (MST hubs, docks).
fn scan_buses(known: &[u32]) -> Vec<Monitor> {
    let mut out = Vec::new();
    let Ok(dir) = fs::read_dir("/dev") else {
        return out;
    };
    let mut buses: Vec<u32> = dir
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_prefix("i2c-")?.parse().ok())
        .filter(|b| !known.contains(b))
        .collect();
    buses.sort();
    for bus in buses {
        let name =
            fs::read_to_string(format!("/sys/bus/i2c/devices/i2c-{bus}/name")).unwrap_or_default();
        if !is_display_adapter(bus) {
            continue;
        }
        let Ok(mut d) = Ddc::open_bus(bus) else {
            continue;
        };
        if let Some(edid) = d.read_edid().ok().and_then(|e| Edid::parse(&e)) {
            out.push(Monitor {
                bus,
                connector: name.trim().to_string(),
                edid,
            });
        }
    }
    out
}

/// All connected monitors that have a DDC bus, connector-attached first.
pub fn discover() -> Vec<Monitor> {
    let mut mons = connector_monitors();
    let known: Vec<u32> = mons.iter().map(|m| m.bus).collect();
    mons.extend(scan_buses(&known));
    mons
}
