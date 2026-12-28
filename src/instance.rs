//! Windows has no session D-Bus by default. Keep the mutex handle until GTK exits.
//! Secondary processes can request activation or forward a validated public link.
use super::*;
use std::io::{Read, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::{ptr, thread, time::Duration};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE},
    Storage::FileSystem::PIPE_ACCESS_INBOUND,
    System::{Pipes::*, Threading::CreateMutexW},
};
const PIPE: &str = r"\\.\pipe\CloudWave.Open.v1";
pub fn register(app: &gtk::Application) -> Option<OwnedHandle> {
    let name = windows_sys::core::w!(r"Local\CloudWave.SingleInstance");
    // The name is NUL terminated. No ownership of the mutex is requested.
    let handle = unsafe { CreateMutexW(ptr::null(), 0, name) };
    if handle.is_null() {
        return None;
    }
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let guard = unsafe { OwnedHandle::from_raw_handle(handle) };
    if exists {
        let link = std::env::args()
            .nth(1)
            .and_then(|v| protocol(&v))
            .map(|u| u.to_string())
            .unwrap_or_default();
        for _ in 0..40 {
            if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(PIPE) {
                let _ = writeln!(f, "{link}");
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        return None;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(8);
    thread::spawn(move || {
        let name: Vec<_> = PIPE.encode_utf16().chain([0]).collect();
        loop {
            // A newly created pipe has one owner. File closes it on every exit path.
            let raw = unsafe {
                CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_INBOUND,
                    PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    0,
                    8192,
                    0,
                    ptr::null(),
                )
            };
            if raw == INVALID_HANDLE_VALUE {
                break;
            }
            let f = unsafe { std::fs::File::from_raw_handle(raw) };
            if unsafe { ConnectNamedPipe(raw, ptr::null_mut()) } == 0
                && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED
            {
                continue;
            }
            let mut buf = String::new();
            if f.take(8192).read_to_string(&mut buf).is_ok()
                && buf.ends_with('\n')
                && tx.send(public_link(buf.trim())).is_err()
            {
                break;
            }
        }
    });
    let weak = app.downgrade();
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let Some(a) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        for link in rx.try_iter() {
            a.activate();
            if let Some(u) = link {
                a.activate_action("open-link", Some(&u.as_str().to_variant()))
            }
        }
        glib::ControlFlow::Continue
    });
    Some(guard)
}
