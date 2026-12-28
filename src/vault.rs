//! Storage for a remembered OAuth session only. Never include these files in backups.
use super::{KEYRING_ACCOUNT, KeyringEntry};
use gtk::glib;
use gtk::{gio, prelude::*};
use std::{
    fs,
    path::{Path, PathBuf},
};

const STORAGE_ERROR: &str = "Не удалось сохранить вход на устройстве.";

fn path() -> PathBuf {
    glib::user_config_dir()
        .join("cloudwave")
        .join(if cfg!(windows) {
            "session.dat"
        } else {
            "session.json"
        })
}

const MEMORY: &str = "Только в памяти";
const NONE: &str = "Нет сохранённого входа";
const KEYRING: &str = if cfg!(windows) {
    "Windows Credential Manager"
} else {
    "Secret Service"
};
static STORAGE: std::sync::Mutex<&'static str> = std::sync::Mutex::new(NONE);

fn note(text: &'static str) {
    *STORAGE.lock().unwrap_or_else(|e| e.into_inner()) = text;
}

impl super::Session {
    pub fn storage_status(&self) -> &'static str {
        if self.entry.token.is_some() && !self.remember {
            return MEMORY;
        }
        *STORAGE.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn remove(file: &Path) -> Result<(), &'static str> {
    match fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(STORAGE_ERROR),
    }
}

// A tombstone contains no credentials. It prevents a locked keyring or a
// pre-migration account from restoring an old login after logout or rotation.
fn invalidate(file: &Path) -> Result<(), &'static str> {
    let parent = file.parent().ok_or(STORAGE_ERROR)?;
    fs::create_dir_all(parent).map_err(|_| STORAGE_ERROR)?;
    if !fs::symlink_metadata(parent).is_ok_and(|m| m.is_dir()) {
        return Err(STORAGE_ERROR);
    }
    let guard = file.with_file_name(".session-discarded");
    match fs::File::create_new(guard) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(_) => Err(STORAGE_ERROR),
    }
}

impl KeyringEntry {
    pub(super) fn load_saved() -> Option<Self> {
        let file = path();
        if file
            .with_file_name(".session-discarded")
            .try_exists()
            .unwrap_or(true)
        {
            return None;
        }
        // A fallback may hold a token newer than the keyring.
        // Never revive an old one if the newest one cannot be read.
        match file.try_exists() {
            Ok(true) => {
                let (entry, _legacy) = read_session(&file)?;
                #[cfg(target_os = "linux")]
                if _legacy {
                    // Upgrade only CloudWave's own former fallback. Original
                    // alasca/volna directories and their keyring IDs are untouched.
                    let _ = entry.save();
                } else {
                    note("systemd-creds · файл 0600");
                }
                #[cfg(target_os = "windows")]
                note("Windows DPAPI");
                Some(entry)
            }
            Ok(false) => Self::from_keyring(),
            Err(_) => None,
        }
    }

    pub(super) fn forget_saved() -> Result<(), &'static str> {
        let file = path();
        let marker = invalidate(&file);
        let removed = remove(&file);
        let cleared = platform::clear(KEYRING_ACCOUNT[1]);
        note(NONE);
        marker.and(removed)?;
        if !cleared {
            return Err(
                "Локальная сессия отключена. Не удалось подтвердить очистку системной связки.",
            );
        }
        Ok(())
    }

    pub(super) fn save(&self) -> Result<(), &'static str> {
        if self.token.is_none() && self.credentials.secret.is_empty() {
            return Self::forget_saved();
        }
        let file = path();
        let result = save_secure(&file, || self.save_to_keyring(), || write_file(&file, self));
        if result.is_err() {
            note(MEMORY);
        }
        result
    }

    pub(super) fn lookup(id: &str) -> Option<Self> {
        let data = platform::lookup(id)?;
        let entry = serde_json::from_slice(&data).ok()?;
        note(KEYRING);
        Some(entry)
    }

    pub(super) fn save_to_keyring(&self) -> Result<(), &'static str> {
        let data = serde_json::to_vec(self).map_err(|_| STORAGE_ERROR)?;
        platform::store(KEYRING_ACCOUNT[1], data)
            .then(|| note(KEYRING))
            .ok_or(STORAGE_ERROR)
    }
}

fn save_secure(
    file: &Path,
    store: impl FnOnce() -> Result<(), &'static str>,
    fallback: impl FnOnce() -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let guard = file.with_file_name(".session-discarded");
    if store().is_ok() && remove(file).is_ok() {
        return remove(&guard);
    }
    if fallback().is_ok() {
        #[cfg(target_os = "linux")]
        note("systemd-creds · файл 0600");
        #[cfg(target_os = "windows")]
        note("Windows DPAPI");
        return remove(&guard);
    }
    // Never serialize a fresh token to a plaintext fallback. When migrating
    // session.json the already-read grant can still be used in this process.
    let _ = invalidate(file);
    let _ = remove(file);
    Err(STORAGE_ERROR)
}

#[cfg(test)]
fn read_file(file: &Path) -> Option<KeyringEntry> {
    read_session(file).map(|(entry, _)| entry)
}

fn read_session(file: &Path) -> Option<(KeyringEntry, bool)> {
    let meta = fs::symlink_metadata(file).ok()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let parent = fs::symlink_metadata(file.parent()?).ok()?;
        if !parent.is_dir()
            || meta.mode() & 0o077 != 0
            || parent.mode() & 0o022 != 0
            || meta.uid() != parent.uid()
        {
            return None;
        }
    }
    let bytes = fs::read(file).ok()?;
    #[cfg(target_os = "linux")]
    if bytes.trim_ascii_start().starts_with(b"{") {
        return Some((serde_json::from_slice(&bytes).ok()?, true));
    }
    let bytes = platform::protect(bytes, false)?;
    Some((serde_json::from_slice(&bytes).ok()?, false))
}

fn write_file(file: &Path, entry: &KeyringEntry) -> Result<(), &'static str> {
    let parent = file.parent().ok_or(STORAGE_ERROR)?;
    fs::create_dir_all(parent).map_err(|_| STORAGE_ERROR)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(parent).map_err(|_| STORAGE_ERROR)?;
        if !meta.is_dir() || meta.mode() & 0o022 != 0 || entry.token.is_none() {
            return Err(STORAGE_ERROR);
        }
    }
    let bytes = serde_json::to_vec(entry).map_err(|_| STORAGE_ERROR)?;
    let bytes = platform::protect(bytes, true).ok_or(STORAGE_ERROR)?;
    gio::File::for_path(file)
        .replace_contents(
            &bytes,
            None,
            false,
            gio::FileCreateFlags::PRIVATE | gio::FileCreateFlags::REPLACE_DESTINATION,
            gio::Cancellable::NONE,
        )
        .map(|_| ())
        .map_err(|_| STORAGE_ERROR)
}

#[cfg(target_os = "linux")]
mod platform {
    use gtk::{gio, glib, prelude::*};
    use std::{
        ffi::OsStr,
        path::Path,
        sync::{Mutex, mpsc},
        time::{Duration, Instant},
    };

    // Do not prompt once for every pre-rename ID if the wallet is locked.
    static RETRY_AFTER: Mutex<Option<Instant>> = Mutex::new(None);

    // Secret Service works with both GNOME Keyring and a KWallet installation
    // exposing org.freedesktop.secrets. Never put secrets in command arguments.
    fn run(args: &[&str], input: Option<Vec<u8>>) -> Option<Vec<u8>> {
        if RETRY_AFTER
            .lock()
            .ok()?
            .is_some_and(|then| then > Instant::now())
        {
            return None;
        }
        let binary = [
            "/usr/bin/secret-tool",
            "/usr/local/bin/secret-tool",
            "/bin/secret-tool",
            "/run/current-system/sw/bin/secret-tool",
        ]
        .into_iter()
        .find(|p| Path::new(p).is_file())?;
        execute(binary, args, input)
    }

    pub(super) fn protect(data: Vec<u8>, encode: bool) -> Option<Vec<u8>> {
        execute(
            "/usr/bin/systemd-creds",
            &[
                if encode { "encrypt" } else { "decrypt" },
                "--user",
                "--no-ask-password",
                "--name=cloudwave",
                "-",
                "-",
            ],
            Some(data),
        )
        .filter(|out| !out.is_empty())
    }

    fn execute(binary: &str, args: &[&str], input: Option<Vec<u8>>) -> Option<Vec<u8>> {
        let argv = std::iter::once(OsStr::new(binary))
            .chain(args.iter().map(OsStr::new))
            .collect::<Vec<_>>();
        let mut flags = gio::SubprocessFlags::STDERR_SILENCE | gio::SubprocessFlags::STDOUT_PIPE;
        if input.is_some() {
            flags |= gio::SubprocessFlags::STDIN_PIPE
        }
        let child = gio::Subprocess::newv(&argv, flags).ok()?;
        let cancel = gio::Cancellable::new();
        let (done, receive) = mpsc::channel::<()>();
        let stop = cancel.clone();
        let timer = std::thread::spawn(move || {
            if matches!(
                receive.recv_timeout(Duration::from_secs(4)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                stop.cancel();
            }
        });
        let result = child.communicate(input.map(glib::Bytes::from_owned).as_ref(), Some(&cancel));
        drop(done);
        let _ = timer.join();
        match result {
            Ok((output, _)) if child.is_successful() => {
                Some(output.map(|b| b.to_vec()).unwrap_or_default())
            }
            Ok(_) => None,
            Err(_) => {
                child.force_exit();
                *RETRY_AFTER.lock().ok()? = Some(Instant::now() + Duration::from_secs(8));
                None
            }
        }
    }

    pub(super) fn lookup(id: &str) -> Option<Vec<u8>> {
        run(&["lookup", "application", id], None)
    }
    pub(super) fn store(id: &str, data: Vec<u8>) -> bool {
        run(
            &[
                "store",
                "--label=CloudWave — ключ SoundCloud",
                "application",
                id,
            ],
            Some(data),
        )
        .is_some()
    }
    pub(super) fn clear(id: &str) -> bool {
        run(&["clear", "application", id], None).is_some()
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::{
        ptr::{null, null_mut},
        slice,
    };
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{Credentials::*, Cryptography::*},
    };

    fn wide(id: &str) -> Vec<u16> {
        id.encode_utf16().chain([0]).collect()
    }

    pub(super) fn lookup(id: &str) -> Option<Vec<u8>> {
        let target = wide(id);
        let mut ptr = null_mut();
        // CredReadW owns the allocation up to CredFree. Copy before releasing it.
        unsafe {
            if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) == 0 || ptr.is_null() {
                return None;
            }
            let cred = &*ptr;
            let data = (!cred.CredentialBlob.is_null() && cred.CredentialBlobSize > 0).then(|| {
                slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize)
                    .to_vec()
            });
            CredFree(ptr.cast());
            data
        }
    }

    pub(super) fn clear(id: &str) -> bool {
        use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
        let target = wide(id);
        unsafe {
            CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) != 0
                || GetLastError() == ERROR_NOT_FOUND
        }
    }

    pub(super) fn store(id: &str, mut data: Vec<u8>) -> bool {
        let mut target = wide(id);
        let mut user = wide("SoundCloud");
        let Ok(len) = u32::try_from(data.len()) else {
            return false;
        };
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            UserName: user.as_mut_ptr(),
            CredentialBlob: data.as_mut_ptr(),
            CredentialBlobSize: len,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        // The pointers above live through this synchronous call.
        unsafe { CredWriteW(&cred, 0) != 0 }
    }

    // DPAPI without LOCAL_MACHINE binds the fallback to the current Windows user.
    pub(super) fn protect(mut data: Vec<u8>, encode: bool) -> Option<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len().try_into().ok()?,
            pbData: data.as_mut_ptr(),
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        unsafe {
            let ok = if encode {
                CryptProtectData(
                    &input,
                    null(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            };
            if ok == 0 || output.pbData.is_null() {
                return None;
            }
            let data = slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(output.pbData.cast());
            Some(data)
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
#[test]
fn fallback_is_private_and_atomic() {
    let root = std::env::temp_dir().join(glib::uuid_string_random().as_str());
    let file = root.join("session");
    let mut entry: KeyringEntry = serde_json::from_str(r#"{"id":"demo","secret":""}"#).unwrap();
    write_file(&file, &entry).unwrap();
    assert_eq!(read_file(&file).unwrap().credentials.id, "demo");
    entry.credentials.id = "rotated".into();
    write_file(&file, &entry).unwrap();
    assert_eq!(read_file(&file).unwrap().credentials.id, "rotated");
    assert!(!fs::read(&file).unwrap().windows(7).any(|s| s == b"rotated"));
    fs::remove_dir_all(root).unwrap();
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn fallback_is_private_and_atomic() {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let root = std::env::temp_dir().join(glib::uuid_string_random().as_str());
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let file = root.join("session.json");
    let previous = br#"{
        "id":"demo","secret":"",
        "token":{"token":{"access_token":"fake-access","refresh_token":"fake-refresh",
            "expires_in":3600},"expires_at":1234}
    }"#;
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&file)
        .unwrap()
        .write_all(previous)
        .unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(read_file(&file).is_none());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let link = root.join("symlink");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert!(read_file(&link).is_none());
    let entry = read_file(&file).unwrap();
    assert!(save_secure(&file, || Err(STORAGE_ERROR), || Err(STORAGE_ERROR)).is_err());
    assert_eq!(
        entry.token.as_ref().unwrap().token.refresh_token.as_deref(),
        Some("fake-refresh")
    );
    assert!(!file.exists());
    let marker = root.join(".session-discarded");
    assert_eq!(fs::metadata(&marker).unwrap().len(), 0);
    save_secure(&file, || Ok(()), || unreachable!()).unwrap();
    assert!(!file.exists() && !marker.exists());
    fs::remove_dir_all(root).unwrap();
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn no_keyring_never_creates_a_plaintext_file() {
    let root = std::env::temp_dir().join(glib::uuid_string_random().as_str());
    let file = root.join("session.json");
    let entry: KeyringEntry = serde_json::from_str(r#"{"id":"test","secret":"fake"}"#).unwrap();
    for _ in 0..2 {
        assert!(save_secure(&file, || Err(STORAGE_ERROR), || write_file(&file, &entry)).is_err());
        assert!(!file.exists());
        let files = fs::read_dir(&root)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].metadata().unwrap().len(), 0);
    }
    fs::remove_dir_all(root).unwrap();
}

#[cfg(all(test, target_os = "linux"))]
#[test]
#[ignore = "requires systemd-creds --user"]
fn encrypted_linux_session() {
    use std::os::unix::fs::MetadataExt;
    let root = std::env::temp_dir().join(glib::uuid_string_random().as_str());
    let file = root.join("session.json");
    let entry: KeyringEntry = serde_json::from_str(r#"{"id":"demo","secret":"","token":{"token":{"access_token":"fake-access","refresh_token":"fake-refresh","expires_in":3600},"expires_at":1234}}"#).unwrap();
    for _ in 0..2 {
        save_secure(&file, || Err(STORAGE_ERROR), || write_file(&file, &entry)).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        assert!(!fs::read(&file).unwrap().windows(5).any(|s| s == b"fake-"));
        assert_eq!(
            read_file(&file).unwrap().token.unwrap().token.access_token,
            "fake-access"
        );
    }
    fs::write(&file, b"broken").unwrap();
    assert!(read_file(&file).is_none());
    fs::remove_dir_all(root).unwrap();
}
