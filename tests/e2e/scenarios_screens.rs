//! Screens that change under wingspan: another resolution, one unplugged, a window sent to one that shows a full screen.

use windows::Win32::Foundation::RECT;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LEFT, VK_LWIN, VK_RIGHT, VK_SHIFT};
use wingspan::decide::FILL_SETTLE;

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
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

/// A smaller resolution and back, one full screen shown and one hidden: both fit the screen each time and keep their old place.
pub fn resolution_change_fits_full_screens(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let a = TestWindow::open("e2e fitted hidden");
    let b = TestWindow::open("e2e fitted shown");
    let (a_old, b_old) = (a.frame(), b.frame());
    a.activate();
    maximize_by_api(&a);
    full_screen(&a)?;
    b.activate();
    wait_for(TIMEOUT, || in_front(&b, &[&a])).map_err(|e| format!("set-up: {e}"))?;
    maximize_by_api(&b);
    full_screen(&b)?;
    let both_fit = |screen: RECT| {
        in_front(&b, &[&a])?;
        fits(&a, screen)?;
        fits(&b, screen)
    };
    {
        let smaller = Smaller::set(&main.device)?;
        wait_for(TIMEOUT, || both_fit(smaller.rect)).map_err(|e| format!("smaller: {e}"))?;
        holds(OBSERVE, || both_fit(smaller.rect)).map_err(|e| format!("smaller, later: {e}"))?;
    }
    wait_for(TIMEOUT, || both_fit(main.rect)).map_err(|e| format!("back: {e}"))?;
    // A maximize sooner after it was placed again is the app's own undo.
    holds(FILL_SETTLE + OBSERVE, || both_fit(main.rect))
        .map_err(|e| format!("back, later: {e}"))?;
    leave_by_api(&b);
    left_full_screen_except(&b, b_old, &[&a])?;
    a.activate();
    wait_for(TIMEOUT, || in_front(&a, &[&b]))?;
    leave_by_api(&a);
    left_full_screen(&a, a_old)?;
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

/// The left screen unplugged with its shown window, a hidden full screen and a shown one whose owner is on the primary:
/// all show on the primary, both full screens at their old size. Plugged in again, it has one normal space.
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
    let size = size_of_rect(a.frame());
    let size_owned = size_of_rect(o.frame());
    for w in [&a, &o] {
        w.activate();
        wait_for(TIMEOUT, || in_front(w, &[])).map_err(|e| format!("set-up: {e}"))?;
        maximize_by_api(w);
        full_screen(w)?;
    }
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
                let frame = w.frame();
                let now = size_of_rect(frame);
                ensure!(
                    now.0.abs_diff(size.0) <= 1
                        && now.1.abs_diff(size.1) <= 1
                        && frame.top >= main.rect.top
                        && screen_of(w.hwnd()).is_some_and(|on| on.rect == main.rect),
                    "{} is at {}, want {size:?} on the primary, its title bar in view",
                    named(w.hwnd()),
                    rect_text(frame)
                );
            }
            Ok(())
        };
        wait_for(TIMEOUT, handed_over).map_err(|e| format!("unplugged: {e}"))?;
        holds(OBSERVE, handed_over).map_err(|e| format!("unplugged, later: {e}"))?;
    }
    settles(|| {
        all_shown()?;
        one_normal(&main.device)?;
        one_normal(&left.device)
    })
    .map_err(|e| format!("plugged in again: {e}"))?;
    o.close();
    finish(&s)
}
