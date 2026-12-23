//! Idle detection through the Wayland `ext-idle-notify-v1` protocol (COSMIC,
//! Sway, Hyprland, KDE, ...). The compositor tells us when the seat has been
//! idle for N ms and when input resumes. Idle inhibitors (video players,
//! presentations) hold the timer back, as they do for screen blanking.

use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1, ext_idle_notifier_v1,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleEvent {
    Idle,
    Active,
    /// No compositor or no idle protocol; the dimmer stays off.
    Unavailable,
}

struct State {
    tx: Sender<IdleEvent>,
    seat: Option<wl_seat::WlSeat>,
    notifier: Option<ext_idle_notifier_v1::ExtIdleNotifierV1>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind(name, version.min(5), qh, ()));
                }
                "ext_idle_notifier_v1" => {
                    state.notifier = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ext_idle_notification_v1::ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let ev = match event {
            ext_idle_notification_v1::Event::Idled => IdleEvent::Idle,
            ext_idle_notification_v1::Event::Resumed => IdleEvent::Active,
            _ => return,
        };
        let _ = state.tx.send(ev);
    }
}

wayland_client::delegate_noop!(State: ignore wl_seat::WlSeat);
wayland_client::delegate_noop!(State: ext_idle_notifier_v1::ExtIdleNotifierV1);

fn run_once(timeout: Duration, tx: &Sender<IdleEvent>) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland display: {e}"))?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut state = State {
        tx: tx.clone(),
        seat: None,
        notifier: None,
    };
    queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
    let (Some(seat), Some(notifier)) = (state.seat.clone(), state.notifier.clone()) else {
        let _ = tx.send(IdleEvent::Unavailable);
        return Err("compositor has no ext-idle-notify-v1".into());
    };
    let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
    let _notification = notifier.get_idle_notification(ms, &seat, &qh, ());
    loop {
        queue
            .blocking_dispatch(&mut state)
            .map_err(|e| format!("Wayland connection lost: {e}"))?;
    }
}

/// Watch for `timeout` of idleness on a background thread, forever; reconnects
/// if the compositor restarts. A timeout of zero disables the watcher.
pub fn spawn(timeout: Duration, tx: Sender<IdleEvent>, log: fn(String)) {
    if timeout.is_zero() {
        return;
    }
    thread::spawn(move || loop {
        if let Err(e) = run_once(timeout, &tx) {
            log(format!("idle watcher: {e}; retrying in 30s"));
            // A compositor that went away may come back with us still "idle".
            let _ = tx.send(IdleEvent::Active);
        }
        thread::sleep(Duration::from_secs(30));
    });
}
