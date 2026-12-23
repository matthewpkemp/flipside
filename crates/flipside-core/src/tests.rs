//! Hardware-free tests: a fake U4025QW speaking DDC/CI behind the I2cBus trait.

use std::collections::HashMap;
use std::io;

use crate::ddc::{xor, Ddc, I2cBus};
use crate::kvm::{parse_input, Config};
use crate::monitor::{Capabilities, Edid};
use crate::Error;

pub const U4025QW_CAPS: &str =
    "(prot(monitor)type(LCD)model(U4025QW)cmds(01 02 03 07 0C E3 F3)vcp(02 04 05 08 10 12 \
14(01 04 05 06 08 09 0B 0C) 16 18 1A 52 60(19 0F 11 ) 62 66(00F2) 67 68 87 AC AE B2 B6 \
C6 C8 C9 CA CC(02 0A 03 04 08 09 0D 06 ) D6(01 04 05) DC(00 03 05 ) DF E0 E1 E2(00 02 04 \
0C 0D 0F 10 11 13 0B 1A 1B 3D 14 27 23 24 3A ) E4(00 01) E5 E7(02 03) E8 E9(00 01 02 21 \
22 24 27 28 29 2A ) EA(FE FC ) F0(09 0A A1 31 32 34 36 ) EE EF(00 01 0F) F1 F2 FD)\
mswhql(1)asset_eep(40)mccs_ver(2.1))";

fn frame(body: &[u8]) -> Vec<u8> {
    let mut m = vec![0x6E, 0x80 | body.len() as u8];
    m.extend_from_slice(body);
    m.push(xor(&m, 0x50));
    m
}

#[derive(Default)]
struct FakeMonitor {
    vcp: HashMap<u8, u16>,
    pending: Vec<u8>,
    glitches: u32,
    timeouts: u32,
}

impl FakeMonitor {
    fn new() -> Self {
        let mut f = Self::default();
        f.vcp.insert(0x60, 0x1111);
        f.vcp.insert(0x10, 75);
        f
    }
}

impl I2cBus for FakeMonitor {
    fn set_address(&mut self, _addr: u16) -> io::Result<()> {
        Ok(())
    }
    fn write_bytes(&mut self, d: &[u8]) -> io::Result<()> {
        if self.timeouts > 0 {
            self.timeouts -= 1;
            return Err(io::Error::from_raw_os_error(libc::ETIMEDOUT));
        }
        assert_eq!(d[0], 0x51);
        assert_eq!(
            xor(&d[..d.len() - 1], 0x6E),
            *d.last().unwrap(),
            "host checksum"
        );
        let p = &d[2..2 + (d[1] & 0x7F) as usize];
        match p[0] {
            0x01 => {
                let code = p[1];
                self.pending = match self.vcp.get(&code) {
                    Some(&v) => frame(&[0x02, 0, code, 0, 0xFF, 0xFF, (v >> 8) as u8, v as u8]),
                    None => frame(&[0x02, 1, code, 0, 0, 0, 0, 0]),
                };
            }
            0x03 => {
                self.vcp.insert(p[1], u16::from_be_bytes([p[2], p[3]]));
            }
            0xF3 => {
                let off = u16::from_be_bytes([p[1], p[2]]) as usize;
                let caps = U4025QW_CAPS.as_bytes();
                let chunk = &caps[off.min(caps.len())..(off + 32).min(caps.len())];
                let mut body = vec![0xE3, p[1], p[2]];
                body.extend_from_slice(chunk);
                self.pending = frame(&body);
            }
            _ => panic!("unexpected opcode"),
        }
        Ok(())
    }
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        buf.fill(0);
        if self.glitches > 0 {
            self.glitches -= 1;
            buf[0] = 0x6E; // missing length flag, like a real mid-switch glitch
            return Ok(buf.len());
        }
        let n = self.pending.len().min(buf.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        Ok(buf.len())
    }
}

fn ddc() -> Ddc<FakeMonitor> {
    Ddc::new(FakeMonitor::new()).without_delays()
}

#[test]
fn get_and_set_vcp() {
    let mut d = ddc();
    assert_eq!(d.get_vcp(0x60).unwrap().current & 0xFF, 0x11);
    d.set_vcp(0x60, 0x19).unwrap();
    assert_eq!(d.get_vcp(0x60).unwrap().current, 0x19);
}

#[test]
fn unsupported_feature() {
    assert!(matches!(ddc().get_vcp(0x42), Err(Error::Unsupported(0x42))));
}

#[test]
fn retries_glitches_and_timeouts() {
    let mut f = FakeMonitor::new();
    f.glitches = 2;
    f.timeouts = 1;
    let mut d = Ddc::new(f).without_delays();
    assert_eq!(d.get_vcp(0x10).unwrap().current, 75);
}

#[test]
fn reads_capabilities() {
    assert_eq!(ddc().capabilities().unwrap(), U4025QW_CAPS);
}

#[test]
fn parses_capabilities() {
    let c = Capabilities::parse(U4025QW_CAPS);
    assert_eq!(c.model, "U4025QW");
    assert_eq!(c.mccs_version, "2.1");
    assert_eq!(c.inputs(), &[0x19, 0x0F, 0x11]);
    assert_eq!(c.vcp[&0xE7], vec![0x02, 0x03]);
    assert_eq!(c.vcp[&0x66], vec![0x00, 0xF2]);
    assert!(c.vcp.contains_key(&0xFD));
}

#[test]
fn parses_inputs() {
    let avail = [0x19, 0x0F, 0x11];
    let cfg = Config::default();
    assert_eq!(parse_input("hdmi", &avail, &cfg).unwrap(), 0x11);
    assert_eq!(parse_input("DP", &avail, &cfg).unwrap(), 0x0F);
    assert_eq!(parse_input("usb-c", &avail, &cfg).unwrap(), 0x19);
    assert_eq!(parse_input("tb", &avail, &cfg).unwrap(), 0x19);
    assert_eq!(parse_input("usb-c", &[0x1B, 0x11], &cfg).unwrap(), 0x1B);
    assert_eq!(parse_input("0x1b", &avail, &cfg).unwrap(), 0x1B);
    assert_eq!(parse_input("17", &avail, &cfg).unwrap(), 0x11);
    let mut cfg = Config::default();
    cfg.labels.insert("Thunderbolt".into(), "Mac".into());
    assert_eq!(parse_input("mac", &avail, &cfg).unwrap(), 0x19);
    assert!(parse_input("vga9", &avail, &cfg).is_err());
}

#[test]
fn parses_config() {
    let c: Config = toml::from_str(
        "monitor = \"ABC1234\"\ncycle = [\"HDMI-1\", \"Thunderbolt\"]\n[labels]\n\"HDMI-1\" = \"Linux\"\n",
    )
    .unwrap();
    assert_eq!(c.monitor.as_deref(), Some("ABC1234"));
    assert_eq!(c.cycle.len(), 2);
    assert_eq!(c.labels["HDMI-1"], "Linux");
}

#[test]
fn parses_live_edid_if_present() {
    let Ok(dir) = std::fs::read_dir("/sys/class/drm") else {
        return;
    };
    for e in dir.flatten() {
        if let Ok(raw) = std::fs::read(e.path().join("edid")) {
            if raw.len() >= 128 {
                assert_eq!(Edid::parse(&raw).unwrap().manufacturer.len(), 3);
            }
        }
    }
}

#[test]
fn parses_volume_args() {
    use crate::kvm::{parse_volume, LevelChange::*};
    assert_eq!(parse_volume("30").unwrap(), Set(30));
    assert_eq!(parse_volume("30%").unwrap(), Set(30));
    assert_eq!(parse_volume("+5").unwrap(), Up(5));
    assert_eq!(parse_volume("-10").unwrap(), Down(10));
    assert_eq!(parse_volume("mute").unwrap(), Mute);
    assert_eq!(parse_volume("Toggle").unwrap(), ToggleMute);
    assert!(parse_volume("loud").is_err());
    assert!(parse_volume("+x").is_err());
}

#[test]
fn volume_is_advertised_in_caps() {
    let c = Capabilities::parse(U4025QW_CAPS);
    assert!(c.vcp.contains_key(&crate::VCP_VOLUME));
}

#[test]
fn local_input_from_connector() {
    use crate::kvm::Kvm;
    use crate::monitor::Monitor;
    let caps = Capabilities::parse(U4025QW_CAPS);
    // A bus number with no sysfs entry, so the test never reads real hardware.
    let mon = |c: &str| Monitor {
        bus: 99_999,
        connector: c.into(),
        edid: Edid::default(),
    };
    let mut k = Kvm::new(mon("HDMI-A-1"), Config::default()).with_capabilities(caps.clone());
    assert_eq!(k.local_input(), Some(0x11));
    // DP is ambiguous on the U4025QW (DP-1 and Thunderbolt both carry DP).
    let mut k = Kvm::new(mon("DP-1"), Config::default()).with_capabilities(caps.clone());
    assert_eq!(k.local_input(), None);
    let cfg = Config {
        local_input: Some("tb".into()),
        ..Default::default()
    };
    let mut k = Kvm::new(mon("DP-1"), cfg).with_capabilities(caps);
    assert_eq!(k.local_input(), Some(0x19));
}

#[test]
fn mode_names_from_caps() {
    use crate::kvm::{Kvm, ModeFeature};
    use crate::monitor::Monitor;
    let mon = Monitor {
        bus: 11,
        connector: "HDMI-A-1".into(),
        edid: Edid::default(),
    };
    let mut k =
        Kvm::new(mon, Config::default()).with_capabilities(Capabilities::parse(U4025QW_CAPS));
    let dm: Vec<String> = k
        .modes(ModeFeature::DisplayMode)
        .into_iter()
        .map(|(_, n)| n)
        .collect();
    assert_eq!(dm, ["Standard", "Movie", "Game"]);
    assert_eq!(
        k.parse_mode(ModeFeature::DisplayMode, "movie").unwrap(),
        0x03
    );
    assert_eq!(
        k.parse_mode(ModeFeature::ColorPreset, "6500K").unwrap(),
        0x05
    );
    assert_eq!(
        k.parse_mode(ModeFeature::ColorPreset, "user 1").unwrap(),
        0x0B
    );
    assert!(k.parse_mode(ModeFeature::DisplayMode, "sports").is_err());
}

#[test]
fn pbp_layouts_and_aliases() {
    use crate::kvm::Kvm;
    use crate::monitor::Monitor;
    let mon = Monitor {
        bus: 11,
        connector: "HDMI-A-1".into(),
        edid: Edid::default(),
    };
    let mut k =
        Kvm::new(mon, Config::default()).with_capabilities(Capabilities::parse(U4025QW_CAPS));
    assert!(k.has_pbp());
    let names: Vec<String> = k.pbp_layouts().into_iter().map(|(_, n)| n).collect();
    assert_eq!(names[0], "Off");
    assert!(names.contains(&"80/20".to_string()));
    assert_eq!(k.parse_pbp("on").unwrap(), 0x24);
    assert_eq!(k.parse_pbp("off").unwrap(), 0x00);
    assert_eq!(k.parse_pbp("75/25").unwrap(), 0x2A);
    assert_eq!(k.parse_pbp("multi-window b").unwrap(), 0x22);
    assert_eq!(k.parse_pbp("0x29").unwrap(), 0x29);
    assert!(k.parse_pbp("diagonal").is_err());
}

/// A minimal 128-byte EDID with the given model and serial descriptors.
fn edid_with(model: &[u8], serial: &[u8]) -> Vec<u8> {
    let mut d = vec![0u8; 128];
    d[..8].copy_from_slice(&[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
    d[8..10].copy_from_slice(&[0x10, 0xAC]); // "DEL"
    for (blk, tag, text) in [(54, 0xFC, model), (72, 0xFF, serial)] {
        d[blk + 3] = tag;
        let n = text.len().min(13);
        d[blk + 5..blk + 5 + n].copy_from_slice(&text[..n]);
    }
    d
}

#[test]
fn edid_text_is_printable_ascii() {
    let e = Edid::parse(&edid_with(b"DELL\x1b[2J U40", b"AB\x07C\xff123")).unwrap();
    assert_eq!(e.manufacturer, "DEL");
    assert_eq!(e.model, "DELL[2J U40");
    assert_eq!(e.serial, "ABC123");
}

#[test]
fn cache_file_names_are_safe() {
    use crate::monitor::file_safe;
    assert_eq!(file_safe("J7NQ-HJ4_1"), "J7NQ-HJ4_1");
    assert_eq!(file_safe("../../.bashrc"), "_______bashrc");
    assert_eq!(file_safe("a/b c"), "a_b_c");
}

#[test]
fn usb_c_port_picks_the_thunderbolt_input() {
    use crate::kvm::dp_local_input;
    let caps = Capabilities::parse(U4025QW_CAPS);
    let inputs = caps.inputs(); // Thunderbolt 0x19, DisplayPort 0x0F, HDMI 0x11
    assert_eq!(
        dp_local_input("AUX USBC1/DDI TC1/PHY TC1", inputs),
        Some(0x19)
    );
    // No USB-C evidence (native DP, AMD, NVIDIA, unknown): DP and Thunderbolt
    // are both possible, so don't guess.
    assert_eq!(dp_local_input("AUX B/DDI B/PHY B", inputs), None);
    assert_eq!(dp_local_input("AMDGPU DM aux hw bus 2", inputs), None);
    assert_eq!(dp_local_input("", inputs), None);
    // A monitor with a single DP-type input is unambiguous either way.
    assert_eq!(dp_local_input("", &[0x0F, 0x11]), Some(0x0F));
}
