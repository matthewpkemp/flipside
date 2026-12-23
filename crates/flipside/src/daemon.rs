//! `flipside daemon`: background service for things that follow the KVM.
//!
//! * Audio: polls the monitor's active input over DDC/CI. When it switches
//!   away from this machine, audio goes to the local output; when it comes
//!   back, to the monitor. Only transitions act, so manual picks stick.
//! * Idle dimming: after `[idle] dim_after_minutes` without input (Wayland
//!   ext-idle-notify; video players inhibit it), fade the monitor's brightness
//!   down; any input restores it at once. Never while the monitor is showing
//!   the other computer (it would dim that session), or in PBP.

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::thread::sleep;
use std::time::{Duration, Instant};

use flipside_core::audio::{self, Route};
use flipside_core::{input_name, Config, Feature, Kvm};

use crate::idle::{self, IdleEvent};

fn log(msg: impl AsRef<str>) {
    // journald adds timestamps; keep lines short and greppable.
    eprintln!("flipside: {}", msg.as_ref());
}

fn log_owned(msg: String) {
    log(msg);
}

/// Idle/active as reported by the compositor.
struct Activity {
    rx: Receiver<IdleEvent>,
    idle: bool,
    /// Set by every Idle event; cleared once the dimmer has acted on it, so
    /// each idle period dims at most once.
    fresh_idle: bool,
}

impl Activity {
    fn apply(&mut self, ev: IdleEvent) {
        match ev {
            IdleEvent::Idle => {
                self.idle = true;
                self.fresh_idle = true;
            }
            IdleEvent::Active => {
                self.idle = false;
                self.fresh_idle = false;
            }
            IdleEvent::Unavailable => {
                log("idle dimming unavailable: compositor lacks ext-idle-notify-v1")
            }
        }
    }

    /// Sleep up to `dur`, returning early when idle state changes.
    fn wait(&mut self, dur: Duration) {
        let deadline = Instant::now() + dur;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            match self.rx.recv_timeout(left) {
                Ok(ev) => {
                    let before = self.idle;
                    self.apply(ev);
                    if self.idle != before {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => return,
                Err(RecvTimeoutError::Disconnected) => {
                    sleep(left);
                    return;
                }
            }
        }
    }

    /// Non-blocking: has input resumed?
    fn resumed(&mut self) -> bool {
        while let Ok(ev) = self.rx.try_recv() {
            self.apply(ev);
        }
        !self.idle
    }
}

/// Brightness to put back. Kept on disk so a restart (or crash) while
/// dimmed still restores it.
struct Dimmer {
    saved: Option<u16>,
    path: PathBuf,
}

impl Dimmer {
    fn for_monitor(k: &Kvm) -> Self {
        let path = k.monitor.cache_file("dim");
        let saved = fs::read_to_string(&path)
            .ok()
            .and_then(|s| s.trim().parse().ok());
        Self { saved, path }
    }

    fn remember(&mut self, level: u16) {
        self.saved = Some(level);
        let _ = fs::create_dir_all(flipside_core::kvm::cache_dir());
        let _ = fs::write(&self.path, level.to_string());
    }

    fn forget(&mut self) {
        self.saved = None;
        let _ = fs::remove_file(&self.path);
    }

    /// Restore if dimmed. The monitor may be waking from standby, so a failure
    /// just leaves it pending for the next poll.
    fn restore(&mut self, k: &mut Kvm, why: &str) {
        let Some(level) = self.saved else { return };
        match k.set_level(Feature::Brightness, level) {
            Ok(_) => {
                log(format!("{why}: brightness restored to {level}"));
                self.forget();
            }
            Err(e) => log(format!(
                "{why}: restore brightness {level} failed ({e}); will retry"
            )),
        }
    }

    /// Fade from the current level to `dim_brightness`% of max. Stops and
    /// restores at once if input resumes mid-fade.
    fn dim(&mut self, k: &mut Kvm, cfg: &flipside_core::IdleConfig, act: &mut Activity) {
        // One careful read (retried: the scaler sometimes answers garbage).
        let mut read = Err(flipside_core::Error::Protocol("unread".into()));
        for _ in 0..3 {
            read = k.level(Feature::Brightness);
            if read.is_ok() {
                break;
            }
            sleep(Duration::from_millis(300));
        }
        let cur = match read {
            Ok(l) => l,
            Err(e) => return log(format!("idle: can't read brightness ({e})")),
        };
        let target = (cur.max as u32 * cfg.dim_brightness.min(100) as u32 / 100) as u16;
        if cur.level <= target {
            return; // already at or below the dim level
        }
        self.remember(cur.level);
        let fade = secs(cfg.fade_seconds, 60.0);
        let steps = ((fade.as_secs_f64() * 4.0).round() as u32).clamp(1, 20);
        let pause = fade / steps;
        for i in 1..=steps {
            if act.resumed() {
                return self.restore(k, "input resumed mid-fade");
            }
            let level = cur.level - ((cur.level - target) as u32 * i / steps) as u16;
            if let Err(e) = k.set_level(Feature::Brightness, level) {
                log(format!("idle: dimming failed ({e})"));
                return self.restore(k, "dim aborted");
            }
            sleep(pause);
        }
        log(format!("idle: dimmed {} -> {target}", cur.level));
    }
}

/// A config value in seconds as a Duration, clamped to `0..=max`. Out-of-range
/// or non-numeric values (inf, NaN) can't panic the service.
fn secs(value: f64, max: f64) -> Duration {
    Duration::from_secs_f64(if value.is_finite() {
        value.clamp(0.0, max)
    } else {
        0.0
    })
}

/// The config, re-read only when the file's modification time changes.
struct ConfigWatch {
    stamp: Option<std::time::SystemTime>,
    cfg: Config,
}

impl ConfigWatch {
    fn new() -> Self {
        Self {
            stamp: None,
            cfg: Config::load().unwrap_or_default(),
        }
    }
    fn get(&mut self) -> &Config {
        let stamp = fs::metadata(Config::path()).and_then(|m| m.modified()).ok();
        if stamp != self.stamp {
            self.stamp = stamp;
            self.cfg = Config::load().unwrap_or_else(|e| {
                log(format!("{e}; using defaults"));
                Config::default()
            });
        }
        &self.cfg
    }
}

pub fn run(selector: Option<String>, verbose: bool) -> ! {
    let mut kvm: Option<Kvm> = None;
    let mut dimmer: Option<Dimmer> = None;
    let mut last: Option<bool> = None;
    let mut warned_local = false;
    let mut warned_pbp = false;

    let mut config = ConfigWatch::new();
    let first = config.get().clone();
    let (tx, rx) = channel();
    let dim_after = secs(first.idle.dim_after_minutes * 60.0, 24.0 * 3600.0);
    idle::spawn(dim_after, tx, log_owned);
    let mut act = Activity {
        rx,
        idle: false,
        fresh_idle: false,
    };
    log(if dim_after.is_zero() {
        "daemon started (idle dimming off)".to_string()
    } else {
        format!(
            "daemon started; dims to {}% after {} min idle",
            first.idle.dim_brightness, first.idle.dim_after_minutes
        )
    });

    loop {
        let cfg = config.get().clone();
        let poll = Duration::from_secs(cfg.audio.poll_seconds.max(1));

        // (Re)discover the monitor when needed; hot-plug and resume land here.
        let k = match &mut kvm {
            Some(k) => {
                k.config = cfg.clone();
                k
            }
            None => match Kvm::find(selector.as_deref(), cfg.clone()) {
                Ok(k) => {
                    log(format!("watching {}", k.monitor));
                    dimmer = Some(Dimmer::for_monitor(&k));
                    kvm.insert(k)
                }
                Err(e) => {
                    if verbose {
                        log(format!("{e}; retrying in 15s"));
                    }
                    act.wait(Duration::from_secs(15));
                    continue;
                }
            },
        };
        let dim = dimmer.get_or_insert_with(|| Dimmer::for_monitor(k));

        // Coming back from idle (or a restart while dimmed): undo the dim first.
        if !act.idle && dim.saved.is_some() {
            dim.restore(k, "input resumed");
        }

        let Some(local) = k.local_input() else {
            if !warned_local {
                log(format!(
                    "can't tell which input this machine uses on {} (connector {}); \
                     set local_input in ~/.config/flipside/config.toml",
                    k.monitor.name(),
                    k.monitor.connector
                ));
                warned_local = true;
            }
            act.wait(Duration::from_secs(30));
            continue;
        };
        warned_local = false;

        let cur = match k.current_input() {
            Ok(c) => c,
            Err(e) => {
                // Monitor off, asleep, unplugged, or mid-switch: decide nothing.
                if verbose {
                    log(format!("can't read input: {e}"));
                }
                if matches!(
                    e,
                    flipside_core::Error::Permission(_) | flipside_core::Error::NoDevice(_)
                ) {
                    kvm = None;
                    act.wait(Duration::from_secs(15));
                } else {
                    act.wait(poll);
                }
                continue;
            }
        };

        let primary = cur == local;
        if verbose {
            log(format!(
                "input {} (local {}), primary={primary}, idle={}",
                input_name(cur),
                input_name(local),
                act.idle
            ));
        }

        // -- audio -----------------------------------------------------------
        if !cfg.audio.follow_kvm {
            last = None;
        } else if last != Some(primary) {
            let route = if primary {
                Route::Monitor
            } else {
                Route::Local
            };
            let why = if primary {
                format!("KVM on this machine ({})", input_name(local))
            } else {
                format!("KVM on {}", k.label(cur))
            };
            match audio::route_to(route, &cfg.audio) {
                Ok(msg) => {
                    log(format!("{why}: {msg}"));
                    last = Some(primary);
                }
                // PipeWire may not be up yet at login: retry next poll.
                Err(e) => log(format!("{why}: {e}")),
            }
        }

        // -- idle dimming ----------------------------------------------------
        if !primary && dim.saved.is_some() {
            // The other computer took the screen while we were dimmed.
            dim.restore(k, "KVM moved away");
        }
        if act.idle && act.fresh_idle && cfg.idle.dim_after_minutes > 0.0 {
            act.fresh_idle = false;
            let pbp_on = k.has_pbp() && k.pbp().map(|p| p.on()).unwrap_or(false);
            if !primary {
                if verbose {
                    log("idle, but the monitor is showing the other computer: not dimming");
                }
            } else if pbp_on {
                if !warned_pbp {
                    log("idle, but picture-by-picture is on (dimming would dim both): not dimming");
                    warned_pbp = true;
                }
            } else {
                dim.dim(k, &cfg.idle, &mut act);
            }
        }

        act.wait(poll);
    }
}

#[cfg(test)]
mod tests {
    use super::secs;
    use std::time::Duration;

    #[test]
    fn config_seconds_never_panic() {
        assert_eq!(secs(3.0, 60.0), Duration::from_secs(3));
        assert_eq!(secs(-5.0, 60.0), Duration::ZERO);
        assert_eq!(secs(1e300, 60.0), Duration::from_secs(60));
        assert_eq!(secs(f64::INFINITY, 60.0), Duration::ZERO);
        assert_eq!(secs(f64::NAN, 60.0), Duration::ZERO);
    }
}
