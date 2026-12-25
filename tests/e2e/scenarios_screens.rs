//! Screens that change under wingspan: another resolution, one unplugged, a window sent to one that shows a full screen.

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_LEFT, VK_LWIN, VK_RIGHT, VK_SHIFT,
};
use wingspan::decide::{FILL_SETTLE, GOING};

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_anim::HeldThread;
use crate::scenarios_core::{maximize_by_api, on_left_screen};
use crate::scenarios_gates::centre;
use crate::scenarios_spaces::in_front;
use crate::windows::*;

/// Full screen since its enter, its left, right and bottom edges on `screen`'s (the title bar goes above it).
fn fits(w: &TestWindow, screen: RECT) -> Result<(), String> {
    let frame = w.frame();
    let near = |a: i32, b: i32| a.abs_diff(b) <= 2;
    ensure!(
        covers(frame, screen)
            && near(frame.left, screen.left)
            && near(frame.right, screen.right)
            && near(frame.bottom, screen.bottom),
        "{} is at {}, want its screen {}",
        named(w.hwnd()),
        rect_text(frame),
        rect_text(screen)
    );
    let leaves = leave_lines(&log_id(w));
    ensure!(leaves.is_empty(), "it left full screen: {leaves:?}");
    Ok(())
}

/// Back at `size` (its own rect's: the invisible border differs by scaling) on `screen`, its title bar in view.
fn old_size_on(w: &TestWindow, size: (i32, i32), screen: RECT) -> Result<(), String> {
    let frame = w.frame();
    let now = size_of_rect(w.rect());
    ensure!(
        now.0.abs_diff(size.0) <= 1
            && now.1.abs_diff(size.1) <= 1
            && frame.top >= screen.top
            && screen_of(w.hwnd()).is_some_and(|on| on.rect == screen),
        "{} is at {}, want {size:?} on {}, its title bar in view",
        named(w.hwnd()),
        rect_text(w.rect()),
        rect_text(screen)
    );
    Ok(())
}

pub fn minimized(w: &TestWindow) -> Result<(), String> {
    w.minimize();
    ensure!(
        wait_until(TIMEOUT, || w.is_minimized()),
        "set-up: the window did not minimize"
    );
    Ok(())
}

/// Another resolution and back, one full screen shown and one hidden: both fit the screen each time and keep their old place.
pub fn resolution_change_fits_full_screens(ctx: &Ctx) -> Result<(), String> {
    let _one = one_screen()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let a = TestWindow::open("e2e fitted hidden");
    let b = TestWindow::open("e2e fitted shown");
    let (a_old, b_old) = (a.frame(), b.frame());
    a.activate();
    maximize_by_api(&a);
    full_screen(&a)?;
    b.activate_hidden();
    wait_for(TIMEOUT, || in_front(&b, &[&a])).map_err(|e| format!("set-up: {e}"))?;
    maximize_by_api(&b);
    full_screen(&b)?;
    let both_fit = |screen: RECT| {
        in_front(&b, &[&a])?;
        fits(&a, screen)?;
        fits(&b, screen)
    };
    {
        let other = Resized::set(&main.device)?;
        wait_for(TIMEOUT, || both_fit(other.rect)).map_err(|e| format!("resized: {e}"))?;
        holds(OBSERVE, || both_fit(other.rect)).map_err(|e| format!("resized, later: {e}"))?;
    }
    wait_for(TIMEOUT, || both_fit(main.rect)).map_err(|e| format!("back: {e}"))?;
    // A maximize sooner after it was placed again is the app's own undo.
    holds(FILL_SETTLE + OBSERVE, || both_fit(main.rect))
        .map_err(|e| format!("back, later: {e}"))?;
    leave_by_api(&b);
    left_full_screen_except(&b, b_old, &[&a])?;
    a.activate_hidden();
    wait_for(TIMEOUT, || in_front(&a, &[&b]))?;
    leave_by_api(&a);
    left_full_screen(&a, a_old)?;
    finish(&s)
}

/// Another resolution and back while wingspan is held up, its window moved meanwhile: no move by hand, so it is still full screen after.
pub fn resolution_there_and_back_while_held_up(ctx: &Ctx) -> Result<(), String> {
    let _one = one_screen()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let wingspan = app_window().ok_or("wingspan's window is gone")?;
    let w = TestWindow::open("e2e there and back");
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w)?;
    let held = HeldThread::hold(wingspan)?;
    drop(Resized::set(&main.device)?);
    w.place(main.rect.left + 60, main.rect.top + 60, 640, 420);
    ensure!(
        primary_screen().rect == main.rect && w.frame() != main.rect,
        "set-up: the screen is {:?}, the window at {}",
        primary_screen().rect,
        rect_text(w.frame())
    );
    drop(held);
    wait_for(TIMEOUT, || fits(&w, main.rect))?;
    holds(OBSERVE, || fits(&w, main.rect))?;
    leave_by_api(&w);
    left_full_screen(&w, old)?;
    finish(&s)
}

/// Win+Shift+Left onto a screen that shows a full screen: the window shows there on a normal space, and that screen's switches hide it.
pub fn window_sent_beside_a_full_screen_is_listed_there(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e sent");
    let a = TestWindow::open("e2e sent beside");
    let left = on_left_screen(&a)?;
    let old = a.frame();
    a.activate();
    maximize_by_api(&a);
    let full = full_screen(&a)?;
    w.activate();
    chord(&[VK_LWIN, VK_SHIFT, VK_LEFT]);
    settles(|| {
        ensure!(
            screen_of(w.hwnd()).is_some_and(|on| on.rect == left.rect),
            "the window is not on the left screen (frame {:?})",
            w.frame()
        );
        in_front(&w, &[&a])?;
        let strip = strip_of(&left.device);
        ensure!(
            strip.as_ref().is_some_and(
                |x| x.spaces.contains(&(full, true)) && x.spaces.contains(&(x.shown, false))
            ),
            "the left screen's strip is {strip:?}, want a normal space shown beside {full}"
        );
        Ok(())
    })?;
    move_to(centre(left.rect));
    win_ctrl(VK_RIGHT);
    wait_for(TIMEOUT, || in_front(&a, &[&w])).map_err(|e| format!("switched: {e}"))?;
    leave_by_api(&a);
    left_full_screen(&a, old)?;
    finish(&s)
}

/// Minimized while its screen goes to another resolution and back: restored, it fits that screen each time and keeps its old place.
pub fn minimized_full_screen_fits_a_changed_screen(ctx: &Ctx) -> Result<(), String> {
    let _one = one_screen()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let w = TestWindow::open("e2e fitted minimized");
    let old = w.frame();
    w.activate();
    maximize_by_api(&w);
    full_screen(&w)?;
    let changes = || {
        let lines = log_lines();
        let changed = |l: &&String| l.starts_with("spaces: screens changed (");
        lines.iter().filter(changed).count()
    };
    let changed_since = |before: usize| {
        wait_for(TIMEOUT, || {
            ensure!(changes() > before, "the screens were not read again");
            Ok(())
        })
    };
    let restored_on = |screen: RECT| {
        w.restore();
        wait_for(TIMEOUT, || fits(&w, screen))?;
        // A maximize sooner after it was placed again is the app's own undo.
        holds(FILL_SETTLE + OBSERVE, || fits(&w, screen))
    };
    minimized(&w)?;
    let mut before = changes();
    {
        let other = Resized::set(&main.device)?;
        changed_since(before)?;
        restored_on(other.rect).map_err(|e| format!("resized: {e}"))?;
        minimized(&w)?;
        before = changes();
    }
    changed_since(before)?;
    restored_on(main.rect).map_err(|e| format!("back: {e}"))?;
    if foreground() != w.hwnd() {
        w.activate();
    }
    leave_by_api(&w);
    left_full_screen(&w, old)?;
    finish(&s)
}

/// The left screen unplugged with a minimized full screen: it stays minimized, the focus stays, and it comes back at its old size on the primary.
pub fn unplugged_screen_leaves_a_minimized_full_screen_minimized(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let h = TestWindow::open("e2e unplugged in use");
    let w = TestWindow::open("e2e unplugged minimized");
    let left = on_left_screen(&w)?;
    let size = size_of_rect(w.rect());
    w.activate();
    maximize_by_api(&w);
    full_screen(&w)?;
    minimized(&w)?;
    // wingspan hands the focus on first: later than a click can come if that cuts an animation short.
    ensure!(
        wait_until(TIMEOUT, || !logged("minimized", &log_id(&w)).is_empty()),
        "set-up: wingspan did not see the window minimized"
    );
    // Minimized within this of the unplug, it counts as minimized by Windows.
    std::thread::sleep(GOING + GOING / 2);
    h.activate();
    wait_for(TIMEOUT, || in_front(&h, &[])).map_err(|e| format!("set-up: {e}"))?;
    {
        let _gone = Unplugged::take(&left.device)?;
        let ended = || {
            left_by(&log_id(&w), "screen")?;
            ensure!(w.is_minimized(), "the window is no longer minimized");
            ensure!(
                foreground() == h.hwnd(),
                "the focus went to {}",
                foreground_text()
            );
            Ok(())
        };
        wait_for(TIMEOUT, ended).map_err(|e| format!("unplugged: {e}"))?;
        holds(OBSERVE, ended).map_err(|e| format!("unplugged, later: {e}"))?;
        w.restore();
        wait_for(TIMEOUT, || old_size_on(&w, size, main.rect))
            .map_err(|e| format!("restored: {e}"))?;
    }
    finish(&s)
}

/// The left screen unplugged with its shown window, a hidden full screen and one shown whose owner is on the primary: all show there, none minimized, both full screens at their old size; plugged in again, it has its spaces, its windows and both full screens back.
pub fn unplugged_screen_hands_its_windows_over(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let h = TestWindow::open("e2e unplugged owner");
    let owner = format!("{:#x}", h.hwnd().0 as usize);
    let l = TestWindow::open("e2e unplugged home");
    let left = on_left_screen(&l)?;
    let a = TestWindow::open("e2e unplugged full");
    on_left_screen(&a)?;
    let mut o = TestWindow::open_helper(
        "e2e unplugged owned",
        &Helper {
            flags: &["--owned-by", &owner],
            ..Helper::default()
        },
    );
    on_left_screen(&o)?;
    let size = size_of_rect(a.rect());
    let size_owned = size_of_rect(o.rect());
    for w in [&a, &o] {
        w.activate_hidden();
        wait_for(TIMEOUT, || in_front(w, &[])).map_err(|e| format!("set-up: {e}"))?;
        maximize_by_api(w);
        full_screen(w)?;
    }
    let place = l.rect();
    let before = strip_of(&left.device).ok_or("set-up: no strip for the left screen")?;
    let one_normal = |device: &str| {
        let strip = strip_of(device);
        ensure!(
            strip
                .as_ref()
                .is_some_and(|x| x.spaces == [(x.shown, false)]),
            "{device}'s strip is {strip:?}, want one normal space"
        );
        Ok(())
    };
    let all_shown = || {
        for w in [&h, &l, &a, &o] {
            ensure!(!is_cloaked(w.hwnd()), "{} is cloaked", named(w.hwnd()));
        }
        Ok(())
    };
    {
        let _gone = Unplugged::take(&left.device)?;
        let handed_over = || {
            all_shown()?;
            one_normal(&main.device)?;
            for (w, size) in [(&a, size), (&o, size_owned)] {
                left_by(&log_id(w), "screen")?;
                old_size_on(w, size, main.rect)?;
            }
            ensure!(!l.is_minimized(), "the home's window is minimized");
            Ok(())
        };
        wait_for(TIMEOUT, handed_over).map_err(|e| format!("unplugged: {e}"))?;
        holds(OBSERVE, handed_over).map_err(|e| format!("unplugged, later: {e}"))?;
    }
    settles(|| {
        one_normal(&main.device)?;
        let now = strip_of(&left.device);
        ensure!(
            now.as_ref() == Some(&before),
            "the left strip is {now:?}, want {before:?} as before"
        );
        for w in [&a, &o] {
            ensure!(
                covers(w.frame(), left.rect),
                "{} does not cover the left screen",
                named(w.hwnd())
            );
        }
        old_size_on(&l, size_of_rect(place), left.rect)?;
        ensure!(
            l.rect().left.abs_diff(place.left) <= 1 && l.rect().top.abs_diff(place.top) <= 1,
            "the home's window is at {}, want {}",
            rect_text(l.rect()),
            rect_text(place)
        );
        for (w, shown) in [(&h, true), (&l, false), (&a, false), (&o, true)] {
            ensure!(
                is_cloaked(w.hwnd()) != shown,
                "{} shown: {}, want {shown}",
                named(w.hwnd()),
                !shown
            );
        }
        Ok(())
    })
    .map_err(|e| format!("plugged in again: {e}"))?;
    for (w, size) in [(&o, size_owned), (&a, size)] {
        w.activate_hidden();
        full_screen(w).map_err(|e| format!("back: {e}; in front: {}", foreground_text()))?;
        leave_by_api(w);
        // Till its leave is done: that still asks for the focus, over the next one's.
        wait_for(TIMEOUT, || {
            left_by(&log_id(w), "toggle")?;
            old_size_on(w, size, left.rect)
        })
        .map_err(|e| format!("left: {e}"))?;
    }
    o.close();
    finish(&s)
}

/// `Win+Ctrl+←` while a window is held over the left screen's full screen: it goes along to the space shown, in front of that one's window, held and let go.
pub fn keys_take_a_window_held_over_another_screen_along(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e held over");
    let home = TestWindow::open("e2e held over home");
    let left = on_left_screen(&home)?;
    let a = TestWindow::open("e2e held over full");
    on_left_screen(&a)?;
    let old = a.frame();
    a.activate();
    maximize_by_api(&a);
    full_screen(&a)?;
    w.activate();
    wait_for(TIMEOUT, || in_front(&w, &[&home])).map_err(|e| format!("set-up: {e}"))?;
    let along = || {
        in_front(&w, &[&a])?;
        ensure!(!is_cloaked(home.hwnd()), "the left screen's home is hidden");
        Ok(())
    };
    let over = centre(left.rect);
    let on = POINT {
        x: over.x + 40,
        y: over.y + 40,
    };
    drag_via(
        w.caption_point(),
        over,
        || {
            ensure!(w.in_move_loop(), "set-up: the window is not being dragged");
            chord(&[VK_LWIN, VK_CONTROL, VK_LEFT]);
            wait_for(TIMEOUT, along)
        },
        on,
        along,
    )?;
    wait_for(TIMEOUT, along).map_err(|e| format!("let go: {e}"))?;
    holds(OBSERVE, along).map_err(|e| format!("let go, later: {e}"))?;
    a.activate_hidden();
    wait_for(TIMEOUT, || in_front(&a, &[&w, &home])).map_err(|e| format!("switched: {e}"))?;
    leave_by_api(&a);
    left_full_screen(&a, old)?;
    finish(&s)
}
