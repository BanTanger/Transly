//! The data-root lock, not the presence of its file or the wake transport,
//! determines which process may start the engine and touch the store.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;

use tauri::{plugin, Manager, Runtime};

struct Primary {
    _lock: File,
}

fn acquire(root: &Path) -> io::Result<Option<Primary>> {
    let runtime = root.join("runtime");
    fs::create_dir_all(&runtime)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ only; deny writes and deletion.
    }
    let file = match options.open(runtime.join("app.lock")) {
        Ok(file) => file,
        #[cfg(windows)]
        Err(error) if error.raw_os_error() == Some(32) => return Ok(None), // ERROR_SHARING_VIOLATION
        Err(error) => return Err(error),
    };
    #[cfg(unix)]
    match file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Ok(None),
        Err(fs::TryLockError::Error(error)) => return Err(error),
    }
    Ok(Some(Primary { _lock: file }))
}

pub(crate) fn lock_plugin<R: Runtime>() -> plugin::TauriPlugin<R> {
    plugin::Builder::new("instance-lock")
        .setup(|app, _| {
            let root = crate::data_root(app).map_err(io::Error::other)?;
            let Some(primary) = acquire(&root)? else {
                #[cfg(target_os = "macos")]
                mac::wake();
                std::process::exit(0);
            };
            app.manage(primary);
            #[cfg(target_os = "macos")]
            mac::listen(app.clone());
            Ok(())
        })
        .build()
}

// The upstream macOS plugin unlinks a fixed /tmp path before listening.
// A session notification has no file to replace and carries no argv or cwd.
#[cfg(target_os = "macos")]
mod mac {
    #![allow(unsafe_code)]

    use block2::RcBlock;
    use objc2_foundation::{ns_string, NSDistributedNotificationCenter, NSNotification, NSString};
    use std::ptr::NonNull;
    use tauri::{AppHandle, Runtime};

    fn name() -> &'static NSString {
        ns_string!("com.transly.app.show-launcher")
    }

    pub(super) fn wake() {
        // SAFETY: no object or user info crosses the session boundary.
        unsafe {
            NSDistributedNotificationCenter::defaultCenter()
                .postNotificationName_object_userInfo_deliverImmediately(name(), None, None, true);
        }
    }

    pub(super) fn listen<R: Runtime>(app: AppHandle<R>) {
        let callback = RcBlock::new(move |_: NonNull<NSNotification>| {
            let _ = crate::desktop_windows::show_launcher(&app);
        });
        // SAFETY: Foundation copies the block. It captures only a Send + Sync
        // handle, ignores the notification and lives for the primary's lifetime.
        let _observer = unsafe {
            NSDistributedNotificationCenter::defaultCenter()
                .addObserverForName_object_queue_usingBlock(Some(name()), None, None, &callback)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_process_cannot_claim_or_change_the_primary_lock() {
        const CHILD_ROOT: &str = "TRANSLY_TEST_SECOND_PROCESS_ROOT";
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            assert!(acquire(Path::new(&root)).unwrap().is_none());
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let runtime = root.path().join("runtime");
        fs::create_dir(&runtime).unwrap();
        let path = runtime.join("app.lock");
        fs::write(&path, "keep").unwrap();
        let primary = acquire(root.path()).unwrap().expect("unlocked stale file");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "instance::tests::second_process_cannot_claim_or_change_the_primary_lock"])
            .env(CHILD_ROOT, root.path())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(acquire(root.path()).unwrap().is_none());
        drop(primary);
        assert_eq!(fs::read_to_string(&path).unwrap(), "keep");
        assert!(acquire(root.path()).unwrap().is_some());
    }

    #[test]
    fn lock_io_errors_do_not_grant_ownership() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("runtime"), "not a directory").unwrap();
        assert!(acquire(root.path()).is_err());
    }
}
