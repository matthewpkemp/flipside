//! COSMIC panel applet for Dell monitors: switch inputs (the KVM moves USB
//! along), adjust brightness / contrast / display mode / picture-by-picture /
//! speaker volume, and
//! scroll on the panel icon to change the monitor's volume.

use cosmic::app::{Core, Task};
use cosmic::applet::{menu_button, padded_control};
use cosmic::iced::mouse::ScrollDelta;
use cosmic::iced::window::Id;
use cosmic::iced::{Alignment, Length, Rectangle};
use cosmic::surface::action::{app_popup, destroy_popup};
use cosmic::widget::dropdown::popup_dropdown;
use cosmic::widget::{button, divider, icon, mouse_area, slider, text, Column, Row};
use cosmic::Element;
use flipside_core::{input_name, Config, Feature, Kvm, Level, LevelChange, ModeFeature, Pbp};

const APP_ID: &str = "io.github.flipside.CosmicApplet";
const PANEL_ICON: &str = "video-display-symbolic";
/// Volume change per scroll notch.
const SCROLL_STEP: i32 = 5;
/// Touchpad pixels that count as one notch.
const PIXELS_PER_NOTCH: f32 = 24.0;

fn main() -> cosmic::iced::Result {
    cosmic::applet::run::<Applet>(())
}

// ---------------------------------------------------------------------------
// State gathered off the UI thread
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Snapshot {
    monitor: String,
    connector: String,
    current: Option<u8>,
    inputs: Vec<InputEntry>,
    /// Supported continuous controls, in display order.
    levels: Vec<Level>,
    display_modes: Vec<(u8, String)>,
    display_mode: Option<u8>,
    pbp: Option<Pbp>,
    pbp_layouts: Vec<(u8, String)>,
}

impl Snapshot {
    /// Inputs that can go in the second PBP window (anything but the main).
    fn pbp_second_choices(&self) -> Vec<&InputEntry> {
        let main = self.pbp.map(|p| p.main).or(self.current);
        self.inputs
            .iter()
            .filter(|i| Some(i.value) != main)
            .collect()
    }
    fn level(&self, f: Feature) -> Option<&Level> {
        self.levels.iter().find(|l| l.feature == f)
    }
    fn set_level(&mut self, l: Level) {
        match self.levels.iter_mut().find(|x| x.feature == l.feature) {
            Some(x) => *x = l,
            None => self.levels.push(l),
        }
    }
}

#[derive(Debug, Clone)]
struct InputEntry {
    value: u8,
    label: String,
    name: String,
}

/// Divider plus a caption heading.
fn section<'a>(
    c: Column<'a, Message, cosmic::Theme>,
    title: &'static str,
) -> Column<'a, Message, cosmic::Theme> {
    c.push(padded_control(divider::horizontal::default()))
        .push(padded_control(text::caption(title)))
}

fn open_kvm() -> Result<Kvm, String> {
    let cfg = Config::load().map_err(|e| e.to_string())?;
    Kvm::find(None, cfg).map_err(|e| e.to_string())
}

fn snapshot(kvm: &mut Kvm) -> Snapshot {
    let inputs = kvm
        .inputs()
        .into_iter()
        .map(|v| InputEntry {
            value: v,
            label: kvm.label(v),
            name: input_name(v),
        })
        .collect();
    let levels = Feature::ALL
        .iter()
        .filter_map(|&f| kvm.level(f).ok())
        .collect();
    let display_modes = kvm.modes(ModeFeature::DisplayMode);
    let display_mode = if display_modes.is_empty() {
        None
    } else {
        kvm.mode(ModeFeature::DisplayMode).ok()
    };
    let pbp_layouts = kvm.pbp_layouts();
    let pbp = if kvm.has_pbp() { kvm.pbp().ok() } else { None };
    Snapshot {
        monitor: kvm.monitor.name(),
        connector: kvm.monitor.connector.clone(),
        current: kvm.current_input().ok(),
        inputs,
        levels,
        display_modes,
        display_mode,
        pbp,
        pbp_layouts,
    }
}

fn load_blocking() -> Result<Snapshot, String> {
    Ok(snapshot(&mut open_kvm()?))
}

fn switch_blocking(target: Option<u8>) -> Result<Snapshot, String> {
    let mut kvm = open_kvm()?;
    let value = match target {
        Some(v) => v,
        None => kvm.next_input().map_err(|e| e.to_string())?,
    };
    let ok = kvm.switch(value, true).map_err(|e| e.to_string())?;
    let mut snap = snapshot(&mut kvm);
    if !ok {
        return Err(format!("{} did not confirm the switch", snap.monitor));
    }
    snap.current = Some(value);
    Ok(snap)
}

fn pbp_blocking(layout: Option<u8>, second: Option<u8>) -> Result<Snapshot, String> {
    let mut kvm = open_kvm()?;
    if let Some(v) = second {
        kvm.set_pbp_input(v).map_err(|e| e.to_string())?;
    }
    if let Some(l) = layout {
        let (ok, _) = kvm.change_pbp(l).map_err(|e| e.to_string())?;
        if !ok {
            return Err(format!(
                "{} ignored layout {}",
                kvm.monitor.name(),
                ModeFeature::Pbp.value_name(l)
            ));
        }
    }
    Ok(snapshot(&mut kvm))
}

fn level_blocking(f: Feature, change: LevelChange) -> Result<Level, String> {
    open_kvm()?
        .change_level(f, change)
        .map_err(|e| e.to_string())
}

fn mode_blocking(value: u8) -> Result<u8, String> {
    open_kvm()?
        .set_mode(ModeFeature::DisplayMode, value)
        .map_err(|e| e.to_string())?;
    Ok(value)
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

// ---------------------------------------------------------------------------
// Applet
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Applet {
    core: Core,
    popup: Option<Id>,
    snap: Option<Snapshot>,
    error: Option<String>,
    /// An input switch or PBP change is in flight.
    busy: bool,
    /// What `busy` is doing, for the status line.
    busy_label: &'static str,
    /// Slider position while dragging; written to the monitor on release.
    drag: Option<(Feature, u16)>,
    /// A level write is in flight (one at a time: DDC is a slow, shared bus).
    level_busy: bool,
    /// Volume steps from scrolling not yet sent to the monitor.
    scroll_pending: i32,
    /// Fractional touchpad scroll not yet worth a notch.
    scroll_acc: f32,
}

#[derive(Debug, Clone)]
enum Message {
    Surface(cosmic::surface::Action<Message>),
    PopupClosed(Id),
    OpenPopup(Rectangle<i32>),
    Refresh,
    Loaded(Result<Snapshot, String>),
    /// None = next input in the cycle
    Switch(Option<u8>),
    Switched(Result<Snapshot, String>),
    LevelDrag(Feature, u16),
    LevelCommit(Feature),
    ToggleMute,
    LevelDone(Result<Level, String>),
    SetMode(u8),
    /// Index into Snapshot::pbp_layouts
    SetPbpLayout(usize),
    /// Index into Snapshot::pbp_second_choices
    SetPbpSecond(usize),
    ModeDone(Result<u8, String>),
    Scroll(ScrollDelta),
}

impl Applet {
    fn refresh(&mut self) -> Task<Message> {
        cosmic::task::future(async { Message::Loaded(blocking(load_blocking).await) })
    }

    fn send_level(&mut self, f: Feature, change: LevelChange) -> Task<Message> {
        self.level_busy = true;
        cosmic::task::future(async move {
            Message::LevelDone(blocking(move || level_blocking(f, change)).await)
        })
    }

    /// Send accumulated scroll steps as one write, if the bus is free.
    fn flush_scroll(&mut self) -> Task<Message> {
        if self.level_busy || self.scroll_pending == 0 {
            return Task::none();
        }
        if self
            .snap
            .as_ref()
            .and_then(|s| s.level(Feature::Volume))
            .is_none()
        {
            self.scroll_pending = 0;
            return Task::none();
        }
        let steps = std::mem::take(&mut self.scroll_pending);
        let delta = (steps.unsigned_abs() as u16).saturating_mul(SCROLL_STEP as u16);
        let change = if steps > 0 {
            LevelChange::Up(delta)
        } else {
            LevelChange::Down(delta)
        };
        self.send_level(Feature::Volume, change)
    }

    fn tooltip(&self) -> String {
        let Some(s) = &self.snap else {
            return "Flipside".into();
        };
        let cur = s.current.map(|c| {
            s.inputs
                .iter()
                .find(|i| i.value == c)
                .map(|i| i.label.clone())
                .unwrap_or_else(|| input_name(c))
        });
        let mut t = format!(
            "{}: {}",
            s.monitor,
            cur.unwrap_or_else(|| "unknown input".into())
        );
        if let Some(v) = s.level(Feature::Volume) {
            if v.muted() {
                t.push_str(" · muted");
            } else {
                t.push_str(&format!(" · volume {}", v.level));
            }
        }
        t
    }

    fn level_row(&self, l: &Level) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let f = l.feature;
        let value = match self.drag {
            Some((df, v)) if df == f => v,
            _ => l.level,
        };
        let pct = value as u32 * 100 / l.max.max(1) as u32;
        let (glyph, fallback) = match f {
            Feature::Brightness => ("display-brightness-symbolic", "weather-clear-symbolic"),
            Feature::Contrast => ("contrast-symbolic", "color-select-symbolic"),
            Feature::Volume => (
                match pct {
                    0 => "audio-volume-muted-symbolic",
                    1..=33 => "audio-volume-low-symbolic",
                    34..=66 => "audio-volume-medium-symbolic",
                    _ => "audio-volume-high-symbolic",
                },
                "audio-speakers-symbolic",
            ),
        };
        let glyph = icon::from_name(glyph)
            .fallback(Some(icon::IconFallback::Names(vec![fallback.into()])))
            .size(16);
        let lead: Element<'_, Message> = if f == Feature::Volume {
            button::icon(glyph)
                .tooltip(if value == 0 { "Unmute" } else { "Mute" })
                .on_press_maybe((!self.level_busy).then_some(Message::ToggleMute))
                .into()
        } else {
            // Same footprint as the mute button so sliders line up.
            button::icon(glyph).into()
        };
        let bar = slider(0..=l.max, value, move |v| Message::LevelDrag(f, v))
            .on_release(Message::LevelCommit(f))
            .width(Length::Fill);
        padded_control(
            Row::new()
                .spacing(spacing.space_xs)
                .align_y(Alignment::Center)
                .push(lead)
                .push(bar)
                .push(text::body(format!("{value}")).width(Length::Fixed(28.0))),
        )
        .into()
    }

    fn mode_row(&self, s: &Snapshot) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let mut row = Row::new()
            .spacing(spacing.space_xxs)
            .align_y(Alignment::Center);
        for (v, name) in &s.display_modes {
            let active = s.display_mode == Some(*v);
            let b = if active {
                button::suggested(name.clone())
            } else {
                button::standard(name.clone())
            };
            row = row.push(
                b.on_press_maybe((!active && !self.level_busy).then_some(Message::SetMode(*v))),
            );
        }
        padded_control(row).into()
    }

    fn pbp_rows(&self, s: &Snapshot) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let parent = self.popup.unwrap_or(Id::NONE);
        let p = s.pbp.unwrap_or(Pbp {
            layout: 0,
            second: 0,
            main: 0,
        });
        let names: Vec<String> = s.pbp_layouts.iter().map(|(_, n)| n.clone()).collect();
        let sel = s.pbp_layouts.iter().position(|(v, _)| *v == p.layout);
        let seconds = s.pbp_second_choices();
        let second_names: Vec<String> = seconds.iter().map(|i| i.label.clone()).collect();
        let second_sel = seconds.iter().position(|i| i.value == p.second);
        let row = |label: &'static str, w: Element<'static, Message>| {
            Row::new()
                .spacing(spacing.space_xs)
                .align_y(Alignment::Center)
                .push(text::body(label).width(Length::Fill))
                .push(w)
        };
        let layout_dd: Element<'static, Message> = popup_dropdown(
            names,
            sel,
            Message::SetPbpLayout,
            parent,
            Message::Surface,
            |m| m,
        )
        .into();
        let second_dd: Element<'static, Message> = popup_dropdown(
            second_names,
            second_sel,
            Message::SetPbpSecond,
            parent,
            Message::Surface,
            |m| m,
        )
        .into();
        let mut col = Column::new()
            .spacing(spacing.space_xxs)
            .push(row("Layout", layout_dd))
            .push(row("Second window", second_dd));
        if p.layout != 0 {
            let main = s
                .inputs
                .iter()
                .find(|i| i.value == p.main)
                .map(|i| i.label.clone())
                .unwrap_or_else(|| input_name(p.main));
            col = col.push(text::caption(format!(
                "Left: {main} (keyboard and mouse follow it)"
            )));
        }
        padded_control(col).into()
    }

    fn start_pbp(&mut self, layout: Option<u8>, second: Option<u8>) -> Task<Message> {
        if self.busy {
            return Task::none();
        }
        self.busy = true;
        self.busy_label = "Changing layout… the screen will blank for a moment";
        self.error = None;
        cosmic::task::future(async move {
            Message::Switched(blocking(move || pbp_blocking(layout, second)).await)
        })
    }

    fn popup_view(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let mut content = Column::new()
            .padding([spacing.space_xs, 0])
            .width(Length::Fill);

        match &self.snap {
            Some(s) => {
                content = content.push(padded_control(
                    Column::new()
                        .push(text::heading(s.monitor.clone()))
                        .push(text::caption(format!("{} · DDC/CI", s.connector))),
                ));
                content = content.push(padded_control(divider::horizontal::default()));
                for i in &s.inputs {
                    let active = s.current == Some(i.value);
                    let glyph = match i.value {
                        0x13 | 0x19 | 0x1B => "thunderbolt-symbolic",
                        _ => "video-display-symbolic",
                    };
                    let mut labels = Column::new().push(text::body(i.label.clone()));
                    if i.label != i.name {
                        labels = labels.push(text::caption(i.name.clone()));
                    }
                    let line = Row::new()
                        .spacing(spacing.space_xs)
                        .align_y(Alignment::Center)
                        .push(
                            icon::from_name(glyph)
                                .fallback(Some(icon::IconFallback::Names(vec![
                                    "video-display-symbolic".into(),
                                ])))
                                .size(16),
                        )
                        .push(labels.width(Length::Fill))
                        .push_maybe(
                            active.then(|| icon::from_name("object-select-symbolic").size(16)),
                        );
                    let mut btn = menu_button(line);
                    if !self.busy && !active {
                        btn = btn.on_press(Message::Switch(Some(i.value)));
                    }
                    content = content.push(btn);
                }

                let picture: Vec<&Level> = [Feature::Brightness, Feature::Contrast]
                    .iter()
                    .filter_map(|&f| s.level(f))
                    .collect();
                if !picture.is_empty() || !s.display_modes.is_empty() {
                    content = section(content, "Display");
                    for l in picture {
                        content = content.push(self.level_row(l));
                    }
                    if !s.display_modes.is_empty() {
                        content = content.push(self.mode_row(s));
                    }
                }
                if s.pbp.is_some() && s.pbp_layouts.len() > 1 {
                    content = section(content, "Split screen");
                    content = content.push(self.pbp_rows(s));
                }
                if let Some(v) = s.level(Feature::Volume) {
                    content = section(content, "Monitor speakers");
                    content = content.push(self.level_row(v));
                }
            }
            None if self.error.is_none() => {
                content = content.push(padded_control(text::body("Looking for monitors…")));
            }
            None => {}
        }

        if self.busy {
            content = content.push(padded_control(text::caption(self.busy_label)));
        }
        if let Some(err) = &self.error {
            content = content.push(padded_control(text::caption(err.clone())));
        }

        content = content.push(padded_control(divider::horizontal::default()));
        let mut next = menu_button(text::body("Switch to next input"));
        let mut refresh = menu_button(text::body("Refresh"));
        if !self.busy {
            next = next.on_press(Message::Switch(None));
            refresh = refresh.on_press(Message::Refresh);
        }
        content = content.push(next).push(refresh);

        self.core.applet.popup_container(content).into()
    }
}

impl cosmic::Application for Applet {
    type Executor = cosmic::executor::Default;
    type Flags = ();
    type Message = Message;
    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, _flags: ()) -> (Self, Task<Message>) {
        let mut app = Applet {
            core,
            ..Default::default()
        };
        let t = app.refresh();
        (app, t)
    }

    fn on_close_requested(&self, id: Id) -> Option<Message> {
        Some(Message::PopupClosed(id))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Surface(a) => return cosmic::task::message(cosmic::Action::Surface(a)),
            Message::PopupClosed(id) => {
                if self.popup == Some(id) {
                    self.popup = None;
                }
            }
            Message::OpenPopup(anchor) => {
                let open = app_popup::<Applet>(
                    |_| Default::default(),
                    move |state: &mut Applet| {
                        let new_id = Id::unique();
                        state.popup = Some(new_id);
                        let mut settings = state.core.applet.get_popup_settings(
                            state.core.main_window_id().unwrap(),
                            new_id,
                            None,
                            None,
                            None,
                        );
                        settings.positioner.anchor_rect = anchor;
                        settings
                    },
                    Some(Box::new(|state: &Applet| {
                        state.popup_view().map(cosmic::Action::App)
                    })),
                );
                // Re-read everything on open: the OSD or the other computer may
                // have changed the input, picture or volume meanwhile.
                return Task::batch([
                    cosmic::task::message(cosmic::Action::Surface(open)),
                    self.refresh(),
                ]);
            }
            Message::Refresh => return self.refresh(),
            Message::Loaded(r) => match r {
                Ok(s) => {
                    self.snap = Some(s);
                    self.error = None;
                }
                Err(e) => self.error = Some(e),
            },
            Message::Switch(target) => {
                if self.busy {
                    return Task::none();
                }
                self.busy = true;
                self.busy_label = "Switching…";
                self.error = None;
                return cosmic::task::future(async move {
                    Message::Switched(blocking(move || switch_blocking(target)).await)
                });
            }
            Message::Switched(r) => {
                self.busy = false;
                match r {
                    Ok(s) => self.snap = Some(s),
                    Err(e) => {
                        self.error = Some(e);
                        return self.refresh();
                    }
                }
            }
            Message::LevelDrag(f, v) => self.drag = Some((f, v)),
            Message::LevelCommit(f) => {
                if let Some((df, v)) = self.drag {
                    if df == f {
                        return self.send_level(f, LevelChange::Set(v));
                    }
                }
            }
            Message::ToggleMute => {
                if !self.level_busy {
                    return self.send_level(Feature::Volume, LevelChange::ToggleMute);
                }
            }
            Message::LevelDone(r) => {
                self.level_busy = false;
                match r {
                    Ok(l) => {
                        if matches!(self.drag, Some((f, _)) if f == l.feature) {
                            self.drag = None;
                        }
                        // Keep the optimistic scroll value if more steps are queued.
                        if self.scroll_pending == 0 || l.feature != Feature::Volume {
                            if let Some(s) = &mut self.snap {
                                s.set_level(l);
                            }
                        }
                    }
                    Err(e) => {
                        self.drag = None;
                        self.scroll_pending = 0;
                        self.error = Some(e);
                    }
                }
                return self.flush_scroll();
            }
            Message::SetMode(v) => {
                if !self.level_busy {
                    self.level_busy = true;
                    return cosmic::task::future(async move {
                        Message::ModeDone(blocking(move || mode_blocking(v)).await)
                    });
                }
            }
            Message::SetPbpLayout(i) => {
                let layout = self
                    .snap
                    .as_ref()
                    .and_then(|s| s.pbp_layouts.get(i))
                    .map(|(v, _)| *v);
                if let Some(l) = layout {
                    if self.snap.as_ref().and_then(|s| s.pbp).map(|p| p.layout) != Some(l) {
                        return self.start_pbp(Some(l), None);
                    }
                }
            }
            Message::SetPbpSecond(i) => {
                let v = self
                    .snap
                    .as_ref()
                    .and_then(|s| s.pbp_second_choices().get(i).map(|e| e.value));
                if let Some(v) = v {
                    return self.start_pbp(None, Some(v));
                }
            }
            Message::ModeDone(r) => {
                self.level_busy = false;
                match r {
                    Ok(v) => {
                        if let Some(s) = &mut self.snap {
                            s.display_mode = Some(v);
                        }
                    }
                    Err(e) => self.error = Some(e),
                }
                return self.flush_scroll();
            }
            Message::Scroll(delta) => {
                let notches = match delta {
                    ScrollDelta::Lines { y, .. } => y,
                    ScrollDelta::Pixels { y, .. } => y / PIXELS_PER_NOTCH,
                };
                self.scroll_acc += notches;
                let whole = self.scroll_acc.trunc();
                if whole != 0.0 {
                    self.scroll_acc -= whole;
                    self.scroll_pending += whole as i32;
                    // Show the change right away; the monitor catches up.
                    if let Some(v) = self
                        .snap
                        .as_mut()
                        .and_then(|s| s.levels.iter_mut().find(|l| l.feature == Feature::Volume))
                    {
                        let next = v.level as i32 + whole as i32 * SCROLL_STEP;
                        v.level = next.clamp(0, v.max as i32) as u16;
                    }
                    return self.flush_scroll();
                }
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let have_popup = self.popup;
        let btn = self
            .core
            .applet
            .icon_button(PANEL_ICON)
            .on_press_with_rectangle(move |offset, bounds| match have_popup {
                Some(id) => Message::Surface(destroy_popup(id)),
                None => Message::OpenPopup(Rectangle {
                    x: (bounds.x - offset.x) as i32,
                    y: (bounds.y - offset.y) as i32,
                    width: bounds.width as i32,
                    height: bounds.height as i32,
                }),
            });
        // Scroll on the icon = monitor speaker volume, like the sound applet.
        let btn = mouse_area(btn).on_scroll(Message::Scroll);
        Element::from(self.core.applet.applet_tooltip::<Message>(
            btn,
            self.tooltip(),
            self.popup.is_some(),
            Message::Surface,
            None,
        ))
    }

    fn view_window(&self, _id: Id) -> Element<'_, Message> {
        self.popup_view()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::applet::style())
    }
}
