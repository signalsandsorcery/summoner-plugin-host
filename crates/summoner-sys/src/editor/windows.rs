//! The plugin editor windows on Windows: one top-level window per editor, created and pumped on the thread that loads
//! the [`Editor`] (the child's message thread, the plugin controller's thread), with `windows-sys` directly: no
//! library of its own to load, so [`dylib_path`] is empty and [`Editor::load_from`] ignores its path.
//!
//! - A window is always on top (`WS_EX_TOPMOST`), like the macOS floating window, and owned by no other window.
//! - The close button only records the request ([`Editor::take_close`]): the window stays until the host has removed
//!   the plugin's view and calls [`Editor::close`], the same ordered close as macOS.
//! - A user resize asks the plugin first (the resize hook's phase 0 on `WM_SIZING`), then tells it (phase 1 on each
//!   `WM_SIZE`). The system resizes a window with no `WM_SIZING` too (snapped to a half of the screen, stretched to its
//!   height, by a window manager): the plugin is asked then as well, and the window takes the size it allows. A plugin's
//!   own resize goes through [`Editor::set_size_fn`].
//! - Modal loops (the window move/size loop, a plugin's popup menu, a dialog) run their own message loop, so the
//!   host's op loop waits while one runs, as on macOS: no op runs inside one (that would re-enter a plugin's code from
//!   inside its own call), and the host's status record names the plugin while the wait lasts.
//! - [`Editor::load_from`] refuses, with the reason, a process with no interactive desktop (a service, session 0) and
//!   one whose job forbids what a window needs (other processes' window handles, desktops, global atoms).
//! - A hand's presses, wheel and key events are counted by a message hook on this one thread
//!   ([`Editor::set_hand`]), so also those a plugin takes from the queue in a mouse loop or a menu of its own. No other
//!   thread or process is hooked.
//! - The process stays DPI-unaware: the system scales an editor's pixels on a high-DPI display.
//!
//! Main thread only: [`Editor`] is neither `Send` nor `Sync`, and every window belongs to the thread that loaded it.
use super::Hand;
use std::cell::{Cell, RefCell};
use std::ffi::{c_int, c_void};
use std::marker::PhantomData;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{COLOR_WINDOW, MapWindowPoints};
use windows_sys::Win32::System::JobObjects::{
    IsProcessInJob, JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_GLOBALATOMS,
    JOB_OBJECT_UILIMIT_HANDLES, JOBOBJECT_BASIC_UI_RESTRICTIONS, JobObjectBasicUIRestrictions,
    QueryInformationJobObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::StationsAndDesktops::{
    GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse as kb;
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

/// Whether this platform's windows count a hand's events ([`Editor::set_hand`]).
pub const COUNTS_HANDS: bool = true;

/// A user-resize hook, as the window calls it: phase 0 asks (it may change `*w`, `*h`; nonzero allows), phase 1 tells.
pub type ResizeHook =
    unsafe extern "C" fn(ctx: *mut c_void, phase: c_int, w: *mut f64, h: *mut f64) -> c_int;

/// The window class's name (UTF-16, NUL-terminated).
const CLASS: &[u16] = &[
    b'S' as u16,
    b'u' as u16,
    b'm' as u16,
    b'm' as u16,
    b'o' as u16,
    b'n' as u16,
    b'e' as u16,
    b'r' as u16,
    b'E' as u16,
    b'd' as u16,
    b'i' as u16,
    b't' as u16,
    b'o' as u16,
    b'r' as u16,
    0,
];

/// The registered class's atom (registered once per process, by the first [`Editor::load_from`]).
static ATOM: OnceLock<Result<u16, u32>> = OnceLock::new();

thread_local! {
    /// This thread's open windows.
    static COUNT: Cell<u32> = const { Cell::new(0) };
    /// Whether windows are activated (brought to the foreground) when shown.
    static ACTIVATE: Cell<bool> = const { Cell::new(true) };
    /// The state the last WM_NCCREATE took (so a failed create knows whether its box was handed over).
    static TAKEN: Cell<*const c_void> = const { Cell::new(std::ptr::null()) };
    /// This thread's message hook, there while an editor window is open (null: none).
    static HOOK: Cell<wm::HHOOK> = const { Cell::new(std::ptr::null_mut()) };
    /// The editor window a hand used last: a press in a window of the plugin's own that belongs to none is this one's.
    static LAST: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
}

/// One window's state, owned by the window (`GWLP_USERDATA`; freed at `WM_NCDESTROY`).
struct State {
    close_asked: Cell<bool>,
    took_input: Cell<bool>,
    /// The client size the plugin allowed for the frame the user drags (the last `WM_SIZING`).
    asked: Cell<(i32, i32)>,
    /// The host's own call sets the size: the plugin is told by the host, not from here.
    by_host: Cell<bool>,
    /// The client size last seen (a restored window's size is no new one).
    size: Cell<(i32, i32)>,
    hook: Cell<Option<(ResizeHook, usize)>>,
    hand: RefCell<Option<Arc<Hand>>>,
}

/// The window library: nothing to load on Windows (the backend is in this crate). Main thread only.
pub struct Editor {
    _main_thread_only: PhantomData<*const Cell<()>>,
}

/// One editor window. Closed by [`Editor::close`]; dropping it without closing leaks the window (never freed twice).
#[derive(Debug)]
pub struct Window(HWND);

impl Window {
    /// The window itself (an `HWND`): a plugin's view attaches to its client area; valid while the window is open.
    pub fn content_view(&self, _ed: &Editor) -> usize {
        self.0 as usize
    }

    /// The window's handle, as the size functions take it.
    pub fn handle(&self) -> usize {
        self.0 as usize
    }
}

/// Why an editor call failed.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The window class could not be registered (the Win32 error).
    Load(String),
    /// A window call failed (the Win32 error, or -1).
    Failed(i32),
    /// Not on this platform (an AU window).
    Unsupported,
}

/// There is no editor library on Windows: an empty path, which [`Editor::load_from`] ignores.
pub fn dylib_path() -> Result<String, Error> {
    Ok(String::new())
}

fn last_error() -> Error {
    // SAFETY: GetLastError has no preconditions.
    Error::Failed(unsafe { GetLastError() } as i32)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A window station's flags (`None`: they could not be read): an editor needs a visible one, an interactive desktop.
fn station_refusal(flags: Option<u32>) -> Result<(), Error> {
    match flags {
        None => Err(Error::Load(
            "no interactive desktop: this process's window station could not be read".into(),
        )),
        Some(f) if f & wm::WSF_VISIBLE as u32 == 0 && !cfg!(mutant_editor_desktop_unchecked) => Err(Error::Load(
            "no interactive desktop: this process's window station is not visible (a service, or session 0)".into(),
        )),
        Some(_) => Ok(()),
    }
}

/// The job UI limits that stop an editor window: other processes' window handles (the desktop's, the foreground
/// window's), desktops, and global atoms (window classes, clipboard formats, drag and drop).
const BLOCKING: [(u32, &str); 3] = [
    (JOB_OBJECT_UILIMIT_HANDLES, "HANDLES"),
    (JOB_OBJECT_UILIMIT_DESKTOP, "DESKTOP"),
    (JOB_OBJECT_UILIMIT_GLOBALATOMS, "GLOBALATOMS"),
];

/// A job's UI limits: refused, each blocking one named, if any of [`BLOCKING`] is set.
fn ui_limit_refusal(limits: u32) -> Result<(), Error> {
    let named: Vec<&str> = BLOCKING
        .iter()
        .filter(|(bit, _)| limits & bit != 0)
        .map(|(_, name)| *name)
        .collect();
    if named.is_empty() || cfg!(mutant_editor_ui_limits_ignored) {
        Ok(())
    } else {
        Err(Error::Load(format!(
            "this process's job forbids editor windows: JOB_OBJECT_UILIMIT_{}",
            named.join(", JOB_OBJECT_UILIMIT_")
        )))
    }
}

/// This process can show editor windows: an interactive desktop, and no job UI limit that stops them.
fn desktop_check() -> Result<(), Error> {
    // SAFETY: an all-zero USEROBJECTFLAGS is valid; it and `needed` are this function's own, of the sizes passed; the
    // process's window station handle is not closed (it is the process's, not a new one).
    let flags = unsafe {
        let mut f: USEROBJECTFLAGS = std::mem::zeroed();
        let mut needed = 0u32;
        let station = GetProcessWindowStation();
        (!station.is_null()
            && GetUserObjectInformationW(
                station,
                UOI_FLAGS,
                (&mut f as *mut USEROBJECTFLAGS).cast(),
                size_of::<USEROBJECTFLAGS>() as u32,
                &mut needed,
            ) != 0)
            .then_some(f.dwFlags)
    };
    station_refusal(flags)?;
    let mut in_job = 0;
    // SAFETY: this process's pseudo-handle; a null job asks about any job; `in_job` is this function's own.
    if unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) } == 0 {
        return Err(Error::Load(format!(
            "this process's job could not be read: {:?}",
            last_error()
        )));
    }
    if in_job == 0 {
        return Ok(());
    }
    let mut r = JOBOBJECT_BASIC_UI_RESTRICTIONS {
        UIRestrictionsClass: 0,
    };
    // SAFETY: a null job is this process's job; a live structure of the class's size, this function's own.
    let read = unsafe {
        QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectBasicUIRestrictions,
            (&mut r as *mut JOBOBJECT_BASIC_UI_RESTRICTIONS).cast(),
            size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
            std::ptr::null_mut(),
        )
    };
    if read == 0 {
        return Err(Error::Load(format!(
            "this process's job UI limits could not be read: {:?}",
            last_error()
        )));
    }
    ui_limit_refusal(r.UIRestrictionsClass)
}

/// Whether `hwnd` is a live window of this class.
fn is_ours(hwnd: HWND) -> bool {
    let Some(Ok(atom)) = ATOM.get() else {
        return false;
    };
    // SAFETY: IsWindow and GetClassLongPtrW accept any handle value; a stale or foreign handle answers 0 / another atom.
    !hwnd.is_null()
        && unsafe { wm::IsWindow(hwnd) } != 0
        && unsafe { wm::GetClassLongPtrW(hwnd, wm::GCW_ATOM) } == *atom as usize
}

/// The state of one of this class's windows (`is_ours` checked by the caller, or inside its window procedure).
fn state<'a>(hwnd: HWND) -> Option<&'a State> {
    // SAFETY: GWLP_USERDATA of this class's window holds its `State` (set at WM_NCCREATE, null after WM_NCDESTROY);
    // windows and their state live on this thread only, so no other thread frees it while the reference is used.
    let p = unsafe { wm::GetWindowLongPtrW(hwnd, wm::GWLP_USERDATA) } as *const State;
    // SAFETY: as above: null, or this window's live state.
    unsafe { p.as_ref() }
}

/// The frame around a client area: (left + right, top + bottom), for the window's styles.
fn frame(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: plain reads of a window's styles, and a RECT this function owns.
    unsafe {
        let style = wm::GetWindowLongW(hwnd, wm::GWL_STYLE) as u32;
        let ex = wm::GetWindowLongW(hwnd, wm::GWL_EXSTYLE) as u32;
        wm::AdjustWindowRectEx(&mut r, style, 0, ex);
    }
    (r.right - r.left, r.bottom - r.top)
}

fn client_size(hwnd: HWND) -> Option<(f64, f64)> {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: a RECT this function owns; a stale handle fails.
    (unsafe { wm::GetClientRect(hwnd, &mut r) } != 0)
        .then(|| (f64::from(r.right - r.left), f64::from(r.bottom - r.top)))
}

fn set_client_size(hwnd: HWND, w: f64, h: f64) -> bool {
    let (fw, fh) = frame(hwnd);
    let (w, h) = (w.round() as i32, h.round() as i32);
    if let Some(st) = state(hwnd) {
        st.by_host.set(true);
    }
    // SAFETY: SetWindowPos on a window of this thread; size only. Its WM_SIZE is handled before it returns.
    let done = unsafe {
        wm::SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            w.max(1) + fw,
            h.max(1) + fh,
            wm::SWP_NOMOVE | wm::SWP_NOZORDER | wm::SWP_NOACTIVATE,
        ) != 0
    };
    if let Some(st) = state(hwnd) {
        st.by_host.set(false);
    }
    done
}

/// The window's set-size function, as a plugin's resize request reaches it: `window` is [`Window::handle`].
unsafe extern "C" fn set_size_c(window: *mut c_void, w: f64, h: f64) -> c_int {
    let hwnd = window as HWND;
    if !is_ours(hwnd) || !w.is_finite() || !h.is_finite() {
        return -1;
    }
    if set_client_size(hwnd, w, h) { 0 } else { -1 }
}

/// The window's get-size function (its client area).
unsafe extern "C" fn get_size_c(window: *mut c_void, w: *mut f64, h: *mut f64) -> c_int {
    let hwnd = window as HWND;
    if !is_ours(hwnd) || w.is_null() || h.is_null() {
        return -1;
    }
    match client_size(hwnd) {
        Some((cw, ch)) => {
            // SAFETY: both pointers checked non-null; the caller passes two writable doubles.
            unsafe {
                *w = cw;
                *h = ch;
            }
            0
        }
        None => -1,
    }
}

/// A user resize in progress: the hook asks (phase 0) for the client size the dragged frame gives, and the frame is
/// set to what it allows (the edges held still stay put).
fn sizing(hwnd: HWND, st: &State, edge: u32, r: &mut RECT) {
    let Some((hook, ctx)) = st.hook.get() else {
        return;
    };
    let (fw, fh) = frame(hwnd);
    let mut w = f64::from(r.right - r.left - fw);
    let mut h = f64::from(r.bottom - r.top - fh);
    // SAFETY: the hook and its context were set together by the host and stay valid while the window has them;
    // w and h are this function's own doubles.
    let allowed = unsafe { hook(ctx as *mut c_void, 0, &mut w, &mut h) } != 0;
    let (w, h) = if allowed && w.is_finite() && h.is_finite() {
        st.asked.set((w.round() as i32, h.round() as i32));
        (w.round() as i32 + fw, h.round() as i32 + fh)
    } else {
        // Not allowed: the frame keeps its current size.
        let mut now = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: a RECT this function owns.
        unsafe { wm::GetWindowRect(hwnd, &mut now) };
        (now.right - now.left, now.bottom - now.top)
    };
    if matches!(edge, wm::WMSZ_LEFT | wm::WMSZ_TOPLEFT | wm::WMSZ_BOTTOMLEFT) {
        r.left = r.right - w;
    } else {
        r.right = r.left + w;
    }
    if matches!(edge, wm::WMSZ_TOP | wm::WMSZ_TOPLEFT | wm::WMSZ_TOPRIGHT) {
        r.top = r.bottom - h;
    } else {
        r.bottom = r.top + h;
    }
}

/// The window has a new client size that neither the host nor the plugin set: the plugin is told (phase 1). A size
/// that is not the dragged frame's is one nobody has asked it about (phase 0), so it is asked first, and the window
/// takes the size it allows. Mutation `mutant_editor_snap_untold`: only a dragged frame's sizes are told.
fn resized(hwnd: HWND, st: &State, now: (i32, i32)) {
    let Some((hook, ctx)) = st.hook.get() else {
        return;
    };
    let (mut w, mut h) = (f64::from(now.0), f64::from(now.1));
    if st.asked.get() != now {
        if cfg!(mutant_editor_snap_untold) {
            return;
        }
        // SAFETY: as in `sizing`: the host's hook and context; this function's own doubles.
        let allowed = unsafe { hook(ctx as *mut c_void, 0, &mut w, &mut h) } != 0;
        if !allowed || !w.is_finite() || !h.is_finite() {
            return;
        }
        if (w.round() as i32, h.round() as i32) != now {
            set_client_size(hwnd, w, h);
        }
    }
    // SAFETY: as above.
    unsafe { hook(ctx as *mut c_void, 1, &mut w, &mut h) };
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        wm::WM_NCCREATE => {
            // SAFETY: WM_NCCREATE's lParam is the CREATESTRUCTW whose lpCreateParams is the `State` `open` boxed.
            unsafe {
                let cs = lp as *const wm::CREATESTRUCTW;
                wm::SetWindowLongPtrW(hwnd, wm::GWLP_USERDATA, (*cs).lpCreateParams as isize);
                TAKEN.with(|t| t.set((*cs).lpCreateParams));
            }
            COUNT.with(|c| c.set(c.get() + 1));
        }
        wm::WM_NCDESTROY => {
            // SAFETY: this window's state, boxed by `open`; taken out here once, as the window ends.
            unsafe {
                let p = wm::SetWindowLongPtrW(hwnd, wm::GWLP_USERDATA, 0) as *mut State;
                if !p.is_null() {
                    drop(Box::from_raw(p));
                    COUNT.with(|c| c.set(c.get().saturating_sub(1)));
                }
            }
            if LAST.with(Cell::get) == hwnd {
                LAST.with(|l| l.set(std::ptr::null_mut()));
            }
            if COUNT.with(Cell::get) == 0 {
                let h = HOOK.with(|h| h.replace(std::ptr::null_mut()));
                if !h.is_null() {
                    // SAFETY: this thread's own hook, removed once.
                    unsafe { wm::UnhookWindowsHookEx(h) };
                }
            }
        }
        wm::WM_CLOSE => {
            // Recorded, never passed on: the host closes the view first, then the window.
            if let Some(st) = state(hwnd) {
                st.close_asked.set(true);
            }
            return 0;
        }
        wm::WM_SIZING => {
            if let Some(st) = state(hwnd) {
                // SAFETY: WM_SIZING's lParam is the dragged frame's RECT, writable for this message.
                if let Some(r) = unsafe { (lp as *mut RECT).as_mut() } {
                    sizing(hwnd, st, wp as u32, r);
                }
            }
            return 1;
        }
        wm::WM_SIZE => {
            if wp as u32 != wm::SIZE_MINIMIZED
                && let Some(st) = state(hwnd)
            {
                let now = ((lp & 0xFFFF) as i32, ((lp >> 16) & 0xFFFF) as i32);
                if st.size.replace(now) != now && !st.by_host.get() {
                    resized(hwnd, st, now);
                }
            }
        }
        _ => {}
    }
    // SAFETY: the default procedure for every message not handled above.
    unsafe { wm::DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Whether a message is the user's mouse button, wheel or key input (pointer moves are not).
fn is_input(msg: u32) -> bool {
    (wm::WM_KEYFIRST..=wm::WM_KEYLAST).contains(&msg)
        || (wm::WM_LBUTTONDOWN..=wm::WM_MOUSELAST).contains(&msg)
}

/// What a message is of a hand: a mouse press (`Some(true)`; the second one of a double click is one too), a turn of the
/// wheel or a key (`Some(false)`), else nothing. A modifier key alone is nothing: it is held for a mouse turn.
fn of_a_hand(msg: u32, wp: WPARAM) -> Option<bool> {
    match msg {
        wm::WM_LBUTTONDOWN
        | wm::WM_LBUTTONDBLCLK
        | wm::WM_RBUTTONDOWN
        | wm::WM_RBUTTONDBLCLK
        | wm::WM_MBUTTONDOWN
        | wm::WM_MBUTTONDBLCLK
        | wm::WM_XBUTTONDOWN
        | wm::WM_XBUTTONDBLCLK => Some(true),
        wm::WM_NCLBUTTONDOWN if cfg!(mutant_hand_counts_the_frame) => Some(true),
        wm::WM_MOUSEWHEEL | wm::WM_MOUSEHWHEEL => Some(false),
        wm::WM_KEYDOWN | wm::WM_SYSKEYDOWN => (!matches!(
            wp as u16,
            kb::VK_SHIFT
                | kb::VK_CONTROL
                | kb::VK_MENU
                | kb::VK_LWIN
                | kb::VK_RWIN
                | kb::VK_CAPITAL
        ))
        .then_some(false),
        _ => None,
    }
}

/// This thread's message hook: every message taken from its queue, by the pump or by a plugin's own loop, counted for the
/// window it belongs to and passed on unchanged.
unsafe extern "system" fn taken(code: c_int, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Only a message that leaves the queue: a plugin that only looks (PM_NOREMOVE) sees it again.
    if code == wm::HC_ACTION as c_int
        && (wp == wm::PM_REMOVE as usize || cfg!(mutant_hand_looks_count))
    {
        // SAFETY: WH_GETMESSAGE's lParam is the MSG just taken, live for this call.
        let m = unsafe { &*(lp as *const wm::MSG) };
        if let Some(press) = of_a_hand(m.message, m.wParam) {
            count_for(editor_of(m.hwnd), press);
        }
    }
    // SAFETY: the next hook, with this call's own arguments.
    unsafe { wm::CallNextHookEx(std::ptr::null_mut(), code, wp, lp) }
}

/// Counts one event for `editor`, or, in a window that belongs to no editor (a menu, a panel), for the one used last.
fn count_for(editor: Option<HWND>, press: bool) {
    let hwnd = editor.unwrap_or_else(|| LAST.with(Cell::get));
    if !is_ours(hwnd) {
        return;
    }
    LAST.with(|l| l.set(hwnd));
    if let Some(st) = state(hwnd)
        && let Some(hand) = st.hand.borrow().as_ref()
    {
        if press { hand.press() } else { hand.other() }
    }
}

/// The editor window a message's target belongs to: itself, its top-level ancestor, or that one's owner.
fn editor_of(hwnd: HWND) -> Option<HWND> {
    if hwnd.is_null() {
        return None;
    }
    // SAFETY: GetAncestor accepts any handle value.
    let root = unsafe { wm::GetAncestor(hwnd, wm::GA_ROOT) };
    // SAFETY: as above.
    let owner = unsafe { wm::GetAncestor(hwnd, wm::GA_ROOTOWNER) };
    [root, owner].into_iter().find(|h| is_ours(*h))
}

impl Editor {
    /// Registers the window class (once per process); see [`Editor::load_from`].
    pub fn load() -> Result<Editor, Error> {
        Editor::load_from("")
    }

    /// Registers the window class (once per process). The path is ignored: there is no library to load on Windows.
    /// Refused, with the reason, without an interactive desktop or under a job UI limit that stops editor windows.
    pub fn load_from(_path: impl AsRef<std::path::Path>) -> Result<Editor, Error> {
        desktop_check()?;
        let atom = ATOM.get_or_init(|| {
            // SAFETY: the class structure is complete; CLASS is NUL-terminated and 'static; the module handle is this
            // executable's; IDC_ARROW is a system cursor.
            unsafe {
                let wc = wm::WNDCLASSEXW {
                    cbSize: size_of::<wm::WNDCLASSEXW>() as u32,
                    style: wm::CS_HREDRAW | wm::CS_VREDRAW,
                    lpfnWndProc: Some(wndproc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: GetModuleHandleW(std::ptr::null()),
                    hIcon: std::ptr::null_mut(),
                    hCursor: wm::LoadCursorW(std::ptr::null_mut(), wm::IDC_ARROW),
                    hbrBackground: (COLOR_WINDOW + 1) as usize as _,
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: CLASS.as_ptr(),
                    hIconSm: std::ptr::null_mut(),
                };
                match wm::RegisterClassExW(&wc) {
                    0 => Err(GetLastError()),
                    atom => Ok(atom),
                }
            }
        });
        match atom {
            Ok(_) => Ok(Editor {
                _main_thread_only: PhantomData,
            }),
            Err(e) if *e == ERROR_CLASS_ALREADY_EXISTS => Err(Error::Load(
                "the editor window class is registered by another module".into(),
            )),
            Err(e) => Err(Error::Load(format!("RegisterClassExW: Win32 error {e}"))),
        }
    }

    /// Delivers this thread's window messages: every waiting one, then (for `seconds` > 0) any arriving until then.
    /// The user's input to an editor is noted for [`Editor::took_input`].
    pub fn pump(&self, seconds: f64) -> Result<(), Error> {
        let until = Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
        loop {
            // SAFETY: an MSG this function owns; messages of this thread's windows, dispatched on this thread.
            unsafe {
                let mut m: wm::MSG = std::mem::zeroed();
                while wm::PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, wm::PM_REMOVE) != 0 {
                    if is_input(m.message)
                        && let Some(st) = editor_of(m.hwnd).and_then(state)
                    {
                        st.took_input.set(true);
                    }
                    wm::TranslateMessage(&m);
                    wm::DispatchMessageW(&m);
                }
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            // SAFETY: no handles; waits for this thread's input queue or the timeout.
            unsafe {
                wm::MsgWaitForMultipleObjects(
                    0,
                    std::ptr::null(),
                    0,
                    left.as_millis().clamp(1, u128::from(u32::MAX - 1)) as u32,
                    wm::QS_ALLINPUT,
                );
            }
        }
    }

    /// Opens a hidden window with a `w` x `h` client area (shown by [`Editor::show`]).
    pub fn open(&self, w: f64, h: f64, resizable: bool, title: &str) -> Result<Window, Error> {
        if !w.is_finite() || !h.is_finite() {
            return Err(Error::Failed(-1));
        }
        let style = wm::WS_OVERLAPPED
            | wm::WS_CAPTION
            | wm::WS_SYSMENU
            | wm::WS_MINIMIZEBOX
            | wm::WS_CLIPCHILDREN
            | if resizable { wm::WS_THICKFRAME } else { 0 };
        let ex = wm::WS_EX_TOPMOST;
        let mut r = RECT {
            left: 0,
            top: 0,
            right: (w.round() as i32).max(1),
            bottom: (h.round() as i32).max(1),
        };
        let title = wide(title);
        TAKEN.with(|t| t.set(std::ptr::null()));
        let st = Box::into_raw(Box::new(State {
            close_asked: Cell::new(false),
            took_input: Cell::new(false),
            asked: Cell::new((0, 0)),
            by_host: Cell::new(false),
            size: Cell::new((0, 0)),
            hook: Cell::new(None),
            hand: RefCell::new(None),
        }));
        // SAFETY: the class is registered (an `Editor` exists); title is NUL-terminated and outlives the call; `st` is
        // handed to the window at WM_NCCREATE and freed at its WM_NCDESTROY.
        let hwnd = unsafe {
            wm::AdjustWindowRectEx(&mut r, style, 0, ex);
            wm::CreateWindowExW(
                ex,
                CLASS.as_ptr(),
                title.as_ptr(),
                style,
                wm::CW_USEDEFAULT,
                wm::CW_USEDEFAULT,
                r.right - r.left,
                r.bottom - r.top,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                st as *const c_void,
            )
        };
        if hwnd.is_null() {
            let e = last_error();
            if TAKEN.with(Cell::get) != st as *const c_void {
                // SAFETY: no window took `st` (WM_NCCREATE never ran for it), so it is still this function's box.
                drop(unsafe { Box::from_raw(st) });
            }
            return Err(e);
        }
        Ok(Window(hwnd))
    }

    /// AU windows are macOS only.
    pub fn open_au(&self, _unit: usize, _title: &str) -> Result<(Window, bool), Error> {
        Err(Error::Unsupported)
    }

    /// Shows the window on top (activated unless [`Editor::set_activate`] turned that off).
    pub fn show(&self, w: &Window) -> Result<(), Error> {
        let activate = ACTIVATE.with(Cell::get);
        // SAFETY: a window of this thread.
        unsafe {
            wm::ShowWindow(
                w.0,
                if activate {
                    wm::SW_SHOWNORMAL
                } else {
                    wm::SW_SHOWNOACTIVATE
                },
            );
            if activate {
                wm::SetForegroundWindow(w.0);
            }
        }
        Ok(())
    }

    /// Sets the window's client area to `width` x `height`.
    pub fn set_size(&self, w: &Window, width: f64, height: f64) -> Result<(), Error> {
        // SAFETY: the window's own handle, as set_size_c takes it.
        match unsafe { set_size_c(w.0, width, height) } {
            0 => Ok(()),
            _ => Err(last_error()),
        }
    }

    /// The window's client area.
    pub fn size(&self, w: &Window) -> Result<(f64, f64), Error> {
        client_size(w.0).ok_or_else(last_error)
    }

    /// Sets (or clears, with `None`) the window's user-resize hook and its context.
    pub fn set_hook(&self, w: &Window, hook: Option<ResizeHook>, ctx: usize) {
        if let Some(st) = state(w.0) {
            st.hook.set(hook.map(|h| (h, ctx)));
        }
    }

    /// The set-size function, for a plugin's resize requests (its first argument is [`Window::handle`]).
    pub fn set_size_fn(&self) -> unsafe extern "C" fn(*mut c_void, f64, f64) -> c_int {
        set_size_c
    }

    /// The get-size function (its first argument is [`Window::handle`]).
    pub fn get_size_fn(&self) -> unsafe extern "C" fn(*mut c_void, *mut f64, *mut f64) -> c_int {
        get_size_c
    }

    /// Whether the window's close button was pressed since the last call (then cleared).
    pub fn take_close(&self, w: &Window) -> bool {
        state(w.0).is_some_and(|st| st.close_asked.replace(false))
    }

    /// Presses the window's close button (recorded for [`Editor::take_close`]; the window stays).
    pub fn perform_close(&self, w: &Window) -> Result<(), Error> {
        // SAFETY: a window of this thread; its procedure records WM_CLOSE.
        unsafe { wm::SendMessageW(w.0, wm::WM_CLOSE, 0, 0) };
        Ok(())
    }

    /// Brings the window to the front, restored if it was minimized.
    pub fn front(&self, w: &Window) -> Result<(), Error> {
        // SAFETY: a window of this thread.
        unsafe {
            if wm::IsIconic(w.0) != 0 {
                wm::ShowWindow(w.0, wm::SW_RESTORE);
            }
            wm::SetWindowPos(
                w.0,
                wm::HWND_TOPMOST,
                0,
                0,
                0,
                0,
                wm::SWP_NOMOVE | wm::SWP_NOSIZE | wm::SWP_SHOWWINDOW,
            );
            if ACTIVATE.with(Cell::get) {
                wm::SetForegroundWindow(w.0);
            }
        }
        Ok(())
    }

    /// Whether the window is on screen and not minimized (always on top, so in front of every ordinary window).
    pub fn is_front(&self, w: &Window) -> bool {
        // SAFETY: plain reads of a window of this thread.
        unsafe { wm::IsWindowVisible(w.0) != 0 && wm::IsIconic(w.0) == 0 }
    }

    /// Minimizes the window; whether it is minimized now.
    pub fn minimize(&self, w: &Window) -> bool {
        // SAFETY: a window of this thread.
        unsafe {
            wm::ShowWindow(w.0, wm::SW_MINIMIZE);
            wm::IsIconic(w.0) != 0
        }
    }

    /// Whether windows are brought to the foreground when shown or fronted.
    pub fn set_activate(&self, on: bool) {
        ACTIVATE.with(|a| a.set(on));
    }

    /// Whether the user sent the window (or a window inside or owned by it) a mouse button, wheel or key event.
    pub fn took_input(&self, w: &Window) -> bool {
        state(w.0).is_some_and(|st| st.took_input.get())
    }

    /// The counters of a hand's events in the window's content, and in windows of the plugin's own (a menu, a panel)
    /// after it. The window keeps `hand` until it is closed. A press on the frame or the title bar is not counted.
    pub fn set_hand(&self, w: &mut Window, hand: &Arc<Hand>) {
        let Some(st) = state(w.0) else { return };
        *st.hand.borrow_mut() = Some(hand.clone());
        if HOOK.with(Cell::get).is_null() {
            // SAFETY: a hook on this thread alone, its procedure in this executable (so no module handle); removed when
            // the thread's last editor window ends. A refusal (null) leaves the plugin's own begin and end of an edit.
            let h = unsafe {
                wm::SetWindowsHookExW(
                    wm::WH_GETMESSAGE,
                    Some(taken),
                    std::ptr::null_mut(),
                    GetCurrentThreadId(),
                )
            };
            HOOK.with(|k| k.set(h));
        }
    }

    /// Whether a mouse button is down now: the system's own state, right also inside and after a plugin's mouse loop.
    pub fn mouse_down(&self) -> bool {
        [
            kb::VK_LBUTTON,
            kb::VK_RBUTTON,
            kb::VK_MBUTTON,
            kb::VK_XBUTTON1,
            kb::VK_XBUTTON2,
        ]
        .into_iter()
        // SAFETY: a plain read; the top bit is "down now".
        .any(|b| unsafe { kb::GetAsyncKeyState(i32::from(b)) } < 0)
    }

    /// Posts a left click: to what lies at the client area's centre (the plugin's view), or (`title_bar`) a title-bar button release, which is not the
    /// view's input. Delivered by the next [`Editor::pump`].
    pub fn post_click(&self, w: &Window, title_bar: bool) -> Result<(), Error> {
        let (cw, ch) = client_size(w.0).ok_or_else(last_error)?;
        let mut at = POINT {
            x: cw as i32 / 2,
            y: ch as i32 / 2,
        };
        let mut to = w.0;
        // The innermost window there, as the system finds it for a real click.
        loop {
            // SAFETY: plain questions about windows of this thread; `at` is this function's own.
            let inner = unsafe {
                wm::ChildWindowFromPointEx(to, at, wm::CWP_SKIPINVISIBLE | wm::CWP_SKIPDISABLED)
            };
            if inner.is_null() || inner == to {
                break;
            }
            // SAFETY: as above.
            unsafe { MapWindowPoints(to, inner, &mut at, 1) };
            to = inner;
        }
        let at = ((at.y as isize) << 16) | (at.x as isize & 0xFFFF);
        // SAFETY: posted messages to windows of this thread.
        let ok = unsafe {
            if title_bar {
                wm::PostMessageW(w.0, wm::WM_NCLBUTTONUP, wm::HTCAPTION as usize, 0) != 0
            } else {
                wm::PostMessageW(to, wm::WM_LBUTTONDOWN, 0x0001 /* MK_LBUTTON */, at) != 0
                    && wm::PostMessageW(to, wm::WM_LBUTTONUP, 0, at) != 0
            }
        };
        if ok { Ok(()) } else { Err(last_error()) }
    }

    /// Closes the window (destroyed).
    pub fn close(&self, w: Window) -> Result<(), Error> {
        // SAFETY: a window of this thread, closed once (`w` is consumed).
        unsafe {
            if wm::DestroyWindow(w.0) == 0 {
                return Err(last_error());
            }
        }
        Ok(())
    }

    /// This thread's open editor windows.
    pub fn count(&self) -> u32 {
        COUNT.with(Cell::get)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn ed() -> Editor {
        let ed = Editor::load().expect("the class registers");
        ed.set_activate(false);
        ed
    }

    #[test]
    fn a_window_opens_hidden_at_its_client_size_and_closes() {
        let ed = ed();
        let before = ed.count();
        let w = ed.open(320.0, 200.0, false, "Lab").unwrap();
        assert_eq!(ed.count(), before + 1);
        assert_eq!(ed.size(&w).unwrap(), (320.0, 200.0));
        // SAFETY: test: plain read.
        assert_eq!(unsafe { wm::IsWindowVisible(w.0) }, 0);
        ed.show(&w).unwrap();
        assert!(ed.is_front(&w));
        ed.close(w).unwrap();
        assert_eq!(ed.count(), before);
    }

    #[test]
    fn the_size_functions_set_and_read_the_client_area_and_refuse_another_window() {
        let ed = ed();
        let w = ed.open(100.0, 100.0, true, "Lab").unwrap();
        let (set, get) = (ed.set_size_fn(), ed.get_size_fn());
        let (mut cw, mut ch) = (0.0, 0.0);
        // SAFETY: test: this window's handle and two local doubles.
        unsafe {
            assert_eq!(set(w.handle() as *mut c_void, 640.0, 480.0), 0);
            assert_eq!(get(w.handle() as *mut c_void, &mut cw, &mut ch), 0);
        }
        assert_eq!((cw, ch), (640.0, 480.0));
        // SAFETY: test: a desktop handle is not this class's window; a null one is nothing.
        unsafe {
            assert_eq!(set(wm::GetDesktopWindow(), 10.0, 10.0), -1);
            assert_eq!(set(std::ptr::null_mut(), 10.0, 10.0), -1);
        }
        ed.close(w).unwrap();
    }

    #[test]
    fn the_close_button_is_recorded_and_the_window_stays() {
        let ed = ed();
        let w = ed.open(100.0, 100.0, false, "Lab").unwrap();
        assert!(!ed.take_close(&w));
        ed.perform_close(&w).unwrap();
        // SAFETY: test: plain read.
        assert_ne!(unsafe { wm::IsWindow(w.0) }, 0);
        assert!(ed.take_close(&w));
        assert!(!ed.take_close(&w));
        ed.close(w).unwrap();
    }

    #[test]
    fn no_interactive_desktop_is_refused_with_its_reason() {
        assert!(station_refusal(Some(wm::WSF_VISIBLE as u32)).is_ok());
        for flags in [None, Some(0)] {
            let Err(Error::Load(why)) = station_refusal(flags) else {
                panic!("{flags:?} is not refused");
            };
            assert!(why.starts_with("no interactive desktop"), "{why}");
        }
    }

    #[test]
    fn a_job_ui_limit_that_stops_windows_is_refused_by_name_and_others_pass() {
        // Clipboard reads and writes, system parameters, display settings, logoff: not a window's needs.
        assert!(ui_limit_refusal(0).is_ok());
        assert!(ui_limit_refusal(0x2 | 0x4 | 0x8 | 0x10 | 0x80).is_ok());
        let Err(Error::Load(why)) =
            ui_limit_refusal(JOB_OBJECT_UILIMIT_HANDLES | JOB_OBJECT_UILIMIT_GLOBALATOMS)
        else {
            panic!("not refused");
        };
        assert_eq!(
            why,
            "this process's job forbids editor windows: JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_GLOBALATOMS"
        );
        assert!(ui_limit_refusal(JOB_OBJECT_UILIMIT_DESKTOP).is_err());
    }

    #[test]
    fn a_click_in_the_view_is_input_and_a_title_bar_click_is_not() {
        let ed = ed();
        let a = ed.open(100.0, 100.0, false, "Lab").unwrap();
        let b = ed.open(100.0, 100.0, false, "Lab").unwrap();
        ed.post_click(&a, true).unwrap();
        ed.post_click(&b, false).unwrap();
        ed.pump(0.0).unwrap();
        assert!(!ed.took_input(&a));
        assert!(ed.took_input(&b));
        ed.close(a).unwrap();
        ed.close(b).unwrap();
    }

    /// A window of its own on this thread, of a system class: a plugin's menu or panel.
    fn popup(owner: HWND) -> HWND {
        // SAFETY: test: a system class, a NUL-terminated name.
        unsafe {
            wm::CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                std::ptr::null(),
                wm::WS_POPUP,
                0,
                0,
                10,
                10,
                owner,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        }
    }

    fn post(to: HWND, msg: u32, wp: usize) {
        // SAFETY: test: a message to a window of this thread.
        assert_ne!(unsafe { wm::PostMessageW(to, msg, wp, 0) }, 0);
    }

    fn counted(h: &Hand) -> (u64, u64) {
        (h.presses(), h.others())
    }

    /// Presses, the wheel and keys in the content count for their window; the frame, pointer moves, releases and a
    /// modifier key do not. Mutation: `mutant_hand_counts_the_frame`.
    #[test]
    fn a_hands_events_count_for_the_window_they_are_in() {
        let ed = ed();
        let mut a = ed.open(100.0, 100.0, false, "Lab").unwrap();
        let mut b = ed.open(100.0, 100.0, false, "Lab").unwrap();
        let (ha, hb) = (Arc::new(Hand::default()), Arc::new(Hand::default()));
        ed.set_hand(&mut a, &ha);
        ed.set_hand(&mut b, &hb);
        ed.post_click(&a, false).unwrap();
        post(a.0, wm::WM_LBUTTONDBLCLK, 0);
        post(a.0, wm::WM_RBUTTONDOWN, 0);
        post(b.0, wm::WM_MOUSEWHEEL, 120 << 16);
        post(b.0, wm::WM_KEYDOWN, usize::from(kb::VK_UP));
        ed.pump(0.0).unwrap();
        assert_eq!((counted(&ha), counted(&hb)), ((3, 0), (0, 2)));
        ed.post_click(&a, true).unwrap();
        post(a.0, wm::WM_NCLBUTTONDOWN, 0);
        post(a.0, wm::WM_MOUSEMOVE, 0);
        post(a.0, wm::WM_KEYDOWN, usize::from(kb::VK_SHIFT));
        post(a.0, wm::WM_KEYUP, usize::from(kb::VK_UP));
        ed.pump(0.0).unwrap();
        assert_eq!((counted(&ha), counted(&hb)), ((3, 0), (0, 2)));
        ed.close(a).unwrap();
        ed.close(b).unwrap();
        // The windows let go of the counters, and the hook went with the last one.
        assert_eq!((Arc::strong_count(&ha), Arc::strong_count(&hb)), (1, 1));
        assert!(HOOK.with(Cell::get).is_null());
    }

    /// A press in a window of the plugin's own counts for its owner, or, with none, for the editor used last.
    #[test]
    fn a_press_in_a_plugins_own_window_counts_for_its_editor() {
        let ed = ed();
        let mut a = ed.open(100.0, 100.0, false, "Lab").unwrap();
        let mut b = ed.open(100.0, 100.0, false, "Lab").unwrap();
        let (ha, hb) = (Arc::new(Hand::default()), Arc::new(Hand::default()));
        ed.set_hand(&mut a, &ha);
        ed.set_hand(&mut b, &hb);
        let (owned, loose) = (popup(b.0), popup(std::ptr::null_mut()));
        // Nothing used yet: a press in a window of nobody's is nobody's.
        post(loose, wm::WM_LBUTTONDOWN, 0);
        ed.pump(0.0).unwrap();
        assert_eq!((counted(&ha), counted(&hb)), ((0, 0), (0, 0)));
        ed.post_click(&a, false).unwrap();
        post(loose, wm::WM_LBUTTONDOWN, 0);
        ed.pump(0.0).unwrap();
        assert_eq!((counted(&ha), counted(&hb)), ((2, 0), (0, 0)));
        post(owned, wm::WM_LBUTTONDOWN, 0);
        post(loose, wm::WM_LBUTTONDOWN, 0);
        ed.pump(0.0).unwrap();
        assert_eq!((counted(&ha), counted(&hb)), ((2, 0), (2, 0)));
        // SAFETY: test: this thread's own windows.
        unsafe {
            wm::DestroyWindow(owned);
            wm::DestroyWindow(loose);
        }
        // The editor used last is closed: a press in a left-over window is nobody's again.
        ed.close(b).unwrap();
        let loose = popup(std::ptr::null_mut());
        post(loose, wm::WM_LBUTTONDOWN, 0);
        ed.pump(0.0).unwrap();
        assert_eq!(counted(&ha), (2, 0));
        // SAFETY: test: this thread's own window.
        unsafe { wm::DestroyWindow(loose) };
        ed.close(a).unwrap();
    }

    /// What a plugin's own message loop and an open menu take from the queue counts too, once, though the host's pump never
    /// sees it. Mutation: `mutant_hand_looks_count`.
    #[test]
    fn a_plugins_own_loop_and_menu_are_counted_once() {
        let ed = ed();
        let mut w = ed.open(100.0, 100.0, false, "Lab").unwrap();
        let hand = Arc::new(Hand::default());
        ed.set_hand(&mut w, &hand);
        ed.show(&w).unwrap();
        ed.pump(0.0).unwrap();
        let before = counted(&hand);
        post(w.0, wm::WM_LBUTTONDOWN, 0);
        // SAFETY: test: a plugin's loop on this thread, that looks first and then takes.
        unsafe {
            let mut m: wm::MSG = std::mem::zeroed();
            for how in [wm::PM_NOREMOVE, wm::PM_NOREMOVE, wm::PM_REMOVE] {
                let (from, to) = (wm::WM_LBUTTONDOWN, wm::WM_LBUTTONDOWN);
                assert_ne!(wm::PeekMessageW(&mut m, w.0, from, to, how), 0);
            }
        }
        assert_eq!(counted(&hand), (before.0 + 1, before.1));
        // SAFETY: test: a menu of this thread's; Escape, taken by the menu's own loop, ends it. The other thread ends it
        // too, later, so that a menu deaf to the key fails the test and does not hang it.
        unsafe {
            let menu = wm::CreatePopupMenu();
            let item = wide("Sine");
            wm::AppendMenuW(menu, wm::MF_STRING, 1, item.as_ptr());
            post(w.0, wm::WM_KEYDOWN, usize::from(kb::VK_ESCAPE));
            let (to, (done, wait)) = (w.0 as usize, std::sync::mpsc::channel::<()>());
            let guard = std::thread::spawn(move || {
                let late = wait.recv_timeout(Duration::from_secs(5)).is_err();
                if late {
                    wm::PostMessageW(to as HWND, wm::WM_CANCELMODE, 0, 0);
                }
                late
            });
            wm::TrackPopupMenu(menu, 0, 0, 0, 0, w.0, std::ptr::null());
            let _ = done.send(());
            assert!(!guard.join().unwrap(), "the menu never took the key");
            wm::DestroyMenu(menu);
        }
        assert_eq!(counted(&hand), (before.0 + 1, before.1 + 1));
        ed.close(w).unwrap();
    }

    static ASKED: AtomicUsize = AtomicUsize::new(0);
    static TOLD: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn hook(_ctx: *mut c_void, phase: c_int, w: *mut f64, h: *mut f64) -> c_int {
        // SAFETY: test: the window passes two live doubles.
        unsafe {
            if phase == 0 {
                ASKED.fetch_add(1, Ordering::SeqCst);
                *w = 300.0;
                *h = 150.0;
            } else {
                TOLD.fetch_add(1, Ordering::SeqCst);
                assert_eq!((*w, *h), (300.0, 150.0));
            }
        }
        1
    }

    #[test]
    fn a_user_resize_asks_the_hook_then_tells_it() {
        let ed = ed();
        let w = ed.open(200.0, 100.0, true, "Lab").unwrap();
        ed.set_hook(&w, Some(hook), 0);
        let mut r = RECT {
            left: 50,
            top: 50,
            right: 50 + 999,
            bottom: 50 + 777,
        };
        // SAFETY: test: the window's own messages, a local RECT.
        unsafe {
            wm::SendMessageW(w.0, wm::WM_ENTERSIZEMOVE, 0, 0);
            wm::SendMessageW(
                w.0,
                wm::WM_SIZING,
                wm::WMSZ_BOTTOMRIGHT as usize,
                &mut r as *mut RECT as isize,
            );
        }
        assert_eq!(ASKED.load(Ordering::SeqCst), 1);
        let (fw, fh) = frame(w.0);
        assert_eq!(
            (r.left, r.top, r.right - r.left - fw, r.bottom - r.top - fh),
            (50, 50, 300, 150)
        );
        // SAFETY: test: the frame the hook allowed, then the end of the loop.
        unsafe {
            wm::SetWindowPos(
                w.0,
                std::ptr::null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                wm::SWP_NOZORDER | wm::SWP_NOACTIVATE,
            );
            wm::SendMessageW(w.0, wm::WM_EXITSIZEMOVE, 0, 0);
        }
        assert!(TOLD.load(Ordering::SeqCst) >= 1);
        // The host's own size is not told from here.
        let told = TOLD.load(Ordering::SeqCst);
        ed.set_size(&w, 400.0, 400.0).unwrap();
        assert_eq!(TOLD.load(Ordering::SeqCst), told);

        // A size with no dragged frame (snapped): asked once, the window takes what is allowed (300 x 150), told once.
        let asked = ASKED.load(Ordering::SeqCst);
        // SAFETY: test: this test's window.
        unsafe {
            wm::SetWindowPos(
                w.0,
                std::ptr::null_mut(),
                0,
                0,
                640 + fw,
                900 + fh,
                wm::SWP_NOZORDER | wm::SWP_NOACTIVATE,
            );
        }
        assert_eq!(
            (
                ASKED.load(Ordering::SeqCst) - asked,
                TOLD.load(Ordering::SeqCst) - told
            ),
            (1, 1)
        );
        assert_eq!(client_size(w.0), Some((300.0, 150.0)));
        // Minimised and restored: the same size, so nothing is asked or told.
        // SAFETY: as above.
        unsafe {
            wm::ShowWindow(w.0, wm::SW_SHOWMINNOACTIVE);
            wm::ShowWindow(w.0, wm::SW_SHOWNOACTIVATE);
        }
        assert_eq!(
            (ASKED.load(Ordering::SeqCst), TOLD.load(Ordering::SeqCst)),
            (asked + 1, told + 1)
        );
        ed.close(w).unwrap();
    }
}
