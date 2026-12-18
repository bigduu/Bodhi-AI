use anyhow::{ensure, Context, Result};
use bodhi_lib::component_browser::{cached_runtime_candidates, download_pinned};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Component, Path},
    process::Command,
};
use tempfile::{tempdir_in, TempDir};

type Files = BTreeMap<String, (String, u32)>;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Part {
    sha256: String,
    size: u64,
    files: Files,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    identifier: String,
    parts: BTreeMap<String, Part>,
}
const PREFIX: &str = "Contents/Resources/browser-runtime/";
const PARTS: [&str; 4] = ["cef", "node", "playwright", "shell"];

fn digest(mut file: impl Read) -> Result<String> {
    let mut h = Sha256::new();
    io::copy(&mut file, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}
fn valid(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn safe(name: &str) -> bool {
    name.starts_with("Contents/")
        && !name.contains("headless-shell")
        && !name.starts_with(&format!("{PREFIX}chromium"))
        && !name.contains(['\\', '\0'])
        && Path::new(name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        && !name.split('/').any(|s| s.is_empty() || s == ".")
}
fn read_manifest(path: &Path, pin: &str) -> Result<Manifest> {
    let mut data = Vec::new();
    File::open(path)?
        .take(8 * 1024 * 1024 + 1)
        .read_to_end(&mut data)?;
    ensure!(
        data.len() <= 8 * 1024 * 1024 && valid(pin) && digest(&data[..])? == pin,
        "Untrusted manifest"
    );
    let m: Manifest = serde_json::from_slice(&data)?;
    ensure!(
        m.schema == 1
            && m.parts.len() == 4
            && (m.identifier == "com.bodhi.app"
                || (cfg!(debug_assertions) && m.identifier == "local.bodhi.cef.fixture")),
        "Unsupported CEF assembly"
    );
    let mut seen = std::collections::HashSet::new();
    for key in PARTS {
        let p = m.parts.get(key).context("Missing CEF component")?;
        ensure!(
            valid(&p.sha256) && (1..=2_147_483_648).contains(&p.size) && !p.files.is_empty(),
            "Invalid CEF component"
        );
        for (name, (sha, mode)) in &p.files {
            ensure!(
                safe(name) && seen.insert(name) && valid(sha) && *mode <= 0o777,
                "Invalid component inventory"
            );
        }
    }
    for required in [
        "Contents/Frameworks/Chromium Embedded Framework.framework/Chromium Embedded Framework",
        "Contents/Resources/browser-runtime/host.cjs",
        "Contents/Resources/browser-runtime/node/node",
        "Contents/Resources/browser-runtime/node_modules/playwright-core/package.json",
        "Contents/Info.plist",
    ] {
        ensure!(seen.contains(&required.to_owned()), "Incomplete CEF bundle");
    }
    Ok(m)
}
fn owned(path: &Path) -> Result<()> {
    if !path.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(path)?;
    }
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
        "Expected a private installer directory"
    );
    Ok(())
}
fn inventory(root: &Path, dir: &Path, files: &mut Files) -> Result<()> {
    ensure!(
        dir.symlink_metadata()?.is_dir(),
        "Unexpected link in bundle"
    );
    for e in fs::read_dir(dir)? {
        let p = e?.path();
        let meta = p.symlink_metadata()?;
        if meta.is_dir() {
            inventory(root, &p, files)?;
            continue;
        }
        ensure!(
            meta.is_file() && meta.nlink() == 1,
            "Unexpected file in bundle"
        );
        let name = p
            .strip_prefix(root)?
            .to_str()
            .context("Invalid path")?
            .to_owned();
        ensure!(safe(&name), "Unexpected path");
        files.insert(name, (digest(File::open(p)?)?, meta.mode() & 0o7777));
    }
    Ok(())
}
fn verify(root: &Path, expected: &Files) -> Result<()> {
    let mut got = Files::new();
    inventory(root, root, &mut got)?;
    ensure!(
        got == *expected,
        "Installed files or permissions differ from signed inputs"
    );
    Ok(())
}
fn signature(app: &Path, id: &str) -> Result<()> {
    ensure!(app.symlink_metadata()?.is_dir(), "Invalid app");
    let mut check = Command::new("/usr/bin/codesign");
    check.args(["--verify", "--deep", "--strict"]);
    if cfg!(debug_assertions) {
        check.arg(format!("-R=identifier \"{id}\""));
    } else {
        let team = option_env!("BODHI_CEF_TEAM_ID").context("Missing pinned signing team")?;
        ensure!(
            team.len() == 10
                && team
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()),
            "Invalid team"
        );
        check.arg(format!("-R=anchor apple generic and identifier \"{id}\" and certificate leaf[subject.OU] = \"{team}\""));
    }
    ensure!(check.arg(app).status()?.success(), "Signature rejected");
    if !cfg!(debug_assertions) {
        ensure!(
            Command::new("/usr/sbin/spctl")
                .args(["--assess", "--type", "execute"])
                .arg(app)
                .status()?
                .success(),
            "Gatekeeper rejected the application"
        );
    }
    Ok(())
}
fn transfer(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst.parent().context("Invalid destination")?)?;
    let from = CString::new(src.as_os_str().as_bytes())?;
    let to = CString::new(dst.as_os_str().as_bytes())?;
    if unsafe {
        libc::clonefile(from.as_ptr(), to.as_ptr(), 0x0001 /* CLONE_NOFOLLOW */)
    } != 0
    {
        let err = io::Error::last_os_error();
        if !matches!(err.raw_os_error(), Some(libc::EXDEV | libc::ENOTSUP)) {
            return Err(err.into());
        }
        let mut input = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(src)?;
        let mut output = File::create_new(dst)?;
        io::copy(&mut input, &mut output)?;
        output.set_permissions(input.metadata()?.permissions())?;
    }
    Ok(())
}
fn expand(file: File, stage: &Path, part: &Part) -> Result<()> {
    let reader = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(reader.take(4 * 1024 * 1024 * 1024));
    let mut total = 0u64;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let name = entry
            .path()?
            .to_str()
            .context("Invalid tar path")?
            .to_owned();
        let (_, mode) = part.files.get(&name).context("Unlisted tar entry")?;
        total = total.checked_add(entry.size()).context("Overflow")?;
        ensure!(
            entry.header().entry_type().is_file() && total <= 3 * 1024 * 1024 * 1024,
            "Invalid archive"
        );
        let dest = stage.join(name);
        fs::create_dir_all(dest.parent().unwrap())?;
        let mut out = File::create_new(&dest)?;
        io::copy(&mut entry, &mut out)?;
        out.set_permissions(fs::Permissions::from_mode(*mode))?;
    }
    verify(stage, &part.files)
}
// Reuse only exact pinned files from an older installation or cache. The
// legacy Chromium subtree is never visited or carried into the new package.
fn import(root: &Path, prefix: &str, cache: &Path, part: &Part) -> Result<TempDir> {
    let stage = tempdir_in(cache)?;
    for name in part.files.keys() {
        let rel = name
            .strip_prefix(prefix)
            .context("Unexpected component path")?;
        let source = root.join(rel);
        ensure!(
            source.canonicalize()? == source && source.symlink_metadata()?.is_file(),
            "Unexpected legacy link"
        );
        transfer(&source, &stage.path().join(name))?;
    }
    verify(stage.path(), &part.files)?;
    Ok(stage)
}

fn reuse(
    key: &str,
    part: &Part,
    cache: &Path,
    current: Option<&Path>,
    legacy: Option<&str>,
) -> Option<TempDir> {
    // The verified application can supply a matching framework even when
    // its previous archive also contained an older set of Bodhi helpers.
    if key == "cef" {
        return import(current?, "", cache, part).ok();
    }
    if !matches!(key, "node" | "playwright") {
        return None;
    }
    if let Some(path) = legacy.filter(|p| !matches!(*p, "-" | "--auto")) {
        return import(Path::new(path), PREFIX, cache, part).ok();
    }
    if let Some(stage) = current.and_then(|app| import(app, "", cache, part).ok()) {
        return Some(stage);
    }
    if legacy == Some("-") {
        return None;
    }
    cached_runtime_candidates(&bodhi_lib::app_settings::bamboo_dir())
        .find_map(|slot| import(&slot, PREFIX, cache, part).ok())
}
fn swap(a: &Path, b: &Path) -> Result<()> {
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}
pub(super) async fn run() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    ensure!(
        (3..=5).contains(&args.len()),
        "usage: bodhi-runtime PRIVATE_DIR MANIFEST ORIGIN|--rollback [LEGACY_RUNTIME|--auto|-] [DEBUG_PIN]"
    );
    let mut pin = option_env!("BODHI_CEF_MANIFEST_SHA256");
    if cfg!(debug_assertions) && args.len() == 5 {
        pin = Some(&args[4]);
    }
    let manifest = read_manifest(
        Path::new(&args[1]),
        pin.context("Build with pinned manifest SHA-256")?,
    )?;
    let root = Path::new(&args[0]);
    owned(root)?;
    let root = root.canonicalize()?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join(".installer.lock"))?;
    lock.try_lock()
        .context("Another CEF installation is in progress")?;
    let app = root.join("Bodhi AI.app");
    let previous = root.join(".previous.app");
    // A running desktop holds a shared lock on its bundle inode.
    let current = if app.try_exists()? {
        let file = File::open(&app)?;
        file.try_lock().context("Quit Bodhi before updating")?;
        signature(&app, &manifest.identifier)?;
        Some(file)
    } else {
        None
    };
    if args[2] == "--rollback" {
        ensure!(current.is_some(), "No current installation");
        signature(&previous, &manifest.identifier)?;
        swap(&previous, &app)?;
        return Ok(());
    }
    let cache = root.join(".runtime");
    owned(&cache)?;
    let work = tempdir_in(&root)?;
    let assembled = work.path().join("Bodhi AI.app");
    let mut all = Files::new();
    for key in PARTS {
        let part = &manifest.parts[key];
        let slot = cache.join(&part.sha256);
        if verify(&slot, &part.files).is_err() {
            let existing = current.as_ref().map(|_| app.as_path());
            let stage = if let Some(stage) =
                reuse(key, part, &cache, existing, args.get(3).map(String::as_str))
            {
                eprintln!("{key} imported");
                stage
            } else {
                let stage = tempdir_in(&cache)?;
                let url = format!("{}/{}.tar.gz", args[2].trim_end_matches('/'), part.sha256);
                let mut last = None;
                let file = download_pinned(&url, &cache, &part.sha256, part.size, |got, total| {
                    let bucket = got / (4 * 1024 * 1024);
                    if last != Some(bucket) || got == total {
                        eprintln!("{key} {got}/{total}");
                        last = Some(bucket);
                    }
                })
                .await
                .map_err(anyhow::Error::msg)?;
                expand(file.reopen()?, stage.path(), part)?;
                stage
            };
            if slot.symlink_metadata().is_ok() {
                swap(stage.path(), &slot)?;
            } else {
                fs::rename(stage.path(), &slot)?;
            }
        } else {
            eprintln!("{key} cached");
        }
        for name in part.files.keys() {
            transfer(&slot.join(name), &assembled.join(name))?;
        }
        all.extend(part.files.clone());
    }
    verify(&assembled, &all)?;
    signature(&assembled, &manifest.identifier)?;
    if current.is_some() {
        if verify(&app, &all).is_ok() {
            return Ok(());
        }
        // Make the rollback snapshot durable before atomically changing the live name.
        let backup = work.path().join("prior.app");
        transfer(&app, &backup)?;
        signature(&backup, &manifest.identifier)?;
        if previous.try_exists()? {
            signature(&previous, &manifest.identifier)?;
            swap(&backup, &previous)?;
        } else {
            fs::rename(&backup, &previous)?;
        }
        swap(&assembled, &app)?;
    } else {
        fs::rename(&assembled, &app)?;
    }
    File::open(root)?.sync_all()?;
    eprintln!("Verified {}", app.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_recovers_only_the_pinned_framework_from_the_previous_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let app = root.join("Old.app");
        let name =
            "Contents/Frameworks/Chromium Embedded Framework.framework/Chromium Embedded Framework";
        let file = app.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, b"framework").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        let helper = "Contents/Frameworks/bodhi Helper.app";
        fs::create_dir(app.join(helper)).unwrap();
        let part = Part {
            sha256: "0".repeat(64),
            size: 1,
            files: Files::from([(name.into(), (digest(&b"framework"[..]).unwrap(), 0o755))]),
        };
        let stage = reuse("cef", &part, &root, Some(&app), None).unwrap();
        assert!(!stage.path().join(helper).exists());
        assert!(reuse("shell", &part, &root, Some(&app), None).is_none());
        fs::write(file, b"other engine").unwrap();
        assert!(reuse("cef", &part, &root, Some(&app), None).is_none());
        verify(stage.path(), &part.files).unwrap();
    }

    #[test]
    fn migration_rejects_changed_node_and_links_and_leaves_no_partial_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let file = root.join("node/node");
        fs::create_dir(root.join("node")).unwrap();
        fs::write(&file, b"node").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        let part = Part {
            sha256: "0".repeat(64),
            size: 1,
            files: Files::from([(
                format!("{PREFIX}node/node"),
                (digest(&b"node"[..]).unwrap(), 0o755),
            )]),
        };
        let migrate = || reuse("node", &part, &root, None, root.to_str());
        assert!(migrate().is_some());
        fs::rename(&file, root.join("original")).unwrap();
        std::os::unix::fs::symlink(root.join("original"), &file).unwrap();
        assert!(migrate().is_none());
        fs::remove_file(&file).unwrap();
        fs::write(&file, b"bad!").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(migrate().is_none());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    }

    #[test]
    fn rejects_non_bundle_paths_and_second_engine() {
        assert!(safe("Contents/Resources/CEF/LICENSE.txt"));
        for name in [
            "../Contents/test",
            "Contents/../test",
            "/Contents/test",
            "Contents/./bad",
            "Contents//bad",
            "Contents/Resources/browser-runtime/chromium/executable",
            "Contents/chrome-headless-shell",
            "Contents/a\\b",
        ] {
            assert!(!safe(name), "{name}");
        }
    }

    #[test]
    fn verified_inventory_rejects_links_extras_and_mode_changes() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("Contents");
        fs::create_dir(&dir).unwrap();
        let file = dir.join("entry");
        fs::write(&file, b"hello").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let expected = Files::from([(
            "Contents/entry".to_owned(),
            (digest(&b"hello"[..]).unwrap(), 0o600),
        )]);
        verify(root.path(), &expected).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(verify(root.path(), &expected).is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let extra = dir.join("extra");
        fs::write(&extra, b"unexpected").unwrap();
        assert!(verify(root.path(), &expected).is_err());
        fs::remove_file(&extra).unwrap();
        std::os::unix::fs::symlink(&file, &extra).unwrap();
        assert!(verify(root.path(), &expected).is_err());
    }
}
