//! The `spaces` contract: each screen's own ordered list of spaces (stubs until the glue lands).

use std::sync::{Mutex, MutexGuard};

pub use crate::layout::{
    Arrival, Entry, How, Hwnd, Kind, Screen, ScreenId, Space, SpaceId, SpacesError, SpacesEvent,
};

use crate::hooks::Registry;

static REGISTRY: Mutex<Registry> = Mutex::new(Registry::new());

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

/// A copy of the registry, so the lock is free while its pointers are called.
fn copy() -> Registry {
    registry().clone()
}

/// Left to right (by `monitor.left`, then `top`).
pub fn screens() -> Vec<Screen> {
    Vec::new()
}

/// Left to right; the first is always `Kind::Normal`.
pub fn list(_screen: &ScreenId) -> Vec<Space> {
    Vec::new()
}

/// The space the screen shows.
pub fn shown(_screen: &ScreenId) -> Option<SpaceId> {
    None
}

/// The window of the full-screen space the screen shows, if it shows one.
pub fn fullscreen_shown(_screen: &ScreenId) -> Option<Hwnd> {
    None
}

/// The screen and space a window is on.
pub fn space_of(_hwnd: Hwnd) -> Option<(ScreenId, SpaceId)> {
    None
}

/// The screen containing the point, else the nearest.
pub fn screen_at(_x: i32, _y: i32) -> Option<ScreenId> {
    None
}

/// On another Windows desktop: nothing switches.
pub fn is_away() -> bool {
    false
}

/// Shows a space on its screen; `How::Instant` leaves the foreground alone unless the foreground
/// window would be hidden; `How::Slide` focuses the target space's top window.
pub fn show(_screen: &ScreenId, _space: SpaceId, _how: How) -> Result<(), SpacesError> {
    Err(SpacesError::NotReady)
}

/// To a normal space; across screens the window is moved by the work areas' offset, clamped.
pub fn move_window(_hwnd: Hwnd, _screen: &ScreenId, _space: SpaceId) -> Result<(), SpacesError> {
    Err(SpacesError::NotReady)
}

/// A normal space at the end of the screen's list; not shown.
pub fn new_space(_screen: &ScreenId) -> Result<SpaceId, SpacesError> {
    Err(SpacesError::NotReady)
}

/// A normal space that is not the first; its windows go to `to` (normal, same screen).
pub fn remove_space(_screen: &ScreenId, _space: SpaceId, _to: SpaceId) -> Result<(), SpacesError> {
    Err(SpacesError::NotReady)
}

/// The first slot stays normal.
pub fn move_space(
    _screen: &ScreenId,
    _space: SpaceId,
    _to_index: usize,
) -> Result<(), SpacesError> {
    Err(SpacesError::NotReady)
}

/// Full screen on its own space right of the one shown; maximized or not (old place = its restore rect, else its rect).
pub fn enter_full_screen(_hwnd: Hwnd, _how: How) -> Result<SpaceId, SpacesError> {
    Err(SpacesError::NotReady)
}

/// Old place, back to the space it came from (M11's title bar button, `Win+↓`).
pub fn leave_full_screen(_hwnd: Hwnd, _how: How) -> Result<(), SpacesError> {
    Err(SpacesError::NotReady)
}

/// Uncloak everything, full-screen windows maximized with their old place, one space per screen;
/// `why` is one of `"quit"`, `"menu"`, `"session end"`, `"shell restart"`, `"update"`.
pub fn show_all(_why: &str) {}

/// Called on the main thread after the state is consistent, in subscription order.
pub fn subscribe(listener: fn(&SpacesEvent)) {
    registry().listeners.push(listener);
}

/// First sight of a window, before it joins a space; the first hook that answers other than `Join` wins.
pub fn on_new_window(hook: fn(Hwnd, &ScreenId) -> Arrival) {
    registry().new_window.push(hook);
}

/// Every leave, before wingspan puts the old place back (or keeps where Windows put it).
pub fn before_leave(hook: fn(Hwnd)) {
    registry().before_leave.push(hook);
}

/// First thing in every `show_all` (quit, menu, session end, shell restart), before anything is uncloaked or maximized.
pub fn before_show_all(hook: fn(&str)) {
    registry().before_show_all.push(hook);
}

/// After the start-up replay and the keeper (its own process) have shown the journal's windows.
pub fn after_replay(hook: fn(&[Entry])) {
    registry().after_replay.push(hook);
}

/// True while another module (M11's title bar) places the window: its frame then never ends full screen.
pub fn set_geometry_owner(hook: fn(Hwnd) -> bool) {
    registry().geometry_owner.push(hook);
}

/// Calls every listener of an event, in subscription order.
#[allow(dead_code)]
pub(crate) fn raise(event: &SpacesEvent) {
    copy().raise(event);
}

/// The first non-`Join` answer of the new-window hooks, else `Join`.
#[allow(dead_code)]
pub(crate) fn arrival(hwnd: Hwnd, screen: &ScreenId) -> Arrival {
    copy().arrival(hwnd, screen)
}

/// Calls the before-leave hooks.
#[allow(dead_code)]
pub(crate) fn run_before_leave(hwnd: Hwnd) {
    copy().run_before_leave(hwnd);
}

/// Calls the before-show-all hooks.
#[allow(dead_code)]
pub(crate) fn run_before_show_all(why: &str) {
    copy().run_before_show_all(why);
}

/// Calls the after-replay hooks.
#[allow(dead_code)]
pub(crate) fn run_after_replay(entries: &[Entry]) {
    copy().run_after_replay(entries);
}

/// True if any geometry-owner hook says the window is placed by another module.
#[allow(dead_code)]
pub(crate) fn geometry_owned(hwnd: Hwnd) -> bool {
    copy().geometry_owned(hwnd)
}
