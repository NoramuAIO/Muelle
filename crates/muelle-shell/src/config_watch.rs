//! Event-driven directory watcher for `%APPDATA%\Muelle\configs\` so any manual
//! or Settings edit takes effect immediately with zero polling and zero Save button.

use std::{
    path::Path,
    sync::Arc,
    sync::atomic::{AtomicBool, Ordering},
    thread::{self, JoinHandle},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM},
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
            FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
        },
        System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::HSTRING,
};

struct SendHandle(isize);
// SAFETY: Win32 Event HANDLE is thread-safe to signal (`SetEvent`) across threads.
unsafe impl Send for SendHandle {}

/// Non-polling native change notification watcher for `%APPDATA%\Muelle\configs\`.
pub struct ConfigsWatch {
    stop_flag: Arc<AtomicBool>,
    stop_event: SendHandle,
    thread: Option<JoinHandle<()>>,
}

impl ConfigsWatch {
    /// Starts watching `dir` and posts `message` to `target` whenever files change.
    #[must_use]
    pub fn start(dir: &Path, target: HWND, message: u32) -> Option<Self> {
        let _ = std::fs::create_dir_all(dir);
        let dir_str = dir.to_owned();
        let target_raw = target.0 as isize;
        // SAFETY: Auto/manual reset unnamed event used solely to wake the watcher thread on drop.
        let stop_raw = unsafe { CreateEventW(None, true, false, None).ok()? };
        let stop_flag = Arc::new(AtomicBool::new(false));
        let flag_clone = Arc::clone(&stop_flag);
        let stop_int = stop_raw.0 as isize;

        let handle = thread::Builder::new()
            .name("muelle-configs-watch".into())
            .spawn(move || {
                // SAFETY: Registers non-polling OS directory change notification handle.
                let change = unsafe {
                    FindFirstChangeNotificationW(
                        &HSTRING::from(dir_str.as_os_str()),
                        false,
                        FILE_NOTIFY_CHANGE_FILE_NAME
                            | FILE_NOTIFY_CHANGE_LAST_WRITE
                            | FILE_NOTIFY_CHANGE_SIZE,
                    )
                };
                let Ok(change) = change else {
                    return;
                };
                let stop_handle = HANDLE(stop_int as *mut _);
                let handles = [change, stop_handle];
                while !flag_clone.load(Ordering::Acquire) {
                    // SAFETY: Both handles remain open until after loop exit.
                    let waited = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                    if waited == WAIT_OBJECT_0 {
                        if !flag_clone.load(Ordering::Acquire) && target_raw != 0 {
                            // SAFETY: Coalesces burst writes onto UI window.
                            unsafe {
                                let _ = PostMessageW(
                                    Some(HWND(target_raw as *mut _)),
                                    message,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                        if unsafe { FindNextChangeNotification(change) }.is_err() {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                // SAFETY: Paired cleanup with FindFirstChangeNotificationW.
                unsafe {
                    let _ = FindCloseChangeNotification(change);
                }
            })
            .ok();

        Some(Self {
            stop_flag,
            stop_event: SendHandle(stop_raw.0 as isize),
            thread: handle,
        })
    }
}

impl Drop for ConfigsWatch {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        let event = HANDLE(self.stop_event.0 as *mut _);
        // SAFETY: Signals stop_event so WaitForMultipleObjects returns immediately, then joins.
        unsafe {
            let _ = SetEvent(event);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        // SAFETY: Thread joined, safe to close event handle once.
        unsafe {
            let _ = CloseHandle(event);
        }
    }
}
