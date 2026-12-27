//! Notifications on Windows: the balloons of an icon in the notification
//! area, which Windows 10 and later show like any other notification.
//!
//! Not the toast API: a toast needs an app id registered with the Start menu,
//! which a plain zip or a Scoop install does not have, and borrowing another
//! program's (PowerShell's, as notify-rust does) looks like malware to
//! antivirus software.

use std::ptr;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_TIP, NIIF_NOSOUND, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, HWND_MESSAGE, IDI_INFORMATION, LoadIconW,
    MSG, PM_REMOVE, PeekMessageW,
};
use windows_sys::w;

/// How long the icon stays after the last notification: longer than Windows
/// shows one, as it goes with its icon. (Windows 11 does not keep these in
/// the notification center.)
const LINGER: Duration = Duration::from_secs(60);
/// How often the thread looks after its window while the icon is there.
const PUMP: Duration = Duration::from_millis(250);

/// A notification to show.
struct Balloon {
    title: String,
    text: String,
    silent: bool,
}

/// Hands a notification to the thread that shows them. `silent` leaves out
/// Windows' own notification sound.
pub fn show(title: String, text: String, silent: bool) {
    static THREAD: OnceLock<Mutex<Sender<Balloon>>> = OnceLock::new();
    let sender = THREAD.get_or_init(|| {
        let (sender, receiver) = mpsc::channel();
        // Without the thread, sending fails and nothing is shown.
        let _ = thread::Builder::new()
            .name("rigtop-notify".to_owned())
            .spawn(move || run(&receiver));
        Mutex::new(sender)
    });
    let _ = sender
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .send(Balloon {
            title,
            text,
            silent,
        });
}

/// Shows what comes in. The icon exists only for a while after each
/// notification.
fn run(receiver: &Receiver<Balloon>) {
    while let Ok(first) = receiver.recv() {
        let Some(icon) = TrayIcon::add() else {
            continue;
        };
        icon.show(&first);
        let mut last = Instant::now();
        while last.elapsed() < LINGER {
            match receiver.recv_timeout(PUMP) {
                Ok(balloon) => {
                    icon.show(&balloon);
                    last = Instant::now();
                }
                Err(RecvTimeoutError::Timeout) => icon.pump(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

/// rigtop's icon in the notification area, removed when dropped.
struct TrayIcon {
    window: HWND,
}

impl TrayIcon {
    fn add() -> Option<Self> {
        // An icon belongs to a window; this one only receives messages.
        // SAFETY: a predefined class, constant strings and null where the
        // documentation allows it.
        let window = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC"),
                w!("rigtop"),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        if window.is_null() {
            return None;
        }
        let icon = Self { window };
        let mut data = icon.data();
        data.uFlags = NIF_ICON | NIF_TIP;
        copy(&mut data.szTip, "rigtop");
        // SAFETY: the executable's icon (`build.rs` embeds it with id 1), or
        // a system one in builds without it.
        data.hIcon = unsafe {
            let own = LoadIconW(GetModuleHandleW(ptr::null()), ptr::without_provenance(1));
            if own.is_null() {
                LoadIconW(ptr::null_mut(), IDI_INFORMATION)
            } else {
                own
            }
        };
        // SAFETY: `data` is initialized and has its size set. When this
        // fails (no task bar), dropping `icon` cleans up.
        (unsafe { Shell_NotifyIconW(NIM_ADD, &data) } != 0).then_some(icon)
    }

    fn show(&self, balloon: &Balloon) {
        let mut data = self.data();
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_USER | if balloon.silent { NIIF_NOSOUND } else { 0 };
        copy(&mut data.szInfoTitle, &balloon.title);
        // An empty text would remove the current balloon instead.
        let text = if balloon.text.is_empty() {
            " "
        } else {
            &balloon.text
        };
        copy(&mut data.szInfo, text);
        // SAFETY: `data` is initialized and has its size set.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    /// Handles the messages of the window.
    fn pump(&self) {
        // SAFETY: plain message handling for a window of this thread.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, self.window, 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&message);
            }
        }
    }

    /// The structure that tells which icon is meant.
    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: 1,
            ..Default::default()
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        // SAFETY: the icon and the window are this thread's own.
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &self.data());
            DestroyWindow(self.window);
        }
    }
}

/// Copies `text` into a field with room for `N - 1` UTF-16 units and the
/// closing zero, without cutting a character in half.
fn copy<const N: usize>(field: &mut [u16; N], text: &str) {
    let mut used = 0;
    for c in text.chars() {
        let mut units = [0; 2];
        let units = c.encode_utf16(&mut units);
        if used + units.len() >= N {
            break;
        }
        field[used..used + units.len()].copy_from_slice(units);
        used += units.len();
    }
    field[used..].fill(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_texts_are_cut_between_characters() {
        let mut field = [1u16; 4];
        copy(&mut field, "ab");
        assert_eq!(field, [97, 98, 0, 0]);
        copy(&mut field, "ab🔔");
        assert_eq!(field, [97, 98, 0, 0]);
        copy(&mut field, "a🔔b");
        assert_eq!(field, [97, 0xD83D, 0xDD14, 0]);
    }
}
