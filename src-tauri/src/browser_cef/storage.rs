//! CEF is a writer in the same APFS account as the authenticated Host. Its
//! lifetime extends past a Host disconnect, so keep an independent shared
//! reset gate and pin the volume until CefShutdown has returned.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        io::AsRawFd,
    },
    path::{Path, PathBuf},
    sync::Mutex,
};

const QUOTA: u64 = 402_653_184; // Bamboo mac_apfs_fixed_v1
const RESET_GATE: &str = "browser-profiles/.bamboo-profile-reset.lock";

#[derive(Default)]
pub(super) struct Storage(Mutex<Option<Pin>>);

struct Pin {
    cache: PathBuf,
    directory: File,
    _reset_gate: Option<File>,
}

fn invalid() -> io::Error {
    io::Error::other("browser_storage_identity_invalid")
}

fn directory(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)?;
    let stat = file.metadata()?;
    if stat.uid() != unsafe { libc::geteuid() }
        || stat.mode() & 0o777 != 0o700
        || path.canonicalize()? != path
    {
        return Err(invalid());
    }
    Ok(file)
}

fn bind(path: &Path, directory: &File) -> io::Result<()> {
    let stat = directory.metadata()?;
    let current = fs::symlink_metadata(path)?;
    if stat.dev() != current.dev() || stat.ino() != current.ino() || path.canonicalize()? != path {
        return Err(invalid());
    }
    Ok(())
}

fn reset_gate(data: &Path) -> io::Result<File> {
    let path = data.join(RESET_GATE);
    let gate = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)?;
    let stat = gate.metadata()?;
    if !stat.is_file()
        || stat.nlink() != 1
        || stat.uid() != unsafe { libc::geteuid() }
        || stat.mode() & 0o777 != 0o600
    {
        return Err(invalid());
    }
    gate.try_lock_shared().map_err(io::Error::from)?;
    bind(&path, &gate)?;
    Ok(gate)
}

// The Host has inspected the exact attached image and quota. Reject ordinary
// directories, replacement volumes, and a full volume before admitting a tab.
fn capacity(dir: &File) -> io::Result<()> {
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::fstatfs(dir.as_raw_fd(), info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    if info.f_blocks.checked_mul(u64::from(info.f_bsize)) != Some(QUOTA)
        || unsafe { std::ffi::CStr::from_ptr(info.f_fstypename.as_ptr()) }.to_bytes() != b"apfs"
    {
        return Err(invalid());
    }
    // In the 384 MiB image APFS refused a 1 MiB allocation with 5 MiB
    // still advertised. Keep 8 MiB headroom for metadata and shutdown.
    if info.f_bavail.saturating_mul(u64::from(info.f_bsize)) < 8 * 1024 * 1024 {
        return Err(io::Error::from_raw_os_error(libc::ENOSPC));
    }
    Ok(())
}

impl Pin {
    fn open(data: &Path, identity: &Value) -> io::Result<Self> {
        let gate = reset_gate(data)?;
        let key = format!(
            "{:x}",
            Sha256::digest(b"bamboo-browser-shared-account-v1\0")
        );
        let profile = data.join("browser-storage-v1/mounted/profiles").join(key);
        let account = directory(&profile)?;
        let stat = account.metadata()?;
        // The socket carries identity only, never a client-selected path.
        if identity["dev"] != stat.dev().to_string()
            || identity["ino"] != stat.ino().to_string()
            || stat.dev() == gate.metadata()?.dev()
        {
            return Err(invalid());
        }
        capacity(&account)?;
        let cache = profile.join("BodhiCEF");
        match fs::DirBuilder::new().mode(0o700).create(&cache) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        let directory = directory(&cache)?;
        if directory.metadata()?.dev() != stat.dev() {
            return Err(invalid());
        }
        bind(&profile, &account)?;
        Ok(Self {
            cache,
            directory,
            _reset_gate: Some(gate),
        })
    }

    fn validate(&self) -> io::Result<()> {
        bind(&self.cache, &self.directory)?;
        if self._reset_gate.is_some() {
            capacity(&self.directory)?;
        }
        Ok(())
    }
}

impl Storage {
    pub(super) fn admit(&self, root: &Path, identity: &Value) -> io::Result<()> {
        let state = root.parent().ok_or_else(invalid)?;
        let mut active = self.0.lock().map_err(|_| invalid())?;
        // The bare six-view harness has no Bamboo server, disk image or
        // credentials. Only that test build gets its own disposable directory.
        #[cfg(bodhi_cef_fixture)]
        if state.file_name().is_none_or(|s| s != ".bodhi-kernel") && identity.is_null() {
            let cache = root.join("profile");
            if active.is_none() {
                fs::DirBuilder::new().mode(0o700).create(&cache)?;
                *active = Some(Pin {
                    directory: directory(&cache)?,
                    cache,
                    _reset_gate: None,
                });
            }
            return Ok(());
        }
        if state.file_name().is_none_or(|s| s != ".bodhi-kernel") || identity.is_null() {
            return Err(invalid());
        }
        let next = Pin::open(state.parent().ok_or_else(invalid)?, identity)?;
        if let Some(prior) = &*active {
            prior.validate()?;
            bind(&next.cache, &prior.directory)?;
        } else {
            *active = Some(next);
        }
        Ok(())
    }

    pub(super) fn cache(&self) -> io::Result<PathBuf> {
        let active = self.0.lock().map_err(|_| invalid())?;
        let pin = active.as_ref().ok_or_else(invalid)?;
        pin.validate()?;
        Ok(pin.cache.clone())
    }

    pub(super) fn close(&self) {
        if let Ok(mut active) = self.0.lock() {
            *active = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, os::unix::fs::symlink, process::Command};

    fn private(path: &Path) {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .unwrap();
    }
    fn setup(data: &Path) -> (PathBuf, PathBuf, File) {
        let root = data.join(".bodhi-kernel/BodhiCEF");
        let key = format!(
            "{:x}",
            Sha256::digest(b"bamboo-browser-shared-account-v1\0")
        );
        let profile = data.join("browser-storage-v1/mounted/profiles").join(key);
        private(&root);
        private(&profile);
        private(&data.join("browser-profiles"));
        let gate = OpenOptions::new()
            .write(true)
            .read(true)
            .create_new(true)
            .mode(0o600)
            .open(data.join(RESET_GATE))
            .unwrap();
        (root, profile, gate)
    }
    fn identity(path: &Path) -> Value {
        let stat = path.metadata().unwrap();
        serde_json::json!({"dev":stat.dev().to_string(),"ino":stat.ino().to_string()})
    }

    #[test]
    fn ordinary_directory_and_missing_proof_never_initialize_cef() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let (root, profile, gate) = setup(&data);
        let storage = Storage::default();
        assert!(storage.admit(&root, &Value::Null).is_err());
        assert!(storage.admit(&root, &identity(&profile)).is_err());
        assert!(storage.cache().is_err());
        assert!(!profile.join("BodhiCEF").exists());
        assert!(!root.join("profile").exists());
        let held = reset_gate(&data).unwrap();
        assert!(gate.try_lock().is_err());
        drop(held);
        gate.try_lock().unwrap();
        assert!(reset_gate(&data).is_err());
    }

    #[test]
    fn cache_replacement_and_aliases_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let cache = data.join("cache");
        private(&cache);
        let original = directory(&cache).unwrap();
        fs::rename(&cache, data.join("old")).unwrap();
        private(&cache);
        assert!(bind(&cache, &original).is_err());
        symlink(&cache, data.join("alias")).unwrap();
        assert!(directory(&data.join("alias")).is_err());
    }

    struct Mount(PathBuf, PathBuf);
    impl Drop for Mount {
        fn drop(&mut self) {
            let status = Command::new("/usr/bin/hdiutil")
                .arg("detach")
                .arg(&self.1)
                .status();
            if status.is_ok_and(|s| s.success()) {
                let _ = fs::remove_dir_all(&self.0);
            } else {
                eprintln!("Retaining test image at {}", self.0.display());
            }
        }
    }

    #[test]
    #[ignore = "creates and fills a disposable, fixed 512 MiB APFS disk image"]
    fn actual_account_quota_blocks_writes_and_reopens_after_space_is_freed() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let mount = data.join("browser-storage-v1/mounted");
        let image = data.join("browser-storage-v1/account.dmg");
        private(&mount);
        assert!(Command::new("/usr/bin/hdiutil")
            .args([
                "create",
                "-size",
                "512m",
                "-type",
                "UDIF",
                "-fs",
                "APFS",
                "-fsargs",
                "-q 402653184",
                "-volname",
                "BodhiCefQuotaTest"
            ])
            .arg(&image)
            .status()
            .unwrap()
            .success());
        let _retained = tmp.keep();
        assert!(Command::new("/usr/bin/hdiutil")
            .args(["attach", "-nobrowse", "-mountpoint"])
            .arg(&mount)
            .arg(&image)
            .status()
            .unwrap()
            .success());
        let _mounted = Mount(data.clone(), mount);
        let (root, profile, gate) = setup(&data);
        let storage = Storage::default();
        let proof = identity(&profile);
        assert!(storage.admit(&root, &identity(&data)).is_err());
        let cache = profile.join("BodhiCEF");
        symlink(&root, &cache).unwrap();
        assert!(storage.admit(&root, &proof).is_err());
        fs::remove_file(&cache).unwrap();
        storage.admit(&root, &proof).unwrap();
        storage.admit(&root, &proof).unwrap();
        assert_eq!(storage.cache().unwrap(), cache);
        assert!(gate.try_lock().is_err());
        let file = cache.join("fill");
        let mut output = File::create(&file).unwrap();
        let block = vec![42; 1024 * 1024];
        let error = (0..400)
            .try_for_each(|_| output.write_all(&block))
            .unwrap_err();
        assert!(matches!(
            error.raw_os_error(),
            Some(libc::ENOSPC | libc::EDQUOT)
        ));
        drop(output);
        assert!(storage.cache().is_err());
        assert!(storage.admit(&root, &proof).is_err());
        assert!(!root.join("profile").exists());
        fs::remove_file(&file).unwrap();
        assert_eq!(storage.cache().unwrap(), cache);
        storage.close();
        gate.try_lock().unwrap();
    }
}
