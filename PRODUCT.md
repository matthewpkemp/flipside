# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Linux desk users: people with one Dell monitor that has a built-in KVM, shared
between their Linux computer and a Windows or Mac computer. They are practical
and comfortable with a terminal, but not necessarily interested in DDC/CI
internals. They arrive from GitHub or a search, usually mid-setup, and want to
know three things quickly: does this do on Linux what Dell's app does on my other
computer, will it work with my monitor, and how do I install it.

## Product Purpose

Flipside lets the Linux computer switch the monitor's input, and with it the
KVM's keyboard, mouse and webcam. It also covers brightness, contrast, display
mode, speaker volume, picture-by-picture, audio that follows the KVM, and dimming
when idle. The website exists to explain that clearly and get people to a working
install. Success is a visitor who understands what it does in one screen, and
finds install steps and compatibility without hunting.

## Positioning

The Linux side of a shared Dell KVM monitor: it does on Linux what Dell's own
app does on Windows and macOS, so a mixed desk switches both ways.

## Operating Context

- Runs only on the Linux computer. The Windows or Mac computer on the other input
  uses Dell Display and Peripheral Manager (DDPM) or the monitor's buttons; the
  two never talk to each other, each just sets the monitor's input.
- Surfaces: a `flipside` CLI (often bound to a keyboard shortcut), a COSMIC panel
  applet, and a systemd user service (audio follows the KVM, idle dimming).
- Visitors meet it on GitHub (README) and the GitHub Pages site in `docs/`.
- Installed from release packages (.deb, .rpm) or built from source with `make`.

## Capabilities and Constraints

- Talks DDC/CI over Linux i2c-dev; works over HDMI and USB-C/Thunderbolt.
- Tested on a Dell U4025QW only. Other Dell KVM monitors (U3424WE, U3224KB,
  U2724DE) are expected to work but untested; generic DDC/CI monitors get input
  switching and brightness only.
- Picture-in-picture is advertised by the U4025QW but refused; picture-by-picture
  layouts work. Layout restore after PBP is COSMIC-only. Idle dimming needs a
  Wayland compositor with ext-idle-notify.
- Windows and macOS are not supported.
- Terminology: "switch" (not "flip") in UI copy; the monitor's inputs are named
  as the monitor names them (Thunderbolt, DisplayPort-1, HDMI-1).

## Brand Commitments

- Name: Flipside. MIT licensed. Independent of Dell: never use Dell's logo,
  marks, product photography or corporate blue-and-white styling, and keep the
  not-affiliated disclaimer easy to find.
- Personality: calm, precise, quiet. A small, well-made utility that does one
  physical thing reliably. The voice is plain and exact: real numbers, real
  commands, honest limits. Confidence comes from specifics, not volume.
- No personal details of the author's own desk (which computers, what they're
  used for) in public copy.
- Anti-references:
  - Generic SaaS landing pages: gradient heroes, identical feature-card grids,
    stats strips, "Get started free" energy.
  - Anything that could read as an official Dell page.
  - Hacker-terminal cliché: black backgrounds, green monospace, glitch effects.
  - Editorial-magazine affectation: big italic serif headlines, ruled columns,
    broadsheet layout.

## Evidence on Hand

- Real CLI output formats (from `crates/flipside/src/main.rs`), with serial
  numbers removed.
- The COSMIC applet popup (`crates/cosmic-applet-flipside/src/main.rs`); shown as
  a labelled illustration.
- Measured PBP resolutions and VCP codes (README, Picture-by-picture section).
- None of: testimonials, user counts, press, benchmarks, photos. Do not invent
  them.

## Product Principles

1. **Show the mechanism.** One clear depiction of what moves when you switch
   (picture, USB hub, sound) beats any amount of adjectives.
2. **Specific over loud.** Exact commands, measured values and named hardware
   carry the confidence. No hype words.
3. **Quiet until touched.** Nothing moves on its own; motion answers the
   visitor's actions, the way the tool answers a hotkey.
4. **Honest about limits.** What is tested, what should work and what doesn't
   are stated plainly, close to the install steps.
5. **Independent, visibly.** Never looks like Dell's; clear about which side of
   the desk it serves.

## Accessibility & Inclusion

WCAG 2.2 AA: body text at least 4.5:1, large text 3:1, full keyboard operation
with visible focus, every animation has a reduced-motion alternative, no
information carried by color alone, and the interactive demo is usable and
announced for screen readers.
