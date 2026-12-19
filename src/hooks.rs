//! The registry of `spaces` listeners and hooks: pure, so it runs on the host.

use crate::layout::{Arrival, Entry, Hwnd, ScreenId, SpacesEvent};

/// Fn pointers by kind; clone it out of its lock, then call, so a hook may call back in.
#[derive(Clone, Default)]
pub struct Registry {
    pub listeners: Vec<fn(&SpacesEvent)>,
    pub new_window: Vec<fn(Hwnd, &ScreenId) -> Arrival>,
    pub before_leave: Vec<fn(Hwnd)>,
    pub before_show_all: Vec<fn(&str)>,
    pub after_replay: Vec<fn(&[Entry])>,
    pub geometry_owner: Vec<fn(Hwnd) -> bool>,
}

impl Registry {
    pub const fn new() -> Registry {
        Registry {
            listeners: Vec::new(),
            new_window: Vec::new(),
            before_leave: Vec::new(),
            before_show_all: Vec::new(),
            after_replay: Vec::new(),
            geometry_owner: Vec::new(),
        }
    }

    /// Every listener, in subscription order.
    pub fn raise(&self, event: &SpacesEvent) {
        self.listeners.iter().for_each(|f| f(event));
    }

    /// The first answer other than `Join`, else `Join`.
    pub fn arrival(&self, hwnd: Hwnd, screen: &ScreenId) -> Arrival {
        self.new_window
            .iter()
            .map(|f| f(hwnd, screen))
            .find(|a| *a != Arrival::Join)
            .unwrap_or(Arrival::Join)
    }

    pub fn run_before_leave(&self, hwnd: Hwnd) {
        self.before_leave.iter().for_each(|f| f(hwnd));
    }

    pub fn run_before_show_all(&self, why: &str) {
        self.before_show_all.iter().for_each(|f| f(why));
    }

    pub fn run_after_replay(&self, entries: &[Entry]) {
        self.after_replay.iter().for_each(|f| f(entries));
    }

    /// True if any hook says so; false with none.
    pub fn geometry_owned(&self, hwnd: Hwnd) -> bool {
        self.geometry_owner.iter().any(|f| f(hwnd))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::SpaceId;
    use std::sync::Mutex;

    static CALLS: Mutex<Vec<u8>> = Mutex::new(Vec::new());

    fn first(_: &SpacesEvent) {
        CALLS.lock().unwrap().push(1);
    }

    fn second(_: &SpacesEvent) {
        CALLS.lock().unwrap().push(2);
    }

    fn screen() -> ScreenId {
        ScreenId("a".into())
    }

    #[test]
    fn listeners_run_in_subscription_order() {
        let mut r = Registry::new();
        r.listeners.push(first);
        r.listeners.push(second);
        r.raise(&SpacesEvent::SpacesChanged { screen: screen() });
        assert_eq!(*CALLS.lock().unwrap(), vec![1, 2]);
    }

    #[test]
    fn the_first_answer_that_is_not_join_wins() {
        let mut r = Registry::new();
        assert_eq!(r.arrival(1, &screen()), Arrival::Join);
        r.new_window.push(|_, _| Arrival::Join);
        r.new_window.push(|_, s| Arrival::To(s.clone(), SpaceId(4)));
        r.new_window.push(|_, _| Arrival::FullScreen);
        assert_eq!(r.arrival(1, &screen()), Arrival::To(screen(), SpaceId(4)));
    }

    #[test]
    fn geometry_is_owned_only_when_a_hook_says_so() {
        let mut r = Registry::new();
        assert!(!r.geometry_owned(5));
        r.geometry_owner.push(|h| h == 6);
        assert!(!r.geometry_owned(5));
        assert!(r.geometry_owned(6));
    }
}
