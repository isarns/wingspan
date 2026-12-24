//! Screens with different scalings side by side, and windows Windows scales itself.

use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::RECT;

use crate::checks::*;
use crate::driver::*;
use crate::scenarios_core::{filled, maximize_by_api, unfilled};
use crate::windows::*;

/// Long enough for every look wingspan takes at a new full screen.
const STAYS: Duration = Duration::from_secs(3);

/// Filled, back to the pixel, full screen, back to the pixel, on a screen touching one with another scaling.
pub fn scaled_windows_beside_another_scaling(ctx: &Ctx) -> Result<(), String> {
    let primary = primary_screen().device;
    let second = screens().into_iter().find(|s| s.device != primary);
    let second = second.ok_or("set-up: no second screen")?.device;
    let (mut tried, mut failed) = (0, Vec::new());
    for percent in [125, 150, 225] {
        for (scaled, other) in [(&second, &primary), (&primary, &second)] {
            let (_, most) = scaling(scaled)?;
            if most < percent {
                note(format!("{scaled} offers {most} % at most, not {percent} %"));
                continue;
            }
            let _scaled = Scaled::to(scaled, percent)?;
            let _other = Scaled::to(other, 100)?;
            // Explorer lays its taskbars out anew: the work areas follow.
            thread::sleep(Duration::from_secs(4));
            for on in [&second, &primary] {
                for dpi in ["unaware", "system"] {
                    for (did, there_and_back) in [("fill", fill as Trip), ("full screen", full)] {
                        tried += 1;
                        let what = format!(
                            "{did}, {dpi} on {on}, {scaled} at {percent} %, {other} at 100 %"
                        );
                        match there_and_back(ctx, on, dpi) {
                            Ok(()) => note(format!("right: {what}")),
                            Err(e) => failed.push(format!("{what}: {e}")),
                        }
                    }
                }
            }
        }
    }
    ensure!(
        tried > 0,
        "set-up: neither screen offers a scaling above 100 %"
    );
    ensure!(
        failed.is_empty(),
        "{} of {tried} wrong: {}",
        failed.len(),
        failed.join("; ")
    );
    Ok(())
}

type Trip = fn(&Ctx, &str, &str) -> Result<(), String>;

/// By a double-click on its title bar, and back by a second.
fn fill(ctx: &Ctx, on: &str, dpi: &str) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (mut w, screen) = open_scaled(on, dpi)?;
    let (rect, frame) = (w.rect(), w.frame());
    w.double_click_title();
    filled(&s, &w, screen.work)?;
    w.double_click_title();
    unfilled(&s, &w, frame, 0).map_err(|e| format!("back: {e}"))?;
    ensure!(w.rect() == rect, "back: {:?}, want {rect:?}", w.rect());
    w.close();
    finish(&s)
}

/// In by a maximize, still there after wingspan's last look, and back.
fn full(ctx: &Ctx, on: &str, dpi: &str) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (mut w, screen) = open_scaled(on, dpi)?;
    let (rect, frame) = (w.rect(), w.frame());
    maximize_by_api(&w);
    full_screen(&w)?;
    thread::sleep(STAYS);
    full_screen(&w).map_err(|e| format!("after {STAYS:?}: {e}"))?;
    // Its top may be higher: a title bar kept out of sight.
    let frame_now = RECT {
        top: screen.rect.top,
        ..w.frame()
    };
    ensure!(
        near_by(frame_now, screen.rect, 3),
        "{:?} runs over its screen {:?}",
        w.frame(),
        screen.rect
    );
    let undone = logged("undone", &log_id(&w));
    ensure!(undone.is_empty(), "{undone:?}");
    leave_by_api(&w);
    left_full_screen(&w, frame).map_err(|e| format!("back: {e}"))?;
    ensure!(w.rect() == rect, "back: {:?}, want {rect:?}", w.rect());
    w.close();
    finish(&s)
}

/// A window of another process that knows only `dpi` about scaling, on screen `on`.
fn open_scaled(on: &str, dpi: &str) -> Result<(TestWindow, Screen), String> {
    let screen = screens().into_iter().find(|s| s.device == on);
    let screen = screen.ok_or_else(|| format!("set-up: {on} is gone"))?;
    let w = TestWindow::open_helper(
        "e2e scaled",
        &Helper {
            flags: &["--dpi", dpi],
            ..Helper::default()
        },
    );
    w.place(screen.rect.left + 160, screen.rect.top + 120, 640, 420);
    Ok((w, screen))
}
