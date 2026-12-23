# Flipside

**One monitor, two computers: flip between them from Linux.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Linux](https://img.shields.io/badge/platform-Linux-informational)
![Rust](https://img.shields.io/badge/built%20with-Rust-orange)

![The Flipside website: a diagram of one monitor shared by a Linux computer and a Windows or Mac computer](docs/screenshot.png)

Flipside is for the **Linux** computer on a desk where one Dell monitor is
shared between two computers. It switches the monitor's input over **DDC/CI**, the
control channel inside the display cable. On Dell monitors with a built-in KVM,
the monitor's USB hub follows the input, so your keyboard, mouse and webcam move
to the other computer too. There's a command-line tool and a COSMIC panel applet.

> **Windows or Mac on the other input?** Flipside doesn't run there. Use Dell's
> own app, Dell Display and Peripheral Manager (DDPM), free from Dell's support
> site, or the monitor's buttons, to switch back. Flipside covers the Linux side,
> which DDPM doesn't.

## Features

- **Flip inputs** from a hotkey, the panel, or the terminal. The KVM takes the
  USB hub along.
- **Brightness, contrast, display mode and color preset**, without the monitor's
  buttons.
- **Monitor speaker volume**, with mute. Scroll on the panel icon to change it.
- **Picture-by-picture**: 50/50, 80/20, 75/25 and more, with your choice of
  second input. Your COSMIC display arrangement is saved and put back.
- **Audio follows the KVM**: flip away and sound moves to this computer's
  own speakers or headphones; flip back and it returns to the monitor.
- **Dims when you're idle**, before your desktop turns the screen off, and never
  while the monitor is showing your other computer.
- **No root at runtime** and no ddcutil. A udev rule gives the logged-in user
  access to the monitor's DDC bus.

## Quick start

1. **On the monitor, once:** in its menu, pair each input with its USB upstream
   port (USB / KVM settings), and make sure DDC/CI is on.
2. **Install** (details below):
   ```sh
   make deb && sudo apt install ./dist/flipside_*.deb
   ```
3. **Flip:**
   ```sh
   flipside              # which inputs there are, and which one is showing
   flipside switch next  # flip; bind this to a keyboard shortcut
   ```
4. **On COSMIC:** add the *Flipside* applet in Settings → Desktop → Panel → Applets.

Tested on a Dell U4025QW. Other Dell monitors with a built-in KVM, such as the U3424WE,
U3224KB and U2724DE, should work. Most DDC/CI monitors can at least switch
inputs and change brightness.

Website: the [`docs/`](docs/) folder is a one-page site for GitHub Pages (see
[Website](#website)).

## Install

Download the package for your distribution from the
[releases page](https://github.com/matthewpkemp/flipside/releases), then:

```sh
sudo apt install ./flipside_*_amd64.deb     # Debian, Ubuntu, Pop!_OS
sudo dnf install ./flipside-*.x86_64.rpm    # Fedora
```

Or build it yourself. Build deps: Rust ≥ 1.85, `pkg-config`, `libxkbcommon-dev`,
`libwayland-dev` (the CLI alone needs only Rust: `make cli`).

```sh
make deb && sudo apt install ./dist/flipside_*.deb   # Debian/Ubuntu/Pop!_OS
make rpm                                             # Fedora/openSUSE
make arch                                            # Arch (makepkg)
make && sudo make install                            # anything else
```

Installing loads `i2c-dev`, installs `70-flipside.rules` (a `uaccess` tag, so
it must sort before logind's `73-seat-late.rules`) and reloads udev.

## Use

```sh
flipside                    # status: monitor, inputs, current input (→)
flipside switch next        # cycle through inputs (bind this to a hotkey)
flipside switch tb          # Thunderbolt/USB-C   (aliases: usb-c, tb, typec)
flipside switch hdmi        # HDMI-1              (dp, hdmi2, 0x0f, labels…)
flipside switch hdmi --wait # poll until the monitor confirms
flipside list               # all monitors with a DDC bus
flipside volume             # monitor speaker volume (also: 40, +5, -5, mute, unmute, toggle)
flipside brightness 70      # also +10 / -10; `flipside contrast` works the same way
flipside mode movie         # display mode; `flipside mode` lists what the monitor offers
flipside preset 6500k       # color preset (sRGB, 5000K … User 1); bare `preset` lists them
flipside pbp                # picture-by-picture status and the layouts on offer
flipside pbp on --with tb   # split 50/50: this machine left, Thunderbolt right
flipside pbp 80/20          # also 75/25, 25/75, 20/80; `pbp off` goes back to one input
flipside audio              # where system sound goes: monitor or local
flipside audio local        # move sound to this computer's speakers now (or: monitor)
flipside daemon -v          # run the background service (audio + idle dimming) in the foreground
flipside caps               # MCCS capabilities (cached in ~/.cache/flipside)
flipside getvcp 60 E7       # raw VCP read      flipside setvcp 10 50  # raw write
```

### COSMIC panel applet

Settings → Desktop → Panel (or Dock) → Applets → **Add applet** → *Flipside*.
Click the monitor icon to get:

- the input list (✓ = active)
- **Display**: brightness and contrast sliders, plus display-mode buttons (Standard / Movie / Game)
- **Split screen**: a picture-by-picture layout dropdown, plus a dropdown to choose the second window's input
- **Monitor speakers**: a volume slider with a mute button
- *Switch to next input* and *Refresh*

**Scroll on the panel icon** to change the monitor's volume (5 per notch),
as with COSMIC's sound applet. Sliders write to the monitor when you let go,
because each DDC write takes about 60 ms. The applet re-reads everything each time it opens,
so the popup stays correct after a change from the OSD or the other machine.
Hover for a tooltip with the current input and volume.

For development, `make applet-dev` installs to `~/.local` without root.

The **Flipside: Next Input** launcher in the app grid switches with one click. Right-click it
for Thunderbolt/HDMI/DP actions.

### Keyboard shortcut (COSMIC / GNOME / KDE)

Settings → Keyboard → Custom Shortcuts → add the command `flipside switch next`
(for example on `Super+F12`). To switch back from a Windows or Mac
computer, use Dell Display and Peripheral Manager there (or the monitor's buttons).

### Config — `~/.config/flipside/config.toml`

```toml
monitor = "ABC1234"               # serial/model/connector, if you have several
cycle   = ["HDMI-1", "Thunderbolt"] # what `switch next` toggles between

local_input = "HDMI-1"            # this machine's input; auto-detected for HDMI and
                                  # Intel USB-C/Thunderbolt ports, else set it here
restore_layout = true             # put COSMIC's display arrangement back after PBP changes
[labels]
"HDMI-1"      = "Linux"
"Thunderbolt" = "Other"

[idle]                            # dim the monitor before the desktop blanks it
dim_after_minutes = 10            # 0 = off
dim_brightness    = 20            # percent of max while dimmed
fade_seconds      = 3             # fading down is gradual; coming back is instant

[audio]                           # for the audio-follows-KVM service
follow_kvm   = true               # false = the service sits idle
monitor_sink = "hdmi"             # optional: substring of the sink name/description
local_sink   = "analog"           # optional: e.g. "headset", "bluez", "USB"
poll_seconds = 2
```

Labels work as switch targets: `flipside switch other`.

## How the KVM part works

Dell's KVM links each **video input** to a **USB upstream port**
(OSD → *USB* / *KVM* → assign USB-C/USB-B/TB per input). After you set it up
once in the OSD, writing VCP `0x60` (input source) moves video and USB together.
That's what DDPM does too, so Flipside on Linux and DDPM on Windows or macOS
can share one monitor, each switching to its own computer. The monitor still answers DDC/CI on the inactive
input, so Linux can switch back as well.

U4025QW input codes: `0x19` Thunderbolt, `0x0F` DisplayPort, `0x11` HDMI.
Other Dell models use `0x1B` for USB-C. `flipside caps` shows the codes your monitor has.

### Monitor speakers

Volume is VCP `0x62` (0–100 on the U4025QW). It's only shown when the monitor's
capabilities list it. The U4025QW has no mute control, so mute is emulated: it
saves the current level (in `~/.cache/flipside/<serial>.volume`) and sets 0, and
unmute restores that level. This is the monitor's own amplifier, separate from
the system volume for the HDMI/DP audio output in COSMIC's sound settings.

### Picture-by-picture

Dell keeps the PBP layout in VCP `0xE9` and the second window's input in `0xE8`.
Neither is in the MCCS standard. Measured on a U4025QW over both HDMI and
Thunderbolt, the main (left) input's link re-modes to the width it gets:

| Layout | `0xE9` | Main input gets |
|---|---|---|
| 50/50 | `0x24` | 2560×2160 |
| 80/20 · 75/25 | `0x28` · `0x2A` | 4096 · 3840 ×2160 |
| 25/75 · 20/80 | `0x29` · `0x27` | 1280 · 1024 ×2160 |
| Multi-window A/B | `0x21` · `0x22` | 2560×1080 over HDMI; over Thunderbolt the link stays 5120×2160 and the monitor scales it |
| PIP small/large | `0x01` · `0x02` | advertised, but the U4025QW ignores it |

The keyboard and mouse stay with the main input. Use `flipside switch` to move them.

Each layout change re-modes the link, and COSMIC then chooses its own resolution,
scale and position. Coming back from 75/25 it picked 3840×2160 at 200% and moved
the other displays around. So `flipside pbp` saves the arrangement with `cosmic-randr`
before turning PBP on, and re-applies it once the link settles (about 8 s). Turn
this off with `--no-restore` or `restore_layout = false`.

### Dim when idle

The same service dims the monitor when this machine has been idle, as a gentle
step before COSMIC blanks the screen:

- **10 min idle:** brightness fades to 20% over 3 s
- **Any key or mouse movement:** brightness returns to its previous level straight away
- **COSMIC's *Turn off screen after*:** blanks the screen later (we suggest 20 min),
  and the monitor drops to standby

Idle comes from the compositor (Wayland `ext-idle-notify-v1`), so a playing
video, which inhibits idle, doesn't dim either. The service **never dims while
the monitor is showing the other computer**, or in picture-by-picture, since
either would dim the other computer's picture. If the KVM moves away while dimmed, it restores first. The
saved level is kept in `~/.cache/flipside/<serial>.dim`, so a restart while
dimmed still restores it.

The U4025QW is an IPS LCD, so it can't get permanent burn-in. Dimming and blanking
save power and backlight hours.

### Audio follows the KVM

The packages install a systemd **user** service, `flipside.service`, and enable it
for every user. It checks the monitor's input every 2 s. When the KVM moves to the
other computer, it makes the local output (built-in speakers, headphones…) the
default PipeWire sink and moves any playing streams there. When the KVM comes
back, sound returns to the monitor's HDMI/DP output. It acts only when the input
*changes*, so a manual pick in COSMIC's sound settings stays put until the next switch.

```sh
systemctl --user start flipside      # start now (it starts on its own at the next login)
journalctl --user -u flipside -f     # watch: "KVM on Thunderbolt: audio -> Built-in Audio Analog Stereo"
systemctl --user disable --now flipside   # turn it off (or set follow_kvm = false)
```

The service needs `pactl` (`pulseaudio-utils`). It talks to PipeWire's PulseAudio
server, so it works with PipeWire and with PulseAudio. If only the HDMI profile is
active, it switches the sound card to a profile that has both outputs.

## Factory (build pipeline)

| target          | what it does                                          |
|-----------------|-------------------------------------------------------|
| `make` / `make cli` | release build of CLI + applet / CLI only          |
| `make test`     | unit tests against a simulated U4025QW (no hardware)  |
| `make check`    | tests + clippy `-D warnings` + desktop/metainfo lint  |
| `make run ARGS=…` | run the CLI from the source tree                    |
| `make applet-dev` | install the applet into `~/.local` for testing      |
| `make deb`      | `.deb` via `dpkg-deb`, shlib deps auto-resolved       |
| `make vendor`   | vendored-crates tarball for offline distro builds     |
| `make rpm`      | `.rpm` via `rpmbuild`                                  |
| `make arch`     | Arch package via `makepkg`                             |
| `make tarball`  | source tarball                                         |
| `make dist`     | every format this host can build → `dist/`             |
| `make udev`     | install only the udev rule + i2c-dev autoload (root)   |

`.github/workflows/build.yml` runs the same pipeline in CI and uploads `dist/`.

## Website

`docs/index.html` is a single self-contained page: no build step, no external
requests, and it uses your system's own fonts. It follows light and dark mode. To publish it, open the repository's
**Settings → Pages**, choose **Deploy from a branch**, and pick your default branch with the
`/docs` folder. When served from `<user>.github.io/<repo>/`, its GitHub links point
at the repository automatically; opened locally, they point at this README.
`docs/screenshot.png` is the image at the top of this README.

## Troubleshooting

* `permission denied on /dev/i2c-N`: the udev rule isn't active. Check
  `getfacl /dev/i2c-N` for your user, then run `sudo make udev` and log out and back in.
* No monitor found: run `sudo modprobe i2c-dev`. Some docks and MST hubs don't pass DDC/CI through.
* USB doesn't follow the input: set the per-input USB assignment in the OSD.
* Errors right after a switch are normal while the hub re-enumerates. The driver retries them.

## Layout

```
crates/flipside-core/          library: DDC/CI over i2c-dev, discovery, caps, config, KVM
  src/ddc.rs                  get/set VCP, capabilities, EDID; I2cBus trait for tests
  src/monitor.rs              DRM connector -> i2c bus, EDID + MCCS caps parsing
  src/kvm.rs                  inputs/aliases, levels (brightness/contrast/volume), modes, config
  src/audio.rs                PipeWire/PulseAudio routing via pactl
  src/layout.rs               save/restore COSMIC display arrangement around PBP changes
  src/tests.rs                simulated U4025QW
crates/flipside/               `flipside` CLI (clap); src/daemon.rs = background service
  src/idle.rs                 Wayland idle notifications (ext-idle-notify-v1)
crates/cosmic-applet-flipside/ COSMIC panel applet (libcosmic)
data/                         udev rule, modules-load, systemd user unit, .desktop files, icon, metainfo
docs/                         GitHub Pages site (index.html), README screenshot
packaging/                    debian / rpm / arch recipes
```

## License and trademarks

Flipside is released under the [MIT License](LICENSE).

Flipside is an independent project. It is not affiliated with, endorsed by, or
sponsored by Dell Technologies. Dell, UltraSharp and Dell Display and Peripheral
Manager are trademarks of Dell Inc. or its subsidiaries; they appear here only to
say which hardware Flipside works with. Flipside contains no Dell software. It uses
the public VESA DDC/CI / MCCS standard, plus Dell-specific settings that were
identified by testing a monitor the author owns.

