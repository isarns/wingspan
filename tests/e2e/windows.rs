//! The driver's test windows, on its own threads or (`--window`) in a
//! copy of the driver, and small window queries.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    COLOR_WINDOW, ClientToScreen, GetMonitorInfoW, HBRUSH, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, SendInput, VK_DOWN, VK_ESCAPE,
    VK_F11, VK_LWIN, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW, GA_ROOT,
    GWL_STYLE, GetAncestor, GetClassNameW, GetClientRect, GetForegroundWindow, GetMessageW,
    GetPropW, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HTCAPTION, HWND_TOP,
    IDC_ARROW, IsIconic, IsWindow, IsWindowVisible, IsZoomed, KillTimer, LoadCursorW, MSG,
    PostMessageW, PostQuitMessage, RegisterClassW, RemovePropW, SC_MAXIMIZE, SC_MINIMIZE,
    SC_RESTORE, SHOW_WINDOW_CMD, SIZE_MAXIMIZED, SIZE_RESTORED, SW_HIDE, SW_MAXIMIZE, SW_RESTORE,
    SW_SHOWMAXIMIZED, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetCursorPos,
    SetForegroundWindow, SetPropW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TITLEBARINFOEX, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_DESTROY,
    WM_GETTITLEBARINFOEX, WM_KEYDOWN, WM_NCHITTEST, WM_SIZE, WM_SYSCOMMAND, WM_TIMER, WNDCLASSW,
    WS_CAPTION, WS_MAXIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_THICKFRAME, WindowFromPoint,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};
use wingspan::decide::OPEN_GRACE;

use crate::checks::*;
use crate::driver::note;
use crate::input::*;

pub fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: plain query; `pid` outlives the call.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer's length is passed along with it.
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..usize::try_from(len).unwrap_or(0)])
}

pub fn foreground() -> HWND {
    // SAFETY: plain query.
    unsafe { GetForegroundWindow() }
}

/// The foreground window, described for an error message.
pub fn foreground_text() -> String {
    describe(foreground())
}

/// A window, described for an error message: handle, class and program.
pub fn describe(window: HWND) -> String {
    if window.is_invalid() {
        "none".to_owned()
    } else {
        format!(
            "{:#x} {:?} of {:?}",
            window.0 as usize,
            class_name(window),
            exe_name(window_pid(window))
        )
    }
}

/// The file name of a process's exe, such as `explorer.exe`; empty if
/// Windows does not say.
pub fn exe_name(pid: u32) -> String {
    let path = exe_path(pid);
    path.rsplit('\\').next().unwrap_or_default().to_owned()
}

/// The full path of a process's exe; empty if Windows does not say.
pub fn exe_path(pid: u32) -> String {
    let mut buffer = [0u16; 1024];
    let mut len = buffer.len() as u32;
    // SAFETY: the handle is closed before returning; `len` is the buffer's
    // real size in characters.
    let named = unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let named = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        named
    };
    if named.is_err() {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}

/// Whether the Start menu (or its search) is open now: the foreground
/// window is one of its windows and is on screen. Once it has closed, its
/// window can stay the foreground window, hidden (cloaked): seen in the
/// test VM after a reboot, where Esc then "never closed" it.
pub fn start_menu_open() -> bool {
    let window = foreground();
    is_start_menu(window) && !is_cloaked(window)
}

/// Whether DWM keeps `window` off screen (as Windows does with the Start
/// menu's window while it is closed, and with a window on another desktop).
pub fn is_cloaked(window: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: plain query into a u32 that outlives the call.
    let asked = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    asked.is_ok() && cloaked != 0
}

/// Whether `window` belongs to the Start menu (or the search that the
/// Start menu turns into when the user types), open or not.
pub fn is_start_menu(window: HWND) -> bool {
    const START: [&str; 3] = [
        "StartMenuExperienceHost.exe",
        "SearchHost.exe",
        "SearchApp.exe",
    ];
    !window.is_invalid() && {
        let exe = exe_name(window_pid(window));
        START.iter().any(|s| s.eq_ignore_ascii_case(&exe))
    }
}

// --------------------------------------------------------- test windows

const TEST_CLASS: PCWSTR = w!("wingspan-e2e");

/// The window class of Chromium's windows (Edge, Chrome, Electron apps),
/// which wingspan does not animate (see `wingspan::motion::grows_stale`):
/// [`TestWindow::open_chromium`] opens a test window of that class.
pub const CHROMIUM_CLASS: PCWSTR = w!("Chrome_WidgetWin_1");

/// How long a new window is left alone before a scenario uses it: a
/// maximize within [`OPEN_GRACE`] of wingspan first seeing a window counts
/// as the window opening maximized (never rule 1), and wingspan hears of a
/// window a moment after it shows (under load, past 300 ms).
pub const OPEN_WAIT: Duration = Duration::from_millis(OPEN_GRACE.as_millis() as u64 + 500);

/// The test window titled `title`, from this run or an earlier one, in this
/// process or another (one running elevated included).
pub fn find_test_window(title: &str) -> Option<HWND> {
    // SAFETY: plain query with a static class name and a NUL-terminated title.
    unsafe {
        FindWindowExW(
            HWND::default(),
            HWND::default(),
            TEST_CLASS,
            &HSTRING::from(title),
        )
    }
    .ok()
}

/// Every test window that exists, from this run or an earlier one, in
/// this process or another.
pub fn test_windows() -> Vec<HWND> {
    let mut found = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries with a static class name.
    while let Ok(next) =
        unsafe { FindWindowExW(HWND::default(), after, TEST_CLASS, PCWSTR::null()) }
    {
        found.push(next);
        after = next;
    }
    found
}

/// Who runs a test window's message pump.
enum Owner {
    /// A thread of the driver.
    Thread(JoinHandle<()>),
    /// A copy of the driver started with `--window`.
    Process(Child),
}

impl Owner {
    fn finished(&mut self) -> bool {
        match self {
            Owner::Thread(pump) => pump.is_finished(),
            Owner::Process(child) => !matches!(child.try_wait(), Ok(None)),
        }
    }

    /// Waits for the pump to end after the window was asked to close.
    fn wait(mut self) -> bool {
        if !wait_until(TIMEOUT, || self.finished()) {
            if let Owner::Process(child) = &mut self {
                let _ = child.kill();
                let _ = child.wait();
            }
            return false;
        }
        match self {
            Owner::Thread(pump) => {
                let _ = pump.join();
            }
            Owner::Process(mut child) => {
                let _ = child.wait();
            }
        }
        true
    }
}

/// A plain resizable top-level window with a caption and maximize box,
/// with its own message pump. Closed on drop.
pub struct TestWindow {
    hwnd: HWND,
    title: String,
    /// What wingspan calls its app (see [`test_app_name`]).
    app: String,
    /// When the driver first found it on screen.
    appeared: Instant,
    owner: Option<Owner>,
}

/// How [`TestWindow::open_helper`] starts a window in another process.
#[derive(Default)]
pub struct Helper<'a> {
    /// The exe to run: a copy of the driver under another file name (see
    /// [`renamed_driver`]); the driver itself if `None`.
    pub exe: Option<&'a Path>,
    /// `--window` flags for it: `--show-maximized`, `--maximize-after-ms
    /// <n>`, `--fullscreen-toggle`, `--self-activate` (see [`host_window`]).
    pub flags: &'a [&'a str],
    /// Return right after clicking the window, instead of leaving it alone
    /// for [`OPEN_WAIT`]: for the scenarios about a window that maximizes
    /// itself as it opens.
    pub no_wait: bool,
    /// The window takes the foreground itself (`--maximize-after-ms`): the
    /// driver only waits for that, and clicks it only if it does not get
    /// there within [`TIMEOUT`].
    pub takes_foreground: bool,
}

impl TestWindow {
    /// Opens the window on a thread of the driver and brings it to the
    /// foreground the way a user would: by clicking it.
    pub fn open(title: &str) -> TestWindow {
        TestWindow::open_of(title, TEST_CLASS)
    }

    /// [`TestWindow::open`], with the window class Chromium's windows have
    /// ([`CHROMIUM_CLASS`]). The driver's reset does not know this class:
    /// the scenario closes the window itself (it is closed when dropped).
    pub fn open_chromium(title: &str) -> TestWindow {
        TestWindow::open_of(title, CHROMIUM_CLASS)
    }

    fn open_of(title: &str, class: PCWSTR) -> TestWindow {
        let (sent, received) = mpsc::channel();
        let owned = title.to_owned();
        // A PCWSTR is not Send; its static text is.
        let class = class.0 as usize;
        let pump = thread::spawn(move || {
            let created = create_window_of(PCWSTR(class as *const u16), &owned, SW_SHOWNORMAL);
            let ok = created.is_ok();
            let _ = sent.send(created.map(|hwnd| hwnd.0 as isize));
            if ok {
                pump_messages();
            }
        });
        // The first window after a fresh exe can take longer than TIMEOUT
        // under emulation.
        let hwnd = match received.recv_timeout(patient(READY_TIMEOUT)) {
            Ok(Ok(raw)) => HWND(raw as *mut _),
            Ok(Err(e)) => panic!("open {title:?}: {e}"),
            Err(e) => panic!("open {title:?}: {e}"),
        };
        let window = TestWindow {
            hwnd,
            title: title.to_owned(),
            app: test_app_name(),
            appeared: Instant::now(),
            owner: Some(Owner::Thread(pump)),
        };
        window.activate();
        thread::sleep(OPEN_WAIT);
        window
    }

    /// A window that opens on a thread of the driver without being
    /// clicked or activated (shown with `SW_SHOWNOACTIVATE`) and, once
    /// told through `go`, maximizes itself on that thread (as an app
    /// putting back the state it remembered while the user works in
    /// another window); then it says when (see
    /// [`TestWindow::maximized_after`]) and pumps messages. If `go` is
    /// dropped, or nothing comes through it within [`TIMEOUT`] (made
    /// [`patient`]), it does not maximize. Returns as soon as the window
    /// exists, without waiting for any of that.
    pub fn open_maximizing(title: &str, go: mpsc::Receiver<()>) -> TestWindow {
        let (sent, received) = mpsc::channel();
        let owned = title.to_owned();
        let pump = thread::spawn(move || {
            let created = create_window(&owned, SW_SHOWNOACTIVATE);
            let hwnd = created.as_ref().ok().copied();
            let _ = sent.send(created.map(|hwnd| hwnd.0 as isize));
            let Some(hwnd) = hwnd else {
                return;
            };
            if go.recv_timeout(patient(TIMEOUT)).is_ok() {
                // SAFETY: calls on this thread's own window; the property
                // is a number, not a handle.
                unsafe {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                    if let Some(showing) = SHOWING.get() {
                        let us = showing.elapsed().as_micros() as usize;
                        let _ = SetPropW(hwnd, MAXIMIZED_AFTER_PROP, HANDLE((us + 1) as *mut _));
                    }
                }
            }
            pump_messages();
        });
        let hwnd = match received.recv_timeout(patient(READY_TIMEOUT)) {
            Ok(Ok(raw)) => HWND(raw as *mut _),
            Ok(Err(e)) => panic!("open {title:?}: {e}"),
            Err(e) => panic!("open {title:?}: {e}"),
        };
        TestWindow {
            hwnd,
            title: title.to_owned(),
            app: test_app_name(),
            appeared: Instant::now(),
            owner: Some(Owner::Thread(pump)),
        }
    }

    /// Like [`TestWindow::open`], but the window lives in another
    /// process, so this one no longer owns the foreground once it is
    /// clicked.
    pub fn open_in_process(title: &str) -> TestWindow {
        TestWindow::open_helper(title, &Helper::default())
    }

    /// [`TestWindow::open_in_process`], started as `helper` says.
    pub fn open_helper(title: &str, helper: &Helper) -> TestWindow {
        let exe = match helper.exe {
            Some(exe) => exe.to_owned(),
            None => std::env::current_exe().unwrap_or_else(|e| panic!("own exe: {e}")),
        };
        let app = exe
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| panic!("open {title:?}: {} has no file name", exe.display()));
        let mut child = Command::new(&exe)
            .args(["--window", title])
            .args(helper.flags)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("open {title:?} in a process ({}): {e}", exe.display()));
        let pid = child.id();
        let mut hwnd = None;
        if !wait_until(READY_TIMEOUT, || {
            hwnd = test_windows().into_iter().find(|&w| window_pid(w) == pid);
            hwnd.is_some()
        }) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("open {title:?} in a process: no window appeared");
        }
        let window = TestWindow {
            hwnd: hwnd.unwrap_or_default(),
            title: title.to_owned(),
            app,
            appeared: Instant::now(),
            owner: Some(Owner::Process(child)),
        };
        if !(helper.takes_foreground && wait_until(TIMEOUT, || foreground() == window.hwnd)) {
            window.activate();
        }
        if !helper.no_wait {
            thread::sleep(OPEN_WAIT);
        }
        window
    }

    /// A test window the driver did not open and cannot close (one a
    /// helper running elevated hosts): only looked at. `app` is what
    /// wingspan calls its app.
    pub fn adopt(hwnd: HWND, title: &str, app: &str) -> TestWindow {
        TestWindow {
            hwnd,
            title: title.to_owned(),
            app: app.to_owned(),
            appeared: Instant::now(),
            owner: None,
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// What wingspan calls the window's app: its exe's file name without
    /// the extension (the driver's exes have no version resource).
    pub fn app(&self) -> &str {
        &self.app
    }

    /// When the driver first found the window on screen.
    pub fn appeared(&self) -> Instant {
        self.appeared
    }

    /// For a `--maximize-after-ms` helper's window that has maximized
    /// itself: how long after the helper began to show it the maximize was
    /// done, as the helper measured it: from before the `ShowWindow` call
    /// that shows it (inside which Windows tells wingspan it shows) to
    /// after the one that maximizes it, so at least the time wingspan sees
    /// between the two. `None` until it says.
    pub fn maximized_after(&self) -> Option<Duration> {
        // SAFETY: plain query; a window property is readable from any
        // process.
        let value = unsafe { GetPropW(self.hwnd, MAXIMIZED_AFTER_PROP) }.0 as u64;
        (value != 0).then(|| Duration::from_micros(value - 1))
    }

    /// What the maximize button does.
    pub fn maximize(&self) {
        self.syscommand(SC_MAXIMIZE);
    }

    /// What the restore button (or a click on the taskbar button of a
    /// minimized window) does.
    pub fn restore(&self) {
        self.syscommand(SC_RESTORE);
    }

    /// What the minimize button does.
    pub fn minimize(&self) {
        self.syscommand(SC_MINIMIZE);
    }

    /// `ShowWindow` from the driver's thread: a program changing its
    /// own window.
    pub fn show(&self, command: SHOW_WINDOW_CMD) {
        // SAFETY: a window of this test; a stale handle just fails.
        let _ = unsafe { ShowWindow(self.hwnd, command) };
    }

    /// What a hide-to-tray app does instead of closing.
    pub fn hide(&self) {
        self.show(SW_HIDE);
    }

    /// What the close button does; returns once the window is destroyed.
    pub fn close(&mut self) {
        if let Some(owner) = self.owner.take() {
            // SAFETY: posting to a window of this test.
            let _ = unsafe { PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            if !owner.wait() {
                panic!("close {:?}: window still open", self.title);
            }
        }
    }

    pub fn is_maximized(&self) -> bool {
        // SAFETY: plain query.
        unsafe { IsZoomed(self.hwnd) }.as_bool()
    }

    pub fn is_minimized(&self) -> bool {
        // SAFETY: plain query.
        unsafe { IsIconic(self.hwnd) }.as_bool()
    }

    pub fn is_visible(&self) -> bool {
        // SAFETY: plain query.
        unsafe { IsWindowVisible(self.hwnd) }.as_bool()
    }

    /// Fullscreen as wingspan counts it: exactly the monitor, no caption.
    pub fn is_fullscreen(&self) -> bool {
        // SAFETY: plain query.
        let style = unsafe { GetWindowLongPtrW(self.hwnd, GWL_STYLE) } as u32;
        self.rect() == self.monitor() && style & WS_CAPTION.0 != WS_CAPTION.0
    }

    /// The window's own thread restores it and maximizes it again
    /// [`RESTORED_PAUSE`] later, as a program putting its window back can.
    /// Returns how long it was restored and how long both steps took, as
    /// that thread measured them (see [`RestoreAndMaximize`]).
    pub fn restore_and_maximize(&self) -> RestoreAndMaximize {
        // SAFETY: a window of this test; its thread is always pumping.
        let packed =
            unsafe { SendMessageW(self.hwnd, RESTORE_AND_MAXIMIZE, WPARAM(0), LPARAM(0)) }.0 as u64;
        RestoreAndMaximize {
            restored: Duration::from_micros(packed & 0xFFFF_FFFF),
            took: Duration::from_micros(packed >> 32),
        }
    }

    /// The window's own thread maximizes it (as a program does) and
    /// destroys it `after` that (waited with [`spin_for`]), the moment
    /// this posted message comes up in its queue. Does not wait.
    pub fn maximize_then_destroy(&self, after: Duration) {
        let us = usize::try_from(after.as_micros()).unwrap_or(usize::MAX);
        // SAFETY: posting to a window of this test.
        unsafe { PostMessageW(self.hwnd, MAXIMIZE_THEN_DESTROY, WPARAM(us), LPARAM(0)) }
            .unwrap_or_else(|e| panic!("maximize then destroy {:?}: {e}", self.title));
    }

    /// Whether the window still exists.
    pub fn exists(&self) -> bool {
        // SAFETY: plain query.
        unsafe { IsWindow(self.hwnd) }.as_bool()
    }

    /// F11, as a user presses it: a `--fullscreen-toggle` helper switches
    /// between fullscreen and back.
    pub fn press_f11(&self) {
        self.expect_focused();
        chord(&[VK_F11]);
    }

    /// The window's rectangle on screen.
    pub fn rect(&self) -> RECT {
        let mut rect = RECT::default();
        // SAFETY: plain query; `rect` outlives the call.
        unsafe { GetWindowRect(self.hwnd, &mut rect) }
            .unwrap_or_else(|e| panic!("rect of {:?}: {e}", self.title));
        rect
    }

    fn syscommand(&self, command: u32) {
        // SAFETY: a window of this test; its thread is always pumping.
        unsafe {
            SendMessageW(
                self.hwnd,
                WM_SYSCOMMAND,
                WPARAM(command as usize),
                LPARAM(0),
            )
        };
    }

    /// The title bar and its buttons, in screen coordinates.
    fn title_bar(&self) -> TITLEBARINFOEX {
        let mut info = TITLEBARINFOEX {
            cbSize: size_of::<TITLEBARINFOEX>() as u32,
            ..Default::default()
        };
        // SAFETY: a window of this test; `info` outlives the synchronous call.
        unsafe {
            SendMessageW(
                self.hwnd,
                WM_GETTITLEBARINFOEX,
                WPARAM(0),
                LPARAM(&mut info as *mut TITLEBARINFOEX as isize),
            )
        };
        info
    }

    /// A point on the caption, clear of the icon, the title's start and
    /// the buttons.
    pub fn caption_point(&self) -> POINT {
        let bar = self.title_bar();
        let minimize_button = bar.rgrect[2];
        let point = POINT {
            x: (bar.rcTitleBar.left + minimize_button.left) / 2,
            y: (bar.rcTitleBar.top + bar.rcTitleBar.bottom) / 2,
        };
        self.expect_at(point, Some(HTCAPTION), "caption");
        point
    }

    /// The middle of the maximize button.
    pub fn maximize_button(&self) -> POINT {
        let button = self.title_bar().rgrect[3];
        let point = POINT {
            x: (button.left + button.right) / 2,
            y: (button.top + button.bottom) / 2,
        };
        // No hit-test check here: a `WM_NCHITTEST` sent from another
        // thread answers with the classic, narrower button layout
        // (measured: maximize at x 724..757 while Windows draws it, and a
        // real click finds it, at 700..746, as reported above).
        self.expect_at(point, None, "maximize button");
        point
    }

    /// Panics unless `point` is on this window, uncovered, and (if
    /// `part` is given) the window says it is that part of it (a
    /// `WM_NCHITTEST` code).
    fn expect_at(&self, point: POINT, part: Option<u32>, what: &str) {
        // Screen x in the low word, y in the high word.
        let lparam = ((point.y as isize) << 16) | (point.x as isize & 0xFFFF);
        // SAFETY: a window of this test; plain queries.
        let (hit, on_top) = unsafe {
            (
                SendMessageW(self.hwnd, WM_NCHITTEST, WPARAM(0), LPARAM(lparam)).0,
                GetAncestor(WindowFromPoint(point), GA_ROOT) == self.hwnd,
            )
        };
        if part.is_some_and(|part| hit != part as isize) || !on_top {
            panic!(
                "{:?}: {what} at ({}, {}) hit-tests as {hit}, want {part:?}; uncovered: {on_top}",
                self.title, point.x, point.y
            );
        }
    }

    /// Moves and sizes the window, without activating it or changing
    /// its place in front or behind others.
    pub fn place(&self, x: i32, y: i32, width: i32, height: i32) {
        // SAFETY: a window of this test.
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND::default(),
                x,
                y,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
        .unwrap_or_else(|e| panic!("place {:?}: {e}", self.title));
    }

    /// The middle of the client area, on screen.
    pub fn client_middle(&self) -> POINT {
        let mut client = RECT::default();
        // SAFETY: a window of this test; `client` and `point` outlive the calls.
        unsafe {
            GetClientRect(self.hwnd, &mut client)
                .unwrap_or_else(|e| panic!("client rect of {:?}: {e}", self.title));
            let mut point = POINT {
                x: client.right / 2,
                y: client.bottom / 2,
            };
            let _ = ClientToScreen(self.hwnd, &mut point);
            point
        }
    }

    /// The edge of the window's monitor.
    pub fn monitor(&self) -> RECT {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: plain queries; `info` outlives the call.
        let found = unsafe {
            GetMonitorInfoW(
                MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST),
                &mut info,
            )
        };
        if !found.as_bool() {
            panic!("monitor of {:?}: not found", self.title);
        }
        info.rcMonitor
    }

    /// Panics unless this window has the keyboard focus, so keys sent
    /// next reach it.
    fn expect_focused(&self) {
        if foreground() != self.hwnd {
            panic!(
                "{:?} is not the foreground window (foreground: {})",
                self.title,
                foreground_text()
            );
        }
    }

    /// Brings the window to the foreground the way a user does: a left
    /// click on a part of its client area that nothing covers (the
    /// middle if it is free, else near a corner). The driver does not
    /// own the foreground, so `SetForegroundWindow` would be refused;
    /// real input is what lets the window take it.
    pub fn activate(&self) {
        let mut client = RECT::default();
        // SAFETY: a window of this test; `client` outlives the call.
        unsafe { GetClientRect(self.hwnd, &mut client) }
            .unwrap_or_else(|e| panic!("click {:?}: client rect: {e}", self.title));
        let (width, height, inset) = (client.right, client.bottom, 12);
        let spots = [
            (width / 2, height / 2),
            (inset, inset),
            (width - inset, inset),
            (inset, height - inset),
            (width - inset, height - inset),
        ];
        let on_screen = |(x, y): (i32, i32)| {
            let mut point = POINT { x, y };
            // SAFETY: a window of this test; `point` outlives the call.
            let _ = unsafe { ClientToScreen(self.hwnd, &mut point) };
            point
        };
        let uncovered = |point: &POINT| {
            // SAFETY: plain queries.
            unsafe { GetAncestor(WindowFromPoint(*point), GA_ROOT) == self.hwnd }
        };
        for _ in 0..3 {
            // The Start menu or its search can hold the foreground (seen
            // in the test VM: SearchHost over the window before any Win
            // press of the scenario), and a click then only reaches it.
            // Closed as a user does, with Esc; noted.
            if start_menu_open() {
                let held = foreground_text();
                chord(&[VK_ESCAPE]);
                let closed = wait_until(TIMEOUT, || !start_menu_open());
                note(format!(
                    "click {:?}: the Start menu or search held the foreground ({held}); Esc {}",
                    self.title,
                    if closed {
                        "closed it"
                    } else {
                        "did not close it"
                    }
                ));
            }
            // SAFETY: z-order change of a window of this test, no activation.
            let _ = unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
            let mut point = None;
            wait_until(TIMEOUT, || {
                point = spots.into_iter().map(on_screen).find(uncovered);
                point.is_some()
            });
            let Some(point) = point else {
                continue;
            };
            // SAFETY: plain input call.
            unsafe { SetCursorPos(point.x, point.y) }
                .unwrap_or_else(|e| panic!("click {:?}: move cursor: {e}", self.title));
            send(
                &[mouse(MOUSEEVENTF_LEFTDOWN), mouse(MOUSEEVENTF_LEFTUP)],
                "click",
            );
            if wait_until(TIMEOUT, || foreground() == self.hwnd) {
                return;
            }
        }
        // SAFETY: plain query.
        let covering = unsafe { GetAncestor(WindowFromPoint(on_screen(spots[0])), GA_ROOT) };
        panic!(
            "click {:?} ({:#x}): not the foreground window after 3 clicks (foreground: {}, over its middle: {:#x} {:?})",
            self.title,
            self.hwnd.0 as usize,
            foreground_text(),
            covering.0 as usize,
            class_name(covering)
        );
    }

    // How a user maximizes and restores, with real input.

    pub fn win_up(&self) {
        self.expect_focused();
        chord(&[VK_LWIN, VK_UP]);
    }

    /// Win+Up with Win kept down for `hold` after Up is let go.
    pub fn win_up_holding_win(&self, hold: Duration) {
        self.expect_focused();
        send(
            &[key(VK_LWIN, false), key(VK_UP, false), key(VK_UP, true)],
            "keys",
        );
        thread::sleep(hold);
        send(&[key(VK_LWIN, true)], "keys");
    }

    pub fn win_down(&self) {
        self.expect_focused();
        chord(&[VK_LWIN, VK_DOWN]);
    }

    pub fn double_click_title(&self) {
        double_click_at(self.caption_point());
    }

    pub fn click_maximize_button(&self) {
        click_at(self.maximize_button());
    }

    /// Drags the caption to the very top edge of the monitor, well left
    /// of the middle where Windows 11 offers its snap layouts.
    pub fn drag_to_top(&self) {
        let monitor = self.monitor();
        let top = POINT {
            x: monitor.left + (monitor.right - monitor.left) / 5,
            y: monitor.top,
        };
        drag(self.caption_point(), top);
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        // Like `close`, but never panics: this may run while unwinding.
        if let Some(owner) = self.owner.take() {
            // SAFETY: posting to a window of this test.
            let _ = unsafe { PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            owner.wait();
        }
    }
}

/// A copy of the driver named `file_name` (such as `Excluded App.EXE`),
/// for a helper window whose program has another name. Made once per run,
/// under the driver's scratch folder.
pub fn renamed_driver(file_name: &str) -> std::path::PathBuf {
    let folder = crate::driver::scratch().join("helpers");
    let copy = folder.join(file_name);
    if !copy.is_file() {
        let own = std::env::current_exe().unwrap_or_else(|e| panic!("own exe: {e}"));
        std::fs::create_dir_all(&folder)
            .unwrap_or_else(|e| panic!("create {}: {e}", folder.display()));
        std::fs::copy(&own, &copy)
            .unwrap_or_else(|e| panic!("copy the driver to {}: {e}", copy.display()));
    }
    copy
}

/// What a `--window` helper does besides showing its window.
#[derive(Debug, Default)]
pub struct HelperFlags {
    /// `--show-maximized`: shows the window maximized from the start.
    pub show_maximized: bool,
    /// `--maximize-after-ms <n>`: the window asks for the foreground
    /// itself as it shows, as a program the user just started has it; once
    /// it first has it, the program maximizes it itself `n` ms later, as an
    /// app putting back the state it remembered. It says when that was
    /// done (see [`TestWindow::maximized_after`]).
    pub maximize_after: Option<Duration>,
    /// `--fullscreen-toggle`: F11 switches the window to fullscreen and
    /// back (see [`toggle_fullscreen`]).
    pub fullscreen_toggle: bool,
    /// `--self-activate`: for a helper the driver can neither click nor
    /// close (one running elevated: Windows keeps a program that is not
    /// from sending it input or messages). The window takes the foreground
    /// itself, as soon as it shows, and closes itself [`SELF_CLOSE_AFTER`]
    /// after it opened.
    pub self_activate: bool,
}

/// `--maximize-after-ms`, in this helper process (0: not given).
static MAXIMIZE_AFTER_MS: AtomicU64 = AtomicU64::new(0);
/// With `--maximize-after-ms`: when the helper began to show its window
/// (see [`SHOWING`]).
static SHOWN: OnceLock<Instant> = OnceLock::new();
/// The window property in which a `--maximize-after-ms` helper says how
/// long after it began to show its window the maximize was done, in µs
/// plus 1 (see [`TestWindow::maximized_after`]).
const MAXIMIZED_AFTER_PROP: PCWSTR = w!("e2e-maximized-after-us");
/// `--fullscreen-toggle`, in this helper process.
static FULLSCREEN_TOGGLE: AtomicBool = AtomicBool::new(false);
/// The helper's timers on its window: waiting for the foreground, then
/// the maximize; with `--self-activate`, taking the foreground, then
/// closing.
const FOREGROUND_TIMER: usize = 1;
const MAXIMIZE_TIMER: usize = 2;
const SELF_ACTIVATE_TIMER: usize = 3;
const SELF_CLOSE_TIMER: usize = 4;
/// How long a `--self-activate` helper's window stays open.
pub const SELF_CLOSE_AFTER: Duration = Duration::from_secs(10);
/// How often a `--self-activate` helper asks for the foreground until it
/// has it.
const SELF_ACTIVATE_EVERY: Duration = Duration::from_millis(50);
/// Sent to a test window: its thread restores it and maximizes it again
/// (see [`TestWindow::restore_and_maximize`]); the result is how long both
/// steps took, in µs, in the high 32 bits, and how long it was restored,
/// in µs, in the low 32 bits.
const RESTORE_AND_MAXIMIZE: u32 = WM_APP + 1;
/// Posted to a test window: its thread maximizes it and destroys it
/// `wParam` µs later (see [`TestWindow::maximize_then_destroy`]).
const MAXIMIZE_THEN_DESTROY: u32 = WM_APP + 2;

/// What [`TestWindow::restore_and_maximize`] measured on the window's own
/// thread.
#[derive(Debug, Clone, Copy)]
pub struct RestoreAndMaximize {
    /// How long the window was restored: from the `WM_SIZE` that said it
    /// was restored to the one that said it was maximized again. Windows
    /// sends each from inside the `ShowWindow` call that changes the state,
    /// in the `SetWindowPos` step that moves the window (the move wingspan
    /// hears of); the time each call spends before and after that step
    /// does not count. If either
    /// `WM_SIZE` did not come, all of [`RestoreAndMaximize::took`].
    pub restored: Duration,
    /// From before the restore to after the maximize.
    pub took: Duration,
}

thread_local! {
    /// When [`create_window`] on this thread last began to show a window.
    static SHOWING: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    /// When this thread's test window last got `WM_SIZE` saying it is
    /// restored, and saying it is maximized.
    static SIZED: std::cell::Cell<(Option<Instant>, Option<Instant>)> =
        const { std::cell::Cell::new((None, None)) };
}
/// How long [`TestWindow::restore_and_maximize`] leaves the window
/// restored: longer than wingspan takes to see a restore and decide on it
/// (1 to 8 ms in the test VM), so a second look without a pause would
/// still find it restored; well short of
/// [`wingspan::watch::RESTORE_SETTLE`]. Waited with [`spin_for`].
const RESTORED_PAUSE: Duration = Duration::from_millis(30);

/// The longest `--maximize-after-ms` delay a helper waits with
/// [`spin_for`] (see [`maximize_soon`]); a longer one, whose timing does
/// not matter, uses a timer.
const SPIN_UP_TO: Duration = Duration::from_millis(500);

/// Waits `pause` on this thread without a timed sleep, spinning on the
/// clock. Measured in the test VM: a thread woken from a 30 ms sleep ran
/// again 31 to 185 ms later (timers alike), so a sleep cannot keep two of
/// a set-up's steps within wingspan's limits. The VM has four processors;
/// spinning one for a moment holds nothing up.
fn spin_for(pause: Duration) {
    let until = Instant::now() + pause;
    while Instant::now() < until {
        std::hint::spin_loop();
    }
}

/// A `--maximize-after-ms` helper whose delay is short (the window opening
/// maximized within wingspan's grace): right after its window shows, the
/// program asks for the foreground until it has it (at most [`TIMEOUT`]),
/// waits `after`, maximizes the window and says when (see
/// [`TestWindow::maximized_after`]), all before its message pump starts,
/// with no timer (see [`spin_for`]).
fn maximize_soon(hwnd: HWND, after: Duration) {
    let asking = Instant::now();
    while !take_foreground(hwnd) && asking.elapsed() < TIMEOUT {
        spin_for(Duration::from_millis(5));
    }
    spin_for(after);
    // SAFETY: a call on this thread's own window.
    let _ = unsafe { ShowWindow(hwnd, SW_MAXIMIZE) };
    say_maximized(hwnd);
}

/// A `--maximize-after-ms` helper just maximized its window: says how
/// long after it began to show it (see [`TestWindow::maximized_after`]).
fn say_maximized(hwnd: HWND) {
    if let Some(shown) = SHOWN.get() {
        let us = shown.elapsed().as_micros() as usize;
        // SAFETY: a property of this thread's own window; the value is a
        // number, not a handle.
        let _ = unsafe { SetPropW(hwnd, MAXIMIZED_AFTER_PROP, HANDLE((us + 1) as *mut _)) };
    }
}

/// `--window <title> [flags]`: hosts one test window until it is closed.
pub fn host_window(title: &str, flags: &HelperFlags) -> i32 {
    FULLSCREEN_TOGGLE.store(flags.fullscreen_toggle, Ordering::Relaxed);
    let show = if flags.show_maximized {
        SW_SHOWMAXIMIZED
    } else {
        SW_SHOWNORMAL
    };
    match create_window(title, show) {
        Ok(hwnd) => {
            if let Some(after) = flags.maximize_after {
                if let Some(showing) = SHOWING.get() {
                    let _ = SHOWN.set(showing);
                }
                if after <= SPIN_UP_TO {
                    maximize_soon(hwnd, after);
                } else {
                    MAXIMIZE_AFTER_MS.store(after.as_millis().max(1) as u64, Ordering::Relaxed);
                    // As a program the user just started: it asks for the
                    // foreground itself, at once, and again on the timer
                    // until it has it.
                    take_foreground(hwnd);
                    // SAFETY: a window of this thread; WM_TIMER comes through its pump.
                    unsafe { SetTimer(hwnd, FOREGROUND_TIMER, 10, None) };
                }
            }
            if flags.self_activate {
                take_foreground(hwnd);
                // SAFETY: as above.
                unsafe {
                    SetTimer(
                        hwnd,
                        SELF_ACTIVATE_TIMER,
                        SELF_ACTIVATE_EVERY.as_millis() as u32,
                        None,
                    );
                    SetTimer(
                        hwnd,
                        SELF_CLOSE_TIMER,
                        SELF_CLOSE_AFTER.as_millis() as u32,
                        None,
                    );
                }
            }
            pump_messages();
            0
        }
        Err(e) => {
            println!("e2e --window: {e}");
            1
        }
    }
}

/// A `--self-activate` helper asks for the foreground for its window, as
/// wingspan does after a switch: Windows grants it to the program that sent
/// the last input, so an empty mouse event (no movement, no button) goes
/// first. Returns whether the window has it now.
fn take_foreground(hwnd: HWND) -> bool {
    // SAFETY: plain calls on this thread's own window; a refusal changes
    // nothing.
    unsafe {
        if GetForegroundWindow() == hwnd {
            return true;
        }
        let empty = INPUT {
            r#type: INPUT_MOUSE,
            ..Default::default()
        };
        SendInput(&[empty], size_of::<INPUT>() as i32);
        SetForegroundWindow(hwnd).as_bool()
    }
}

/// While a `--fullscreen-toggle` helper's window is fullscreen: its style,
/// its rectangle, and whether it was maximized, before it went.
static BEFORE_FULLSCREEN: Mutex<Option<(isize, RECT, bool)>> = Mutex::new(None);

/// F11 in a `--fullscreen-toggle` helper: the window goes fullscreen and
/// back, dropping its caption and frame while fullscreen (it keeps its
/// maximize box, so wingspan still looks after it: what is tested is the
/// decision, not which windows count). Two ways, by the window's state:
///
/// - Maximized, as a browser does it: restored, caption and frame dropped,
///   sized to the whole monitor, so it is fullscreen and not maximized
///   (rule 5 is then all that keeps a tracked window on its own desktop).
///   F11 again puts style and restored rectangle back, then maximizes it.
/// - Restored: maximized as a popup, which Windows sizes to the whole
///   monitor, so Windows reports it maximized too. F11 again restores it
///   and puts its style back.
fn toggle_fullscreen(hwnd: HWND) {
    let saved = BEFORE_FULLSCREEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    // SAFETY: calls on this thread's own window; `rect` and `info` outlive them.
    unsafe {
        match saved {
            None => {
                let zoomed = IsZoomed(hwnd).as_bool();
                let mut info = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info)
                    .as_bool()
                {
                    return;
                }
                if zoomed {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                // The style and rectangle of the restored window.
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                let mut rect = RECT::default();
                if GetWindowRect(hwnd, &mut rect).is_err() {
                    return;
                }
                *BEFORE_FULLSCREEN
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some((style, rect, zoomed));
                if zoomed {
                    let full = style as u32 & !(WS_CAPTION.0 | WS_THICKFRAME.0);
                    SetWindowLongPtrW(hwnd, GWL_STYLE, full as isize);
                    let m = info.rcMonitor;
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        m.left,
                        m.top,
                        m.right - m.left,
                        m.bottom - m.top,
                        SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOOWNERZORDER,
                    );
                } else {
                    let full =
                        (style as u32 & !WS_OVERLAPPEDWINDOW.0) | WS_POPUP.0 | WS_MAXIMIZEBOX.0;
                    SetWindowLongPtrW(hwnd, GWL_STYLE, full as isize);
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
            }
            Some((style, rect, zoomed)) => {
                if zoomed {
                    SetWindowLongPtrW(hwnd, GWL_STYLE, style);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOOWNERZORDER,
                    );
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                } else {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    SetWindowLongPtrW(hwnd, GWL_STYLE, style);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE
                            | SWP_NOSIZE
                            | SWP_NOZORDER
                            | SWP_NOOWNERZORDER
                            | SWP_FRAMECHANGED,
                    );
                }
            }
        }
    }
}

/// Creates and shows (with `show`) a test window on the calling thread.
/// Each new one opens a little lower and to the right of the last, so
/// they are told apart on screen.
fn create_window(title: &str, show: SHOW_WINDOW_CMD) -> Result<HWND, String> {
    create_window_of(TEST_CLASS, title, show)
}

/// [`create_window`] with the window class `class` (a static name),
/// registered on first use.
fn create_window_of(class: PCWSTR, title: &str, show: SHOW_WINDOW_CMD) -> Result<HWND, String> {
    static OFFSET: AtomicI32 = AtomicI32::new(0);
    // SAFETY: static class name; `test_window_proc` matches WNDPROC.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
        // Registered again for every window: a class that exists already
        // just fails.
        let registration = WNDCLASSW {
            lpfnWndProc: Some(test_window_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut _),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&registration);
        let step = OFFSET.fetch_add(1, Ordering::Relaxed) % 8;
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            &HSTRING::from(title),
            WS_OVERLAPPEDWINDOW,
            160 + 40 * step,
            120 + 30 * step,
            640,
            420,
            HWND::default(),
            None,
            instance,
            None,
        )
        .map_err(|e| format!("create window: {e}"))?;
        SHOWING.set(Some(Instant::now()));
        let _ = ShowWindow(hwnd, show);
        Ok(hwnd)
    }
}

pub fn pump_messages() {
    let mut msg = MSG::default();
    // SAFETY: `msg` outlives each call; 0 is WM_QUIT, -1 an error.
    while unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

extern "system" fn test_window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_DESTROY {
        // SAFETY: plain calls on the window's own thread; removing a
        // property that is not there does nothing.
        unsafe {
            let _ = RemovePropW(hwnd, MAXIMIZED_AFTER_PROP);
            PostQuitMessage(0);
        }
        return LRESULT(0);
    }
    if msg == WM_KEYDOWN
        && wparam.0 == usize::from(VK_F11.0)
        && FULLSCREEN_TOGGLE.load(Ordering::Relaxed)
    {
        toggle_fullscreen(hwnd);
        return LRESULT(0);
    }
    if msg == WM_SIZE {
        let now = Instant::now();
        SIZED.with(|sized| {
            let (restored, maximized) = sized.get();
            match wparam.0 as u32 {
                SIZE_RESTORED => sized.set((Some(now), maximized)),
                SIZE_MAXIMIZED => sized.set((restored, Some(now))),
                _ => {}
            }
        });
    }
    if msg == RESTORE_AND_MAXIMIZE {
        SIZED.set((None, None));
        let started = Instant::now();
        // SAFETY: calls on this thread's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            spin_for(RESTORED_PAUSE);
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }
        let took = started.elapsed();
        let restored = match SIZED.get() {
            (Some(restored), Some(maximized)) if maximized >= restored => maximized - restored,
            _ => took,
        };
        let us = |d: Duration| {
            u64::try_from(d.as_micros())
                .unwrap_or(u64::MAX)
                .min(0xFFFF_FFFF)
        };
        return LRESULT(((us(took) << 32) | us(restored)) as isize);
    }
    if msg == MAXIMIZE_THEN_DESTROY {
        // SAFETY: calls on this thread's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            spin_for(Duration::from_micros(wparam.0 as u64));
            let _ = DestroyWindow(hwnd);
        }
        return LRESULT(0);
    }
    if msg == WM_TIMER {
        // SAFETY: timers of this window, set on its own thread.
        unsafe {
            match wparam.0 {
                FOREGROUND_TIMER if take_foreground(hwnd) => {
                    let _ = KillTimer(hwnd, FOREGROUND_TIMER);
                    let ms = MAXIMIZE_AFTER_MS.load(Ordering::Relaxed) as u32;
                    SetTimer(hwnd, MAXIMIZE_TIMER, ms, None);
                }
                MAXIMIZE_TIMER => {
                    let _ = KillTimer(hwnd, MAXIMIZE_TIMER);
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                    say_maximized(hwnd);
                }
                SELF_ACTIVATE_TIMER => {
                    if take_foreground(hwnd) {
                        let _ = KillTimer(hwnd, SELF_ACTIVATE_TIMER);
                    }
                }
                SELF_CLOSE_TIMER => {
                    let _ = KillTimer(hwnd, SELF_CLOSE_TIMER);
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
        }
        return LRESULT(0);
    }
    // SAFETY: default handling, including WM_CLOSE -> DestroyWindow.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
