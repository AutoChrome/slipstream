//! The tray icon, its menu, notifications and global hotkeys.
//!
//! All of them need a window and a message loop, so they share one hidden
//! window on one thread. Other threads queue commands and wake it.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use slipstream_core::hotkey::Hotkey;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_RESPECT_QUIET_TIME, NIIF_USER,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_BALLOONUSERCLICK, NIN_SELECT,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, HICON, IDI_APPLICATION,
    IMAGE_ICON, LR_SHARED, LoadIconW, LoadImageW, MF_SEPARATOR, MF_STRING, MSG,
    PBT_APMPOWERSTATUSCHANGE, PBT_APMRESUMEAUTOMATIC, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SetForegroundWindow,
    SetMenuDefaultItem, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CONTEXTMENU, WM_DESTROY, WM_HOTKEY, WM_NULL,
    WM_POWERBROADCAST, WNDCLASSW,
};
use windows::core::{Error, HSTRING, PCWSTR, Result, w};

pub(crate) const CLASS_NAME: PCWSTR = w!("SlipstreamShell");
/// Sent by a second copy of Slipstream.
pub(crate) const WM_SHOW: u32 = WM_APP + 1;
const WM_TRAY: u32 = WM_APP + 2;
const WM_COMMANDS: u32 = WM_APP + 3;
const ICON_ID: u32 = 1;

/// Icon resource numbers in the program file.
const ICON_RECORDING: usize = 1;
const ICON_PAUSED: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Open,
    SaveRecent,
    SaveAll,
    ToggleRecording,
    Bookmark,
    TogglePause,
    Quit,
    /// Not from the user: the charger may have been plugged in or unplugged.
    PowerChanged,
}

/// The menu's order. An entry's command number is its position here plus one.
const MENU: [Action; 7] = [
    Action::Open,
    Action::SaveRecent,
    Action::SaveAll,
    Action::Bookmark,
    Action::ToggleRecording,
    Action::TogglePause,
    Action::Quit,
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayState {
    /// Whether anything is being captured. Chooses the icon.
    pub is_active: bool,
    /// Whether the menu offers to pause the replay or to resume it.
    pub can_pause: bool,
    pub tooltip: String,
    /// Menu text for saving. A tab separates the hotkey.
    pub save_recent: String,
    pub save_all: String,
    pub toggle_recording: String,
    pub bookmark: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bindings {
    pub save_recent: Hotkey,
    pub save_all: Hotkey,
    pub toggle_recording: Hotkey,
    pub bookmark: Hotkey,
}

enum Command {
    SetState(TrayState),
    Notify {
        title: String,
        text: String,
    },
    /// `None` releases the hotkeys. Replies with those that are not available.
    Bind(Option<Bindings>, SyncSender<Vec<Hotkey>>),
    Close,
}

#[derive(Default)]
struct Queue(Mutex<VecDeque<Command>>);

impl Queue {
    fn push(&self, command: Command) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(command);
    }

    fn pop(&self) -> Option<Command> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }
}

/// The tray icon. It disappears when this is dropped.
pub struct Shell {
    /// An `HWND`, kept as a number because it is only used to post messages.
    window: isize,
    queue: Arc<Queue>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Shell {
    /// `on_action` runs on the tray's thread and must return quickly.
    pub fn start(state: TrayState, on_action: impl Fn(Action) + Send + 'static) -> Result<Self> {
        let queue = Arc::new(Queue::default());
        let commands = Arc::clone(&queue);
        let (ready, started) = sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || {
                let window = match open(state, commands, Rc::new(on_action)) {
                    Ok(w) => w,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                let _ = ready.send(Ok(window.0 as isize));
                run_message_loop();
            })?;
        let window = started
            .recv()
            .unwrap_or_else(|_| Err(Error::from_thread()))?;
        Ok(Self {
            window,
            queue,
            thread: Mutex::new(Some(thread)),
        })
    }

    pub fn set_state(&self, state: TrayState) {
        self.send(Command::SetState(state));
    }

    /// Shows a Windows notification. Clicking it triggers [`Action::Open`].
    pub fn notify(&self, title: &str, text: &str) {
        self.send(Command::Notify {
            title: title.into(),
            text: text.into(),
        });
    }

    /// Replaces the global hotkeys, or releases them with `None`. Returns those
    /// that another program is already using.
    pub fn bind(&self, bindings: Option<Bindings>) -> Vec<Hotkey> {
        let (reply, answer) = sync_channel(1);
        self.send(Command::Bind(bindings, reply));
        answer.recv().unwrap_or_default()
    }

    /// Removes the icon and hotkeys.
    pub fn close(&self) {
        let thread = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = thread {
            self.send(Command::Close);
            let _ = thread.join();
        }
    }

    fn send(&self, command: Command) {
        self.queue.push(command);
        // SAFETY: passes no pointers. If the window has gone, this only fails.
        let sent = unsafe {
            PostMessageW(
                Some(HWND(self.window as _)),
                WM_COMMANDS,
                WPARAM(0),
                LPARAM(0),
            )
        };
        if sent.is_err() {
            // Dropping the command unblocks anyone waiting for its reply.
            while self.queue.pop().is_some() {}
        }
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.close();
    }
}

struct Tray {
    window: HWND,
    state: TrayState,
    commands: Arc<Queue>,
    on_action: Rc<dyn Fn(Action)>,
    /// Sent to every window when Explorer restarts and has lost all icons.
    taskbar_created: u32,
    bound: Vec<i32>,
}

thread_local! {
    /// Never borrowed while calling anything that can dispatch messages, since
    /// `window_proc` borrows it again.
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

fn with_tray<R>(f: impl FnOnce(&mut Tray) -> R) -> Option<R> {
    TRAY.with(|t| t.try_borrow_mut().ok()?.as_mut().map(f))
}

fn module() -> HINSTANCE {
    // SAFETY: asks for this program's own module, which is always loaded.
    unsafe { GetModuleHandleW(None) }.map_or(HINSTANCE::default(), Into::into)
}

fn open(state: TrayState, commands: Arc<Queue>, on_action: Rc<dyn Fn(Action)>) -> Result<HWND> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: module(),
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    // SAFETY: `class` and its strings live through the calls, `window_proc` has
    // the required signature, and the window stays on this thread. It is never
    // shown. It cannot be a message-only window, as those miss broadcasts.
    let (window, taskbar_created) = unsafe {
        // Fails if already registered, which is fine.
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS_NAME,
            w!("Slipstream tray"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module()),
            None,
        )?;
        (window, RegisterWindowMessageW(w!("TaskbarCreated")))
    };
    let tray = Tray {
        window,
        state,
        commands,
        on_action,
        taskbar_created,
        bound: vec![],
    };
    // Explorer may not be ready just after sign-in. It then sends
    // `TaskbarCreated`, and the icon is added at that point.
    tray.add_icon();
    TRAY.set(Some(tray));
    Ok(window)
}

fn run_message_loop() {
    let mut message = MSG::default();
    // SAFETY: `message` is writable, and only dispatched after being filled in.
    // Both 0 (quit) and -1 (error) end the loop.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
        }
    }
    TRAY.set(None);
}

extern "system" fn window_proc(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_COMMANDS => {
            while let Some(command) = with_tray(|t| t.commands.pop()).flatten() {
                run_command(window, command);
            }
        }
        WM_HOTKEY => {
            if let Some(action) = MENU.get(w.0) {
                perform(*action);
            }
        }
        WM_SHOW => perform(Action::Open),
        WM_POWERBROADCAST => {
            if [PBT_APMPOWERSTATUSCHANGE, PBT_APMRESUMEAUTOMATIC].contains(&(w.0 as u32)) {
                perform(Action::PowerChanged);
            }
            // Agrees to whatever Windows asked.
            return LRESULT(1);
        }
        // The low word of `l` is the event, in version 4 of the protocol.
        WM_TRAY => match l.0 as u32 & 0xFFFF {
            NIN_SELECT | NIN_BALLOONUSERCLICK => perform(Action::Open),
            WM_CONTEXTMENU => show_menu(window),
            _ => {}
        },
        WM_DESTROY => {
            with_tray(|t| {
                t.unbind();
                t.remove_icon();
            });
            // SAFETY: only affects this thread's message loop.
            unsafe { PostQuitMessage(0) };
        }
        other => {
            if with_tray(|t| t.taskbar_created) == Some(other) {
                with_tray(|t| t.add_icon());
            }
            // SAFETY: passes on exactly what Windows sent to this window.
            return unsafe { DefWindowProcW(window, message, w, l) };
        }
    }
    LRESULT(0)
}

fn perform(action: Action) {
    if let Some(on_action) = with_tray(|t| Rc::clone(&t.on_action)) {
        on_action(action);
    }
}

fn run_command(window: HWND, command: Command) {
    match command {
        Command::SetState(state) => {
            with_tray(|t| {
                if t.state != state {
                    t.state = state;
                    t.notify_icon(NIM_MODIFY, t.icon_data());
                }
            });
        }
        Command::Notify { title, text } => {
            with_tray(|t| t.show_notification(&title, &text));
        }
        Command::Bind(bindings, reply) => {
            let _ = reply.send(with_tray(|t| t.bind(bindings)).unwrap_or_default());
        }
        Command::Close => {
            // SAFETY: the window belongs to this thread. No borrow of `TRAY` is
            // held, which matters because this calls `window_proc`.
            let _ = unsafe { DestroyWindow(window) };
        }
    }
}

impl Tray {
    fn icon_data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: WM_TRAY,
            hIcon: load_icon(self.state.is_active),
            ..Default::default()
        };
        copy_text(&mut data.szTip, &self.state.tooltip);
        data
    }

    fn notify_icon(
        &self,
        message: windows::Win32::UI::Shell::NOTIFY_ICON_MESSAGE,
        data: NOTIFYICONDATAW,
    ) {
        // SAFETY: `data` has its size set, and Windows copies what it needs. A
        // failure means there is no taskbar at present.
        let _ = unsafe { Shell_NotifyIconW(message, &data) };
    }

    fn add_icon(&self) {
        let mut data = self.icon_data();
        self.notify_icon(NIM_ADD, data);
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        self.notify_icon(NIM_SETVERSION, data);
    }

    fn remove_icon(&self) {
        self.notify_icon(NIM_DELETE, self.icon_data());
    }

    fn show_notification(&self, title: &str, text: &str) {
        let mut data = self.icon_data();
        data.uFlags |= NIF_INFO;
        data.dwInfoFlags = NIIF_USER | NIIF_RESPECT_QUIET_TIME;
        copy_text(&mut data.szInfoTitle, title);
        copy_text(&mut data.szInfo, text);
        self.notify_icon(NIM_MODIFY, data);
    }

    fn bind(&mut self, bindings: Option<Bindings>) -> Vec<Hotkey> {
        self.unbind();
        let Some(b) = bindings else { return vec![] };
        let mut taken = vec![];
        for (action, key) in [
            (Action::SaveRecent, b.save_recent),
            (Action::SaveAll, b.save_all),
            (Action::ToggleRecording, b.toggle_recording),
            (Action::Bookmark, b.bookmark),
        ] {
            let id = MENU.iter().position(|a| *a == action).unwrap_or(0) as i32;
            // SAFETY: the window belongs to this thread; the rest are numbers.
            let result =
                unsafe { RegisterHotKey(Some(self.window), id, modifiers(key), key.virtual_key()) };
            match result {
                Ok(()) => self.bound.push(id),
                Err(_) => taken.push(key),
            }
        }
        taken
    }

    fn unbind(&mut self) {
        for id in self.bound.drain(..) {
            // SAFETY: `id` was registered for this window on this thread.
            let _ = unsafe { UnregisterHotKey(Some(self.window), id) };
        }
    }
}

fn modifiers(key: Hotkey) -> HOT_KEY_MODIFIERS {
    // NOREPEAT: holding the keys down saves one clip, not dozens.
    let mut all = MOD_NOREPEAT;
    for (on, modifier) in [
        (key.ctrl, MOD_CONTROL),
        (key.alt, MOD_ALT),
        (key.shift, MOD_SHIFT),
        (key.win, MOD_WIN),
    ] {
        if on {
            all |= modifier;
        }
    }
    all
}

fn load_icon(is_active: bool) -> HICON {
    let id = if is_active {
        ICON_RECORDING
    } else {
        ICON_PAUSED
    };
    // SAFETY: a small number in place of the name selects a resource by number.
    // LR_SHARED icons are owned by Windows and must not be destroyed.
    unsafe {
        LoadImageW(
            Some(module()),
            PCWSTR(id as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        )
        .map(|h| HICON(h.0))
        // Only in programs built without the icons, such as tests.
        .or_else(|_| LoadIconW(None, IDI_APPLICATION))
        .unwrap_or_default()
    }
}

/// Copies as much as fits, always leaving a terminating zero and never cutting
/// a character in half.
fn copy_text(target: &mut [u16], text: &str) {
    target.fill(0);
    let mut used = 0;
    for c in text.chars() {
        let next = used + c.len_utf16();
        if next >= target.len() {
            break;
        }
        c.encode_utf16(&mut target[used..next]);
        used = next;
    }
}

fn show_menu(window: HWND) {
    let Some(state) = with_tray(|t| t.state.clone()) else {
        return;
    };
    // SAFETY: the strings live through each call, which copies them. The menu
    // is destroyed on every path. No borrow of `TRAY` is held, because
    // TrackPopupMenu dispatches messages until the menu closes.
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (n, action) in MENU.iter().enumerate() {
            let text = match action {
                Action::Open => "Open Slipstream",
                Action::SaveRecent => &state.save_recent,
                Action::SaveAll => &state.save_all,
                Action::Bookmark => &state.bookmark,
                Action::ToggleRecording => &state.toggle_recording,
                Action::TogglePause if state.can_pause => "Pause replay",
                Action::TogglePause => "Resume replay",
                Action::Quit => "Quit",
                Action::PowerChanged => continue,
            };
            if matches!(
                action,
                Action::SaveRecent | Action::ToggleRecording | Action::Quit
            ) {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            }
            let _ = AppendMenuW(menu, MF_STRING, n + 1, &HSTRING::from(text));
        }
        let _ = SetMenuDefaultItem(menu, 1, 0);
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // Without this, the menu would not close when clicking elsewhere.
        let _ = SetForegroundWindow(window);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        let chosen = TrackPopupMenu(menu, flags, at.x, at.y, None, window, None);
        // Documented workaround, so that the menu can be opened again.
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        chosen.0
    };
    let index = usize::try_from(chosen).ok().and_then(|n| n.checked_sub(1));
    if let Some(action) = index.and_then(|n| MENU.get(n)) {
        perform(*action);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_cut_between_characters() {
        let mut buffer = [1u16; 6];
        copy_text(&mut buffer, "abcd🎬");
        assert_eq!(buffer, [97, 98, 99, 100, 0, 0]);
        copy_text(&mut buffer, "abc🎬");
        assert_eq!(String::from_utf16(&buffer[..5]).unwrap(), "abc🎬");
        assert_eq!(buffer[5], 0);
    }
}
