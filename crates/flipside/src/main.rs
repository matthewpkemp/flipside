use std::process::ExitCode;

use clap::{Parser, Subcommand};
use flipside_core::audio::{self, Route};
use flipside_core::{
    discover, input_name, parse_level, Config, Error, Feature, Kvm, Level, ModeFeature, Result,
};

mod daemon;
mod idle;
use serde_json::json;

#[derive(Parser)]
#[command(
    name = "flipside",
    version,
    about = "Switch Dell monitor inputs / built-in KVM over DDC/CI"
)]
struct Cli {
    /// Serial, model, connector or i2c bus of the monitor to control
    #[arg(short, long, global = true)]
    monitor: Option<String>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// List detected monitors
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show current and available inputs (default)
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Switch input (the KVM's USB upstream follows)
    Switch {
        /// next | thunderbolt | usb-c | hdmi | dp | 0x19 | a configured label
        input: String,
        #[arg(short = 'n', long)]
        dry_run: bool,
        #[arg(short, long)]
        quiet: bool,
        /// Poll until the monitor confirms the new input
        #[arg(short, long)]
        wait: bool,
    },
    /// Show or change the monitor's speaker volume
    #[command(allow_negative_numbers = true)]
    Volume(LevelArgs),
    /// Show or change brightness
    #[command(allow_negative_numbers = true)]
    Brightness(LevelArgs),
    /// Show or change contrast
    #[command(allow_negative_numbers = true)]
    Contrast(LevelArgs),
    /// Show or set the display mode (Standard / Movie / Game ...)
    Mode {
        /// Mode name or value (omit to list)
        mode: Option<String>,
    },
    /// Show or set the color preset (sRGB, 6500K, User 1 ...)
    Preset {
        /// Preset name or value (omit to list)
        preset: Option<String>,
    },
    /// Picture-by-picture: show, or set a layout (on, off, 50/50, 80/20, 75/25, 25/75, 20/80)
    Pbp {
        /// Layout (omit to show status and the layouts on offer)
        layout: Option<String>,
        /// Input for the second window: tb | dp | hdmi | label
        #[arg(short, long)]
        with: Option<String>,
        /// Don't re-apply the display arrangement afterwards
        #[arg(long)]
        no_restore: bool,
    },
    /// Show where system audio goes, or move it: monitor | local
    Audio {
        /// monitor | local (omit to show)
        route: Option<String>,
    },
    /// Background service: move audio with the KVM (see `[audio]` in the config)
    Daemon {
        /// Log every poll, not just changes
        #[arg(short, long)]
        verbose: bool,
    },
    /// Show the monitor's MCCS capabilities
    Caps {
        #[arg(long)]
        raw: bool,
        /// Re-read from the monitor instead of the cache
        #[arg(long)]
        refresh: bool,
    },
    /// Read VCP feature(s), hex codes
    Getvcp {
        #[arg(required = true)]
        codes: Vec<String>,
    },
    /// Write a VCP feature: hex code, value (0x.. or decimal)
    Setvcp { code: String, value: String },
}

#[derive(clap::Args)]
struct LevelArgs {
    /// 0-100 | +N | -N (volume also: mute | unmute | toggle); omit to show
    change: Option<String>,
    #[arg(long)]
    json: bool,
    #[arg(short, long)]
    quiet: bool,
}

fn describe(v: &Level) -> String {
    if v.muted() {
        match v.saved {
            Some(l) => format!("muted (unmute restores {l})"),
            None => "muted".into(),
        }
    } else {
        format!("{} {}/{}", v.feature.name(), v.level, v.max)
    }
}

fn level_cmd(mut k: Kvm, f: Feature, a: LevelArgs) -> Result<()> {
    let v = match a.change {
        Some(c) => k.change_level(f, parse_level(&c)?)?,
        None => k.level(f)?,
    };
    if a.json {
        println!(
            "{}",
            json!({"monitor": k.monitor.name(), "feature": f.name(), "level": v.level,
                   "max": v.max, "percent": v.percent(), "muted": v.muted()})
        );
    } else if !a.quiet {
        println!("{}: {}", k.monitor.name(), describe(&v));
    }
    Ok(())
}

fn mode_cmd(mut k: Kvm, m: ModeFeature, arg: Option<String>) -> Result<()> {
    match arg {
        Some(t) => {
            let v = k.parse_mode(m, &t)?;
            k.set_mode(m, v)?;
            println!(
                "{}: {} set to {}",
                k.monitor.name(),
                m.name(),
                m.value_name(v)
            );
        }
        None => {
            let cur = k.mode(m)?;
            println!("{} ({}):", k.monitor.name(), m.name());
            for (v, name) in k.modes(m) {
                let mark = if v == cur { "→" } else { " " };
                println!("  {mark} 0x{v:02X}  {name}");
            }
        }
    }
    Ok(())
}

fn hex(s: &str) -> Result<u8> {
    u8::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16)
        .map_err(|_| Error::Protocol(format!("bad VCP code '{s}'")))
}

fn num(s: &str) -> Result<u16> {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u16::from_str_radix(h, 16),
        None => s.parse(),
    }
    .map_err(|_| Error::Protocol(format!("bad value '{s}'")))
}

fn run(cli: Cli) -> Result<ExitCode> {
    let kvm = || -> Result<Kvm> { Kvm::find(cli.monitor.as_deref(), Config::load()?) };
    match cli.cmd.unwrap_or(Cmd::Status { json: false }) {
        Cmd::List { json } => {
            let mons = discover();
            if json {
                let v: Vec<_> = mons
                    .iter()
                    .map(|m| {
                        json!({"bus": m.bus, "connector": m.connector, "model": m.name(),
                                    "serial": m.edid.serial, "dell": m.is_dell()})
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&v).unwrap());
            } else if mons.is_empty() {
                return Err(Error::NoMonitor);
            } else {
                for m in mons {
                    println!("{}{m}", if m.is_dell() { "* " } else { "  " });
                }
            }
        }
        Cmd::Status { json } => {
            let mut k = kvm()?;
            let cur = k.current_input()?;
            let inputs = k.inputs();
            if json {
                let ins: serde_json::Map<_, _> =
                    inputs.iter().map(|&v| (input_name(v), json!(v))).collect();
                println!(
                    "{}",
                    json!({"monitor": k.monitor.name(), "serial": k.monitor.id(),
                                      "input": cur, "input_name": input_name(cur), "inputs": ins})
                );
            } else {
                println!("{}", k.monitor);
                for &v in &inputs {
                    let mark = if v == cur { "→" } else { " " };
                    let lbl = k.label(v);
                    let extra = if lbl != input_name(v) {
                        format!("  ({})", input_name(v))
                    } else {
                        String::new()
                    };
                    println!("  {mark} 0x{v:02X}  {lbl}{extra}");
                }
                if !inputs.contains(&cur) {
                    println!("  → 0x{cur:02X}  {} (not in capabilities)", input_name(cur));
                }
            }
        }
        Cmd::Switch {
            input,
            dry_run,
            quiet,
            wait,
        } => {
            let mut k = kvm()?;
            let t = k.resolve(&input)?;
            let desc = format!("{} to {} (0x{t:02X})", k.monitor.name(), k.label(t));
            if dry_run {
                println!("would switch {desc}");
            } else if !k.switch(t, wait)? {
                eprintln!("flipside: monitor did not confirm switch to 0x{t:02X}");
                return Ok(ExitCode::from(2));
            } else if !quiet {
                println!("switched {desc}");
            }
        }
        Cmd::Volume(a) => level_cmd(kvm()?, Feature::Volume, a)?,
        Cmd::Brightness(a) => level_cmd(kvm()?, Feature::Brightness, a)?,
        Cmd::Contrast(a) => level_cmd(kvm()?, Feature::Contrast, a)?,
        Cmd::Mode { mode } => mode_cmd(kvm()?, ModeFeature::DisplayMode, mode)?,
        Cmd::Preset { preset } => mode_cmd(kvm()?, ModeFeature::ColorPreset, preset)?,
        Cmd::Pbp {
            layout,
            with,
            no_restore,
        } => {
            let mut cfg = Config::load()?;
            if no_restore {
                cfg.restore_layout = Some(false);
            }
            let mut k = Kvm::find(cli.monitor.as_deref(), cfg)?;
            if let Some(w) = with {
                let avail = k.inputs();
                let v = flipside_core::parse_input(&w, &avail, &k.config)?;
                k.set_pbp_input(v)?;
                println!("{}: second window -> {}", k.monitor.name(), k.label(v));
            }
            match layout {
                Some(t) => {
                    let v = k.parse_pbp(&t)?;
                    let name = ModeFeature::Pbp.value_name(v);
                    let (ok, note) = k.change_pbp(v)?;
                    if !ok {
                        return Err(Error::Protocol(format!(
                            "{} ignored layout '{name}' (PIP is advertised but refused on some models)",
                            k.monitor.name()
                        )));
                    }
                    let p = k.pbp()?;
                    if p.on() {
                        println!(
                            "{}: PBP {name}: {} | {}",
                            k.monitor.name(),
                            k.label(p.main),
                            k.label(p.second)
                        );
                    } else {
                        println!("{}: PBP off", k.monitor.name());
                    }
                    if let Some(n) = note {
                        println!("{n}");
                    }
                }
                None => {
                    let p = k.pbp()?;
                    if p.on() {
                        println!(
                            "{}: PBP {} — main: {} (USB follows), second: {}",
                            k.monitor.name(),
                            ModeFeature::Pbp.value_name(p.layout),
                            k.label(p.main),
                            k.label(p.second)
                        );
                    } else {
                        println!(
                            "{}: PBP off (second window would show {})",
                            k.monitor.name(),
                            k.label(p.second)
                        );
                    }
                    for (v, n) in k.pbp_layouts() {
                        let mark = if v == p.layout { "→" } else { " " };
                        println!("  {mark} 0x{v:02X}  {n}");
                    }
                }
            }
        }
        Cmd::Audio { route } => {
            let cfg = Config::load()?;
            match route.as_deref().map(str::to_lowercase).as_deref() {
                None | Some("status") => {
                    let (r, desc) = audio::current_route(&cfg.audio)?;
                    println!("audio: {} ({desc})", r.name());
                }
                Some("monitor" | "hdmi" | "dp") => {
                    println!("{}", audio::route_to(Route::Monitor, &cfg.audio)?)
                }
                Some("local" | "laptop" | "speakers") => {
                    println!("{}", audio::route_to(Route::Local, &cfg.audio)?)
                }
                Some(other) => {
                    return Err(Error::Protocol(format!(
                        "unknown audio route '{other}' (monitor | local)"
                    )))
                }
            }
        }
        Cmd::Daemon { verbose } => daemon::run(cli.monitor.clone(), verbose),
        Cmd::Caps { raw, refresh } => {
            let mut k = kvm()?;
            let c = k.capabilities(refresh)?;
            if raw {
                println!("{}", c.raw);
            } else {
                println!("model: {}  mccs: {}", c.model, c.mccs_version);
                for (code, vals) in &c.vcp {
                    let vs: Vec<_> = vals.iter().map(|v| format!("{v:02X}")).collect();
                    if vs.is_empty() {
                        println!("  {code:02X}");
                    } else {
                        println!("  {code:02X}: {}", vs.join(" "));
                    }
                }
            }
        }
        Cmd::Getvcp { codes } => {
            let mut d = kvm()?.monitor.open()?;
            for c in codes {
                match d.get_vcp(hex(&c)?) {
                    Ok(v) => println!("{v}"),
                    Err(e @ Error::Unsupported(_)) => println!("{e}"),
                    Err(e) => return Err(e),
                }
            }
        }
        Cmd::Setvcp { code, value } => {
            kvm()?.monitor.open()?.set_vcp(hex(&code)?, num(&value)?)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("flipside: {e}");
            ExitCode::FAILURE
        }
    }
}
