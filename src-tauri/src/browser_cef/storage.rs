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
pub(super) struct Storage(Mutex<State>);

#[derive(Default)]
struct State {
    active: Option<Pin>,
    stopped: bool,
}

struct Pin {
    cache: PathBuf,
    directory: File,
    _reset_gate: Option<File>,
    writer: Option<WriterFence>,
}

// Process-local locks alone cannot attest to a surviving helper after a crash.
// Keep the marker outside the quota. Bamboo refuses reset while it exists.
const WRITER: &str = ".bodhi-cef-writer-v1";

struct WriterFence {
    parent: File,
    path: PathBuf,
    file: File,
}

fn boot_id() -> io::Result<uuid::Uuid> {
    let mut bytes = [0u8; 37];
    let mut length = bytes.len();
    if unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            bytes.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    } != 0
        || length != bytes.len()
        || bytes[36] != 0
    {
        return Err(invalid());
    }
    uuid::Uuid::try_parse_ascii(&bytes[..36]).map_err(|_| invalid())
}

impl WriterFence {
    // Called under the shared reset gate. The directory flock serializes
    // desktops even across atomic replacement of a previous boot's record.
    fn arm(data: &Path, boot: uuid::Uuid) -> io::Result<Self> {
        use std::io::Write;
        let root = data.join("browser-profiles");
        let parent = directory(&root)?;
        parent.try_lock().map_err(io::Error::from)?;
        let path = root.join(WRITER);
        Self::previous_boot(&path, boot)?;
        let mut temp = tempfile::NamedTempFile::new_in(data.join(".bodhi-kernel"))?;
        temp.write_all(boot.as_bytes())?;
        temp.write_all(&Sha256::digest(boot.as_bytes()))?;
        temp.as_file().sync_all()?;
        let file = temp.persist(&path).map_err(|e| e.error)?;
        parent.sync_all()?;
        Ok(Self { parent, path, file })
    }

    fn previous_boot(path: &Path, boot: uuid::Uuid) -> io::Result<bool> {
        use std::io::Read;
        match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(mut previous) => {
                let stat = previous.metadata()?;
                if !stat.is_file()
                    || stat.len() != 48
                    || stat.nlink() != 1
                    || stat.uid() != unsafe { libc::geteuid() }
                    || stat.mode() & 0o777 != 0o600
                {
                    return Err(invalid());
                }
                let mut record = [0u8; 48];
                previous.read_exact(&mut record)?;
                if record[..16] == boot.as_bytes()[..]
                    || record[16..] != Sha256::digest(&record[..16])[..]
                {
                    return Err(io::Error::other("CEF writer exit unconfirmed"));
                }
                bind(path, &previous)?;
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn clear(&self) -> io::Result<()> {
        bind(&self.path, &self.file)?;
        fs::remove_file(&self.path)?;
        self.parent.sync_all()
    }
}

// Reclaim only a verified previous-boot record before the quota volume is
// attached. Otherwise a full image could prevent both a new tab and reset.
pub(super) fn recover(data: &Path) -> io::Result<()> {
    let root = data.join("browser-profiles");
    let path = root.join(WRITER);
    if !path.try_exists()? {
        return Ok(());
    }
    let _gate = reset_gate(data)?;
    let parent = directory(&root)?;
    parent.try_lock().map_err(io::Error::from)?;
    if WriterFence::previous_boot(&path, boot_id()?)? {
        fs::remove_file(path)?;
        parent.sync_all()?;
    }
    Ok(())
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
            writer: None,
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
        let mut state_guard = self.0.lock().map_err(|_| invalid())?;
        if state_guard.stopped {
            return Err(invalid());
        }
        let active = &mut state_guard.active;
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
                    writer: None,
                });
            }
            return Ok(());
        }
        if state.file_name().is_none_or(|s| s != ".bodhi-kernel") || identity.is_null() {
            return Err(invalid());
        }
        let data = state.parent().ok_or_else(invalid)?;
        let mut next = Pin::open(data, identity)?;
        if let Some(prior) = &*active {
            prior.validate()?;
            bind(&next.cache, &prior.directory)?;
        } else {
            // A Host can disconnect and reconnect without terminating CEF.
            // Exclude another desktop writer independently of its Node lease.
            next.writer = Some(WriterFence::arm(data, boot_id()?)?);
            *active = Some(next);
        }
        Ok(())
    }

    pub(super) fn cache(&self) -> io::Result<PathBuf> {
        let state = self.0.lock().map_err(|_| invalid())?;
        if state.stopped {
            return Err(invalid());
        }
        let pin = state.active.as_ref().ok_or_else(invalid)?;
        pin.validate()?;
        Ok(pin.cache.clone())
    }

    pub(super) fn finish_shutdown(&self, confirmed: bool) {
        if let Ok(mut state) = self.0.lock() {
            if state.stopped {
                return;
            }
            state.stopped = true;
            if confirmed {
                if let Some(writer) = state.active.as_ref().and_then(|pin| pin.writer.as_ref()) {
                    if let Err(e) = writer.clear() {
                        log::warn!("Retaining CEF writer fence: {e}");
                        return;
                    }
                }
                state.active = None;
            }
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
    fn native_writer_requires_confirmed_shutdown_or_a_different_boot() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let _ = setup(&data);
        let boot = boot_id().unwrap();
        let next = uuid::Uuid::new_v4();
        let writer = WriterFence::arm(&data, boot).unwrap();
        assert!(WriterFence::arm(&data, next).is_err());
        drop(writer);
        assert!(WriterFence::arm(&data, boot).is_err());
        assert!(recover(&data).is_err());
        let writer = WriterFence::arm(&data, next).unwrap();
        drop(writer);
        // No APFS mount or free quota is needed for startup recovery.
        recover(&data).unwrap();
        assert!(!data.join("browser-profiles").join(WRITER).exists());
        let writer = WriterFence::arm(&data, boot).unwrap();
        writer.clear().unwrap();
        drop(writer);
        let writer = WriterFence::arm(&data, next).unwrap();
        fs::remove_file(&writer.path).unwrap();
        fs::write(&writer.path, b"invalid").unwrap();
        assert!(writer.clear().is_err());
        drop(writer);
        assert!(WriterFence::arm(&data, boot).is_err());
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
        let other = Storage::default();
        assert!(other.admit(&root, &proof).is_err());
        storage.finish_shutdown(false);
        assert!(storage.cache().is_err());
        assert!(storage.admit(&root, &proof).is_err());
        assert!(gate.try_lock().is_err());
        assert!(other.admit(&root, &proof).is_err());
        drop(storage); // equivalent to exit of the unconfirmed desktop
        assert!(other.admit(&root, &proof).is_err());
        let marker = data.join("browser-profiles").join(WRITER);
        assert!(marker.exists());
        fs::remove_file(&marker).unwrap(); // test-only cleanup after simulated crash
        other.admit(&root, &proof).unwrap();
        other.finish_shutdown(true);
        assert!(!marker.exists());
        assert!(other.admit(&root, &proof).is_err());
        gate.try_lock().unwrap();
    }
}
