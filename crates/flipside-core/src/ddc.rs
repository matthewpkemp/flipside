//! Minimal DDC/CI (VESA MCCS) over Linux `i2c-dev`.
//!
//! Talks to `/dev/i2c-N` directly with the `I2C_SLAVE` ioctl, as ddcutil does.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

use crate::{Error, Result};

const I2C_SLAVE: libc::c_ulong = 0x0703;
const DDC_ADDR: u16 = 0x37;
const EDID_ADDR: u16 = 0x50;
const HOST_ADDR: u8 = 0x51;
const DISPLAY_ADDR: u8 = 0x6E;

const OP_GET_VCP: u8 = 0x01;
const OP_GET_VCP_REPLY: u8 = 0x02;
const OP_SET_VCP: u8 = 0x03;
const OP_CAPS: u8 = 0xF3;
const OP_CAPS_REPLY: u8 = 0xE3;

const RETRIES: u32 = 4;
// Spec says 40/50ms; Dell scalers are happier with a little more.
const WRITE_READ_DELAY: Duration = Duration::from_millis(50);
const SET_DELAY: Duration = Duration::from_millis(60);

/// A VCP feature value as reported by the monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VcpValue {
    pub code: u8,
    pub current: u16,
    pub maximum: u16,
    /// 0 = set parameter, 1 = momentary
    pub kind: u8,
}

impl std::fmt::Display for VcpValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "VCP 0x{:02X}: current=0x{:04X} max=0x{:04X}",
            self.code, self.current, self.maximum
        )
    }
}

pub(crate) fn xor(data: &[u8], init: u8) -> u8 {
    data.iter().fold(init, |c, b| c ^ b)
}

/// Transport abstraction so the protocol can be unit-tested without hardware.
pub trait I2cBus {
    fn set_address(&mut self, addr: u16) -> io::Result<()>;
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<()>;
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize>;
}

/// A real `/dev/i2c-N` device.
pub struct LinuxI2c {
    file: File,
}

impl LinuxI2c {
    pub fn open(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied => Error::Permission(path.to_path_buf()),
                io::ErrorKind::NotFound => Error::NoDevice(path.to_path_buf()),
                _ => Error::Io(e),
            })?;
        Ok(Self { file })
    }
}

impl I2cBus for LinuxI2c {
    fn set_address(&mut self, addr: u16) -> io::Result<()> {
        // SAFETY: plain ioctl on an fd we own, integer argument.
        let r =
            unsafe { libc::ioctl(self.file.as_raw_fd(), I2C_SLAVE as _, addr as libc::c_ulong) };
        if r < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    fn write_bytes(&mut self, data: &[u8]) -> io::Result<()> {
        self.file.write_all(data)
    }
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

fn transient(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::EIO | libc::ENXIO | libc::EREMOTEIO | libc::EAGAIN | libc::ETIMEDOUT)
    )
}

/// A DDC/CI channel to one monitor.
pub struct Ddc<B: I2cBus = LinuxI2c> {
    bus: B,
    delay: bool,
}

impl Ddc<LinuxI2c> {
    pub fn open_bus(bus: u32) -> Result<Self> {
        Self::open_path(&PathBuf::from(format!("/dev/i2c-{bus}")))
    }
    pub fn open_path(path: &Path) -> Result<Self> {
        Ok(Self::new(LinuxI2c::open(path)?))
    }
}

impl<B: I2cBus> Ddc<B> {
    pub fn new(bus: B) -> Self {
        Self { bus, delay: true }
    }

    /// Disable sleeps (tests).
    pub fn without_delays(mut self) -> Self {
        self.delay = false;
        self
    }

    fn pause(&self, d: Duration) {
        if self.delay {
            sleep(d);
        }
    }

    fn write_msg(&mut self, payload: &[u8]) -> io::Result<()> {
        self.bus.set_address(DDC_ADDR)?;
        let mut msg = Vec::with_capacity(payload.len() + 3);
        msg.push(HOST_ADDR);
        msg.push(0x80 | payload.len() as u8);
        msg.extend_from_slice(payload);
        msg.push(xor(&msg, DISPLAY_ADDR));
        self.bus.write_bytes(&msg)
    }

    /// Read and validate a reply; returns its body. `Ok(None)` = garbled, retry.
    fn read_msg(&mut self, n: usize) -> io::Result<Option<Vec<u8>>> {
        self.bus.set_address(DDC_ADDR)?;
        let mut buf = vec![0u8; n];
        let got = self.bus.read_bytes(&mut buf)?;
        let d = &buf[..got];
        if d.len() < 3 || d[0] != DISPLAY_ADDR || d[1] & 0x80 == 0 {
            return Ok(None);
        }
        let len = (d[1] & 0x7F) as usize;
        if len + 3 > d.len() {
            return Ok(None);
        }
        // Replies are checksummed with the virtual host address 0x50.
        if xor(&d[..2 + len], 0x50) != d[2 + len] {
            return Ok(None);
        }
        Ok(Some(d[2..2 + len].to_vec()))
    }

    fn transact(&mut self, payload: &[u8], reply_len: usize) -> Result<Vec<u8>> {
        let mut last = String::from("no reply");
        for attempt in 0..RETRIES {
            match self.write_msg(payload) {
                Ok(()) => {}
                Err(e) if transient(&e) => {
                    last = e.to_string();
                    self.pause(Duration::from_millis(50 * (attempt as u64 + 1)));
                    continue;
                }
                Err(e) => return Err(Error::Io(e)),
            }
            self.pause(WRITE_READ_DELAY);
            match self.read_msg(reply_len) {
                Ok(Some(body)) => return Ok(body),
                Ok(None) => last = "garbled reply".into(),
                Err(e) if transient(&e) => last = e.to_string(),
                Err(e) => return Err(Error::Io(e)),
            }
            self.pause(Duration::from_millis(50 * (attempt as u64 + 1)));
        }
        Err(Error::Protocol(format!(
            "DDC transaction failed after {RETRIES} tries: {last}"
        )))
    }

    pub fn get_vcp(&mut self, code: u8) -> Result<VcpValue> {
        for _ in 0..RETRIES {
            let b = self.transact(&[OP_GET_VCP, code], 11)?;
            // Null message (busy) or stale/garbled reply right after a switch: retry.
            if b.len() < 8 || b[0] != OP_GET_VCP_REPLY || b[2] != code {
                self.pause(Duration::from_millis(100));
                continue;
            }
            if b[1] != 0 {
                return Err(Error::Unsupported(code));
            }
            return Ok(VcpValue {
                code,
                kind: b[3],
                maximum: u16::from_be_bytes([b[4], b[5]]),
                current: u16::from_be_bytes([b[6], b[7]]),
            });
        }
        Err(Error::Protocol(format!(
            "no valid reply for VCP 0x{code:02X}"
        )))
    }

    pub fn set_vcp(&mut self, code: u8, value: u16) -> Result<()> {
        let [hi, lo] = value.to_be_bytes();
        let mut last = None;
        for attempt in 0..RETRIES {
            match self.write_msg(&[OP_SET_VCP, code, hi, lo]) {
                Ok(()) => {
                    self.pause(SET_DELAY);
                    return Ok(());
                }
                Err(e) if transient(&e) => {
                    last = Some(e);
                    self.pause(Duration::from_millis(50 * (attempt as u64 + 1)));
                }
                Err(e) => return Err(Error::Io(e)),
            }
        }
        Err(Error::Protocol(format!(
            "set VCP 0x{code:02X} failed: {}",
            last.map(|e| e.to_string()).unwrap_or_default()
        )))
    }

    /// Read the MCCS capabilities string (takes ~1 s on most monitors).
    pub fn capabilities(&mut self) -> Result<String> {
        let mut out = Vec::new();
        let mut offset: u16 = 0;
        while offset < 4096 {
            let [hi, lo] = offset.to_be_bytes();
            let b = self.transact(&[OP_CAPS, hi, lo], 38)?;
            if b.len() < 3 || b[0] != OP_CAPS_REPLY {
                return Err(Error::Protocol(format!("unexpected caps reply {b:02X?}")));
            }
            let chunk = &b[3..];
            if chunk.is_empty() {
                break;
            }
            out.extend_from_slice(chunk);
            offset += chunk.len() as u16;
        }
        while out.last() == Some(&0) {
            out.pop();
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    pub fn read_edid(&mut self) -> Result<Vec<u8>> {
        self.bus.set_address(EDID_ADDR)?;
        self.bus.write_bytes(&[0])?;
        let mut buf = vec![0u8; 128];
        let n = self.bus.read_bytes(&mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }
}
