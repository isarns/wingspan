//! What the tray icon's thread asks of Explorer next; no Windows calls, so tested anywhere.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::look::{Picture, TrayState};

pub const RETRY_EVERY: Duration = Duration::from_secs(5);

/// About a minute's worth; after that only `TaskbarCreated` brings the icon back.
pub const RETRIES: u32 = 12;

/// What the main thread tells the icon's thread; it never waits for an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    Look(TrayState, Picture),
    Notify(String),
    /// Explorer made its taskbar (again): it may not know the icon.
    Taskbar,
    Quit,
}

/// One call to Explorer, or none for now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Is the icon still there? (Its tooltip set again.)
    Check,
    Add,
    Tooltip,
    Picture,
    Notify(String),
    Remove,
    /// Till the next job, or this long.
    Wait(Option<Duration>),
    End,
}

/// Which refusal it was: only the first and the last of a row are logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    First,
    Again,
    Last,
}

/// The icon as it should be and as Explorer has it.
pub struct Icon {
    state: TrayState,
    picture: Picture,
    /// What Explorer shows; `None`: the icon is not there.
    shown: Option<(TrayState, Picture)>,
    /// A new taskbar: is the icon still there?
    doubted: bool,
    /// Sent once the icon is in.
    notes: VecDeque<String>,
    tries: u32,
    /// Nothing is asked before.
    not_before: Instant,
    quit: bool,
}

impl Icon {
    pub fn new(state: TrayState, picture: Picture, now: Instant) -> Icon {
        Icon {
            state,
            picture,
            shown: None,
            doubted: false,
            notes: VecDeque::new(),
            tries: RETRIES + 1,
            not_before: now,
            quit: false,
        }
    }

    pub fn state(&self) -> TrayState {
        self.state
    }

    pub fn picture(&self) -> Picture {
        self.picture
    }

    pub fn take(&mut self, job: Job, now: Instant) {
        match job {
            Job::Look(state, picture) => {
                (self.state, self.picture) = (state, picture);
                if self.shown.is_some() {
                    self.afresh(now);
                }
            }
            Job::Notify(text) => self.notes.push_back(text),
            Job::Taskbar => {
                self.doubted = self.shown.is_some();
                self.afresh(now);
            }
            Job::Quit => self.quit = true,
        }
    }

    /// The next thing to do; then [`Icon::done`].
    pub fn next(&mut self, now: Instant) -> Step {
        if self.quit {
            return match self.shown {
                Some(_) => self.notes.pop_front().map_or(Step::Remove, Step::Notify),
                None => Step::End,
            };
        }
        let step = match self.shown {
            Some(_) if self.doubted => Step::Check,
            None => Step::Add,
            Some((state, _)) if state != self.state => Step::Tooltip,
            Some((_, picture)) if picture != self.picture => Step::Picture,
            Some(_) => match self.notes.pop_front() {
                Some(text) => return Step::Notify(text),
                None => return Step::Wait(None),
            },
        };
        let wait = self.not_before.saturating_duration_since(now);
        if self.tries == 0 {
            Step::Wait(None)
        } else if wait.is_zero() {
            step
        } else {
            Step::Wait(Some(wait))
        }
    }

    /// Whether Explorer did as the step asked.
    pub fn done(&mut self, step: &Step, ok: bool, now: Instant) -> Option<Refused> {
        match step {
            Step::Check => {
                self.doubted = false;
                self.shown = self.shown.filter(|_| ok).map(|(_, p)| (self.state, p));
            }
            Step::Remove => self.shown = None,
            Step::Add | Step::Tooltip | Step::Picture if !ok => {
                self.tries = self.tries.saturating_sub(1);
                self.not_before = now + RETRY_EVERY;
                return Some(match self.tries {
                    0 => Refused::Last,
                    RETRIES => Refused::First,
                    _ => Refused::Again,
                });
            }
            Step::Add => {
                self.shown = Some((self.state, self.picture));
                self.afresh(now);
            }
            Step::Tooltip | Step::Picture => {
                self.shown = self.shown.map(|(state, picture)| match step {
                    Step::Tooltip => (self.state, picture),
                    _ => (state, self.picture),
                });
                self.afresh(now);
            }
            Step::Notify(_) | Step::Wait(_) | Step::End => {}
        }
        None
    }

    fn afresh(&mut self, now: Instant) {
        self.tries = RETRIES + 1;
        self.not_before = now;
    }

    /// The notifications never sent.
    pub fn unsent(self) -> VecDeque<String> {
        self.notes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNNING: TrayState = TrayState::Running;
    const PAUSED: TrayState = TrayState::Paused;

    fn note(text: &str) -> Job {
        Job::Notify(text.to_owned())
    }

    /// The step it wants, answered with `ok`.
    fn answer(icon: &mut Icon, ok: bool, now: Instant) -> (Step, Option<Refused>) {
        let step = icon.next(now);
        let refused = icon.done(&step, ok, now);
        (step, refused)
    }

    fn added(now: Instant) -> Icon {
        let mut icon = Icon::new(RUNNING, Picture::Working, now);
        assert_eq!(answer(&mut icon, true, now), (Step::Add, None));
        assert_eq!(icon.next(now), Step::Wait(None));
        icon
    }

    #[test]
    fn a_notification_waits_for_the_icon() {
        let now = Instant::now();
        let mut icon = Icon::new(RUNNING, Picture::Working, now);
        icon.take(note("one"), now);
        icon.take(note("two"), now);
        assert_eq!(
            answer(&mut icon, false, now),
            (Step::Add, Some(Refused::First))
        );
        assert_eq!(icon.next(now), Step::Wait(Some(RETRY_EVERY)));
        let later = now + RETRY_EVERY;
        assert_eq!(answer(&mut icon, true, later).0, Step::Add);
        assert_eq!(answer(&mut icon, true, later).0, Step::Notify("one".into()));
        assert_eq!(answer(&mut icon, true, later).0, Step::Notify("two".into()));
        assert_eq!(icon.next(later), Step::Wait(None));
    }

    #[test]
    fn the_icon_is_tried_for_a_minute_then_when_a_taskbar_comes() {
        let mut now = Instant::now();
        let mut icon = Icon::new(RUNNING, Picture::Working, now);
        let mut refusals = Vec::new();
        for _ in 0..=RETRIES {
            refusals.push(answer(&mut icon, false, now).1);
            now += RETRY_EVERY;
        }
        assert_eq!(refusals.first(), Some(&Some(Refused::First)));
        assert_eq!(refusals.last(), Some(&Some(Refused::Last)));
        let again = refusals.iter().filter(|&&r| r == Some(Refused::Again));
        assert_eq!(again.count(), RETRIES as usize - 1);
        assert_eq!(icon.next(now), Step::Wait(None));
        icon.take(Job::Taskbar, now);
        assert_eq!(answer(&mut icon, true, now).0, Step::Add);
    }

    #[test]
    fn a_new_look_does_not_bring_a_retry_forward() {
        let now = Instant::now();
        let mut icon = Icon::new(TrayState::Unavailable, Picture::Problem, now);
        answer(&mut icon, false, now);
        icon.take(Job::Look(RUNNING, Picture::Working), now);
        assert_eq!(icon.next(now), Step::Wait(Some(RETRY_EVERY)));
        // Added later, it has the newest look at once.
        let later = now + RETRY_EVERY;
        assert_eq!(answer(&mut icon, true, later).0, Step::Add);
        assert_eq!(icon.next(later), Step::Wait(None));
    }

    #[test]
    fn only_what_changed_is_asked_for() {
        let now = Instant::now();
        let mut icon = added(now);
        icon.take(Job::Look(RUNNING, Picture::Update), now);
        assert_eq!(answer(&mut icon, true, now).0, Step::Picture);
        assert_eq!(icon.next(now), Step::Wait(None));
        // Paused and running again before Explorer answered: nothing to change.
        icon.take(Job::Look(PAUSED, Picture::Paused), now);
        icon.take(Job::Look(RUNNING, Picture::Update), now);
        assert_eq!(icon.next(now), Step::Wait(None));
        icon.take(Job::Look(PAUSED, Picture::Paused), now);
        assert_eq!(answer(&mut icon, true, now).0, Step::Tooltip);
        assert_eq!(answer(&mut icon, true, now).0, Step::Picture);
        assert_eq!(icon.next(now), Step::Wait(None));
    }

    #[test]
    fn a_refused_change_is_tried_again_not_at_once() {
        let now = Instant::now();
        let mut icon = added(now);
        icon.take(Job::Look(RUNNING, Picture::Update), now);
        assert_eq!(
            answer(&mut icon, false, now),
            (Step::Picture, Some(Refused::First))
        );
        assert_eq!(icon.next(now), Step::Wait(Some(RETRY_EVERY)));
        assert_eq!(answer(&mut icon, true, now + RETRY_EVERY).0, Step::Picture);
    }

    #[test]
    fn a_new_taskbar_gets_the_icon_again() {
        let now = Instant::now();
        let mut icon = added(now);
        icon.take(Job::Taskbar, now);
        assert_eq!(answer(&mut icon, false, now), (Step::Check, None));
        assert_eq!(answer(&mut icon, true, now).0, Step::Add);
        // Only the scaling changed: the icon is still there.
        icon.take(Job::Taskbar, now);
        assert_eq!(answer(&mut icon, true, now).0, Step::Check);
        assert_eq!(icon.next(now), Step::Wait(None));
    }

    #[test]
    fn a_quit_sends_what_waits_and_takes_the_icon_out() {
        let now = Instant::now();
        let mut icon = added(now);
        icon.take(note("bye"), now);
        icon.take(Job::Quit, now);
        assert_eq!(answer(&mut icon, true, now).0, Step::Notify("bye".into()));
        assert_eq!(answer(&mut icon, false, now).0, Step::Remove);
        assert_eq!(icon.next(now), Step::End);
    }

    #[test]
    fn a_quit_without_the_icon_ends_at_once() {
        let now = Instant::now();
        let mut icon = Icon::new(RUNNING, Picture::Working, now);
        answer(&mut icon, false, now);
        icon.take(note("lost"), now);
        icon.take(Job::Quit, now);
        assert_eq!(icon.next(now), Step::End);
        assert_eq!(icon.unsent(), ["lost"]);
    }
}
