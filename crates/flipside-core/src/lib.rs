//! flipside-core: switch Dell monitor inputs (and the built-in KVM's USB
//! upstream, which follows the input) over DDC/CI on Linux.

pub mod audio;
pub mod ddc;
pub mod kvm;
pub mod layout;
pub mod monitor;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

pub use ddc::{Ddc, VcpValue};
pub use kvm::{
    parse_input, parse_level, parse_volume, AudioConfig, Config, Feature, IdleConfig, Kvm, Level,
    LevelChange, ModeFeature, Pbp, Volume, VolumeChange, VCP_PXP_INPUT, VCP_PXP_MODE,
};
pub use monitor::{discover, input_name, Capabilities, Edid, Monitor, VCP_INPUT, VCP_VOLUME};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("permission denied on {0}; install the flipside udev rule (see README)")]
    Permission(PathBuf),
    #[error("{0} missing; is the i2c-dev module loaded?")]
    NoDevice(PathBuf),
    #[error("no monitors with a DDC bus found")]
    NoMonitor,
    #[error("no monitor matches '{0}'")]
    NoMatch(String),
    #[error("VCP 0x{0:02X} unsupported by monitor")]
    Unsupported(u8),
    #[error("unknown input '{0}'")]
    UnknownInput(String),
    #[error("config: {0}")]
    Config(String),
    #[error("{0}")]
    Protocol(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
