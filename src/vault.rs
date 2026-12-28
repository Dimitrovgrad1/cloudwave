//! Storage for a remembered OAuth session only. Never include these files in backups.
use super::{KEYRING_ACCOUNT, KeyringEntry};
use gtk::{gio, glib, prelude::*};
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

impl KeyringEntry {
    pub(super) fn load_saved() -> Option<Self> {
        let file = path();
        // A fallback may hold a rotated token or a logout record newer than the keyring.
        // Do not resurrect stale credentials when a newer file exists but is unreadable.
        match file.try_exists() {
            Ok(true) => read_file(&file),
            Ok(false) => Self::from_keyring(),
            Err(_) => None,
        }
    }

    pub(super) fn save(&self) -> Result<(), &'static str> {
        let file = path();
        if self.save_to_keyring().is_ok() {
            match fs::remove_file(&file) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(_) => {}
            }
        }
        write_file(&file, self)
    }

    pub(super) fn lookup(id: &str) -> Option<Self> {
        let data = platform::lookup(id)?;
        serde_json::from_slice(&data).ok()
    }

    pub(super) fn save_to_keyring(&self) -> Result<(), &'static str> {
        let data = serde_json::to_vec(self).map_err(|_| STORAGE_ERROR)?;
        platform::store(KEYRING_ACCOUNT[1], data)
            .then_some(())
            .ok_or(STORAGE_ERROR)
    }
}

fn read_file(file: &Path) -> Option<KeyringEntry> {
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
    #[cfg(target_os = "windows")]
    let bytes = platform::protect(bytes, false)?;
    serde_json::from_slice(&bytes).ok()
}

fn write_file(file: &Path, entry: &KeyringEntry) -> Result<(), &'static str> {
    let parent = file.parent().ok_or(STORAGE_ERROR)?;
    fs::create_dir_all(parent).map_err(|_| STORAGE_ERROR)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(parent).map_err(|_| STORAGE_ERROR)?;
        if !meta.is_dir() || meta.mode() & 0o022 != 0 {
            return Err(STORAGE_ERROR);
        }
    }
    let bytes = serde_json::to_vec(entry).map_err(|_| STORAGE_ERROR)?;
    #[cfg(target_os = "windows")]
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
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    pub(super) fn lookup(id: &str) -> Option<Vec<u8>> {
        let output = Command::new("secret-tool")
            .args(["lookup", "application", id])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        output.status.success().then_some(output.stdout)
    }
    pub(super) fn store(id: &str, data: Vec<u8>) -> bool {
        let Ok(mut child) = Command::new("secret-tool")
            .args([
                "store",
                "--label=CloudWave — ключ SoundCloud",
                "application",
                id,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        let written = child
            .stdin
            .take()
            .is_some_and(|mut w| w.write_all(&data).is_ok());
        child.wait().is_ok_and(|s| s.success()) && written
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

#[cfg(test)]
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
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_file(&file).is_none());
    }
    fs::remove_dir_all(root).unwrap();
}
