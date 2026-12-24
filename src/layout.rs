//! The pure model of spaces: per screen an ordered list of spaces; no Windows types.

use crate::arrival::normal_space;
use crate::decide::Bounds;
use crate::triggers::Chord;

/// A window handle's value (`HWND.0 as isize`), so the model needs no Windows types.
pub type Hwnd = isize;

/// A screen by its device name (`\\.\DISPLAY1`): stable while the monitor stays attached.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScreenId(pub String);

/// Never reused while wingspan runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SpaceId(pub u64);

/// While a session is disconnected Windows shows one stand-in screen, by this undocumented name (Qt's Windows plugin goes by it too): nothing is known of the real ones.
pub fn disconnected(screens: &[Screen]) -> bool {
    matches!(screens, [only] if only.id.0 == "WinDisc")
}

/// `(old name, new name)` of a screen that came back under another: at the same place, or the only one before and now.
pub fn renamed(old: &[Screen], now: &[Screen]) -> Vec<(ScreenId, ScreenId)> {
    let only = old.len() == 1 && now.len() == 1;
    let missing = |x: &Screen, among: &[Screen]| among.iter().all(|y| y.id != x.id);
    let gone = old.iter().filter(|x| missing(x, now));
    gone.filter_map(|x| {
        let same = |y: &&Screen| missing(y, old) && (only || y.monitor == x.monitor);
        Some((x.id.clone(), now.iter().find(same)?.id.clone()))
    })
    .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Normal,
    /// The space of this one full-screen window.
    FullScreen(Hwnd),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Space {
    pub id: SpaceId,
    pub kind: Kind,
    /// In the order they joined, a full-screen space's own window first: every window Alt+Tab lists there, owned ones after their root owner.
    pub windows: Vec<Hwnd>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub id: ScreenId,
    /// `rcMonitor`: what a full-screen window fills.
    pub monitor: Bounds,
    /// `rcWork`: what a filled window fills.
    pub work: Bounds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// With the animation setting's motion.
    Slide,
    Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpacesEvent {
    /// The screen shows this space now (windows uncloaked and cloaked; a slide may still run).
    SpaceShown { screen: ScreenId, space: SpaceId },
    /// The screen's list of spaces changed (added, removed, reordered, a window moved by `move_window`).
    SpacesChanged { screen: ScreenId },
    /// The window's frame covers its screen's `rcMonitor` and wingspan stopped placing it (M11 hides the caption here).
    FullScreenSettled {
        hwnd: Hwnd,
        screen: ScreenId,
        back: Bounds,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpacesError {
    NotReady,
    NoScreen,
    NoSpace,
    NoWindow,
    /// Only normal spaces take windows, are removed or are made by `new_space`.
    FullScreenSpace,
    /// A screen's first space is always normal and stays.
    FirstSpace,
    /// The user is on another Windows desktop.
    Away,
    /// The journal or the shell refused; nothing changed.
    Refused(String),
}

/// Where a window seen for the first time goes (the `on_new_window` hook decides; M9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arrival {
    /// The space shown on its screen (the default).
    Join,
    /// This normal space instead.
    To(ScreenId, SpaceId),
    /// Its own full-screen space right of the one shown, shown at once.
    FullScreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Left,
    Right,
}

/// What a change did to the screens; which windows hide or show for it: [`Layout::hidden`] before and after.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    /// Screens whose shown space changed, and to what.
    pub shown: Vec<(ScreenId, SpaceId)>,
    /// Screens whose list changed.
    pub changed: Vec<ScreenId>,
}

impl Change {
    /// `then`, made right after it, too.
    pub fn absorb(&mut self, then: Change) {
        self.shown.extend(then.shown);
        for screen in &then.changed {
            push_once(&mut self.changed, screen);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Strip {
    pub screen: ScreenId,
    pub spaces: Vec<Space>,
    pub shown: SpaceId,
}

impl Strip {
    fn index(&self, space: SpaceId) -> Option<usize> {
        self.spaces.iter().position(|x| x.id == space)
    }

    fn shown_index(&self) -> usize {
        self.index(self.shown).unwrap_or(0)
    }

    /// The space shown, or behind a full screen the normal one nearest it.
    fn shown_normal(&self) -> Option<SpaceId> {
        let shown = self.spaces.get(self.shown_index())?;
        match shown.kind {
            Kind::Normal => Some(shown.id),
            Kind::FullScreen(_) => normal_space(&self.spaces, self.shown),
        }
    }

    /// Index of the nearest normal space left of `at`, else the first normal one.
    fn normal_left_of(&self, at: usize) -> Option<usize> {
        (0..at)
            .rev()
            .find(|&i| self.spaces[i].kind == Kind::Normal)
            .or_else(|| self.spaces.iter().position(|x| x.kind == Kind::Normal))
    }
}

/// A screen that went, as it was: its spaces come back with it ([`Layout::bring_back`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gone {
    pub strip: Strip,
    /// The space each of its windows is on for now.
    at: Vec<(Hwnd, SpaceId)>,
    /// `Layout::came_from` of its full screens.
    came_from: Vec<(SpaceId, SpaceId)>,
}

impl Gone {
    /// The screens of `were` that `now` has no more; one with nothing to bring back is left out.
    pub fn all(were: &Layout, now: &Layout) -> Vec<Gone> {
        let gone = were
            .strips
            .iter()
            .filter(|x| now.strip(&x.screen).is_none());
        gone.map(|strip| {
            let windows = strip.spaces.iter().flat_map(|x| x.windows.iter().copied());
            let from = were.came_from.iter().copied();
            Gone {
                strip: strip.clone(),
                came_from: from.filter(|x| strip.index(x.0).is_some()).collect(),
                at: windows
                    .filter_map(|h| Some((h, now.space_of(h)?.1)))
                    .collect(),
            }
        })
        .filter(|x| x.strip.spaces.len() > 1 || !x.at.is_empty())
        .collect()
    }

    /// Another screen went or came: a window still where it was put goes along with its space.
    pub fn follow(&mut self, were: &Layout, now: &Layout) {
        for (h, at) in &mut self.at {
            let was = were.space_of(*h).map(|x| x.1);
            if was == Some(*at)
                && let Some((_, space)) = now.space_of(*h)
            {
                *at = space;
            }
        }
    }

    /// Closed, or home again: not this screen's any more.
    pub fn forget(&mut self, hwnd: Hwnd) {
        self.at.retain(|x| x.0 != hwnd);
    }

    /// Its windows that were not moved to another space since.
    pub fn still(&self, now: &Layout) -> Vec<Hwnd> {
        let there = |x: &&(Hwnd, SpaceId)| now.space_of(x.0).is_some_and(|on| on.1 == x.1);
        self.at.iter().filter(there).map(|x| x.0).collect()
    }

    /// Its full screens, left to right.
    pub fn full_screens(&self) -> impl Iterator<Item = (SpaceId, Hwnd)> {
        self.strip.spaces.iter().filter_map(|x| match x.kind {
            Kind::FullScreen(h) => Some((x.id, h)),
            Kind::Normal => None,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Layout {
    strips: Vec<Strip>,
    next: u64,
    /// `(full-screen space, space shown when it was made)`.
    came_from: Vec<(SpaceId, SpaceId)>,
    /// Full-screen windows that are minimized ([`Layout::note_minimized`]).
    asleep: Vec<Hwnd>,
    /// `(full-screen window, its listed owners, nearest first)`: the shell hides a window with its owner.
    owners: Vec<(Hwnd, Vec<Hwnd>)>,
}

fn normal(id: SpaceId, windows: Vec<Hwnd>) -> Space {
    Space {
        id,
        kind: Kind::Normal,
        windows,
    }
}

fn push_once(list: &mut Vec<ScreenId>, screen: &ScreenId) {
    if !list.contains(screen) {
        list.push(screen.clone());
    }
}

impl Layout {
    pub fn new(screens: &[ScreenId]) -> Layout {
        let mut l = Layout {
            strips: Vec::new(),
            next: 1,
            came_from: Vec::new(),
            asleep: Vec::new(),
            owners: Vec::new(),
        };
        for screen in screens {
            let strip = l.fresh_strip(screen);
            l.strips.push(strip);
        }
        l
    }

    fn fresh_id(&mut self) -> SpaceId {
        let id = SpaceId(self.next);
        self.next += 1;
        id
    }

    fn fresh_strip(&mut self, screen: &ScreenId) -> Strip {
        let id = self.fresh_id();
        Strip {
            screen: screen.clone(),
            spaces: vec![normal(id, Vec::new())],
            shown: id,
        }
    }

    pub fn strips(&self) -> &[Strip] {
        &self.strips
    }

    pub fn strip(&self, screen: &ScreenId) -> Option<&Strip> {
        self.strips.iter().find(|x| &x.screen == screen)
    }

    fn strip_pos(&self, screen: &ScreenId) -> Option<usize> {
        self.strips.iter().position(|x| &x.screen == screen)
    }

    /// `(strip, space)` positions of a window.
    fn find(&self, hwnd: Hwnd) -> Option<(usize, usize)> {
        self.strips.iter().enumerate().find_map(|(i, strip)| {
            strip
                .spaces
                .iter()
                .position(|x| x.windows.contains(&hwnd))
                .map(|j| (i, j))
        })
    }

    pub fn space_of(&self, hwnd: Hwnd) -> Option<(ScreenId, SpaceId)> {
        let (i, j) = self.find(hwnd)?;
        Some((self.strips[i].screen.clone(), self.strips[i].spaces[j].id))
    }

    /// Joins the shown space of `screen`; `None` if it is known already (it stays where it is).
    pub fn add_window(&mut self, hwnd: Hwnd, screen: &ScreenId) -> Option<SpaceId> {
        if self.find(hwnd).is_some() {
            return None;
        }
        let strip = self.strips.iter_mut().find(|x| &x.screen == screen)?;
        let at = strip.shown_index();
        strip.spaces[at].windows.push(hwnd);
        Some(strip.shown)
    }

    /// Joins `owner`'s space; false if it is known already, or its owner is not.
    pub fn add_owned(&mut self, hwnd: Hwnd, owner: Hwnd) -> bool {
        let at = self.find(owner).filter(|_| self.find(hwnd).is_none());
        if let Some((i, j)) = at {
            self.strips[i].spaces[j].windows.push(hwnd);
        }
        at.is_some()
    }

    /// About to go full screen: on the screen it really is on. An owned window is listed with its owner, wherever that is.
    pub fn list_on(&mut self, hwnd: Hwnd, screen: &ScreenId) {
        if self.space_of(hwnd).is_none_or(|x| &x.0 != screen) {
            self.remove_window(hwnd);
            self.add_window(hwnd, screen);
        }
    }

    pub fn remove_window(&mut self, hwnd: Hwnd) -> Option<(ScreenId, SpaceId)> {
        let (i, j) = self.find(hwnd)?;
        let strip = &mut self.strips[i];
        strip.spaces[j].windows.retain(|&x| x != hwnd);
        Some((strip.screen.clone(), strip.spaces[j].id))
    }

    /// A full-screen space right of the shown one, shown at once (a guest of another full-screen space may go too).
    pub fn enter_full_screen(&mut self, hwnd: Hwnd) -> Result<(SpaceId, Change), SpacesError> {
        let (i, j) = self.find(hwnd).ok_or(SpacesError::NoWindow)?;
        if self.strips[i].spaces[j].kind == Kind::FullScreen(hwnd) {
            return Err(SpacesError::FullScreenSpace);
        }
        let id = self.fresh_id();
        let strip = &mut self.strips[i];
        let from = strip.spaces[j].id;
        strip.spaces[j].windows.retain(|&x| x != hwnd);
        let old = strip.shown_index();
        strip.spaces.insert(
            old + 1,
            Space {
                id,
                kind: Kind::FullScreen(hwnd),
                windows: vec![hwnd],
            },
        );
        strip.shown = id;
        let screen = strip.screen.clone();
        // Its own space, shown or not (S11): a leave goes back there.
        self.came_from.push((id, from));
        let change = Change {
            shown: vec![(screen.clone(), id)],
            changed: vec![screen],
        };
        Ok((id, change))
    }

    /// `(strip, space)` positions of a window's own full-screen space.
    fn full_screen_of(&self, hwnd: Hwnd) -> Option<(usize, usize)> {
        self.strips.iter().enumerate().find_map(|(i, s)| {
            s.spaces
                .iter()
                .position(|x| x.kind == Kind::FullScreen(hwnd))
                .map(|j| (i, j))
        })
    }

    /// Before a change that may show another space: which full screens have nothing to show.
    pub fn note_minimized(&mut self, minimized: impl Fn(Hwnd) -> bool) {
        self.asleep = self.full_screens();
        self.asleep.retain(|&h| minimized(h));
    }

    /// Minimized at the last change ([`Layout::note_minimized`]).
    pub fn was_minimized(&self, hwnd: Hwnd) -> bool {
        self.asleep.contains(&hwnd)
    }

    /// Before a change: the owners of every full screen that has any.
    pub fn set_owners(&mut self, owners: Vec<(Hwnd, Vec<Hwnd>)>) {
        self.owners = owners;
    }

    /// The owner a window goes with, of `owners`, nearest first: one that is full screen keeps its own, else the last.
    pub fn goes_with(&self, owners: &[Hwnd]) -> Option<Hwnd> {
        let full = self.full_screens();
        let own = owners.iter().find(|h| full.contains(h));
        own.or(owners.last()).copied()
    }

    /// The space of the owner a full screen goes with, on strip `i`.
    fn with_owner(&self, i: usize, hwnd: Hwnd) -> Option<usize> {
        let owners = &self.owners.iter().find(|x| x.0 == hwnd)?.1;
        let here = |h: &Hwnd| self.find(*h).is_some_and(|at| at.0 == i);
        let owners: Vec<Hwnd> = owners.iter().copied().filter(here).collect();
        self.find(self.goes_with(&owners)?).map(|at| at.1)
    }

    /// The space of its owner, or the one a full screen came from, of either kind, past those whose full screen is minimized, else the normal one left of it.
    fn home(&self, i: usize, j: usize) -> Option<SpaceId> {
        let strip = &self.strips[i];
        let from = |k: usize| {
            let own = strip.spaces[k].id;
            let from = self.came_from.iter().find(|x| x.0 == own)?.1;
            strip.index(from)
        };
        let asleep = |k: usize| match strip.spaces[k].kind {
            Kind::FullScreen(h) => self.asleep.contains(&h),
            Kind::Normal => false,
        };
        let owners = match strip.spaces[j].kind {
            Kind::FullScreen(h) => self.with_owner(i, h).filter(|&k| k != j && !asleep(k)),
            Kind::Normal => None,
        };
        // Each came from an older one, so the walk ends.
        owners
            .or_else(|| std::iter::successors(from(j), |&k| from(k)).find(|&k| !asleep(k)))
            .or_else(|| strip.normal_left_of(j))
            .map(|k| strip.spaces[k].id)
    }

    /// Its windows go [`Layout::home`]; `gone`: dropped instead.
    pub fn end_full_screen(&mut self, hwnd: Hwnd, gone: bool) -> Result<Change, SpacesError> {
        let (i, j) = self.full_screen_of(hwnd).ok_or(SpacesError::NoSpace)?;
        let own = self.strips[i].spaces[j].id;
        let target = self.home(i, j).ok_or(SpacesError::NoSpace)?;
        self.came_from.retain(|x| x.0 != own);
        let drop = gone.then_some(hwnd);
        Ok(self.dissolve(i, own, target, drop))
    }

    /// Moves every window of space `from` to the end of `to` and removes `from`.
    fn dissolve(&mut self, i: usize, from: SpaceId, to: SpaceId, drop: Option<Hwnd>) -> Change {
        let strip = &mut self.strips[i];
        let at = strip.index(from).unwrap_or(0);
        let moved = strip.spaces.remove(at).windows.into_iter();
        let moved = moved.filter(|&x| Some(x) != drop);
        let was_shown = strip.shown == from;
        let to_at = strip.index(to).unwrap_or(0);
        strip.spaces[to_at].windows.extend(moved);
        let mut change = Change {
            changed: vec![strip.screen.clone()],
            ..Change::default()
        };
        if was_shown {
            strip.shown = to;
            change.shown.push((strip.screen.clone(), to));
        }
        change
    }

    pub fn show(&mut self, screen: &ScreenId, space: SpaceId) -> Result<Change, SpacesError> {
        let i = self.strip_pos(screen).ok_or(SpacesError::NoScreen)?;
        let strip = &mut self.strips[i];
        strip.index(space).ok_or(SpacesError::NoSpace)?;
        if strip.shown == space {
            return Ok(Change::default());
        }
        strip.shown = space;
        Ok(Change {
            shown: vec![(screen.clone(), space)],
            changed: vec![],
        })
    }

    /// As [`Layout::show`], for a window picked there: its space goes right after the one shown, unless beside it already or a full screen would come first.
    pub fn show_picked(
        &mut self,
        screen: &ScreenId,
        space: SpaceId,
    ) -> Result<Change, SpacesError> {
        let strip = self.strip(screen).ok_or(SpacesError::NoScreen)?;
        let at = strip.index(space).ok_or(SpacesError::NoSpace)?;
        let from = strip.shown_index();
        let after = if at > from { from + 1 } else { from };
        let moved = at.abs_diff(from) > 1 && self.move_space(screen, space, after).is_ok();
        let mut change = self.show(screen, space)?;
        if moved {
            push_once(&mut change.changed, screen);
        }
        Ok(change)
    }

    /// As [`Layout::show`], to a normal space, with a window held by its title bar taken along from any space shown: held over `screen`, it may still be listed on another.
    pub fn show_with(
        &mut self,
        held: Hwnd,
        screen: &ScreenId,
        space: SpaceId,
    ) -> Result<Change, SpacesError> {
        let (on, its) = self.space_of(held).ok_or(SpacesError::NoWindow)?;
        if self.strip(&on).is_none_or(|x| x.shown != its) {
            return Err(SpacesError::NoWindow);
        }
        let moved = self.move_window(held, screen, space)?;
        let mut change = self.show(screen, space)?;
        change.changed = moved.changed;
        Ok(change)
    }

    /// Its full screen, if shown, has nothing left to see: the space a leave would show is shown, its own kept.
    pub fn minimized(&mut self, hwnd: Hwnd) -> Result<Change, SpacesError> {
        match self.full_screen_of(hwnd) {
            Some((i, j)) if self.strips[i].spaces[j].id == self.strips[i].shown => {
                let home = self.home(i, j).ok_or(SpacesError::NoSpace)?;
                let screen = self.strips[i].screen.clone();
                self.show(&screen, home)
            }
            _ => Ok(Change::default()),
        }
    }

    pub fn neighbour(&self, screen: &ScreenId, step: Step) -> Option<SpaceId> {
        let strip = self.strip(screen)?;
        let at = strip.shown_index();
        let to = match step {
            Step::Left => at.checked_sub(1)?,
            Step::Right => at + 1,
        };
        strip.spaces.get(to).map(|x| x.id)
    }

    pub fn move_window(
        &mut self,
        hwnd: Hwnd,
        screen: &ScreenId,
        space: SpaceId,
    ) -> Result<Change, SpacesError> {
        let (i, j) = self.find(hwnd).ok_or(SpacesError::NoWindow)?;
        let k = self.strip_pos(screen).ok_or(SpacesError::NoScreen)?;
        let to = self.strips[k].index(space).ok_or(SpacesError::NoSpace)?;
        let own = self.strips[i].spaces[j].kind == Kind::FullScreen(hwnd);
        if self.strips[k].spaces[to].kind != Kind::Normal || own {
            return Err(SpacesError::FullScreenSpace);
        }
        if (i, j) == (k, to) {
            return Ok(Change::default());
        }
        self.strips[i].spaces[j].windows.retain(|&x| x != hwnd);
        self.strips[k].spaces[to].windows.push(hwnd);
        let mut change = Change::default();
        push_once(&mut change.changed, &self.strips[i].screen);
        push_once(&mut change.changed, &self.strips[k].screen);
        Ok(change)
    }

    /// Now standing on `screen`: in the space it shows; never in a full screen's, but in the normal space nearest that, shown if the window is `in_front`.
    pub fn arrive(
        &mut self,
        hwnd: Hwnd,
        screen: &ScreenId,
        in_front: bool,
    ) -> Result<Change, SpacesError> {
        let strip = self.strip(screen).ok_or(SpacesError::NoScreen)?;
        let space = strip.shown_normal().ok_or(SpacesError::NoSpace)?;
        let mut change = self.move_window(hwnd, screen, space)?;
        if in_front {
            change.absorb(self.show(screen, space)?);
        }
        Ok(change)
    }

    pub fn new_space(&mut self, screen: &ScreenId) -> Result<SpaceId, SpacesError> {
        let i = self.strip_pos(screen).ok_or(SpacesError::NoScreen)?;
        let id = self.fresh_id();
        self.strips[i].spaces.push(normal(id, Vec::new()));
        Ok(id)
    }

    pub fn remove_space(
        &mut self,
        screen: &ScreenId,
        space: SpaceId,
        to: SpaceId,
    ) -> Result<Change, SpacesError> {
        let i = self.strip_pos(screen).ok_or(SpacesError::NoScreen)?;
        let strip = &self.strips[i];
        let at = strip.index(space).ok_or(SpacesError::NoSpace)?;
        if at == 0 {
            return Err(SpacesError::FirstSpace);
        }
        if strip.spaces[at].kind != Kind::Normal {
            return Err(SpacesError::FullScreenSpace);
        }
        let dest = strip.index(to).ok_or(SpacesError::NoSpace)?;
        if dest == at {
            return Err(SpacesError::NoSpace);
        }
        if strip.spaces[dest].kind != Kind::Normal {
            return Err(SpacesError::FullScreenSpace);
        }
        Ok(self.dissolve(i, space, to, None))
    }

    pub fn move_space(
        &mut self,
        screen: &ScreenId,
        space: SpaceId,
        to_index: usize,
    ) -> Result<(), SpacesError> {
        let i = self.strip_pos(screen).ok_or(SpacesError::NoScreen)?;
        let strip = &mut self.strips[i];
        let at = strip.index(space).ok_or(SpacesError::NoSpace)?;
        let lands = to_index.min(strip.spaces.len().saturating_sub(1));
        // The index, before the move, of the space that ends up first.
        let first = match (at, lands) {
            (_, 0) => at,
            (0, _) => 1,
            _ => 0,
        };
        let normal = strip.spaces.get(first).map(|x| x.kind) == Some(Kind::Normal);
        if !normal {
            return Err(SpacesError::FirstSpace);
        }
        let item = strip.spaces.remove(at);
        let to = to_index.min(strip.spaces.len());
        strip.spaces.insert(to, item);
        Ok(())
    }

    /// Its spaces stay as they are.
    pub fn rename_screen(&mut self, old: &ScreenId, new: &ScreenId) {
        if let Some(i) = self.strip_pos(old) {
            self.strips[i].screen = new.clone();
        }
    }

    /// Screens now attached; a gone screen's windows join `fallback`'s shown space, or behind a full screen the normal one nearest it. Returns ended full screens.
    pub fn set_screens(&mut self, now: &[ScreenId], fallback: &ScreenId) -> (Change, Vec<Hwnd>) {
        let mut old = std::mem::take(&mut self.strips);
        let mut kept = Vec::new();
        let mut added = Vec::new();
        for screen in now {
            match old.iter().position(|x| &x.screen == screen) {
                Some(p) => kept.push(old.remove(p)),
                None => {
                    let strip = self.fresh_strip(screen);
                    added.push(screen.clone());
                    kept.push(strip);
                }
            }
        }
        self.strips = kept;
        let mut change = Change {
            changed: added,
            ..Change::default()
        };
        let mut ended = Vec::new();
        let target = self.strip_pos(fallback).or(if self.strips.is_empty() {
            None
        } else {
            Some(0)
        });
        for gone in old {
            for space in &gone.spaces {
                if let Kind::FullScreen(h) = space.kind {
                    ended.push(h);
                    self.came_from.retain(|x| x.0 != space.id);
                }
            }
            let Some(t) = target else { continue };
            let strip = &mut self.strips[t];
            let shown = strip.shown_index();
            let at = match strip.spaces[shown].kind {
                Kind::Normal => shown,
                Kind::FullScreen(_) => strip.normal_left_of(shown).unwrap_or(shown),
            };
            let windows = gone.spaces.into_iter().flat_map(|x| x.windows);
            strip.spaces[at].windows.extend(windows);
            push_once(&mut change.changed, &strip.screen);
        }
        (change, ended)
    }

    /// `gone` is back as `screen`: its spaces as they were, with those of its windows that are `here`, the `full` ones full screen again. What is on that screen already stays: in the normal space nearest the one shown, or in a space at the end.
    pub fn bring_back(
        &mut self,
        gone: &Gone,
        screen: &ScreenId,
        here: &[Hwnd],
        full: &[Hwnd],
    ) -> Result<Change, SpacesError> {
        let i = self.strip_pos(screen).ok_or(SpacesError::NoScreen)?;
        let mut spaces: Vec<Space> = Vec::new();
        for space in &gone.strip.spaces {
            let windows = space.windows.iter().copied();
            let windows: Vec<Hwnd> = windows.filter(|h| here.contains(h)).collect();
            let ends = match space.kind {
                Kind::FullScreen(h) => !(windows.contains(&h) && full.contains(&h)),
                Kind::Normal => false,
            };
            match spaces.iter_mut().rfind(|x| x.kind == Kind::Normal) {
                Some(left) if ends => left.windows.extend(windows),
                None if space.kind != Kind::Normal => return Err(SpacesError::FirstSpace),
                _ => spaces.push(Space {
                    id: space.id,
                    kind: space.kind,
                    windows,
                }),
            }
        }
        let home = gone.strip.shown_normal();
        let has = |id: &SpaceId| spaces.iter().any(|x| x.id == *id);
        let shown = Some(gone.strip.shown).filter(has).or(home);
        let home = home.and_then(|id| spaces.iter().position(|x| x.id == id));
        let (Some(shown), Some(home)) = (shown, home) else {
            return Err(SpacesError::NoSpace);
        };
        let mut change = Change::default();
        for space in &spaces {
            for &h in &space.windows {
                if let Some((from, _)) = self.remove_window(h) {
                    push_once(&mut change.changed, &from);
                }
            }
        }
        push_once(&mut change.changed, screen);
        let strip = &mut self.strips[i];
        let first = strip.shown_index() == 0;
        let mut there = std::mem::replace(&mut strip.spaces, spaces).into_iter();
        let joins = there.next().map(|x| x.windows).unwrap_or_default();
        strip.spaces[home].windows.extend(joins);
        strip.spaces.extend(there);
        let back = gone.came_from.iter().copied();
        self.came_from
            .extend(back.filter(|x| strip.index(x.0).is_some()));
        // One the user went to there meanwhile stays shown.
        if first {
            strip.shown = shown;
            change.shown.push((screen.clone(), shown));
        }
        Ok(change)
    }

    /// `(owned, owner)` listed on one screen in two spaces: the owned one, unless full screen, joins its owner's space.
    pub fn join_owners(&mut self, owned: &[(Hwnd, Hwnd)]) {
        for &(h, owner) in owned {
            let (Some(own), Some(its)) = (self.space_of(h), self.space_of(owner)) else {
                continue;
            };
            if own.0 == its.0 && own.1 != its.1 && !self.full_screens().contains(&h) {
                self.remove_window(h);
                self.add_owned(h, owner);
            }
        }
    }

    /// Everything shown, one normal space per screen; returns the full screens that ended.
    pub fn show_all(&mut self) -> (Change, Vec<Hwnd>) {
        let mut change = Change::default();
        let mut ended = Vec::new();
        for strip in &mut self.strips {
            let first = strip.spaces.iter().position(|x| x.kind == Kind::Normal);
            let flat_id = first.map_or(strip.shown, |p| strip.spaces[p].id);
            let was_flat = strip.spaces.len() == 1 && strip.shown == flat_id;
            let mut all = Vec::new();
            for space in &strip.spaces {
                if let Kind::FullScreen(h) = space.kind {
                    ended.push(h);
                }
                all.extend(space.windows.iter().copied());
            }
            strip.spaces = vec![normal(flat_id, all)];
            if strip.shown != flat_id {
                change.shown.push((strip.screen.clone(), flat_id));
            }
            strip.shown = flat_id;
            if !was_flat {
                change.changed.push(strip.screen.clone());
            }
        }
        self.came_from.clear();
        (change, ended)
    }

    /// `(owner, full screen shown over it)`: owners on a space not shown whose window is full screen on that screen; `shown`: only those of the full screen shown.
    fn covered(&self, shown: bool) -> Vec<(Hwnd, Hwnd)> {
        let mut found = Vec::new();
        for (i, strip) in self.strips.iter().enumerate() {
            let at = strip.shown_index();
            let Kind::FullScreen(over) = strip.spaces[at].kind else {
                continue;
            };
            let here = |h: Hwnd| self.full_screen_of(h).is_some_and(|x| x.0 == i);
            let family = self.owners.iter().filter(|x| here(x.0));
            for &h in family.filter(|x| !shown || x.0 == over).flat_map(|x| &x.1) {
                if self.find(h).is_some_and(|x| x.0 == i && x.1 != at)
                    && !found.contains(&(h, over))
                {
                    found.push((h, over));
                }
            }
        }
        found
    }

    /// Owners not to be hidden while any full screen covers them, with the one shown: hidden, the shell would hide what they own with them.
    pub fn behind(&self) -> Vec<(Hwnd, Hwnd)> {
        self.covered(false)
    }

    /// The full screen shown can only be seen with these: its owners, with it.
    pub fn needed(&self) -> Vec<(Hwnd, Hwnd)> {
        self.covered(true)
    }

    /// The shell may show it because an owner shows, on whatever space it is: `line` is the window, then its owners.
    pub fn shows_with_owner(&self, line: &[Hwnd]) -> bool {
        let hidden = self.hidden();
        let full = |h: &Hwnd| self.owners.iter().any(|x| x.0 == *h);
        let shows = |h: &Hwnd| self.find(*h).is_some() && !hidden.contains(h);
        line.iter().any(full) || line.iter().skip(1).any(shows)
    }

    /// Windows to hide: on spaces not shown, but those [`Layout::behind`] a full screen.
    pub fn hidden(&self) -> Vec<Hwnd> {
        let behind = self.behind();
        let mut hidden = self.not_shown();
        hidden.retain(|&h| !behind.iter().any(|x| x.0 == h));
        hidden
    }

    /// Windows that may be hidden: on spaces not shown, but those [`Layout::needed`]. One of these and not of [`Layout::hidden`] stays as it is.
    pub fn may_hide(&self) -> Vec<Hwnd> {
        let needed = self.needed();
        let mut off = self.not_shown();
        off.retain(|&h| !needed.iter().any(|x| x.0 == h));
        off
    }

    /// Windows on spaces not shown.
    pub fn not_shown(&self) -> Vec<Hwnd> {
        self.strips
            .iter()
            .flat_map(|s| {
                s.spaces
                    .iter()
                    .filter(|x| x.id != s.shown)
                    .flat_map(|x| x.windows.iter().copied())
            })
            .collect()
    }

    pub fn full_screens(&self) -> Vec<Hwnd> {
        self.strips
            .iter()
            .flat_map(|s| {
                s.spaces.iter().filter_map(|x| match x.kind {
                    Kind::FullScreen(h) => Some(h),
                    Kind::Normal => None,
                })
            })
            .collect()
    }
}

/// A window on screen, as [`front_of`] weighs it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OnScreen {
    pub hwnd: Hwnd,
    pub minimized: bool,
    /// A modal dialog of its app is open: it takes no input.
    pub disabled: bool,
    /// The space's full screen owns it, so it always lies over that.
    pub of_full: bool,
}

/// Who gets the focus on `space`: the window last used there (`used`, the latest first), not the one nearest the top (`order`, top first), as some always are. `popup`: the full screen's own window last active, as Windows has it.
pub fn front_of(
    space: &Space,
    order: &[OnScreen],
    used: &[Hwnd],
    popup: Option<Hwnd>,
) -> Option<Hwnd> {
    let full = match space.kind {
        Kind::FullScreen(h) => Some(h),
        Kind::Normal => None,
    };
    let listed = |x: &&OnScreen| space.windows.contains(&x.hwnd);
    let takes_keys = |h: &Hwnd| {
        let seen = order.iter().filter(listed).find(|x| x.hwnd == *h);
        seen.is_some_and(|x| !x.minimized && !x.disabled)
    };
    if let Some(&last) = used.iter().find(|h| takes_keys(h)) {
        return Some(last);
    }
    let mut there = order.iter().filter(listed);
    let Some(top) = there.find(|x| full.is_none() || !x.minimized) else {
        return full;
    };
    // Its own palettes and dialogs always lie over it: the one used last, or itself.
    let own = [popup, full].into_iter().flatten().find(takes_keys);
    own.filter(|_| top.of_full).or(Some(top.hwnd))
}

/// A slide's way from `from` to `to`, both found in one strip (`after`'s, else `before`'s: one may be gone).
pub fn slide_step(before: &Strip, after: &Strip, from: SpaceId, to: SpaceId) -> Option<Step> {
    [after, before].iter().find_map(|strip| {
        let (i, j) = (strip.index(from)?, strip.index(to)?);
        Some(if j > i { Step::Right } else { Step::Left })
    })
}

/// The keys hook's view: per screen, whether a space lies left and right (published by the main thread).
pub fn can_step(layout: &Layout, screen: &ScreenId) -> (bool, bool) {
    (
        layout.neighbour(screen, Step::Left).is_some(),
        layout.neighbour(screen, Step::Right).is_some(),
    )
}

/// Follow: an uncloak or foreground of `hwnd` not caused by wingspan → the switch to make, if any.
pub fn follow(layout: &Layout, hwnd: Hwnd, expected: &[Hwnd]) -> Option<(ScreenId, SpaceId)> {
    if expected.contains(&hwnd) {
        return None;
    }
    let (screen, space) = layout.space_of(hwnd)?;
    (layout.strip(&screen)?.shown != space).then_some((screen, space))
}

/// A window listed `at` is not hidden as `screen` shows `space`: not listed, there already, or on another screen.
pub fn stays(at: Option<&(ScreenId, SpaceId)>, screen: &ScreenId, space: SpaceId) -> bool {
    at.is_none_or(|(on, its)| on != screen || *its == space)
}

/// Where a change puts the focus (P5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusRule {
    /// This window: an enter, a leave by its own toggle, a follow.
    Window(Hwnd),
    /// The top window of the space the change shows.
    Top,
    /// Left alone, unless the foreground window is hidden: then the top of its screen's shown space.
    Keep,
}

/// What [`aim`] picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aim {
    Window(Hwnd),
    /// The top window of the rule's space.
    Top,
}

/// No focus move: the overview holds it (S17), or the user is on another Windows desktop (a move could pull them back).
pub fn holds_focus(overview: bool, away: bool) -> bool {
    overview || away
}

/// `held`: the overview holds the focus (S17); `hidden`: the foreground is being hidden; `on_target`: it is on the rule's space.
pub fn aim(rule: FocusRule, held: bool, hidden: bool, on_target: bool) -> Option<Aim> {
    if held {
        return None;
    }
    match rule {
        FocusRule::Window(h) => Some(Aim::Window(h)),
        FocusRule::Top if !on_target => Some(Aim::Top),
        FocusRule::Keep if hidden && !on_target => Some(Aim::Top),
        FocusRule::Top | FocusRule::Keep => None,
    }
}

/// What told a follow (m8-gates G4): the shell uncloaked the window, or it came in front.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Uncloak,
    Foreground,
}

impl By {
    pub fn word(self) -> &'static str {
        match self {
            By::Uncloak => "uncloak",
            By::Foreground => "foreground",
        }
    }

    /// A hidden window is followed; one whose hide still `waits` for its late view only in front: apps uncloak their own new windows.
    pub fn finds(self, hidden: bool, waits: bool) -> bool {
        hidden || (waits && self == By::Foreground)
    }

    /// P24: an app frame (`ApplicationFrameWindow`) uncloaks itself, so its uncloak counts only in front.
    pub fn counts(self, app_frame: bool, in_front: bool) -> bool {
        match self {
            By::Uncloak => !app_frame || in_front,
            By::Foreground => in_front,
        }
    }

    /// Explorer answers an activation late: a window a switch has just hidden shows again, behind.
    pub fn late(self, just_hidden: bool, in_front: bool) -> bool {
        self == By::Uncloak && just_hidden && !in_front
    }
}

/// Every cause a window's turn was told of: it follows if any still holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Causes {
    pub uncloak: bool,
    pub foreground: bool,
}

impl Causes {
    pub fn of(by: By) -> Causes {
        Causes {
            uncloak: by == By::Uncloak,
            foreground: by == By::Foreground,
        }
    }

    pub fn and(self, other: Causes) -> Causes {
        Causes {
            uncloak: self.uncloak || other.uncloak,
            foreground: self.foreground || other.foreground,
        }
    }

    /// The first cause told that `holds` now, the uncloak first.
    pub fn first(self, holds: impl Fn(By) -> bool) -> Option<By> {
        [
            (self.uncloak, By::Uncloak),
            (self.foreground, By::Foreground),
        ]
        .into_iter()
        .find(|&(told, by)| told && holds(by))
        .map(|(_, by)| by)
    }
}

/// What a spaces chord does as it arrives; the hook took it, armed (P17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyDo {
    /// Show the space that way on the screen under the pointer.
    Switch(Step),
    /// The full-screen window in front leaves full screen.
    Leave,
    /// Taken, nothing done (`Win+↑` on a full-screen window).
    Stay,
    /// Nothing that way, or no full-screen window in front.
    Pass,
}

/// `can`: the screen under the pointer has a space left, right; `full_in_front`: the foreground is full screen.
pub fn key_do(chord: Chord, away: bool, can: (bool, bool), full_in_front: bool) -> KeyDo {
    if away {
        return KeyDo::Pass;
    }
    match chord {
        Chord::SpaceLeft if can.0 => KeyDo::Switch(Step::Left),
        Chord::SpaceRight if can.1 => KeyDo::Switch(Step::Right),
        Chord::LeaveFullScreen if full_in_front => KeyDo::Leave,
        Chord::KeepFullScreen if full_in_front => KeyDo::Stay,
        _ => KeyDo::Pass,
    }
}

/// The spaces chords the keyboard hook takes now (P17).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Armed {
    /// `Win+Ctrl+←` and `→`: some screen has a space that way.
    pub left: bool,
    pub right: bool,
    /// `Win+↓` and `Win+↑`: the foreground window is full screen.
    pub full_screen: bool,
}

/// Nothing while away.
pub fn armed(layout: &Layout, away: bool, full_in_front: bool) -> Armed {
    if away {
        return Armed::default();
    }
    let steps: Vec<(bool, bool)> = layout
        .strips
        .iter()
        .map(|x| can_step(layout, &x.screen))
        .collect();
    Armed {
        left: steps.iter().any(|x| x.0),
        right: steps.iter().any(|x| x.1),
        full_screen: full_in_front,
    }
}

/// How a window counts (P6, Alt+Tab's rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Member {
    No,
    Alone,
    /// Joins its root owner's space; `bool`: it has `WS_EX_APPWINDOW` (alone if the owner is unknown).
    Owned(Hwnd, bool),
}

/// What [`classify`] reads of a window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Traits {
    /// Top-level, visible, of another process, neither the desktop nor a shell surface.
    pub candidate: bool,
    /// Cloaked by someone else (not by wingspan, nor with an owner wingspan cloaked).
    pub cloaked_by_other: bool,
    pub app_window: bool,
    pub no_activate: bool,
    pub tool_window: bool,
    /// Its root owner, if another window owns it.
    pub owner: Option<Hwnd>,
    pub owner_visible: bool,
}

/// Unowned and no tool window, or an app window; owned by a visible window: its owner's.
pub fn classify(t: Traits) -> Member {
    if !t.candidate || t.cloaked_by_other || (t.no_activate && !t.app_window) {
        return Member::No;
    }
    match t.owner {
        Some(root) if t.owner_visible => Member::Owned(root, t.app_window),
        // An owned window whose root owner is hidden stands alone, as Alt+Tab lists it.
        _ if !t.tool_window || t.app_window => Member::Alone,
        _ => Member::No,
    }
}

/// Where a counted window goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Nowhere,
    Alone,
    Owner(Hwnd),
}

/// `owner_known`: its root owner is in the layout; if not, only an app window joins, alone.
pub fn place(member: Member, owner_known: bool) -> Place {
    match member {
        Member::No => Place::Nowhere,
        Member::Alone => Place::Alone,
        Member::Owned(root, _) if owner_known => Place::Owner(root),
        Member::Owned(_, app_window) if app_window => Place::Alone,
        Member::Owned(..) => Place::Nowhere,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hidden {
    Cloak,
    Minimize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub hwnd: Hwnd,
    pub pid: u32,
    /// `None`: shown (a full-screen window on its shown space).
    pub hidden: Option<Hidden>,
    /// A full-screen window's old `rcNormalPosition` (workspace coordinates).
    pub full: Option<Bounds>,
}

/// Every window wingspan hid or is about to hide, then each shown full screen; a gone window (`pid` 0) is left out.
pub fn journal_entries(
    layout: &Layout,
    cloaked: &[Hwnd],
    full: &[(Hwnd, Bounds)],
    pid: impl Fn(Hwnd) -> u32,
) -> Vec<Entry> {
    let mut hidden = cloaked.to_vec();
    for h in layout.hidden() {
        if !hidden.contains(&h) {
            hidden.push(h);
        }
    }
    let back = |h: Hwnd| full.iter().find(|&&(x, _)| x == h).map(|&(_, b)| b);
    let shown_full = full.iter().filter(|(h, _)| !hidden.contains(h));
    hidden
        .iter()
        .map(|&h| (h, Some(Hidden::Cloak)))
        .chain(shown_full.map(|&(h, _)| (h, None)))
        .map(|(h, state)| Entry {
            hwnd: h,
            pid: pid(h),
            hidden: state,
            full: back(h),
        })
        .filter(|e| e.pid != 0)
        .collect()
}

pub const JOURNAL_HEADER: &str = "wingspan cloaked 1";

pub fn journal_text(entries: &[Entry]) -> String {
    let mut text = format!("{JOURNAL_HEADER}\n");
    for e in entries {
        let state = match e.hidden {
            Some(Hidden::Cloak) => "cloak",
            Some(Hidden::Minimize) => "min",
            None => "shown",
        };
        // The handle's unsigned bits, so a negative isize round-trips.
        text.push_str(&format!("0x{:x} {} {state}", e.hwnd as usize, e.pid));
        if let Some(b) = e.full {
            text.push_str(&format!(
                " full {} {} {} {}",
                b.left, b.top, b.right, b.bottom
            ));
        }
        text.push('\n');
    }
    text
}

fn parse_line(line: &str) -> Option<Entry> {
    let mut it = line.split_whitespace();
    let hwnd = usize::from_str_radix(it.next()?.strip_prefix("0x")?, 16).ok()? as isize;
    let pid = it.next()?.parse().ok()?;
    let hidden = match it.next()? {
        "cloak" => Some(Hidden::Cloak),
        "min" => Some(Hidden::Minimize),
        "shown" => None,
        _ => return None,
    };
    let full = match it.next() {
        None => None,
        Some("full") => {
            let mut n = || it.next()?.parse::<i32>().ok();
            let b = Bounds {
                left: n()?,
                top: n()?,
                right: n()?,
                bottom: n()?,
            };
            Some(b)
        }
        Some(_) => return None,
    };
    if it.next().is_some() {
        return None;
    }
    Some(Entry {
        hwnd,
        pid,
        hidden,
        full,
    })
}

/// Skips lines it cannot read (a torn write leaves the rest usable).
pub fn parse_journal(text: &str) -> Vec<Entry> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    // The last piece has no newline after it: empty, or a torn write.
    lines.pop();
    let mut lines = lines.into_iter();
    if lines.next().map(|x| x.trim_end()) != Some(JOURNAL_HEADER) {
        return Vec::new();
    }
    lines.filter_map(parse_line).collect()
}

/// One old Windows desktop, in Task View order (Task 6).
pub struct OldDesktop {
    pub marked: bool,
    pub windows: Vec<(Hwnd, ScreenId, bool /* maximized */)>,
}

pub struct Migration {
    pub layout: Layout,
    pub full_screen: Vec<Hwnd>,
    /// Per old desktop, in Task View order, the spaces it became (one per screen, or its full-screen one).
    pub became: Vec<Vec<(ScreenId, SpaceId)>>,
}

pub fn migrate(desktops: &[OldDesktop], current: usize, screens: &[ScreenId]) -> Migration {
    let mut layout = Layout::new(&[]);
    let mut shown: Vec<Option<SpaceId>> = vec![None; screens.len()];
    let mut became = vec![Vec::new(); desktops.len()];
    for screen in screens {
        layout.strips.push(Strip {
            screen: screen.clone(),
            spaces: Vec::new(),
            shown: SpaceId(0),
        });
    }
    for (d, desk) in desktops.iter().enumerate() {
        let lone = match desk.windows.as_slice() {
            [(h, s, true)] if desk.marked => Some((*h, s)),
            _ => None,
        };
        let lone_at = lone.map(|(_, s)| screens.iter().position(|x| x == s).unwrap_or(0));
        for n in 0..screens.len() {
            // A full-screen desktop is one space on its own screen only.
            if lone.is_some() && lone_at != Some(n) {
                // No space for the current desktop here: the one left of its place stands in.
                if d == current {
                    shown[n] = layout.strips[n].spaces.last().map(|x| x.id);
                }
                continue;
            }
            let id = layout.fresh_id();
            let space = match lone {
                Some((h, _)) if lone_at == Some(n) => Space {
                    id,
                    kind: Kind::FullScreen(h),
                    windows: vec![h],
                },
                _ => {
                    let own = |s: &ScreenId| screens.iter().position(|x| x == s).unwrap_or(0) == n;
                    let list = desk.windows.iter().filter(|w| own(&w.1));
                    normal(id, list.map(|w| w.0).collect())
                }
            };
            if d == current {
                shown[n] = Some(id);
            }
            became[d].push((screens[n].clone(), id));
            layout.strips[n].spaces.push(space);
        }
    }
    let mut full_screen = Vec::new();
    for (n, strip) in layout.strips.iter_mut().enumerate() {
        if !strip.spaces.iter().any(|x| x.kind == Kind::Normal) {
            let id = SpaceId(layout.next);
            layout.next += 1;
            strip.spaces.insert(0, normal(id, Vec::new()));
        }
        // A full-screen space ahead of every normal space moves right after the first normal one.
        let first = strip
            .spaces
            .iter()
            .position(|x| x.kind == Kind::Normal)
            .unwrap_or(0);
        if first > 0 {
            let lead: Vec<Space> = strip.spaces.drain(..first).collect();
            for (k, space) in lead.into_iter().enumerate() {
                strip.spaces.insert(1 + k, space);
            }
        }
        for at in 0..strip.spaces.len() {
            if let Kind::FullScreen(h) = strip.spaces[at].kind {
                full_screen.push(h);
                if let Some(k) = strip.normal_left_of(at) {
                    layout
                        .came_from
                        .push((strip.spaces[at].id, strip.spaces[k].id));
                }
            }
        }
        // The current desktop's space, else (it is full screen) the normal space left of it.
        let at = shown[n].and_then(|id| strip.index(id));
        let pick = at.and_then(|at| match strip.spaces[at].kind {
            Kind::Normal => Some(at),
            Kind::FullScreen(_) => strip.normal_left_of(at),
        });
        strip.shown = pick
            .or_else(|| strip.normal_left_of(0))
            .map_or(SpaceId(0), |k| strip.spaces[k].id);
    }
    Migration {
        layout,
        full_screen,
        became,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(n: u8) -> ScreenId {
        ScreenId(format!(r"\\.\DISPLAY{n}"))
    }

    fn two() -> Layout {
        Layout::new(&[s(1), s(2)])
    }

    fn ids(l: &Layout, screen: &ScreenId) -> Vec<SpaceId> {
        l.strip(screen)
            .unwrap()
            .spaces
            .iter()
            .map(|x| x.id)
            .collect()
    }

    #[test]
    fn a_slide_goes_the_way_its_target_lies() {
        let mut l = Layout::new(&[s(1)]);
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        let n2 = l.new_space(&s(1)).unwrap();
        l.move_window(2, &s(1), n2).unwrap();
        let n1 = l.strip(&s(1)).unwrap().shown;
        let first = l.clone();
        let (full, _) = l.enter_full_screen(2).unwrap();
        let entered = l.clone();
        let way = |a: &Layout, b: &Layout, from, to| {
            slide_step(a.strip(&s(1)).unwrap(), b.strip(&s(1)).unwrap(), from, to)
        };
        assert_eq!(ids(&entered, &s(1)), vec![n1, full, n2]);
        assert_eq!(way(&first, &entered, n1, full), Some(Step::Right));
        l.end_full_screen(2, false).unwrap();
        // Back to N2, right of the full screen's space, which is gone now.
        assert_eq!(ids(&l, &s(1)), vec![n1, n2]);
        assert_eq!(way(&entered, &l, full, n2), Some(Step::Right));
        assert_eq!(way(&l, &l, n2, n1), Some(Step::Left));
    }

    #[test]
    fn a_picked_window_brings_its_space_beside_the_one_shown() {
        let mut l = Layout::new(&[s(1)]);
        let a = l.strip(&s(1)).unwrap().shown;
        let [b, c, d] = [0; 3].map(|_| l.new_space(&s(1)).unwrap());
        let change = l.show_picked(&s(1), d).unwrap();
        assert_eq!(ids(&l, &s(1)), vec![a, d, b, c]);
        assert_eq!(change.shown, vec![(s(1), d)]);
        assert_eq!(change.changed, vec![s(1)]);
        // Beside it on either side already: nothing moves.
        assert_eq!(l.show_picked(&s(1), a).unwrap().changed, vec![]);
        l.show_picked(&s(1), d).unwrap();
        assert_eq!(ids(&l, &s(1)), vec![a, d, b, c]);
        // From the left it lands right after the space shown too, the first one as well.
        l.show(&s(1), c).unwrap();
        l.show_picked(&s(1), a).unwrap();
        assert_eq!(ids(&l, &s(1)), vec![d, b, c, a]);
        assert_eq!(l.show_picked(&s(1), a), Ok(Change::default()));
        assert_eq!(l.show_picked(&s(1), SpaceId(99)), Err(SpacesError::NoSpace));
    }

    #[test]
    fn a_picked_first_space_stays_first_before_a_full_screen() {
        let mut l = Layout::new(&[s(1)]);
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        let first = l.strip(&s(1)).unwrap().shown;
        let (one, _) = l.enter_full_screen(1).unwrap();
        let (two, _) = l.enter_full_screen(2).unwrap();
        let order = ids(&l, &s(1));
        assert_eq!(order[0], first);
        l.show(&s(1), order[2]).unwrap();
        let change = l.show_picked(&s(1), first).unwrap();
        assert_eq!(ids(&l, &s(1)), order);
        assert_eq!(change.shown, vec![(s(1), first)]);
        assert_eq!(change.changed, vec![]);
        assert!(order.contains(&one) && order.contains(&two));
    }

    /// Screen 2: home with 1, full screen 2 from the space on its right, that space with 3 (shown); screen 1: home with 9.
    fn with_a_second_screen() -> Layout {
        let mut l = two();
        for h in [1, 2, 3] {
            l.add_window(h, &s(2));
        }
        l.add_window(9, &s(1));
        let other = l.new_space(&s(2)).unwrap();
        l.move_window(3, &s(2), other).unwrap();
        l.move_window(2, &s(2), other).unwrap();
        l.show(&s(2), other).unwrap();
        l.enter_full_screen(2).unwrap();
        l.move_space(&s(2), other, 2).unwrap();
        l.show(&s(2), other).unwrap();
        l
    }

    /// Its screens are `now` from here on; the screens that went.
    fn change_screens(l: &mut Layout, now: &[ScreenId], gone: &mut Vec<Gone>) {
        let were = l.clone();
        l.set_screens(now, &now[0]);
        gone.iter_mut().for_each(|x| x.follow(&were, l));
        gone.extend(Gone::all(&were, l));
    }

    #[test]
    fn the_spaces_of_an_unplugged_screen_come_back_with_it() {
        let mut l = with_a_second_screen();
        let before = l.strip(&s(2)).unwrap().clone();
        let mut gone = Vec::new();
        change_screens(&mut l, &[s(1)], &mut gone);
        assert_eq!(gone.len(), 1);
        // All in view on the screen that is left.
        assert_eq!(l.strip(&s(1)).unwrap().spaces.len(), 1);
        assert_eq!(l.hidden(), vec![]);
        // Back under another name.
        change_screens(&mut l, &[s(1), s(3)], &mut gone);
        let here = gone[0].still(&l);
        assert_eq!(here, vec![1, 2, 3]);
        let change = l.bring_back(&gone[0], &s(3), &here, &[2]).unwrap();
        let strip = l.strip(&s(3)).unwrap();
        assert_eq!(strip.spaces, before.spaces);
        assert_eq!(strip.shown, before.shown);
        assert_eq!(change.shown, vec![(s(3), before.shown)]);
        assert_eq!(change.changed, vec![s(1), s(3)]);
        assert_eq!(l.strip(&s(1)).unwrap().spaces[0].windows, vec![9]);
        assert_eq!(l.full_screens(), vec![2]);
        // A full screen goes back to the space it came from, not to the one on its left.
        l.end_full_screen(2, false).unwrap();
        assert_eq!(l.space_of(2), Some((s(3), before.spaces[2].id)));
    }

    #[test]
    fn a_window_moved_closed_or_late_stays_out_of_what_comes_back() {
        let mut l = with_a_second_screen();
        let before = l.strip(&s(2)).unwrap().clone();
        let mut gone = Vec::new();
        change_screens(&mut l, &[s(1)], &mut gone);
        // 1 went to another space by hand, 2 did not cover its screen again, 3 closed.
        let own = l.new_space(&s(1)).unwrap();
        l.move_window(1, &s(1), own).unwrap();
        l.remove_window(3);
        change_screens(&mut l, &[s(1), s(2)], &mut gone);
        l.add_window(5, &s(2));
        let here = gone[0].still(&l);
        assert_eq!(here, vec![2]);
        l.bring_back(&gone[0], &s(2), &here, &[]).unwrap();
        let strip = l.strip(&s(2)).unwrap();
        // 2 is in the normal space left of its own; what stood there already is in the space shown.
        let found: Vec<_> = strip.spaces.iter().map(|x| (x.id, &x.windows)).collect();
        let (home, other) = (before.spaces[0].id, before.spaces[2].id);
        assert_eq!(found, vec![(home, &vec![2]), (other, &vec![5])]);
        assert_eq!(strip.shown, other);
        assert_eq!(l.space_of(1), Some((s(1), own)));
        // Every window is on one space.
        assert_eq!(l.space_of(9).unwrap().0, s(1));
    }

    #[test]
    fn a_dock_with_two_screens_gives_each_its_own_back() {
        let mut l = with_a_second_screen();
        let (one, two) = (l.strips()[0].clone(), l.strips()[1].clone());
        let mut gone = Vec::new();
        // The laptop's own screen instead of both, then both again.
        change_screens(&mut l, &[s(7)], &mut gone);
        assert_eq!(l.strip(&s(7)).unwrap().spaces[0].windows.len(), 4);
        change_screens(&mut l, &[s(1), s(2)], &mut gone);
        for (screen, strip, full) in [(s(1), &one, vec![]), (s(2), &two, vec![2])] {
            let at = gone.iter().position(|x| x.strip.screen == screen).unwrap();
            let back = gone.remove(at);
            let here = back.still(&l);
            let were = l.clone();
            l.bring_back(&back, &screen, &here, &full).unwrap();
            for x in &mut gone {
                here.iter().for_each(|&h| x.forget(h));
                x.follow(&were, &l);
            }
            assert_eq!(l.strip(&screen).unwrap().spaces.len(), strip.spaces.len());
        }
        assert_eq!(l.strips(), [one, two]);
        // The laptop's screen has none of them left to take.
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0].still(&l), vec![]);
    }

    #[test]
    fn a_window_sent_to_a_screen_joins_the_normal_space_it_shows() {
        let mut l = two();
        l.add_window(1, &s(1));
        let second = l.new_space(&s(2)).unwrap();
        l.show(&s(2), second).unwrap();
        let change = l.arrive(1, &s(2), false).unwrap();
        assert_eq!(l.space_of(1), Some((s(2), second)));
        assert_eq!(change.shown, vec![]);
        assert_eq!(l.hidden(), vec![]);
    }

    #[test]
    fn membership_follows_alt_tab_and_the_owner() {
        let plain = Traits {
            candidate: true,
            ..Traits::default()
        };
        assert_eq!(classify(plain), Member::Alone);
        assert_eq!(
            classify(Traits {
                candidate: false,
                ..plain
            }),
            Member::No
        );
        assert_eq!(
            classify(Traits {
                cloaked_by_other: true,
                ..plain
            }),
            Member::No
        );
        assert_eq!(
            classify(Traits {
                no_activate: true,
                ..plain
            }),
            Member::No
        );
        assert_eq!(
            classify(Traits {
                tool_window: true,
                ..plain
            }),
            Member::No
        );
        let app = Traits {
            app_window: true,
            ..plain
        };
        assert_eq!(
            classify(Traits {
                tool_window: true,
                no_activate: true,
                ..app
            }),
            Member::Alone
        );
        let owned = Traits {
            owner: Some(9),
            owner_visible: true,
            ..plain
        };
        assert_eq!(classify(owned), Member::Owned(9, false));
        assert_eq!(
            classify(Traits {
                app_window: true,
                ..owned
            }),
            Member::Owned(9, true)
        );
        assert_eq!(
            classify(Traits {
                owner_visible: false,
                ..owned
            }),
            Member::Alone
        );
        assert_eq!(
            classify(Traits {
                owner_visible: false,
                tool_window: true,
                ..owned
            }),
            Member::No
        );
    }

    #[test]
    fn the_focus_moves_by_the_rule_unless_held() {
        let instant = FocusRule::Keep; // show(Instant)
        let slide = FocusRule::Top; // show(Slide)
        let leave = FocusRule::Window(7); // leave_full_screen
        assert_eq!(aim(instant, false, false, false), None);
        assert_eq!(aim(instant, false, true, false), Some(Aim::Top));
        assert_eq!(aim(instant, false, true, true), None, "hidden, yet on it");
        assert_eq!(aim(slide, false, false, false), Some(Aim::Top));
        assert_eq!(aim(slide, false, true, true), None, "already on it");
        // move_window: Keep, with the foreground hidden.
        assert_eq!(aim(FocusRule::Keep, false, true, false), Some(Aim::Top));
        assert_eq!(aim(leave, false, false, false), Some(Aim::Window(7)));
        assert_eq!(aim(leave, false, true, true), Some(Aim::Window(7)));
        for rule in [instant, slide, leave] {
            for (hidden, on_target) in [(false, false), (true, false), (false, true), (true, true)]
            {
                assert_eq!(
                    aim(rule, true, hidden, on_target),
                    None,
                    "held: {rule:?} hidden={hidden} on_target={on_target}"
                );
            }
        }
    }

    #[test]
    fn no_focus_move_while_away() {
        // A leave on wingspan's desktop while the user is on another one.
        let leave = FocusRule::Window(7);
        assert_eq!(aim(leave, holds_focus(false, true), false, false), None);
        assert_eq!(
            aim(FocusRule::Keep, holds_focus(false, true), true, false),
            None
        );
        assert_eq!(
            aim(FocusRule::Top, holds_focus(false, true), false, false),
            None
        );
        assert!(holds_focus(true, false), "the overview holds it too");
        assert_eq!(
            aim(leave, holds_focus(false, false), false, false),
            Some(Aim::Window(7))
        );
    }

    /// M10's `listed` rule, copied: what its overview shows.
    fn listed_by_overview(t: [bool; 10]) -> bool {
        let [
            visible,
            root,
            own,
            empty,
            no_activate,
            cloaked_by_other,
            shell,
            app_window,
            tool,
            owned,
        ] = t;
        visible
            && root
            && !own
            && !empty
            && !no_activate
            && !cloaked_by_other
            && !shell
            && (app_window || (!tool && !owned))
    }

    #[test]
    fn a_spaces_chord_does_what_the_pointer_and_the_front_window_allow() {
        use crate::triggers::Chord::*;
        let both = (true, true);
        assert_eq!(
            key_do(SpaceLeft, false, (true, false), false),
            KeyDo::Switch(Step::Left)
        );
        assert_eq!(key_do(SpaceRight, false, (true, false), false), KeyDo::Pass);
        assert_eq!(
            key_do(SpaceRight, false, (false, true), true),
            KeyDo::Switch(Step::Right)
        );
        assert_eq!(key_do(SpaceLeft, false, (false, true), false), KeyDo::Pass);
        assert_eq!(key_do(SpaceLeft, true, both, false), KeyDo::Pass, "away");
        assert_eq!(key_do(LeaveFullScreen, false, both, true), KeyDo::Leave);
        assert_eq!(key_do(KeepFullScreen, false, both, true), KeyDo::Stay);
        assert_eq!(key_do(LeaveFullScreen, false, both, false), KeyDo::Pass);
        assert_eq!(key_do(KeepFullScreen, false, both, false), KeyDo::Pass);
        assert_eq!(
            key_do(LeaveFullScreen, true, both, true),
            KeyDo::Pass,
            "away"
        );
        assert_eq!(
            key_do(Mission, false, both, true),
            KeyDo::Pass,
            "not a spaces chord"
        );
    }

    #[test]
    fn owned_windows_go_full_screen_with_their_owner_and_home_again() {
        let mut l = two();
        // 2 and 3 are owned by 1, 4 by 3; 5, also 1's, is on the other screen.
        for h in [1, 2, 3, 4, 9] {
            l.add_window(h, &s(1));
        }
        l.add_window(5, &s(2));
        let owned = [(2, 1), (3, 1), (4, 1), (5, 1)];
        l.join_owners(&owned);
        let (own, _) = l.enter_full_screen(1).unwrap();
        assert_eq!(l.hidden(), vec![2, 3, 4, 9]);
        l.join_owners(&owned);
        assert_eq!(l.hidden(), vec![9]);
        for h in [2, 3, 4] {
            assert_eq!(l.space_of(h), Some((s(1), own)));
        }
        assert_eq!(l.space_of(5).unwrap().0, s(2), "left on its screen");
        // The main window closes: what survives is home.
        let mut closed = l.clone();
        closed.end_full_screen(1, true).unwrap();
        assert_eq!(closed.hidden(), Vec::<Hwnd>::new());
        assert_eq!(closed.space_of(2), closed.space_of(9));
        l.end_full_screen(1, false).unwrap();
        l.join_owners(&owned);
        assert_eq!(l.hidden(), Vec::<Hwnd>::new());
        assert_eq!(l.space_of(2), l.space_of(9));
        // An owned window that is full screen itself stays in its space.
        l.enter_full_screen(2).unwrap();
        let before = l.space_of(2);
        l.join_owners(&owned);
        assert_eq!(l.space_of(2), before);
    }

    #[test]
    fn an_owned_window_goes_full_screen_on_the_screen_it_is_on() {
        let mut l = two();
        l.add_window(1, &s(1));
        assert!(l.add_owned(2, 1));
        l.list_on(2, &s(2));
        l.enter_full_screen(2).unwrap();
        assert_eq!(l.space_of(2).unwrap().0, s(2));
        assert_eq!(ids(&l, &s(1)).len(), 1, "none on its owner's screen");
        assert!(l.hidden().is_empty(), "its owner still shows");
        let before = l.clone();
        l.list_on(1, &s(1));
        assert_eq!(l.space_of(1), before.space_of(1), "listed right: left so");
    }

    /// Screen 1: 2, owned by 1, full screen; 4 and 5 plain. The other screen: 3, which owns 1.
    fn owned_full_screen() -> (Layout, SpaceId, SpaceId) {
        let mut l = two();
        for h in [1, 2, 4, 5] {
            l.add_window(h, &s(1));
        }
        l.add_window(3, &s(2));
        let home = l.strip(&s(1)).unwrap().shown;
        let (own, _) = l.enter_full_screen(2).unwrap();
        l.set_owners(vec![(2, vec![1, 3])]);
        (l, home, own)
    }

    fn owners(of: Vec<(Hwnd, Hwnd)>) -> Vec<Hwnd> {
        of.into_iter().map(|x| x.0).collect()
    }

    #[test]
    fn an_owner_is_not_hidden_behind_any_full_screen_of_its_screen() {
        let (mut l, home, own) = owned_full_screen();
        assert_eq!((l.behind(), l.needed()), (vec![(1, 2)], vec![(1, 2)]));
        assert_eq!((l.hidden(), l.may_hide()), (vec![4, 5], vec![4, 5]));
        let old = Bounds {
            left: 1,
            top: 2,
            right: 3,
            bottom: 4,
        };
        let listed: Vec<(Hwnd, bool)> = journal_entries(&l, &[], &[(2, old)], |_| 7)
            .iter()
            .map(|e| (e.hwnd, e.full.is_some()))
            .collect();
        assert_eq!(listed, vec![(4, false), (5, false), (2, true)]);
        // Home: the full screen alone is hidden, its owner was never.
        l.show(&s(1), home).unwrap();
        assert_eq!((l.behind(), l.hidden()), (vec![], vec![2]));
        // Behind another app's full screen: left as it is, hidden or not.
        l.enter_full_screen(4).unwrap();
        assert_eq!((l.behind(), l.needed()), (vec![(1, 4)], vec![]));
        assert_eq!((l.hidden(), l.may_hide()), (vec![5, 2], vec![1, 5, 2]));
        // Another desktop: hidden like any window there.
        let desktop = l.new_space(&s(1)).unwrap();
        l.show(&s(1), desktop).unwrap();
        assert!(l.behind().is_empty() && l.hidden().contains(&1));
        l.show(&s(1), own).unwrap();
        assert!(!l.may_hide().contains(&1), "shown with its full screen");
        l.end_full_screen(2, false).unwrap();
        assert!(l.behind().is_empty() && !l.hidden().contains(&1));
    }

    #[test]
    fn an_owner_on_another_screen_is_hidden_as_any_window() {
        let (mut l, ..) = owned_full_screen();
        l.add_window(6, &s(2));
        l.enter_full_screen(6).unwrap();
        assert_eq!(owners(l.behind()), vec![1]);
        assert!(l.hidden().contains(&3));
    }

    #[test]
    fn an_owned_full_screen_ends_where_its_owner_is() {
        let (mut l, home, _) = owned_full_screen();
        // Its owner was moved to another desktop meanwhile.
        let desktop = l.new_space(&s(1)).unwrap();
        l.move_window(1, &s(1), desktop).unwrap();
        let mut back = l.clone();
        back.end_full_screen(2, false).unwrap();
        assert_eq!(back.space_of(2), Some((s(1), desktop)));
        assert_eq!(back.strip(&s(1)).unwrap().shown, desktop);
        // On the other screen only: where it came from.
        l.set_owners(vec![(2, vec![3])]);
        l.end_full_screen(2, false).unwrap();
        assert_eq!(l.space_of(2), Some((s(1), home)));
        // Its owner is full screen itself, then minimized: past that one.
        let (mut l, home, _) = owned_full_screen();
        let (whose, _) = l.enter_full_screen(1).unwrap();
        let mut back = l.clone();
        back.end_full_screen(2, false).unwrap();
        assert_eq!(back.space_of(2), Some((s(1), whose)));
        l.note_minimized(|h| h == 1);
        l.end_full_screen(2, false).unwrap();
        assert_eq!(l.space_of(2), Some((s(1), home)));
    }

    #[test]
    fn the_shell_shows_a_family_with_its_owner() {
        let (mut l, home, own) = owned_full_screen();
        // 6 is a dialog of the full screen, 7 one of its owner; 4 has an owner on no space.
        let with = |l: &Layout| {
            let lines: [&[Hwnd]; 4] = [&[2, 1], &[6, 2, 1], &[7, 1], &[4, 9]];
            lines.map(|line| l.shows_with_owner(line))
        };
        assert_eq!(with(&l), [true, true, true, false], "its owner is behind");
        l.show(&s(1), home).unwrap();
        assert_eq!(with(&l), [true, true, true, false]);
        // Its owner hidden: a full screen's was shown a moment ago at most, a dialog's never.
        let desktop = l.new_space(&s(1)).unwrap();
        l.show(&s(1), desktop).unwrap();
        assert_eq!(with(&l), [true, true, false, false]);
        l.show(&s(1), own).unwrap();
        l.end_full_screen(2, false).unwrap();
        l.set_owners(Vec::new());
        l.show(&s(1), desktop).unwrap();
        assert_eq!(with(&l), [false; 4]);
    }

    #[test]
    fn a_dialog_goes_with_the_nearest_full_screen_that_owns_it() {
        let (mut l, ..) = owned_full_screen();
        assert_eq!(l.goes_with(&[2, 1]), Some(2), "not on to the owner's owner");
        assert_eq!(l.goes_with(&[1, 3]), Some(3), "else the last");
        assert_eq!(l.goes_with(&[]), None);
        l.end_full_screen(2, false).unwrap();
        assert_eq!(l.goes_with(&[2, 1]), Some(1));
    }

    #[test]
    fn a_dialog_the_switch_would_hide_does_not_stay() {
        let on = |name: &str| ScreenId(name.to_owned());
        let (home, full) = (SpaceId(1), SpaceId(2));
        let stays = |at: Option<(ScreenId, SpaceId)>| stays(at.as_ref(), &on("A"), home);
        assert!(stays(None), "not listed yet");
        assert!(stays(Some((on("A"), home))), "on the space shown");
        assert!(stays(Some((on("B"), full))), "on another screen");
        assert!(!stays(Some((on("A"), full))), "hidden by the switch");
    }

    #[test]
    fn a_queued_follow_keeps_every_cause_and_takes_one_that_holds() {
        let up = Causes::of(By::Uncloak);
        let front = Causes::of(By::Foreground);
        assert_eq!(
            up,
            Causes {
                uncloak: true,
                foreground: false
            }
        );
        assert_eq!(
            front,
            Causes {
                uncloak: false,
                foreground: true
            }
        );
        let both = up.and(front);
        assert_eq!(both, front.and(up));
        assert_eq!(both.and(both), both);
        assert_eq!(up.and(Causes::default()), up);
        assert_eq!(both.first(|_| true), Some(By::Uncloak));
        assert_eq!(both.first(|by| by == By::Foreground), Some(By::Foreground));
        assert_eq!(both.first(|_| false), None);
        assert_eq!(
            front.first(|by| by == By::Uncloak),
            None,
            "only what was told"
        );
        assert_eq!(Causes::default().first(|_| true), None);
        assert_eq!(
            (By::Uncloak.word(), By::Foreground.word()),
            ("uncloak", "foreground")
        );
    }

    #[test]
    fn a_window_the_shell_refused_at_start_stays_listed() {
        // At start no window is in a space yet; one the shell would not show is still wingspan's.
        let l = two();
        let pid = |h: Hwnd| 100 + h as u32;
        let listed = journal_entries(&l, &[7], &[], pid);
        assert_eq!(
            listed,
            [Entry {
                hwnd: 7,
                pid: 107,
                hidden: Some(Hidden::Cloak),
                full: None
            }]
        );
        assert!(journal_entries(&l, &[], &[], pid).is_empty());
    }

    #[test]
    fn a_window_closed_while_hidden_leaves_the_journal() {
        let mut l = two();
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        l.add_window(3, &s(1));
        l.enter_full_screen(3).unwrap();
        let back = Bounds {
            left: 10,
            top: 20,
            right: 300,
            bottom: 200,
        };
        let full = [(3, back)];
        let pid = |h: Hwnd| if h == 9 { 0 } else { 100 + h as u32 };
        let before = journal_entries(&l, &[1, 2, 9], &full, pid);
        let listed: Vec<(Hwnd, Option<Hidden>)> =
            before.iter().map(|e| (e.hwnd, e.hidden)).collect();
        assert_eq!(
            listed,
            [
                (1, Some(Hidden::Cloak)),
                (2, Some(Hidden::Cloak)),
                (3, None)
            ],
            "a gone window (pid 0) is never listed"
        );
        assert_eq!(before[2].full, Some(back));
        assert_eq!(before[0].pid, 101);
        // Closed while hidden: it leaves its space and wingspan's cloaked list.
        l.remove_window(1);
        let after = journal_entries(&l, &[2], &full, pid);
        assert_eq!(
            after.iter().map(|e| e.hwnd).collect::<Vec<_>>(),
            [2, 3],
            "the closed window leaves the journal, the other hidden one stays"
        );
        assert!(
            journal_text(&after)
                .lines()
                .all(|line| !line.starts_with("0x1 "))
        );
        assert_eq!(parse_journal(&journal_text(&after)), after);
    }

    #[test]
    fn a_window_whose_hide_still_waits_is_followed_once_in_front() {
        assert!(
            By::Foreground.finds(false, true),
            "else its hide comes late"
        );
        assert!(!By::Uncloak.finds(false, true), "its app shows it behind");
        for by in [By::Foreground, By::Uncloak] {
            assert!(by.finds(true, false), "hidden by wingspan");
            assert!(!by.finds(false, false), "never hidden");
        }
    }

    #[test]
    fn an_app_frame_uncloaking_itself_is_followed_only_in_front() {
        assert!(By::Uncloak.counts(false, false), "any other window");
        assert!(By::Uncloak.counts(false, true));
        assert!(!By::Uncloak.counts(true, false), "a frame behind");
        assert!(By::Uncloak.counts(true, true), "a frame in front");
        assert!(
            By::Foreground.counts(true, true) && By::Foreground.counts(false, true),
            "its foreground event follows"
        );
        assert!(!By::Foreground.counts(false, false));
    }

    #[test]
    fn a_window_just_hidden_and_shown_behind_is_not_followed() {
        assert!(By::Uncloak.late(true, false));
        assert!(!By::Uncloak.late(true, true), "the user's own click");
        assert!(!By::Foreground.late(true, false));
        assert!(!By::Uncloak.late(false, false), "someone else's");
    }

    #[test]
    fn the_hook_takes_the_spaces_chords_only_while_armed() {
        use crate::triggers::*;
        let win = Held {
            win: true,
            ..Held::default()
        };
        let win_ctrl = Held { ctrl: true, ..win };
        for (held, vk, chord, said) in [
            (win_ctrl, VK_LEFT, Chord::SpaceLeft, "space-left"),
            (win_ctrl, VK_RIGHT, Chord::SpaceRight, "space-right"),
            (win, VK_DOWN, Chord::LeaveFullScreen, "leave-full-screen"),
            (win, VK_UP, Chord::KeepFullScreen, "keep-full-screen"),
        ] {
            assert_eq!(verdict(held, vk, false, false, true), Verdict::Act(chord));
            assert_eq!(verdict(held, vk, false, false, false), Verdict::Pass);
            assert_eq!(Chord::from_wparam(chord as usize), Some(chord));
            assert_eq!(word(chord), said);
            let shift = Held {
                shift: true,
                ..held
            };
            assert_eq!(verdict(shift, vk, false, false, true), Verdict::Pass);
        }
    }

    #[test]
    fn arrows_are_armed_while_a_screen_can_step_that_way() {
        let mut l = two();
        assert_eq!(armed(&l, false, false), Armed::default());
        l.add_window(1, &s(1));
        l.add_window(9, &s(2));
        let home = l.strip(&s(1)).unwrap().shown;
        l.enter_full_screen(1).unwrap();
        let a = Armed {
            left: true,
            right: false,
            full_screen: true,
        };
        assert_eq!(armed(&l, false, true), a);
        l.show(&s(1), home).unwrap();
        let b = Armed {
            left: false,
            right: true,
            full_screen: false,
        };
        assert_eq!(armed(&l, false, false), b);
        l.enter_full_screen(9).unwrap();
        assert_eq!(armed(&l, false, false), Armed { left: true, ..b });
        assert_eq!(armed(&l, true, true), Armed::default(), "away");
    }

    #[test]
    fn every_window_the_overview_lists_has_a_space() {
        for bits in 0u32..1 << 11 {
            let t: [bool; 10] = std::array::from_fn(|i| bits & (1 << i) != 0);
            let owner_visible = bits & (1 << 10) != 0;
            if !listed_by_overview(t) {
                continue;
            }
            let [
                visible,
                root,
                own,
                _,
                no_activate,
                cloaked_by_other,
                shell,
                app,
                tool,
                owned,
            ] = t;
            let traits = Traits {
                candidate: visible && root && !own && !shell,
                cloaked_by_other,
                app_window: app,
                no_activate,
                tool_window: tool,
                owner: owned.then_some(9),
                owner_visible: owned && owner_visible,
            };
            assert_ne!(place(classify(traits), true), Place::Nowhere, "{traits:?}");
        }
    }

    #[test]
    fn an_owned_window_whose_owner_is_unknown_joins_only_if_an_app_window() {
        assert_eq!(place(Member::Owned(9, false), true), Place::Owner(9));
        assert_eq!(place(Member::Owned(9, true), true), Place::Owner(9));
        assert_eq!(place(Member::Owned(9, false), false), Place::Nowhere);
        assert_eq!(place(Member::Owned(9, true), false), Place::Alone);
        assert_eq!(place(Member::Alone, false), Place::Alone);
        assert_eq!(place(Member::No, true), Place::Nowhere);
    }

    #[test]
    fn a_guest_of_a_hidden_space_goes_back_to_it() {
        let mut l = two();
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        let home = l.strip(&s(1)).unwrap().shown;
        let (a, _) = l.enter_full_screen(1).unwrap();
        assert_eq!(l.hidden(), vec![2], "hidden with its space");
        let (b, _) = l.enter_full_screen(2).unwrap();
        assert_eq!(ids(&l, &s(1)), vec![home, a, b]);
        assert_eq!(l.hidden(), vec![1]);
        let end = l.end_full_screen(2, false).unwrap();
        assert_eq!(l.space_of(2), Some((s(1), home)), "back to its own space");
        assert_eq!(l.strip(&s(1)).unwrap().shown, home);
        assert_eq!(end.shown, vec![(s(1), home)]);
        assert_eq!(ids(&l, &s(1)), vec![home, a]);
    }

    #[test]
    fn each_screen_starts_with_one_normal_space_shown() {
        let l = two();
        for screen in [s(1), s(2)] {
            let strip = l.strip(&screen).unwrap();
            assert_eq!(strip.spaces.len(), 1);
            assert_eq!(strip.spaces[0].kind, Kind::Normal);
            assert_eq!(strip.shown, strip.spaces[0].id);
        }
        assert_ne!(l.strip(&s(1)).unwrap().shown, l.strip(&s(2)).unwrap().shown);
    }

    #[test]
    fn a_new_window_joins_the_space_shown_on_its_screen() {
        let mut l = two();
        let shown = l.strip(&s(2)).unwrap().shown;
        assert_eq!(l.add_window(7, &s(2)), Some(shown));
        assert_eq!(l.space_of(7), Some((s(2), shown)));
        assert_eq!(
            l.add_window(7, &s(1)),
            None,
            "a known window stays where it is"
        );
    }

    #[test]
    fn full_screen_space_goes_right_of_the_shown_space_and_is_shown() {
        let mut l = two();
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        let home = l.strip(&s(1)).unwrap().shown;
        let (own, change) = l.enter_full_screen(1).unwrap();
        assert_eq!(ids(&l, &s(1)), vec![home, own]);
        let strip = l.strip(&s(1)).unwrap();
        assert_eq!(strip.spaces[1].kind, Kind::FullScreen(1));
        assert_eq!(strip.spaces[1].windows, vec![1]);
        assert_eq!(strip.spaces[0].windows, vec![2]);
        assert_eq!(strip.shown, own);
        assert_eq!(l.hidden(), vec![2]);
        assert_eq!(change.shown, vec![(s(1), own)]);
    }

    #[test]
    fn a_second_full_screen_goes_right_of_the_shown_space_not_at_the_end() {
        let mut l = two();
        for h in [1, 2, 3] {
            l.add_window(h, &s(1));
        }
        let home = l.strip(&s(1)).unwrap().shown;
        let (first, _) = l.enter_full_screen(1).unwrap();
        l.show(&s(1), home).unwrap();
        let (second, _) = l.enter_full_screen(2).unwrap();
        assert_eq!(ids(&l, &s(1)), vec![home, second, first]);
    }

    #[test]
    fn switch_touches_one_screen_only() {
        let mut l = two();
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        l.add_window(9, &s(2));
        let shown2 = l.strip(&s(2)).unwrap().shown;
        let (own, _) = l.enter_full_screen(1).unwrap();
        assert_eq!(l.hidden(), vec![2]);
        let home = l.neighbour(&s(1), Step::Left).unwrap();
        l.show(&s(1), home).unwrap();
        assert_eq!(l.hidden(), vec![1]);
        assert_eq!(l.strip(&s(2)).unwrap().shown, shown2);
        assert_ne!(own, home);
    }

    #[test]
    fn showing_the_shown_space_changes_nothing() {
        let mut l = two();
        l.add_window(1, &s(1));
        let home = l.strip(&s(1)).unwrap().shown;
        assert_eq!(l.show(&s(1), home).unwrap(), Change::default());
    }

    #[test]
    fn neighbours_stop_at_the_ends() {
        let mut l = two();
        l.add_window(1, &s(1));
        let (own, _) = l.enter_full_screen(1).unwrap();
        assert_eq!(l.neighbour(&s(1), Step::Right), None);
        let home = l.neighbour(&s(1), Step::Left).unwrap();
        l.show(&s(1), home).unwrap();
        assert_eq!(l.neighbour(&s(1), Step::Left), None);
        assert_eq!(l.neighbour(&s(1), Step::Right), Some(own));
        assert_eq!(can_step(&l, &s(1)), (false, true));
        assert_eq!(can_step(&l, &s(2)), (false, false));
    }

    #[test]
    fn ending_a_shown_full_screen_goes_back_where_it_came_from() {
        let mut l = two();
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        let home = l.strip(&s(1)).unwrap().shown;
        l.enter_full_screen(1).unwrap();
        l.add_window(3, &s(1)); // opened on the full-screen space
        assert_eq!(l.hidden(), vec![2]);
        let end = l.end_full_screen(1, false).unwrap();
        assert!(l.hidden().is_empty());
        assert_eq!(end.shown, vec![(s(1), home)]);
        let strip = l.strip(&s(1)).unwrap();
        assert_eq!(ids(&l, &s(1)), vec![home]);
        assert_eq!(strip.spaces[0].windows, vec![2, 1, 3]);
    }

    #[test]
    fn a_hidden_full_screen_ending_by_itself_switches_nothing() {
        let mut l = two();
        l.add_window(1, &s(1));
        let home = l.strip(&s(1)).unwrap().shown;
        l.enter_full_screen(1).unwrap();
        l.show(&s(1), home).unwrap();
        assert_eq!(l.hidden(), vec![1]);
        let end = l.end_full_screen(1, false).unwrap();
        assert_eq!(end.shown, vec![]);
        assert!(
            l.hidden().is_empty(),
            "its old space is shown: it appears there"
        );
        assert_eq!(l.strip(&s(1)).unwrap().shown, home);
    }

    #[test]
    fn a_window_held_by_its_title_bar_goes_along_to_a_normal_space() {
        let mut l = two();
        for h in [1, 2] {
            l.add_window(h, &s(1));
        }
        l.add_window(9, &s(2));
        let home = l.strip(&s(1)).unwrap().shown;
        let next = l.new_space(&s(1)).unwrap();
        l.move_window(2, &s(1), next).unwrap();
        l.add_window(3, &s(1));
        let change = l.show_with(1, &s(1), next).unwrap();
        assert_eq!(l.space_of(1), Some((s(1), next)));
        assert_eq!(change.shown, vec![(s(1), next)]);
        assert_eq!(l.hidden(), vec![3]);
        assert_eq!(change.changed, vec![s(1)]);
        // On a hidden space, or to a full-screen space: not taken, nothing changed.
        assert!(l.show_with(3, &s(1), home).is_err());
        let (full, _) = l.enter_full_screen(2).unwrap();
        l.show(&s(1), next).unwrap();
        assert_eq!(
            l.show_with(1, &s(1), full),
            Err(SpacesError::FullScreenSpace)
        );
        assert_eq!(l.strip(&s(1)).unwrap().shown, next);
        // Held over this screen and still listed on the other: taken all the same.
        let change = l.show_with(9, &s(1), home).unwrap();
        assert_eq!(l.space_of(9), Some((s(1), home)));
        assert_eq!(change.changed, vec![s(2), s(1)]);
        assert_eq!(l.strip(&s(1)).unwrap().shown, home);
    }

    #[test]
    fn a_held_dialog_goes_along_with_its_owner_and_the_whole_family() {
        // 1 owns the dialogs 2 (held) and 3; 4 is another app's.
        let family = |held: Hwnd| {
            let mut l = two();
            for h in [1, 2, 3, 4] {
                l.add_window(h, &s(1));
            }
            let home = l.strip(&s(1)).unwrap().shown;
            let next = l.new_space(&s(1)).unwrap();
            l.show_with(held, &s(1), next).unwrap();
            l.join_owners(&[(2, 1), (3, 1)]);
            let on = |h| l.space_of(h).unwrap().1 == next;
            assert_eq!(l.space_of(4), Some((s(1), home)));
            [on(1), on(2), on(3)]
        };
        let moved = crate::expose::drop_moves(2, &s(1), &s(1), &[(1, s(1))]);
        assert_eq!(family(moved), [true, true, true]);
        assert_eq!(family(2), [false, false, false], "alone it is taken back");
    }

    #[test]
    fn a_minimized_full_screen_shows_the_space_it_came_from_and_keeps_its_own() {
        let mut l = two();
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        let home = l.strip(&s(1)).unwrap().shown;
        let (full, _) = l.enter_full_screen(1).unwrap();
        let change = l.minimized(1).unwrap();
        assert_eq!(change.shown, vec![(s(1), home)]);
        assert_eq!(l.hidden(), vec![1]);
        assert_eq!(l.space_of(1), Some((s(1), full)), "its space is kept");
        // Not shown any more, or no full screen: nothing.
        assert_eq!(l.minimized(1).unwrap(), Change::default());
        assert_eq!(l.minimized(2).unwrap(), Change::default());
        // Restored, it is followed back.
        assert_eq!(follow(&l, 1, &[]), Some((s(1), full)));
    }

    fn full_with(full: Hwnd, guests: &[Hwnd]) -> Space {
        let mut space = normal(SpaceId(1), [&[full], guests].concat());
        space.kind = Kind::FullScreen(full);
        space
    }

    fn seen(order: &[Hwnd]) -> Vec<OnScreen> {
        let one = |&hwnd: &Hwnd| OnScreen {
            hwnd,
            ..OnScreen::default()
        };
        order.iter().map(one).collect()
    }

    #[test]
    fn the_window_last_used_on_a_space_gets_the_focus() {
        // 2 is always on top of the full screen 1, whichever of them is used.
        let space = full_with(1, &[2]);
        let front = |used: &[Hwnd]| front_of(&space, &seen(&[2, 1]), used, Some(1));
        assert_eq!(front(&[1, 2]), Some(1));
        assert_eq!(front(&[2, 1]), Some(2));
        assert_eq!(front(&[]), Some(2), "none known: the one nearest the top");
        // 3 is a palette of 1's own, always on top; 2 lies over 1.
        let space = full_with(1, &[2, 3]);
        let mut order = seen(&[3, 2, 1]);
        order[0].of_full = true;
        for last in [1, 2, 3] {
            assert_eq!(front_of(&space, &order, &[last], Some(1)), Some(last));
        }
        // None known: 1 as its palette is nearest the top, or the dialog 4 it opened.
        let space = full_with(1, &[2, 3, 4]);
        order.extend(seen(&[4]));
        assert_eq!(front_of(&space, &order, &[], Some(1)), Some(1));
        assert_eq!(front_of(&space, &order, &[], Some(4)), Some(4));
        let space = normal(SpaceId(1), vec![1, 2]);
        assert_eq!(front_of(&space, &seen(&[2, 1]), &[1], None), Some(1));
    }

    #[test]
    fn a_window_that_can_take_no_keys_gets_no_focus() {
        let space = normal(SpaceId(1), vec![1, 2, 3]);
        let mut order = seen(&[3, 1, 2, 9]);
        let front = |order: &[OnScreen], used: &[Hwnd]| front_of(&space, order, used, None);
        assert_eq!(front(&order, &[9]), Some(3), "on another space since");
        assert_eq!(front(&seen(&[3, 2]), &[1]), Some(3), "hidden");
        // Then the one used before it, not one that is always on top.
        assert_eq!(front(&seen(&[3, 2]), &[1, 2]), Some(2));
        order[1].minimized = true;
        assert_eq!(front(&order, &[1, 2]), Some(2));
        // An old Delphi app: 1 has an owner itself, so Windows names it instead of its dialog 3.
        let space = full_with(1, &[3]);
        let mut order = seen(&[3, 1]);
        order[0].of_full = true;
        order[1].disabled = true;
        for used in [&[][..], &[1], &[3, 1]] {
            assert_eq!(front_of(&space, &order, used, Some(1)), Some(3), "{used:?}");
        }
    }

    #[test]
    fn a_window_over_a_full_screen_stays_in_front_of_it() {
        let space = full_with(1, &[2]);
        let front = |order: &[Hwnd]| front_of(&space, &seen(order), &[], None);
        assert_eq!(front(&[9, 2, 1]), Some(2), "a small one over it");
        assert_eq!(front(&[1, 9, 2]), Some(1), "clicked since");
        assert_eq!(front(&[9]), Some(1), "minimized or not seen: itself");
    }

    #[test]
    fn the_way_home_passes_full_screens_that_are_minimized() {
        let mut l = two();
        for h in [1, 2, 3] {
            l.add_window(h, &s(1));
        }
        let home = l.strip(&s(1)).unwrap().shown;
        // 2 goes full screen out of 1's space, 3 out of 2's.
        let (first, _) = l.enter_full_screen(1).unwrap();
        l.remove_window(2);
        l.add_window(2, &s(1));
        let (second, _) = l.enter_full_screen(2).unwrap();
        l.remove_window(3);
        l.add_window(3, &s(1));
        let (third, _) = l.enter_full_screen(3).unwrap();

        // None minimized but itself: where it came from.
        l.note_minimized(|h| h == 3);
        let change = l.clone().minimized(3).unwrap();
        assert_eq!(change.shown, vec![(s(1), second)]);
        l.note_minimized(|h| h == 3 || h == 2);
        let change = l.clone().minimized(3).unwrap();
        assert_eq!(change.shown, vec![(s(1), first)]);
        // All of them: the normal one, and a leave takes its window there.
        l.note_minimized(|_| true);
        let change = l.clone().minimized(3).unwrap();
        assert_eq!(change.shown, vec![(s(1), home)]);
        l.note_minimized(|h| h == 1 || h == 2);
        let change = l.end_full_screen(3, false).unwrap();
        assert_eq!(change.shown, vec![(s(1), home)]);
        assert_eq!(l.space_of(3), Some((s(1), home)));
        assert!(ids(&l, &s(1)).contains(&first) && !ids(&l, &s(1)).contains(&third));
    }

    #[test]
    fn a_closed_full_screen_drops_its_window_and_goes_home() {
        let mut l = two();
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        let home = l.strip(&s(1)).unwrap().shown;
        l.enter_full_screen(1).unwrap();
        l.end_full_screen(1, true).unwrap();
        assert!(l.hidden().is_empty());
        assert_eq!(l.space_of(1), None);
        assert_eq!(l.strip(&s(1)).unwrap().shown, home);
    }

    #[test]
    fn when_the_space_it_came_from_is_gone_it_goes_to_the_one_on_its_left() {
        let mut l = two();
        l.add_window(1, &s(1));
        let home = l.strip(&s(1)).unwrap().shown;
        let extra = l.new_space(&s(1)).unwrap();
        l.show(&s(1), extra).unwrap();
        l.add_window(5, &s(1));
        let (own, _) = l.enter_full_screen(5).unwrap();
        assert_eq!(ids(&l, &s(1)), vec![home, extra, own]);
        l.move_space(&s(1), own, 1).unwrap();
        l.remove_space(&s(1), extra, home).unwrap();
        l.end_full_screen(5, false).unwrap();
        assert_eq!(l.space_of(5), Some((s(1), home)));
    }

    #[test]
    fn only_normal_spaces_take_windows_and_the_first_stays() {
        let mut l = two();
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        let home = l.strip(&s(1)).unwrap().shown;
        let (own, _) = l.enter_full_screen(1).unwrap();
        assert_eq!(
            l.move_window(2, &s(1), own),
            Err(SpacesError::FullScreenSpace)
        );
        assert_eq!(
            l.remove_space(&s(1), home, own),
            Err(SpacesError::FirstSpace)
        );
        assert_eq!(
            l.remove_space(&s(1), own, home),
            Err(SpacesError::FullScreenSpace)
        );
        assert_eq!(l.move_space(&s(1), own, 0), Err(SpacesError::FirstSpace));
    }

    #[test]
    fn a_normal_space_may_take_or_leave_the_first_slot() {
        let mut l = two();
        let a = l.strip(&s(1)).unwrap().shown;
        let b = l.new_space(&s(1)).unwrap();
        l.add_window(5, &s(1));
        let (own, _) = l.enter_full_screen(5).unwrap();
        let c = l.new_space(&s(1)).unwrap();
        assert_eq!(ids(&l, &s(1)), vec![a, own, b, c]);
        l.move_space(&s(1), c, 0).unwrap();
        assert_eq!(ids(&l, &s(1)), vec![c, a, own, b]);
        l.move_space(&s(1), c, 2).unwrap();
        assert_eq!(ids(&l, &s(1)), vec![a, own, c, b]);
        // Either would leave the full-screen space first.
        assert_eq!(l.move_space(&s(1), a, 9), Err(SpacesError::FirstSpace));
        assert_eq!(l.move_space(&s(1), own, 0), Err(SpacesError::FirstSpace));
        assert_eq!(ids(&l, &s(1)), vec![a, own, c, b]);
        l.move_space(&s(1), b, 0).unwrap();
        l.move_space(&s(1), a, 9).unwrap();
        assert_eq!(ids(&l, &s(1)), vec![b, own, c, a]);
    }

    #[test]
    fn moving_a_window_to_a_hidden_space_cloaks_it() {
        let mut l = two();
        l.add_window(1, &s(1));
        let extra = l.new_space(&s(1)).unwrap();
        let change = l.move_window(1, &s(1), extra).unwrap();
        assert_eq!(l.hidden(), vec![1]);
        assert_eq!(change.changed, vec![s(1)]);
        l.move_window(1, &s(2), l.strip(&s(2)).unwrap().shown)
            .unwrap();
        assert!(l.hidden().is_empty());
    }

    #[test]
    fn own_uncloak_is_not_followed() {
        let mut l = two();
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        let home = l.strip(&s(1)).unwrap().shown;
        let (own, _) = l.enter_full_screen(1).unwrap();
        assert_eq!(
            follow(&l, 2, &[2]),
            None,
            "wingspan is uncloaking it itself"
        );
        assert_eq!(follow(&l, 2, &[]), Some((s(1), home)));
        assert_eq!(follow(&l, 1, &[]), None, "already shown");
        assert_eq!(follow(&l, 99, &[]), None, "unknown window");
        assert_ne!(own, home);
    }

    #[test]
    fn owned_windows_join_their_owner_and_hide_with_it() {
        let mut l = two();
        l.add_window(1, &s(1));
        let extra = l.new_space(&s(1)).unwrap();
        l.move_window(1, &s(1), extra).unwrap();
        assert!(l.add_owned(3, 1));
        assert!(!l.add_owned(3, 1), "known already");
        assert!(!l.add_owned(4, 99), "an unknown owner");
        assert_eq!(l.hidden(), vec![1, 3]);
        assert_eq!(l.space_of(3), Some((s(1), extra)));
    }

    #[test]
    fn show_all_flattens_every_screen_and_ends_full_screens() {
        let mut l = two();
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        l.add_window(9, &s(2));
        l.enter_full_screen(1).unwrap();
        let extra = l.new_space(&s(2)).unwrap();
        l.move_window(9, &s(2), extra).unwrap();
        assert_eq!(l.hidden(), vec![2, 9]);
        let (_, ended) = l.show_all();
        assert_eq!(ended, vec![1]);
        assert!(l.hidden().is_empty());
        assert_eq!(
            l.strips()
                .iter()
                .map(|x| x.spaces.len())
                .collect::<Vec<_>>(),
            vec![1, 1]
        );
    }

    #[test]
    fn a_gone_screen_hands_its_windows_to_the_fallback() {
        let mut l = two();
        l.add_window(9, &s(2));
        l.enter_full_screen(9).unwrap();
        l.add_window(8, &s(2));
        let (_, ended) = l.set_screens(&[s(1)], &s(1));
        assert_eq!(ended, vec![9]);
        assert_eq!(l.space_of(8).map(|x| x.0), Some(s(1)));
        assert_eq!(l.space_of(9).map(|x| x.0), Some(s(1)));
        assert!(l.hidden().is_empty());
        assert!(l.strip(&s(2)).is_none());
    }

    #[test]
    fn a_window_sent_to_a_screen_is_listed_there() {
        let mut l = two();
        for h in [1, 2, 3] {
            l.add_window(h, &s(1));
        }
        l.arrive(1, &s(2), false).unwrap();
        assert_eq!(l.space_of(1).map(|x| x.0), Some(s(2)));
        // The other screen shows a full screen: behind it, or shown with the window in front.
        let normal = l.strip(&s(2)).unwrap().spaces[0].id;
        l.add_window(9, &s(2));
        let (full, _) = l.enter_full_screen(9).unwrap();
        let change = l.arrive(2, &s(2), false).unwrap();
        assert_eq!(l.space_of(2), Some((s(2), normal)));
        assert_eq!(l.strip(&s(2)).unwrap().shown, full);
        assert!(change.shown.is_empty());
        assert!(l.hidden().contains(&2));
        let change = l.arrive(3, &s(2), true).unwrap();
        assert_eq!(l.space_of(3), Some((s(2), normal)));
        assert_eq!(change.shown, vec![(s(2), normal)]);
        assert_eq!(change.changed, vec![s(1), s(2)]);
        assert_eq!(l.hidden(), vec![9]);
    }

    #[test]
    fn a_gone_screens_windows_never_join_a_full_screen_space() {
        let mut l = two();
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        let (full, _) = l.enter_full_screen(1).unwrap();
        let home = l.strip(&s(1)).unwrap().spaces[0].id;
        l.add_window(8, &s(2));
        l.add_window(9, &s(2));
        l.enter_full_screen(9).unwrap();
        let (_, ended) = l.set_screens(&[s(1)], &s(1));
        assert_eq!(ended, vec![9]);
        assert_eq!(l.space_of(8), Some((s(1), home)));
        assert_eq!(l.space_of(9), Some((s(1), home)));
        assert_eq!(l.strip(&s(1)).unwrap().shown, full);
        let mut hidden = l.hidden();
        hidden.sort_unstable();
        assert_eq!(hidden, vec![2, 8, 9]);
    }

    fn at(name: u8, left: i32, width: i32) -> Screen {
        let monitor = Bounds {
            left,
            top: 0,
            right: left + width,
            bottom: 1080,
        };
        Screen {
            id: s(name),
            monitor,
            work: monitor,
        }
    }

    #[test]
    fn a_renamed_screen_keeps_its_spaces() {
        let old = [at(1, 0, 1920), at(2, 1920, 1920)];
        let now = [at(1, 0, 1920), at(3, 1920, 1920)];
        assert_eq!(renamed(&old, &now), vec![(s(2), s(3))]);
        // Gone, or another screen added elsewhere: no rename.
        assert_eq!(renamed(&old, &old[..1]), vec![]);
        assert_eq!(renamed(&old, &[at(1, 0, 1920), at(3, 1920, 2560)]), vec![]);
        // The names swapped: both are still there.
        assert_eq!(renamed(&old, &[at(2, 0, 1920), at(1, 1920, 1920)]), vec![]);
        // A remote session of another size.
        assert_eq!(
            renamed(&[at(1, 0, 1920)], &[at(5, 0, 1280)]),
            vec![(s(1), s(5))]
        );

        let mut l = two();
        l.add_window(9, &s(2));
        l.enter_full_screen(9).unwrap();
        let before = l.strip(&s(2)).unwrap().spaces.clone();
        l.rename_screen(&s(2), &s(3));
        let (_, ended) = l.set_screens(&[s(1), s(3)], &s(1));
        assert!(ended.is_empty());
        assert_eq!(l.strip(&s(3)).unwrap().spaces, before);
        assert_eq!(l.space_of(9).map(|x| x.0), Some(s(3)));
    }

    #[test]
    fn a_disconnected_session_shows_one_stand_in_screen() {
        let stand_in = Screen {
            id: ScreenId("WinDisc".into()),
            ..at(1, 0, 1024)
        };
        assert!(disconnected(std::slice::from_ref(&stand_in)));
        assert!(!disconnected(&[at(1, 0, 1920)]));
        assert!(!disconnected(&[stand_in, at(1, 0, 1920)]));
        assert!(!disconnected(&[]));
    }

    #[test]
    fn journal_round_trip_and_torn_lines() {
        let entries = [
            Entry {
                hwnd: 0x1234,
                pid: 77,
                hidden: Some(Hidden::Cloak),
                full: None,
            },
            Entry {
                hwnd: 0x5678,
                pid: 78,
                hidden: Some(Hidden::Minimize),
                full: None,
            },
            Entry {
                hwnd: 0x9abc,
                pid: 79,
                hidden: None,
                full: Some(Bounds {
                    left: 10,
                    top: 20,
                    right: 810,
                    bottom: 620,
                }),
            },
        ];
        let text = journal_text(&entries);
        assert!(text.starts_with(JOURNAL_HEADER));
        assert_eq!(parse_journal(&text), entries);
        let torn = format!("{text}0x1111 9 clo");
        assert_eq!(parse_journal(&torn), entries);
        assert_eq!(
            parse_journal("garbage\n0x1 2 cloak\n"),
            vec![],
            "no header: not ours"
        );
        assert_eq!(parse_journal(&journal_text(&[])), vec![]);
    }

    #[test]
    fn migration_keeps_task_view_order_per_screen() {
        // Desktop 1 (current): A on 1, B on 2. Desktop 2 (marked): C maximized on 1. Desktop 3 (yours): D on 2.
        let desktops = [
            OldDesktop {
                marked: false,
                windows: vec![(1, s(1), false), (2, s(2), false)],
            },
            OldDesktop {
                marked: true,
                windows: vec![(3, s(1), true)],
            },
            OldDesktop {
                marked: false,
                windows: vec![(4, s(2), false)],
            },
        ];
        let m = migrate(&desktops, 0, &[s(1), s(2)]);
        let kinds = |screen| {
            m.layout
                .strip(&screen)
                .unwrap()
                .spaces
                .iter()
                .map(|x| x.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            kinds(s(1)),
            vec![Kind::Normal, Kind::FullScreen(3), Kind::Normal]
        );
        assert_eq!(kinds(s(2)), vec![Kind::Normal, Kind::Normal]);
        assert_eq!(m.full_screen, vec![3]);
        let mut hidden = m.layout.hidden();
        hidden.sort();
        assert_eq!(hidden, vec![3, 4]);
        for screen in [s(1), s(2)] {
            let strip = m.layout.strip(&screen).unwrap();
            assert_eq!(
                strip.shown, strip.spaces[0].id,
                "the current desktop's space is shown"
            );
        }
    }

    #[test]
    fn migration_puts_a_normal_space_first() {
        // Desktop 1 marked (C maximized on 1), Desktop 2 current.
        let desktops = [
            OldDesktop {
                marked: true,
                windows: vec![(3, s(1), true)],
            },
            OldDesktop {
                marked: false,
                windows: vec![(1, s(1), false)],
            },
        ];
        let m = migrate(&desktops, 1, &[s(1)]);
        let strip = m.layout.strip(&s(1)).unwrap();
        assert_eq!(strip.spaces[0].kind, Kind::Normal);
        assert_eq!(strip.spaces[1].kind, Kind::FullScreen(3));
        assert_eq!(strip.shown, strip.spaces[0].id);
    }

    #[test]
    fn a_marked_desktop_with_other_windows_becomes_a_normal_space() {
        let desktops = [
            OldDesktop {
                marked: false,
                windows: vec![],
            },
            OldDesktop {
                marked: true,
                windows: vec![(3, s(1), true), (4, s(1), false)],
            },
        ];
        let m = migrate(&desktops, 0, &[s(1)]);
        assert!(m.full_screen.is_empty());
        assert_eq!(m.layout.strip(&s(1)).unwrap().spaces[1].kind, Kind::Normal);
    }

    #[test]
    fn migration_shows_the_space_left_of_a_skipped_current_desktop() {
        // N1, N2, then the current desktop is full screen on s1 only: s2 shows N2.
        let desktops = [
            OldDesktop {
                marked: false,
                windows: vec![(1, s(2), false)],
            },
            OldDesktop {
                marked: false,
                windows: vec![(2, s(2), false)],
            },
            OldDesktop {
                marked: true,
                windows: vec![(3, s(1), true)],
            },
        ];
        let m = migrate(&desktops, 2, &[s(1), s(2)]);
        let strip = m.layout.strip(&s(2)).unwrap();
        assert_eq!(strip.shown, strip.spaces[1].id);
        assert_eq!(m.layout.hidden(), vec![3, 1]);
    }

    #[test]
    fn migration_names_the_spaces_each_desktop_became() {
        // Desktop 1 (current, empty), Desktop 2 marked with C maximized on 2, Desktop 3 yours.
        let desktops = [
            OldDesktop {
                marked: false,
                windows: vec![],
            },
            OldDesktop {
                marked: true,
                windows: vec![(3, s(2), true)],
            },
            OldDesktop {
                marked: false,
                windows: vec![(4, s(1), false)],
            },
        ];
        let m = migrate(&desktops, 0, &[s(1), s(2)]);
        let spaces = |screen| {
            m.layout
                .strip(&screen)
                .unwrap()
                .spaces
                .iter()
                .map(|x| x.id)
                .collect::<Vec<_>>()
        };
        let (one, two) = (spaces(s(1)), spaces(s(2)));
        assert_eq!(m.became.len(), 3);
        assert_eq!(m.became[0], vec![(s(1), one[0]), (s(2), two[0])]);
        assert_eq!(
            m.became[1],
            vec![(s(2), two[1])],
            "full screen: its own screen only"
        );
        assert_eq!(m.became[2], vec![(s(1), one[1]), (s(2), two[2])]);
        assert_eq!(m.layout.space_of(3), Some((s(2), two[1])));
        assert_eq!(m.layout.space_of(4), Some((s(1), one[1])));
    }

    #[test]
    fn a_guest_of_a_full_screen_space_goes_full_screen_and_comes_back_to_it() {
        let mut l = two();
        l.add_window(1, &s(1));
        l.add_window(2, &s(1));
        let home = l.strip(&s(1)).unwrap().shown;
        let (a, _) = l.enter_full_screen(1).unwrap();
        l.add_window(3, &s(1)); // opened on A's space
        let (b, _) = l.enter_full_screen(3).unwrap();
        assert_eq!(ids(&l, &s(1)), vec![home, a, b]);
        assert_eq!(l.hidden(), vec![2, 1]);
        assert_eq!(
            l.enter_full_screen(3),
            Err(SpacesError::FullScreenSpace),
            "already full screen"
        );
        let end = l.end_full_screen(3, false).unwrap();
        assert_eq!(end.shown, vec![(s(1), a)]);
        assert_eq!(l.hidden(), vec![2]);
        assert_eq!(ids(&l, &s(1)), vec![home, a]);
        assert_eq!(l.space_of(3), Some((s(1), a)));
        let strip = l.strip(&s(1)).unwrap();
        assert_eq!(strip.spaces[1].kind, Kind::FullScreen(1));
        // A ends too: both go home.
        let end = l.end_full_screen(1, false).unwrap();
        assert_eq!(end.shown, vec![(s(1), home)]);
        assert_eq!(l.strip(&s(1)).unwrap().spaces[0].windows, vec![2, 1, 3]);
    }

    #[test]
    fn a_full_screen_whose_full_screen_origin_ended_goes_left() {
        let mut l = two();
        l.add_window(1, &s(1));
        let home = l.strip(&s(1)).unwrap().shown;
        l.enter_full_screen(1).unwrap();
        l.add_window(3, &s(1));
        l.enter_full_screen(3).unwrap();
        l.end_full_screen(1, false).unwrap(); // A ends while hidden
        let end = l.end_full_screen(3, false).unwrap();
        assert_eq!(end.shown, vec![(s(1), home)]);
        assert_eq!(l.space_of(3), Some((s(1), home)));
    }

    #[test]
    fn another_apps_window_can_leave_a_full_screen_space() {
        let mut l = two();
        l.add_window(1, &s(1));
        let home = l.strip(&s(1)).unwrap().shown;
        l.enter_full_screen(1).unwrap();
        l.add_window(5, &s(1)); // opened on the full-screen space
        assert!(l.hidden().is_empty());
        l.move_window(5, &s(1), home).unwrap();
        assert_eq!(l.hidden(), vec![5]);
        assert_eq!(l.space_of(5), Some((s(1), home)));
        assert_eq!(
            l.move_window(1, &s(1), home),
            Err(SpacesError::FullScreenSpace)
        );
    }

    #[test]
    fn a_new_screen_is_listed_as_changed_with_one_normal_space_shown() {
        let mut l = Layout::new(&[s(1)]);
        let (change, ended) = l.set_screens(&[s(1), s(2)], &s(1));
        assert!(ended.is_empty());
        assert_eq!(change.changed, vec![s(2)]);
        let strip = l.strip(&s(2)).unwrap();
        assert_eq!(strip.spaces.len(), 1);
        assert_eq!(strip.spaces[0].kind, Kind::Normal);
        assert_eq!(strip.shown, strip.spaces[0].id);
    }
}
