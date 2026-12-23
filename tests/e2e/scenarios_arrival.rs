//! M9: a new window on a screen that shows a full-screen space: another app's goes to the normal space, the app's own gets its own.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VIRTUAL_KEY, VK_CONTROL, VK_LEFT, VK_LWIN, VK_RIGHT,
};
use wingspan::settings::Settings;

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_taskbar::{FS_EXE, make_full, middle_of};
use crate::windows::*;

/// Another app (B), a renamed driver of its own.
const OTHER_EXE: &str = "e2e-other.exe";

/// The control's app, which no scenario excludes.
const CONTROL_EXE: &str = "e2e-control.exe";

/// When A opens its later window: well after A is full screen (opening and the enter take ~3 s; at 5 s, 1 run in 20 was early).
const LATER: Duration = Duration::from_secs(8);

/// A (the full-screen app) in its own process with `flags`, placed on `on` if given, full screen.
fn full_screen_a(title: &str, flags: &[&str], on: Option<&Screen>) -> Result<TestWindow, String> {
    let exe = renamed_driver(FS_EXE);
    let a = TestWindow::open_helper(
        title,
        &Helper {
            exe: Some(&exe),
            flags,
            ..Helper::default()
        },
    );
    if let Some(screen) = on {
        a.place(screen.rect.left + 124, screen.rect.top + 100, 640, 420);
        ensure!(
            screen_of(a.hwnd()).is_some_and(|now| now.rect == screen.rect),
            "set-up: {title} did not go to {}",
            screen.device
        );
    }
    make_full(&a)?;
    Ok(a)
}

/// Never clicked: it may arrive hidden; `in_front` as an app started from the shell.
fn open_of(exe: &str, title: &str, flags: &[&str], in_front: bool) -> TestWindow {
    let exe = renamed_driver(exe);
    TestWindow::open_helper(
        title,
        &Helper {
            exe: Some(&exe),
            flags,
            no_activate: true,
            in_front,
            ..Helper::default()
        },
    )
}

/// B, another app's window, opened in front.
fn open_other(title: &str, flags: &[&str]) -> TestWindow {
    open_of(OTHER_EXE, title, flags, true)
}

/// A frame of `w`×`h` on `on`, `(x, y)` from its top left, as `--frame` takes it.
fn frame_on(on: &Screen, x: i32, y: i32, w: i32, h: i32) -> String {
    let (left, top) = (on.rect.left + x, on.rect.top + y);
    frame_arg(RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    })
}

/// The `arrival <id> … screen=<device> to=<to>` line about `w`, waited for.
fn arrived(w: &TestWindow, on: &Screen, to: &str) -> Result<String, String> {
    let id = log_id(w);
    wait_for(TIMEOUT, || {
        let lines = logged("arrival", &id);
        lines
            .iter()
            .find(|l| field(l, "screen") == Some(on.device.as_str()) && field(l, "to") == Some(to))
            .cloned()
            .ok_or_else(|| {
                format!(
                    "no `arrival {id} … screen={} to={to}` line: {lines:?}",
                    on.device
                )
            })
    })
}

fn no_arrival(w: &TestWindow) -> Result<(), String> {
    let lines = logged("arrival", &log_id(w));
    ensure!(lines.is_empty(), "{} arrived: {lines:?}", w.title());
    Ok(())
}

/// A main window of another app opened behind on `on` arrives on the normal space: the rule was live.
fn control_arrives(on: &Screen) -> Result<(), String> {
    let frame = frame_on(on, 300, 200, 400, 280);
    let mut c = open_of(
        CONTROL_EXE,
        "e2e arrival control",
        &["--frame", &frame, "--no-activate"],
        false,
    );
    let seen = arrived(&c, on, "normal").map_err(|e| format!("control (the rule live?): {e}"));
    c.close();
    seen.map(|_| ())
}

/// A's window that opens `LATER` after A: never before A is full screen.
fn later_window(a: &TestWindow, title: &str) -> Result<TestWindow, String> {
    ensure!(
        find_test_window(title).is_none(),
        "set-up: {title:?} opened before A was full screen"
    );
    let mut found = None;
    ensure!(
        wait_until(LATER + TIMEOUT, || {
            found = find_test_window(title);
            found.is_some()
        }),
        "set-up: {title:?} did not open"
    );
    Ok(TestWindow::adopt(found.unwrap_or_default(), title, a.app()))
}

/// What changed, as it changed: A's cloak flags and the foreground every ms, new log lines every 10 ms; printed when a check fails.
struct Timeline {
    stop: Arc<AtomicBool>,
    seen: Option<JoinHandle<Vec<String>>>,
}

impl Timeline {
    fn start(a: &TestWindow) -> Timeline {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let raw = a.hwnd().0 as isize;
        let seen = thread::spawn(move || {
            let (started, a) = (Instant::now(), HWND(raw as *mut _));
            let (mut cloak, mut front, mut lines) = (u32::MAX, -1isize, log_lines().len());
            let (mut seen, mut read) = (Vec::new(), Instant::now());
            while !stopping.load(Ordering::Relaxed) {
                let ms = started.elapsed().as_millis();
                let now = cloak_flags(a);
                if now != cloak {
                    seen.push(format!("{ms:>5} ms A cloak={now}"));
                    cloak = now;
                }
                let fg = foreground();
                if fg.0 as isize != front {
                    seen.push(format!("{ms:>5} ms foreground {}", describe(fg)));
                    front = fg.0 as isize;
                }
                if read.elapsed() >= Duration::from_millis(10) {
                    let all = log_lines();
                    for line in all.iter().skip(lines) {
                        seen.push(format!("{ms:>5} ms log: {line}"));
                    }
                    (lines, read) = (lines.max(all.len()), Instant::now());
                }
                thread::sleep(Duration::from_millis(1));
            }
            seen
        });
        Timeline {
            stop,
            seen: Some(seen),
        }
    }

    /// `done` as it is; failed, the timeline (titled `who`) is printed first.
    fn finish<T>(mut self, who: &str, done: Result<T, String>) -> Result<T, String> {
        self.stop.store(true, Ordering::Relaxed);
        let seen = self
            .seen
            .take()
            .and_then(|seen| seen.join().ok())
            .unwrap_or_default();
        if done.is_err() {
            note(format!("timeline ({who}):"));
            seen.iter().for_each(note);
        }
        done
    }
}

impl Drop for Timeline {
    /// An early return or a caught panic stops the sampler too; after [`Timeline::finish`] it is stopped already.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(seen) = self.seen.take() {
            let _ = seen.join();
        }
    }
}

fn hex(w: &TestWindow) -> String {
    format!("{:#x}", w.hwnd().0 as usize)
}

fn ms(d: Duration) -> String {
    d.as_millis().to_string()
}

/// M8's keys or follow, after every M9 check: a `space shown` line for the screen comes.
fn switched(on: &Screen, before: usize, what: &str, after: &str) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        ensure!(
            shown_lines(&on.device).len() > before,
            "{what}: no `space shown screen={}` line after {after}",
            on.device
        );
        Ok(())
    })
}

/// Pointer on the screen, `Win+Ctrl+→`: M8's keys.
fn key_right(on: &Screen) -> Result<(), String> {
    key(on, VK_RIGHT, "Win+Ctrl+Right")
}

fn key(on: &Screen, arrow: VIRTUAL_KEY, what: &str) -> Result<(), String> {
    move_to(middle_of(on.rect));
    let before = shown_lines(&on.device).len();
    chord(&[VK_LWIN, VK_CONTROL, arrow]);
    switched(on, before, "keys", what)
}

pub fn arrival_other_app_goes_to_normal(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let mut a = full_screen_a("e2e arrival A", &[], None)?;
    let timeline = Timeline::start(&a);
    let mut b = open_other("e2e arrival B", &[]);
    let placed = wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(b.hwnd()), "B is cloaked");
        ensure!(
            foreground() == b.hwnd(),
            "B is not the foreground (foreground: {})",
            foreground_text()
        );
        ensure!(hidden_by_shell(a.hwnd()), "A is not cloaked");
        let client = a.client_on_screen();
        ensure!(
            near(client, main.rect),
            "A's client {client:?} is not its screen {:?}",
            main.rect
        );
        Ok(())
    });
    timeline.finish(&format!("A={} B={}", hex(&a), hex(&b)), placed)?;
    arrived(&b, &main, "normal")?;
    key_right(&main)?;
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(a.hwnd()), "A is cloaked after Win+Ctrl+Right");
        ensure!(
            hidden_by_shell(b.hwnd()),
            "B is not cloaked after Win+Ctrl+Right"
        );
        Ok(())
    })?;
    b.close();
    a.close();
    finish(&s)
}

pub fn arrival_other_app_on_left_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let side = left_screen().ok_or("set-up: no screen left of the primary")?;
    let mut a = full_screen_a("e2e arrival left A", &[], Some(&side))?;
    let mut c = TestWindow::open("e2e arrival left C");
    ensure!(
        screen_of(c.hwnd()).is_some_and(|on| on.rect == main.rect),
        "set-up: C is not on {}",
        main.device
    );
    let watch = CloakWatch::start(&[&c]);
    let frame = frame_on(&side, 200, 150, 500, 350);
    let mut b = open_other("e2e arrival left B", &["--frame", &frame]);
    let moved = wait_for(TIMEOUT, || {
        ensure!(
            screen_of(b.hwnd()).is_some_and(|on| on.rect == side.rect),
            "B is not on {}",
            side.device
        );
        ensure!(!is_cloaked(b.hwnd()), "B is cloaked");
        ensure!(hidden_by_shell(a.hwnd()), "A is not cloaked");
        Ok(())
    })
    .and_then(|()| arrived(&b, &side, "normal"));
    let watched = watch.stop();
    moved?;
    watched.map_err(|e| format!("C, on {}: {e}", main.device))?;
    b.close();
    c.close();
    a.close();
    finish(&s)
}

pub fn arrival_dialogs_tools_popups_stay(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let mut a = full_screen_a("e2e arrival kinds A", &[], None)?;
    for kind in ["dialog", "tool", "popup"] {
        let mut b = open_other(&format!("e2e arrival {kind} B"), &["--kind", kind]);
        holds(OBSERVE, || {
            ensure!(!is_cloaked(a.hwnd()), "A is cloaked");
            ensure!(!is_cloaked(b.hwnd()), "B is cloaked");
            no_arrival(&b)
        })
        .map_err(|e| format!("--kind {kind}: {e}"))?;
        b.close();
    }
    control_arrives(&main)?;
    a.close();
    finish(&s)
}

pub fn arrival_owned_window_stays(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let later = ms(patient(LATER));
    let mut a = full_screen_a("e2e arrival owner A", &["--owned-after-ms", &later], None)?;
    let owned = later_window(&a, "e2e arrival owner A owned")?;
    holds(OBSERVE, || {
        ensure!(!is_cloaked(a.hwnd()), "A is cloaked");
        ensure!(!is_cloaked(owned.hwnd()), "the owned window is cloaked");
        no_arrival(&owned)
    })?;
    control_arrives(&main)?;
    a.close();
    finish(&s)
}

/// Behind a hidden or an empty owner it is a main window: it goes to the normal space.
pub fn arrival_window_of_an_unseen_owner_goes_to_normal(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let hidden = TestWindow::open("e2e arrival hidden owner");
    hidden.hide();
    let empty = TestWindow::open_helper(
        "e2e arrival empty owner",
        &Helper {
            flags: &["--empty"],
            // Nothing there to click.
            no_activate: true,
            ..Helper::default()
        },
    );
    ensure!(
        wait_until(TIMEOUT, || !is_window_visible(hidden.hwnd())),
        "set-up: the hidden owner is visible"
    );
    ensure!(
        is_window_visible(empty.hwnd()) && is_empty(empty.hwnd()),
        "set-up: the empty owner is not a visible empty window"
    );
    let mut a = full_screen_a("e2e arrival unseen A", &[], None)?;
    for (owner, what) in [(&hidden, "hidden"), (&empty, "empty")] {
        let title = format!("e2e arrival of a {what} owner");
        let mut b = open_other(&title, &["--owned-by", &hex(owner)]);
        arrived(&b, &main, "normal").map_err(|e| format!("{what} owner: {e}"))?;
        wait_for(TIMEOUT, || {
            ensure!(!is_cloaked(b.hwnd()), "{what} owner: B is cloaked");
            ensure!(hidden_by_shell(a.hwnd()), "{what} owner: A is not cloaked");
            Ok(())
        })?;
        // A in front again, for the next one to arrive on.
        key_right(&main)?;
        wait_for(TIMEOUT, || {
            ensure!(!is_cloaked(a.hwnd()), "{what} owner: A is still cloaked");
            Ok(())
        })?;
        b.close();
    }
    a.close();
    finish(&s)
}

pub fn arrival_same_app_gets_own_fullscreen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let later = ms(patient(LATER));
    let mut a = full_screen_a(
        "e2e arrival same A",
        &["--second-window-after-ms", &later],
        None,
    )?;
    let timeline = Timeline::start(&a);
    let a2 = later_window(&a, "e2e arrival same A 2")?;
    let placed = wait_for(TIMEOUT, || {
        let client = a2.client_on_screen();
        ensure!(
            near(client, main.rect),
            "A2's client {client:?} is not its screen {:?}",
            main.rect
        );
        ensure!(!is_cloaked(a2.hwnd()), "A2 is cloaked");
        ensure!(hidden_by_shell(a.hwnd()), "A is not cloaked");
        Ok(())
    });
    timeline.finish(&format!("A={} A2={}", hex(&a), hex(&a2)), placed)?;
    arrived(&a2, &main, "fullscreen")?;
    let (own, next) = (entered_space(&log_id(&a))?, entered_space(&log_id(&a2))?);
    wait_for(TIMEOUT, || {
        let strip = strip_of(&main.device);
        let right_after = strip.as_ref().is_some_and(|x| {
            let at = x.spaces.iter().position(|&(n, _)| n == own);
            x.shown == next && at.is_some_and(|i| x.spaces.get(i + 1) == Some(&(next, true)))
        });
        ensure!(
            right_after,
            "A2's space {next} is not shown right after A's {own}: {strip:?}"
        );
        Ok(())
    })?;
    leave_by_api(&a2);
    wait_for(TIMEOUT, || {
        ensure!(!a2.is_maximized(), "A2 is still maximized");
        ensure!(
            !covers(a2.frame(), main.rect),
            "A2's frame {:?} still covers its screen",
            a2.frame()
        );
        ensure!(!is_cloaked(a2.hwnd()), "A2 is cloaked after it left");
        ensure!(hidden_by_shell(a.hwnd()), "A is not cloaked after A2 left");
        let strip = strip_of(&main.device);
        ensure!(
            strip
                .as_ref()
                .is_some_and(|x| x.spaces.contains(&(x.shown, false))),
            "after A2 left, the space shown is not a normal one: {strip:?}"
        );
        left_by(&log_id(&a2), "toggle").map(|_| ())
    })?;
    key_right(&main)?;
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(a.hwnd()), "A is cloaked after Win+Ctrl+Right");
        ensure!(
            hidden_by_shell(a2.hwnd()),
            "A2 is not cloaked after Win+Ctrl+Right"
        );
        Ok(())
    })?;
    a.close();
    finish(&s)
}

/// Shown behind, in front 0 to 300 ms later (a hide the shell refuses for a late view waits up to a second): never hidden under the user.
pub fn arrival_in_front_a_moment_later_is_shown(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let mut a = full_screen_a("e2e arrival moment A", &[], None)?;
    for after in [0, 20, 50, 150, 300] {
        for round in 1..=5 {
            let title = format!("e2e arrival moment {after} {round}");
            let mut b = open_of(
                OTHER_EXE,
                &title,
                &["--activate-after-ms", &after.to_string()],
                true,
            );
            let who = |e| format!("in front after {after} ms, round {round}: {e}");
            let shown = || {
                ensure!(!is_cloaked(b.hwnd()), "B is hidden");
                ensure!(
                    foreground() == b.hwnd(),
                    "B is not the foreground (foreground: {})",
                    foreground_text()
                );
                ensure!(hidden_by_shell(a.hwnd()), "A is not cloaked");
                Ok(())
            };
            let timeline = Timeline::start(&a);
            // Opening it took longer than the last retry of a refused hide.
            let kept = wait_for(TIMEOUT, shown)
                .and_then(|()| holds(OBSERVE, shown))
                .map_err(who);
            timeline.finish(&format!("A={} B={}", hex(&a), hex(&b)), kept)?;
            b.close();
            key_right(&main)?;
            wait_for(TIMEOUT, || {
                ensure!(!is_cloaked(a.hwnd()), "A is still cloaked");
                Ok(())
            })
            .map_err(who)?;
        }
    }
    a.close();
    finish(&s)
}

/// The full-screen app's About, settings or login window stays small over it, also after a switch away and back.
pub fn arrival_same_app_fixed_size_stays(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let later = ms(patient(LATER));
    let mut a = full_screen_a(
        "e2e arrival fixed A",
        &["--second-window-after-ms", &later, "--second-fixed"],
        None,
    )?;
    let a2 = later_window(&a, "e2e arrival fixed A 2")?;
    let opened = a2.frame();
    holds(OBSERVE, || {
        ensure!(!is_cloaked(a.hwnd()), "A is cloaked");
        ensure!(!is_cloaked(a2.hwnd()), "A2 is cloaked");
        let frame = a2.frame();
        ensure!(
            near(frame, opened),
            "A2 opened at {opened:?} and is now at {frame:?}"
        );
        no_arrival(&a2)
    })?;
    // Whichever was in front is so again: the small one, then A once it is clicked.
    for (front, name) in [(&a2, "A2"), (&a, "A")] {
        if foreground() != front.hwnd() {
            front.activate();
        }
        key(&main, VK_LEFT, "Win+Ctrl+Left")?;
        key_right(&main)?;
        let as_it_was = || {
            ensure!(
                foreground() == front.hwnd() && window_at(front.client_middle()) == front.hwnd(),
                "{name} is not in front (foreground: {})",
                foreground_text()
            );
            ensure!(!is_cloaked(a2.hwnd()), "A2 is cloaked");
            Ok(())
        };
        wait_for(TIMEOUT, as_it_was)
            .and_then(|()| holds(OBSERVE, as_it_was))
            .map_err(|e| format!("{name} was in front, away and back: {e}"))?;
    }
    control_arrives(&main)?;
    a.close();
    finish(&s)
}

/// As Notepad or Explorer whose last window was maximized: M9's enter wins over M7's open-big fill (M9-R10).
pub fn arrival_same_app_opened_maximized_gets_own_fullscreen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let later = ms(patient(LATER));
    let mut a = full_screen_a(
        "e2e arrival same maximized A",
        &["--second-window-after-ms", &later, "--second-maximized"],
        None,
    )?;
    let timeline = Timeline::start(&a);
    let a2 = later_window(&a, "e2e arrival same maximized A 2")?;
    let a2_id = log_id(&a2);
    let no_fill = || {
        let filled = logged("fill", &a2_id);
        ensure!(filled.is_empty(), "M7 filled A2: {filled:?}");
        Ok(())
    };
    let placed = wait_for(TIMEOUT, || {
        no_fill()?;
        let client = a2.client_on_screen();
        ensure!(
            near(client, main.rect),
            "A2's client {client:?} is not its screen {:?}",
            main.rect
        );
        ensure!(!is_cloaked(a2.hwnd()), "A2 is cloaked");
        ensure!(hidden_by_shell(a.hwnd()), "A is not cloaked");
        Ok(())
    });
    timeline.finish(&format!("A={} A2={}", hex(&a), hex(&a2)), placed)?;
    arrived(&a2, &main, "fullscreen")?;
    leave_by_api(&a2);
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(a2.hwnd()), "A2 is cloaked after it left");
        let strip = strip_of(&main.device);
        ensure!(
            strip
                .as_ref()
                .is_some_and(|x| x.spaces.contains(&(x.shown, false))),
            "after A2 left, the space shown is not a normal one: {strip:?}"
        );
        left_by(&a2_id, "toggle").map(|_| ())
    })?;
    no_fill()?;
    a.close();
    finish(&s)
}

pub fn arrival_beside_a_normal_screen_stays(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let side = left_screen().ok_or("set-up: no screen left of the primary")?;
    let mut a = full_screen_a("e2e arrival beside A", &[], Some(&side))?;
    let mut b = open_other("e2e arrival beside B", &[]);
    ensure!(
        screen_of(b.hwnd()).is_some_and(|on| on.rect == main.rect),
        "set-up: B did not open on {}",
        main.device
    );
    holds(OBSERVE, || {
        ensure!(!is_cloaked(a.hwnd()), "A is cloaked");
        ensure!(!is_cloaked(b.hwnd()), "B is cloaked");
        no_arrival(&b)
    })?;
    control_arrives(&side)?;
    b.close();
    a.close();
    finish(&s)
}

pub fn arrival_excluded_stays(ctx: &Ctx) -> Result<(), String> {
    let settings = wingspan::settings::render(&Settings {
        exclude: vec![OTHER_EXE.to_owned()],
        ..defaults()
    });
    let _app = App::start_with(&ctx.app, Some(&settings));
    let s = Start::now();
    let main = primary_screen();
    let mut a = full_screen_a("e2e arrival excluded A", &[], None)?;
    let mut b = open_other("e2e arrival excluded B", &[]);
    holds(OBSERVE, || {
        ensure!(!is_cloaked(a.hwnd()), "A is cloaked");
        ensure!(!is_cloaked(b.hwnd()), "B is cloaked");
        no_arrival(&b)
    })?;
    control_arrives(&main)?;
    b.close();
    a.close();
    finish(&s)
}

pub fn arrival_opened_maximized_fills_on_normal(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let mut a = full_screen_a("e2e arrival maximized A", &[], None)?;
    let timeline = Timeline::start(&a);
    let mut b = open_other("e2e arrival maximized B", &["--show-maximized"]);
    let placed = wait_for(TIMEOUT, || {
        ensure!(hidden_by_shell(a.hwnd()), "A is not cloaked");
        ensure!(!is_cloaked(b.hwnd()), "B is cloaked");
        ensure!(!b.is_maximized(), "B is still maximized");
        let frame = b.frame();
        ensure!(
            near(frame, main.work),
            "B's frame {frame:?} is not its screen's work area {:?}",
            main.work
        );
        Ok(())
    });
    timeline.finish(&format!("A={} B={}", hex(&a), hex(&b)), placed)?;
    arrived(&b, &main, "normal")?;
    b.close();
    a.close();
    finish(&s)
}

pub fn arrival_background_waits_for_focus(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    let mut a = full_screen_a("e2e arrival background A", &[], None)?;
    let mut b = open_of(
        OTHER_EXE,
        "e2e arrival background B",
        &["--no-activate"],
        false,
    );
    arrived(&b, &main, "normal")?;
    settles(|| {
        ensure!(hidden_by_shell(b.hwnd()), "B is not cloaked");
        ensure!(
            !is_cloaked(a.hwnd()),
            "A is cloaked: the screen switched for a window behind"
        );
        Ok(())
    })?;
    let before = shown_lines(&main.device).len();
    b.activate_hidden();
    switched(&main, before, "follow", "B.activate()")?;
    wait_for(TIMEOUT, || {
        ensure!(
            !is_cloaked(b.hwnd()),
            "B is cloaked after it took the focus"
        );
        ensure!(
            hidden_by_shell(a.hwnd()),
            "A is not cloaked after B took the focus"
        );
        Ok(())
    })?;
    b.close();
    a.close();
    finish(&s)
}
