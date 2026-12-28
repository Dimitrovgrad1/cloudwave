use gtk::{gio, glib, prelude::*};
use std::{fs, io, path::Path};

fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    let meta = match src.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    if !meta.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst)?;
    if !dst.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("Unsafe migration destination"));
    }
    for item in fs::read_dir(src)? {
        let item = item?;
        // Old credentials are migrated via Secret Service / Credential Manager,
        // never by copying a plaintext credential file or a logout marker.
        if matches!(
            item.file_name().to_str(),
            Some("session.json" | "session.dat" | ".session-discarded" | ".keyring-051" | ".env")
        ) {
            continue;
        }
        let target = dst.join(item.file_name());
        let kind = item.file_type()?;
        if kind.is_dir() {
            copy_tree(&item.path(), &target)?;
        } else if kind.is_file() && target.symlink_metadata().is_err() {
            let tmp = dst.join(format!(".migration-{}", glib::uuid_string_random()));
            let tmp = gio::File::for_path(tmp);
            let result = (|| {
                gio::File::for_path(item.path()).copy(
                    &tmp,
                    gio::FileCopyFlags::NOFOLLOW_SYMLINKS,
                    gio::Cancellable::NONE,
                    None,
                )?;
                tmp.move_(
                    &gio::File::for_path(target),
                    gio::FileCopyFlags::NONE,
                    gio::Cancellable::NONE,
                    None,
                )
            })();
            if let Err(e) = result {
                let _ = tmp.delete(gio::Cancellable::NONE);
                if !e.matches(gio::IOErrorEnum::Exists) {
                    return Err(io::Error::other(e));
                }
            }
        }
    }
    Ok(())
}

fn migrate(root: &Path) -> io::Result<()> {
    let dst = root.join("cloudwave");
    let done = dst.join(".migrated-051");
    if done.try_exists()? {
        return Ok(());
    }
    for name in ["alasca", "volna"] {
        copy_tree(&root.join(name), &dst)?;
    }
    fs::create_dir_all(dst)?;
    fs::File::create_new(done)?;
    Ok(())
}

pub fn run() {
    for root in [glib::user_config_dir(), glib::user_data_dir()] {
        if let Err(e) = migrate(&root) {
            eprintln!("CloudWave: ошибка переноса данных: {e}");
        }
    }
}

#[test]
fn copies_once_without_overwriting() {
    let root = std::env::temp_dir().join(glib::uuid_string_random());
    fs::create_dir_all(root.join("volna/profiles/1")).unwrap();
    fs::create_dir_all(root.join("cloudwave")).unwrap();
    let src = root.join("volna/profiles/1/history.json");
    fs::write(&src, "[]").unwrap();
    fs::write(root.join("cloudwave/theme"), "light").unwrap();
    fs::write(root.join("volna/theme"), "dark").unwrap();
    fs::write(root.join("volna/session.json"), "legacy").unwrap();
    migrate(&root).unwrap();
    assert!(!root.join("cloudwave/session.json").exists());
    assert!(root.join("volna/session.json").exists());
    let copy = root.join("cloudwave/profiles/1/history.json");
    assert_eq!(fs::read(&src).unwrap(), fs::read(&copy).unwrap());
    assert_eq!(fs::read(root.join("cloudwave/theme")).unwrap(), b"light");
    fs::remove_file(&copy).unwrap();
    migrate(&root).unwrap();
    assert!(!copy.exists());
    fs::remove_dir_all(root).unwrap();
}
