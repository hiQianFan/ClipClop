mod lifecycle;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};

use serde::Serialize;
#[cfg(not(target_os = "macos"))]
use tauri::PhysicalSize;
use tauri::{Emitter, LogicalSize, Manager, PhysicalPosition, WebviewWindow};

use crate::state::AppState;

pub(crate) use lifecycle::PanelLifecycleState;

pub(crate) const MAIN_LABEL: &str = "main";
pub(crate) const QUICK_LABEL: &str = "quick";

const SHADOW_INSET: f64 = 20.0;
const PANEL_CONTENT_WIDTH: f64 = 800.0;
const PANEL_CONTENT_HEIGHT: f64 = 600.0;
const QUICK_WINDOW_WIDTH: f64 = 360.0;
const QUICK_WINDOW_HEIGHT: f64 = 604.0;
const BLUR_HIDE_DELAY: Duration = Duration::from_millis(180);
const IDLE_RECLAIM_DELAY: Duration = Duration::from_secs(20);

type IdleAction = Arc<dyn Fn() + Send + Sync>;

struct IdleReclaimInner {
    generation: u64,
    deadline: Option<Instant>,
    action: Option<IdleAction>,
    worker_started: bool,
    shutdown: bool,
}

pub struct IdleReclaimState {
    shared: Arc<(Mutex<IdleReclaimInner>, Condvar)>,
}

impl Default for IdleReclaimState {
    fn default() -> Self {
        Self {
            shared: Arc::new((
                Mutex::new(IdleReclaimInner {
                    generation: 0,
                    deadline: None,
                    action: None,
                    worker_started: false,
                    shutdown: false,
                }),
                Condvar::new(),
            )),
        }
    }
}

impl Drop for IdleReclaimState {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.shared.0.lock() {
            inner.shutdown = true;
            inner.deadline = None;
            inner.action = None;
            self.shared.1.notify_all();
        }
    }
}

impl IdleReclaimState {
    pub fn cancel(&self) {
        if let Ok(mut inner) = self.shared.0.lock() {
            inner.generation = inner.generation.wrapping_add(1);
            inner.deadline = None;
            inner.action = None;
            self.shared.1.notify_all();
        }
    }

    pub fn schedule(&self, delay: Duration, action: impl Fn() + Send + Sync + 'static) {
        let Ok(mut inner) = self.shared.0.lock() else {
            return;
        };
        if inner.shutdown {
            return;
        }
        inner.generation = inner.generation.wrapping_add(1);
        inner.deadline = Some(Instant::now() + delay);
        inner.action = Some(Arc::new(action));
        if !inner.worker_started {
            inner.worker_started = true;
            let shared = self.shared.clone();
            if std::thread::Builder::new()
                .name("clipclop-idle-reclaim".into())
                .spawn(move || run_idle_reclaim_loop(shared))
                .is_err()
            {
                inner.worker_started = false;
            }
        }
        self.shared.1.notify_all();
    }
}

fn run_idle_reclaim_loop(shared: Arc<(Mutex<IdleReclaimInner>, Condvar)>) {
    let (lock, wake) = (&shared.0, &shared.1);
    let mut guard = match lock.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    loop {
        if guard.shutdown {
            return;
        }
        let Some(deadline) = guard.deadline else {
            guard = match wake.wait(guard) {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            continue;
        };
        let now = Instant::now();
        if now < deadline {
            let (next, _) = match wake.wait_timeout(guard, deadline - now) {
                Ok(result) => result,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard = next;
            continue;
        }
        let generation = guard.generation;
        let action = guard.action.take();
        guard.deadline = None;
        drop(guard);
        if let Some(action) = action {
            action();
        }
        guard = match lock.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard.generation != generation {
            continue;
        }
    }
}

fn schedule_idle_reclaim(app: &tauri::AppHandle) {
    let lifecycle = app.state::<PanelLifecycleState>();
    if lifecycle.is_shown(MAIN_LABEL) || lifecycle.is_shown(QUICK_LABEL) {
        return;
    }
    let handle = app.clone();
    app.state::<IdleReclaimState>()
        .schedule(IDLE_RECLAIM_DELAY, move || {
            let lifecycle = handle.state::<PanelLifecycleState>();
            if lifecycle.is_shown(MAIN_LABEL) || lifecycle.is_shown(QUICK_LABEL) {
                return;
            }
            if let Err(error) = handle.state::<AppState>().history.with_current(|env| {
                env.assets.clear_memory_caches();
                env.history.reclaim_memory()
            }) {
                log::warn!("idle memory reclaim failed: {error}");
            }
            release_heap_memory();
            log::debug!("idle memory reclaim completed");
        });
}

#[cfg(target_os = "macos")]
fn release_heap_memory() {
    extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    unsafe {
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
}

#[cfg(not(target_os = "macos"))]
fn release_heap_memory() {}

#[derive(Default)]
pub struct PreviewState {
    active: AtomicBool,
}

impl PreviewState {
    pub(crate) fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::SeqCst);
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum HideReason {
    Blur,
    Escape,
    Paste,
    Shortcut,
}

#[derive(Default)]
pub struct QuickSelectionState(Mutex<Option<String>>);

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct MainPanelRequest {
    selected_id: Option<String>,
    settings: bool,
    permission_guide: bool,
}

impl QuickSelectionState {
    pub(crate) fn set(&self, id: Option<String>) {
        *self.0.lock().unwrap_or_else(|state| state.into_inner()) = id;
    }

    pub(crate) fn get(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(|state| state.into_inner())
            .clone()
    }
}

fn panel_content_size(work_area_width: f64, work_area_height: f64) -> (f64, f64) {
    let max_width = (work_area_width - SHADOW_INSET * 2.0).max(0.0);
    let max_height = (work_area_height - SHADOW_INSET * 2.0).max(0.0);
    (
        PANEL_CONTENT_WIDTH.min(max_width),
        PANEL_CONTENT_HEIGHT.min(max_height),
    )
}

pub(crate) fn resize_panel_for_monitor(window: &WebviewWindow) {
    let Ok(Some(monitor)) = window.current_monitor() else {
        return;
    };
    let work_area = monitor
        .work_area()
        .size
        .to_logical::<f64>(monitor.scale_factor());
    resize_panel(window, work_area.width, work_area.height);
}

fn resize_panel(window: &WebviewWindow, work_area_width: f64, work_area_height: f64) {
    let (content_width, content_height) = panel_content_size(work_area_width, work_area_height);
    let target = LogicalSize::new(
        content_width + SHADOW_INSET * 2.0,
        content_height + SHADOW_INSET * 2.0,
    );
    let current = window
        .inner_size()
        .map(|size| size.to_logical::<f64>(window.scale_factor().unwrap_or(1.0)));
    if current.is_ok_and(|size| size == target) {
        return;
    }
    let _ = window.set_size(target);
}

pub(crate) fn show_panel(app: &tauri::AppHandle) {
    show_full_panel(app);
}

pub(crate) fn show_full_panel(app: &tauri::AppHandle) {
    show(app, MAIN_LABEL, None);
    emit_main_request(app, MainPanelRequest::default());
}

pub(crate) fn open_full_panel(
    app: &tauri::AppHandle,
    selected_id: Option<String>,
    settings: bool,
    permission_guide: bool,
) {
    // Show first so the quick panel still owns the original external target.
    show(app, MAIN_LABEL, None);
    if app.state::<PanelLifecycleState>().is_shown(QUICK_LABEL) {
        let _ = hide_panel(app, QUICK_LABEL, HideReason::Shortcut);
    }
    emit_main_request(
        app,
        MainPanelRequest {
            selected_id,
            settings,
            permission_guide,
        },
    );
}

pub(crate) fn toggle_quick_panel(app: &tauri::AppHandle, anchor: PhysicalPosition<f64>) {
    toggle_from_tray(app, QUICK_LABEL, Some(anchor));
}

pub(crate) fn toggle_full_panel(app: &tauri::AppHandle) {
    toggle_from_tray(app, MAIN_LABEL, None);
}

fn toggle_from_tray(
    app: &tauri::AppHandle,
    label: &'static str,
    anchor: Option<PhysicalPosition<f64>>,
) {
    if app.state::<PanelLifecycleState>().is_shown(label) {
        if let Err(error) = hide_panel(app, label, HideReason::Shortcut) {
            log::warn!("failed to hide panel from tray: {error}");
        }
    } else {
        if label == MAIN_LABEL {
            show_full_panel(app);
        } else {
            show(app, label, anchor);
        }
    }
}

fn show(app: &tauri::AppHandle, label: &'static str, _anchor: Option<PhysicalPosition<f64>>) {
    #[cfg(target_os = "macos")]
    if tauri_nspanel::objc2::MainThreadMarker::new().is_none() {
        let app_for_main = app.clone();
        if let Err(error) = macos::on_main(app, move |_| show(&app_for_main, label, _anchor)) {
            log::warn!("show_panel: main-thread dispatch failed: {error}");
        }
        return;
    }
    app.state::<IdleReclaimState>().cancel();
    app.state::<AppState>().paste.begin_panel_session();
    let lifecycle = app.state::<PanelLifecycleState>();
    if !lifecycle.is_shown(MAIN_LABEL) && !lifecycle.is_shown(QUICK_LABEL) {
        app.state::<AppState>().paste.capture_target();
    }
    let Some(window) = app.get_webview_window(label) else {
        log::warn!("show_panel: {label} window is unavailable");
        return;
    };

    #[cfg(target_os = "windows")]
    if let Err(error) = window.set_always_on_top(true) {
        log::warn!("show_panel: failed to restore topmost state: {error}");
    }

    lifecycle.begin_show(label, window.is_focused().unwrap_or(false));

    if label == QUICK_LABEL {
        #[cfg(target_os = "macos")]
        if !macos::layout_quick_panel(app, label) {
            log::warn!("show_panel: keeping the previous quick panel frame");
        }
        #[cfg(not(target_os = "macos"))]
        if let Some(anchor) = _anchor {
            layout_quick_panel(&window, anchor);
        }
    } else {
        #[cfg(target_os = "macos")]
        if !macos::layout_main_panel(app, label) {
            log::warn!("show_panel: falling back to the current main panel layout");
            resize_panel_for_monitor(&window);
            let _ = window.center();
        }
        #[cfg(not(target_os = "macos"))]
        {
            resize_panel_for_monitor(&window);
            let _ = window.center();
        }
    }

    #[cfg(target_os = "macos")]
    {
        // Tauri's window set_focus also activates NSApplication on macOS.
        if macos::show_as_panel(app, label) {
            let webview: &tauri::Webview = window.as_ref();
            if let Err(error) = webview.set_focus() {
                log::warn!("show_panel: webview responder request failed: {error}");
            }
            lifecycle.mark_focused(label);
        } else {
            log::warn!("show_panel: native panel did not acquire keyboard focus");
        }
        if label == QUICK_LABEL {
            let _ = window.emit("quick_panel_shown", ());
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        if let Err(error) = window.show() {
            lifecycle.mark_hidden(label);
            log::error!("show_panel: failed to show window: {error}");
            return;
        }

        #[cfg(target_os = "windows")]
        {
            let outcome = windows::focus_foreground(&window);
            if outcome.has_focus() {
                lifecycle.mark_focused(label);
                log::info!("show_panel: foreground acquired ({outcome:?})");
            } else {
                log::warn!("show_panel: foreground request did not succeed ({outcome:?})");
            }
        }

        #[cfg(not(target_os = "windows"))]
        match window.set_focus() {
            Ok(()) => lifecycle.mark_focused(label),
            Err(error) => log::warn!("show_panel: focus request failed: {error}"),
        }

        if label == QUICK_LABEL {
            let _ = window.emit("quick_panel_shown", ());
        }
    }
}

fn emit_main_request(app: &tauri::AppHandle, request: MainPanelRequest) {
    if let Some(window) = app.get_webview_window(MAIN_LABEL) {
        let _ = window.emit("main_panel_shown", request);
    }
}

#[cfg(not(target_os = "macos"))]
fn layout_quick_panel(window: &WebviewWindow, anchor: PhysicalPosition<f64>) {
    let Ok(monitors) = window.available_monitors() else {
        return;
    };
    let Some(monitor) = monitors
        .iter()
        .find(|monitor| monitor_contains_point(monitor.position(), monitor.size(), anchor))
    else {
        return;
    };
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    let logical_width = QUICK_WINDOW_WIDTH.min((area.size.width as f64 / scale - 12.0).max(164.0));
    let logical_height =
        QUICK_WINDOW_HEIGHT.min((area.size.height as f64 / scale - 12.0).max(164.0));
    let size = PhysicalSize::new(
        (logical_width * scale).round() as u32,
        (logical_height * scale).round() as u32,
    );
    let area_right = area.position.x + area.size.width as i32;
    let area_bottom = area.position.y + area.size.height as i32;
    let anchor_x = anchor.x.round() as i32;
    let anchor_y = anchor.y.round() as i32;
    let mut x = anchor_x - size.width as i32 / 2;
    let mut y = if anchor_y < area.position.y {
        anchor_y + 6
    } else if anchor_y >= area_bottom {
        anchor_y - size.height as i32 - 6
    } else if anchor_x < area.position.x {
        x = anchor_x + 6;
        anchor_y - size.height as i32 / 2
    } else if anchor_x >= area_right {
        x = anchor_x - size.width as i32 - 6;
        anchor_y - size.height as i32 / 2
    } else if anchor_y < area.position.y + area.size.height as i32 / 2 {
        anchor_y + 6
    } else {
        anchor_y - size.height as i32 - 6
    };
    x = x.clamp(area.position.x, area_right - size.width as i32);
    y = y.clamp(area.position.y, area_bottom - size.height as i32);
    let _ = window.set_position(PhysicalPosition::new(x, y));
    let _ = window.set_size(size);
}

#[cfg(not(target_os = "macos"))]
fn monitor_contains_point(
    position: &PhysicalPosition<i32>,
    size: &PhysicalSize<u32>,
    point: PhysicalPosition<f64>,
) -> bool {
    point.x >= position.x as f64
        && point.x < (position.x + size.width as i32) as f64
        && point.y >= position.y as f64
        && point.y < (position.y + size.height as i32) as f64
}

pub(crate) fn show_panel_on_main_thread(app: &tauri::AppHandle) {
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || show_panel(&handle)) {
        log::error!("show_panel: failed to dispatch to the main thread: {error}");
    }
}

pub(crate) fn hide_panel(
    app: &tauri::AppHandle,
    label: &str,
    reason: HideReason,
) -> Result<(), tauri::Error> {
    #[cfg(target_os = "macos")]
    {
        let label = label.to_string();
        macos::on_main(app, move |app| {
            macos::hide_preview(app);
            macos::hide_native_panel(app, &label)?;
            app.state::<PanelLifecycleState>().mark_hidden(&label);
            app.state::<PreviewState>().set_active(false);
            let _ = app.emit_to(&label, "panel_hidden", ());
            schedule_idle_reclaim(app);
            log::info!("{label} panel hidden ({reason:?})");
            Ok(())
        })?
    }
    #[cfg(not(target_os = "macos"))]
    {
        let Some(window) = app.get_webview_window(label) else {
            return Ok(());
        };

        window.hide()?;
        app.state::<PanelLifecycleState>().mark_hidden(label);
        app.state::<PreviewState>().set_active(false);
        let _ = app.emit_to(label, "panel_hidden", ());
        schedule_idle_reclaim(app);
        log::info!("{label} panel hidden ({reason:?})");
        Ok(())
    }
}

pub(crate) fn toggle_panel(app: &tauri::AppHandle) {
    let lifecycle = app.state::<PanelLifecycleState>();
    if lifecycle.is_shown(QUICK_LABEL) {
        let selected_id = app.state::<QuickSelectionState>().get();
        open_full_panel(app, selected_id, false, false);
    } else if lifecycle.is_shown(MAIN_LABEL) {
        if let Err(error) = hide_panel(app, MAIN_LABEL, HideReason::Shortcut) {
            log::warn!("failed to hide panel from shortcut: {error}");
        }
    } else {
        show_panel(app);
    }
}

pub(crate) fn handle_focus_event(app: &tauri::AppHandle, panel: &WebviewWindow, focused: bool) {
    let lifecycle = app.state::<PanelLifecycleState>();
    let label = panel.label().to_string();
    if focused {
        #[cfg(target_os = "windows")]
        if let Err(error) = panel.set_always_on_top(true) {
            log::warn!("failed to restore focused panel topmost state: {error}");
        }
        app.state::<PreviewState>().set_active(false);
        lifecycle.mark_focused(&label);
        log::debug!("panel focus acquired");
        return;
    }

    let Some(token) = lifecycle.begin_blur(&label) else {
        log::debug!("ignoring blur before panel acquired focus");
        return;
    };

    let app = app.clone();
    let panel = panel.clone();
    tauri::async_runtime::spawn_blocking(move || {
        std::thread::sleep(BLUR_HIDE_DELAY);
        let app_for_main = app.clone();
        let _ = app.run_on_main_thread(move || {
            let lifecycle = app_for_main.state::<PanelLifecycleState>();
            if !lifecycle.can_hide(&label, token) {
                return;
            }
            #[cfg(target_os = "macos")]
            if macos::quicklook_has_focus() {
                return;
            }
            #[cfg(not(target_os = "macos"))]
            if app_for_main.state::<PreviewState>().is_active() {
                return;
            }
            if panel.is_focused().unwrap_or(false) {
                lifecycle.mark_focused(&label);
                return;
            }
            if panel.is_visible().unwrap_or(false) {
                log::info!("panel remained unfocused after debounce");
                if let Err(error) = hide_panel(&app_for_main, &label, HideReason::Blur) {
                    log::warn!("failed to hide unfocused panel: {error}");
                }
            }
        });
    });
}

#[cfg(target_os = "windows")]
pub(crate) fn yield_topmost_for_preview(app: &tauri::AppHandle) {
    let lifecycle = app.state::<PanelLifecycleState>();
    for label in [MAIN_LABEL, QUICK_LABEL] {
        if !lifecycle.is_shown(label) {
            continue;
        }
        if let Some(window) = app.get_webview_window(label) {
            if let Err(error) = window.set_always_on_top(false) {
                log::warn!("failed to yield panel topmost state for QuickLook: {error}");
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn restore_visible_panel_topmost(app: &tauri::AppHandle) {
    let lifecycle = app.state::<PanelLifecycleState>();
    for label in [MAIN_LABEL, QUICK_LABEL] {
        if !lifecycle.is_shown(label) {
            continue;
        }
        if let Some(window) = app.get_webview_window(label) {
            if let Err(error) = window.set_always_on_top(true) {
                log::warn!("failed to restore panel topmost state after QuickLook: {error}");
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn restore_topmost_after_preview_transition(app: &tauri::AppHandle) {
    const QUICKLOOK_CLOSE_TRANSITION: Duration = Duration::from_millis(260);
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        std::thread::sleep(QUICKLOOK_CLOSE_TRANSITION);
        let app_for_main = app.clone();
        if let Err(error) = app.run_on_main_thread(move || {
            restore_visible_panel_topmost(&app_for_main);
        }) {
            log::warn!("failed to schedule panel topmost restoration: {error}");
        }
    });
}

#[cfg(target_os = "macos")]
pub(crate) use macos::{
    install_deactivation_observer, install_quicklook_key_handler, on_main, panels_are_hidden,
    prepare_quicklook_level,
};

#[cfg(test)]
mod tests {
    use super::panel_content_size;

    #[test]
    fn panel_keeps_one_size_on_normal_displays() {
        assert_eq!(panel_content_size(1000.0, 700.0), (800.0, 600.0));
        assert_eq!(panel_content_size(1440.0, 900.0), (800.0, 600.0));
        assert_eq!(panel_content_size(1920.0, 1080.0), (800.0, 600.0));
    }

    #[test]
    fn panel_never_exceeds_the_monitor_work_area() {
        assert_eq!(panel_content_size(800.0, 560.0), (760.0, 520.0));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn taskbar_anchor_belongs_to_the_full_monitor_bounds() {
        use super::monitor_contains_point;
        use tauri::{PhysicalPosition, PhysicalSize};

        assert!(monitor_contains_point(
            &PhysicalPosition::new(0, 0),
            &PhysicalSize::new(1920, 1080),
            PhysicalPosition::new(1800.0, 1060.0),
        ));
    }

    #[test]
    fn idle_reclaim_fires_once_and_can_be_cancelled() {
        use super::IdleReclaimState;
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc, Arc,
        };
        use std::time::Duration;

        let reclaim = IdleReclaimState::default();
        let hits = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let hits_for_cancel = hits.clone();
        let tx_for_cancel = tx.clone();
        reclaim.schedule(Duration::from_millis(150), move || {
            hits_for_cancel.fetch_add(1, Ordering::SeqCst);
            let _ = tx_for_cancel.send("cancelled");
        });
        reclaim.cancel();
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(200)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        let hits_for_fire = hits.clone();
        let tx_for_fire = tx.clone();
        reclaim.schedule(Duration::from_millis(20), move || {
            hits_for_fire.fetch_add(1, Ordering::SeqCst);
            let _ = tx_for_fire.send("fired");
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok("fired"));
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(80)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}
