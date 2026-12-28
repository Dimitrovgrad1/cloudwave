//! Native URL handlers only. Never pass an OAuth URL to a command shell.
use super::*;

pub fn open(url: &Url) -> bool {
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    platform(url.as_str())
}

#[cfg(target_os = "linux")]
fn platform(uri: &str) -> bool {
    use std::process::{Command, Stdio};
    gio::AppInfo::launch_default_for_uri(uri, gio::AppLaunchContext::NONE).is_ok()
        || Command::new("xdg-open")
            .arg(uri)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
}

#[cfg(target_os = "windows")]
fn platform(uri: &str) -> bool {
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let address: Vec<_> = uri.encode_utf16().chain([0]).collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            windows_sys::w!("open"),
            address.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    (result as isize) > 32
        || gio::AppInfo::launch_default_for_uri(uri, gio::AppLaunchContext::NONE).is_ok()
}

#[test]
fn rejects_local_files_and_credentials_without_launching() {
    for s in [
        "file:///tmp/x",
        "javascript:alert(0)",
        "https://user@example.com",
        "http://localhost/",
    ] {
        assert!(!open(&Url::parse(s).unwrap()));
    }
}
