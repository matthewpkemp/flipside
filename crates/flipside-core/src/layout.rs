//! Keep the desktop's display arrangement across picture-by-picture changes.
//!
//! Turning PBP on or off re-modes the link (5120x2160 -> 2560x2160 and back),
//! and the compositor then picks its own resolution, scale and position for
//! the "new" monitor. On COSMIC, observed on a U4025QW: coming back from PBP it
//! chose 3840x2160 at 200% and moved the laptop panel. So we snapshot the
//! arrangement with `cosmic-randr list --kdl` and re-apply it once the link
//! settles. Other desktops: nothing happens (they keep their own behavior).

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::kvm::cache_dir;

fn randr_available() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
        && Command::new("cosmic-randr")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
}

fn snapshot() -> Option<String> {
    let out = Command::new("cosmic-randr")
        .args(["list", "--kdl"])
        .output()
        .ok()?;
    let s = String::from_utf8(out.stdout).ok()?;
    (out.status.success() && s.contains("output \"")).then_some(s)
}

fn apply(kdl: &str) -> bool {
    use std::io::Write;
    let Ok(mut child) = Command::new("cosmic-randr")
        .arg("kdl")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(kdl.as_bytes());
    }
    child.wait().map(|s| s.success()).unwrap_or(false)
}

/// Split a KDL listing into (output name, block) pairs.
fn blocks(kdl: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in kdl.lines() {
        if let Some(rest) = line.strip_prefix("output \"") {
            let name = rest.split('"').next().unwrap_or_default().to_string();
            out.push((name, String::new()));
        }
        if let Some((_, b)) = out.last_mut() {
            b.push_str(line);
            b.push('\n');
        }
    }
    out
}

fn line_starting<'a>(block: &'a str, key: &str) -> Option<&'a str> {
    block.lines().find(|l| l.trim_start().starts_with(key))
}

/// The `current=#true` mode line of one output, used to see the link settle.
fn current_mode(kdl: &str, output: &str) -> Option<String> {
    blocks(kdl)
        .into_iter()
        .find(|(n, _)| n == output)
        .and_then(|(_, b)| {
            b.lines()
                .find(|l| l.contains("current=#true"))
                .map(|l| l.trim().to_string())
        })
}

/// Live listing with each output's position and scale taken from `saved`:
/// used while PBP is on, when the saved full-width mode doesn't exist.
fn merge_geometry(live: &str, saved: &str) -> String {
    let saved = blocks(saved);
    let mut out = String::new();
    for (name, mut block) in blocks(live) {
        if let Some((_, sb)) = saved.iter().find(|(n, _)| *n == name) {
            for key in ["position ", "scale "] {
                if let (Some(old), Some(new)) = (line_starting(&block, key), line_starting(sb, key))
                {
                    block = block.replacen(old, new, 1);
                }
            }
        }
        out.push_str(&block);
    }
    out
}

/// Whether every mode the saved listing marks current is offered right now.
fn modes_available(live: &str, saved: &str) -> bool {
    let live = blocks(live);
    blocks(saved).iter().all(|(name, sb)| {
        let Some(cur) = sb.lines().find(|l| l.contains("current=#true")) else {
            return true;
        };
        let key: Vec<&str> = cur.split_whitespace().take(4).collect(); // mode W H mHz
        live.iter().find(|(n, _)| n == name).is_some_and(|(_, lb)| {
            lb.lines()
                .any(|l| l.split_whitespace().take(4).eq(key.iter().copied()))
        })
    })
}

fn saved_path(id: &str) -> PathBuf {
    cache_dir().join(format!("{}.layout.kdl", crate::monitor::file_safe(id)))
}

/// Captured before a PBP change; `finish` puts the arrangement back.
pub struct Guard {
    id: String,
    connector: String,
    before: Option<String>,
}

/// Remember the arrangement before switching PBP. `pbp_was_off` says whether
/// this is the full-screen layout worth keeping on disk for the way back.
pub fn begin(monitor_id: &str, connector: &str, pbp_was_off: bool) -> Option<Guard> {
    if !randr_available() {
        return None;
    }
    let before = snapshot();
    if pbp_was_off {
        if let Some(s) = &before {
            let _ = fs::create_dir_all(cache_dir());
            let _ = fs::write(saved_path(monitor_id), s);
        }
    }
    Some(Guard {
        id: monitor_id.to_string(),
        connector: connector.to_string(),
        before,
    })
}

impl Guard {
    /// Wait for the compositor to pick up the new link, then restore. Returns
    /// a short note for the user, or None if nothing needed doing.
    pub fn finish(self, pbp_now_off: bool) -> Option<String> {
        let before_mode = self
            .before
            .as_deref()
            .and_then(|b| current_mode(b, &self.connector));
        // Wait (up to 12 s) for the mode to change, then for it to hold still.
        let start = Instant::now();
        let mut last = before_mode.clone();
        let mut stable = 0;
        let mut changed = false;
        while start.elapsed() < Duration::from_secs(12) {
            sleep(Duration::from_millis(700));
            let now = snapshot().and_then(|s| current_mode(&s, &self.connector));
            if now.is_none() {
                continue;
            }
            changed |= now != before_mode;
            if now == last {
                stable += 1;
            } else {
                stable = 0;
                last = now;
            }
            if changed && stable >= 2 {
                break;
            }
        }
        let saved = if pbp_now_off {
            fs::read_to_string(saved_path(&self.id)).ok()
        } else {
            None
        };
        let reference = saved.as_deref().or(self.before.as_deref())?;
        let live = snapshot()?;
        let target = if pbp_now_off && modes_available(&live, reference) {
            reference.to_string()
        } else {
            merge_geometry(&live, reference)
        };
        if target == live {
            return None;
        }
        apply(&target).then(|| "restored display arrangement".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE: &str = r#"output "HDMI-A-1" enabled=#true {
  position 1920 0
  scale 2.00
  modes {
    mode 3840 2160 60000 current=#true
    mode 5120 2160 49983
  }
}
output "eDP-1" enabled=#true {
  position 0 0
  scale 1.00
  modes {
    mode 1920 1200 60003 current=#true
  }
}
"#;
    const SAVED: &str = r#"output "eDP-1" enabled=#true {
  position 0 2160
  scale 1.00
  modes {
    mode 1920 1200 60003 current=#true
  }
}
output "HDMI-A-1" enabled=#true {
  position 0 0
  scale 1.00
  modes {
    mode 5120 2160 49983 current=#true
  }
}
"#;

    #[test]
    fn merges_and_checks_modes() {
        let m = merge_geometry(LIVE, SAVED);
        assert!(m.contains("position 0 0\n  scale 1.00\n  modes {\n    mode 3840"));
        assert!(m.contains("position 0 2160"));
        assert!(modes_available(LIVE, SAVED));
        assert_eq!(
            current_mode(LIVE, "HDMI-A-1").unwrap(),
            "mode 3840 2160 60000 current=#true"
        );
        let no_full = LIVE.replace("    mode 5120 2160 49983\n", "");
        assert!(!modes_available(&no_full, SAVED));
    }
}
