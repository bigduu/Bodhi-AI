//! Switch a verified Lotus tree behind the existing owned Bamboo listener.
use super::*;
use crate::bamboo_update_page::{webview_url, UpdatePage};
use crate::component_channel::UpdateKind;
use crate::i18n::Locale;
use std::path::Path;
use tempfile::TempDir;

impl Manager {
    pub(super) async fn stage_lotus(
        &self,
        frontend: &VerifiedFrontend,
        pair: &Combination,
    ) -> Result<TempDir, String> {
        let parent = self.profile.state_dir.clone();
        let source = frontend
            .static_dir
            .clone()
            .ok_or("Missing Lotus Next directory")?;
        let release = pair.lotus.clone();
        tokio::task::spawn_blocking(move || {
            crate::frontend::stage_live_release(&parent, &source, &release)
        })
        .await
        .map_err(|e| e.to_string())?
    }

    fn validate_lotus(&self, update: &SelectedUpdate) -> Result<Journal, String> {
        let journal = Journal::read(&self.profile)?;
        let active = update.validate_transition(&journal)?;
        if update.candidate.update_kind(active) != Some(UpdateKind::Lotus)
            || PlannedRestart::read(&self.profile)?.is_some()
            || journal::read_downloaded(&self.profile)?.as_ref() != Some(&update.candidate)
            || journal::read_skipped(&self.profile)?.contains(&update.candidate.identity())
        {
            return Err("The selected Lotus Next update changed".into());
        }
        check_component_floor(&self.profile, &active.bamboo.version)?;
        Ok(journal)
    }

    fn commit_lotus(&self, update: &SelectedUpdate) -> Result<(), String> {
        let _lock = self.profile.update_lock()?;
        let mut journal = self.validate_lotus(update)?;
        journal.record(&update.candidate, None);
        journal.activate(&update.candidate);
        journal.save(&self.profile)?;
        if let Err(error) = journal::clear_downloaded(&self.profile, &update.candidate) {
            log::warn!("Cannot clear the completed Lotus download: {error}");
        }
        Ok(())
    }

    pub(super) async fn refresh_lotus<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        update: &SelectedUpdate,
        locale: Locale,
        automatic: bool,
    ) -> Result<(), String> {
        let pair = &update.candidate;
        let prepared = self.reopen_downloaded_update(pair).await?;
        let staged = self.stage_lotus(&prepared.frontend, pair).await?;
        let serving = self
            .live_lotus
            .lock()
            .map_err(|e| e.to_string())?
            .as_ref()
            .ok_or("No managed Lotus Next workspace")?
            .path()
            .to_owned();
        let window = app
            .get_webview_window("main")
            .ok_or("Missing Bodhi workspace")?;
        let runtime = app.state::<crate::sidecar::SidecarState>();
        let owner = runtime.owned_startup_status()?;
        let port = crate::web_service_port();
        let url = workspace_url(port, &prepared)?;
        let page = app.state::<UpdatePage>();
        let saved = webview_url(&window).ok_or("Missing Lotus Next route")?;
        if automatic && !self.can_refresh_in_background(app) {
            return Err(locale.text("updates.lotusBusy").into());
        }
        ensure_idle_editor(&window, locale).await?;
        let mut swap = {
            let _lock = self.profile.update_lock()?;
            self.validate_lotus(update)?;
            Swap::begin(serving, staged)?
        };
        // Prove both the entrypoint and the Bootstrap contract on the original child.
        verify_owned_component(port, &owner, pair, &prepared, 5).await?;
        ensure_idle_editor(&window, locale).await?;
        if webview_url(&window).as_ref() != Some(&saved)
            || (automatic && !self.can_refresh_in_background(app))
        {
            return Err(locale.text("updates.lotusBusy").into());
        }
        page.begin_refresh(saved.clone(), &url)?;
        let result = async {
            page.resume_verified(&window, &url).await?;
            if crate::sidecar::owned_version(port, &owner).await? != pair.bamboo.version {
                return Err("The active Bamboo version changed".into());
            }
            self.commit_lotus(update)
        }
        .await;
        if let Err(error) = result {
            swap.restore()?;
            // A failed navigation is still guarded. A failed save follows a completed one.
            if page.needs_restore() {
                page.resume(&window)?;
            } else {
                window.navigate(saved).map_err(|e| e.to_string())?;
            }
            return Err(error);
        }
        swap.pending = false;
        Ok(())
    }
}

// Ask for one boolean only. No input, draft or attachment data crosses the bridge.
const IDLE_EDITOR: &str = r#"(() => !Array.from(document.querySelectorAll(
    'textarea, input:not([type]), input[type=text], input[type=file], [contenteditable=true], [role=textbox]'
)).some(el => el.getClientRects().length && (el.value || el.innerText || '').trim().length))()"#;

async fn ensure_idle_editor<R: Runtime>(
    window: &WebviewWindow<R>,
    locale: Locale,
) -> Result<(), String> {
    let (send, mut receive) = tokio::sync::mpsc::channel(1);
    window
        .eval_with_callback(IDLE_EDITOR, move |result| {
            let _ = send.try_send(result);
        })
        .map_err(|e| e.to_string())?;
    match tokio::time::timeout(Duration::from_secs(3), receive.recv()).await {
        Ok(Some(result)) if result == "true" => Ok(()),
        _ => Err(locale.text("updates.lotusBusy").into()),
    }
}

// Both roots are siblings on the same volume. Their dist directories move together
// with the manifest. Never replace, rename or share writable files with a cache slot.
struct Swap {
    serving: PathBuf,
    staged: Option<TempDir>,
    pending: bool,
}

impl Swap {
    fn begin(serving: PathBuf, staged: TempDir) -> Result<Self, String> {
        exchange(&serving, staged.path())?;
        Ok(Self {
            serving,
            staged: Some(staged),
            pending: true,
        })
    }

    fn restore(&mut self) -> Result<(), String> {
        if self.pending {
            self.pending = false;
            let previous = self
                .staged
                .take()
                .ok_or("Missing previous Lotus workspace")?;
            if let Err(error) = exchange(&self.serving, previous.path()) {
                return Err(format!(
                    "Failed to restore Lotus Next: {error}. Previous files retained at {}",
                    previous.keep().display()
                ));
            }
        }
        Ok(())
    }
}

impl Drop for Swap {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            log::error!("{error}");
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn exchange(a: &Path, b: &Path) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let encode = |path: &Path| {
        std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())
    };
    let (a, b) = (encode(a)?, encode(b)?);
    // SAFETY: both C strings remain alive and NUL-terminated throughout this call.
    let result = unsafe {
        #[cfg(target_os = "macos")]
        {
            libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP)
        }
        #[cfg(target_os = "linux")]
        {
            libc::renameat2(
                libc::AT_FDCWD,
                a.as_ptr(),
                libc::AT_FDCWD,
                b.as_ptr(),
                libc::RENAME_EXCHANGE,
            )
        }
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().to_string())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn exchange(a: &Path, b: &Path) -> Result<(), String> {
    use std::fs::rename;
    let backup = a.with_file_name(format!("lotus-previous-{}", uuid::Uuid::new_v4()));
    rename(a, &backup).map_err(|e| e.to_string())?;
    if let Err(error) = rename(b, a) {
        rename(&backup, a).map_err(|e| format!("{error}. Cannot restore {backup:?}: {e}"))?;
        return Err(error.to_string());
    }
    if let Err(error) = rename(&backup, b) {
        rename(a, b)
            .and_then(|_| rename(&backup, a))
            .map_err(|e| format!("{error}. Cannot restore {backup:?}: {e}"))?;
        return Err(error.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontend::{hash_bytes, stage_live_release};
    use std::fs;

    #[test]
    fn exchange_restores_on_interruption_and_preserves_confirmed_files() {
        let root = tempfile::tempdir().unwrap();
        let make = |text: &str| {
            let dir = tempfile::tempdir_in(root.path()).unwrap();
            fs::write(dir.path().join("index.html"), text).unwrap();
            dir
        };
        let live = make("one");
        let read = || fs::read_to_string(live.path().join("index.html")).unwrap();
        {
            let _interrupted = Swap::begin(live.path().into(), make("two")).unwrap();
            assert_eq!(read(), "two");
        }
        assert_eq!(read(), "one");
        let mut committed = Swap::begin(live.path().into(), make("three")).unwrap();
        committed.pending = false;
        drop(committed);
        assert_eq!(read(), "three");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn staged_tree_is_independent_and_must_match_the_approved_inventory() {
        let [mut release, _] = component_channel::tests::lotus_fixtures().await;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("source");
        fs::create_dir(&dir).unwrap();
        let index = dir.join("index.html");
        fs::write(&index, "hello").unwrap();
        let hash = hash_bytes(b"hello");
        release.resources_sha256 = hash_bytes(format!("index.html\0{}\0{hash}\n", 5).as_bytes());
        let manifest = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1, "packageName":"@bigduu/lotus-next", "packageVersion":release.version,
            "sourceRevision":release.source_revision,"sourceDirty":false,"entrypoint":"index.html",
            "resourcesSha256":release.resources_sha256,
            "resources":[{"path":"index.html","size":5,"sha256":hash}]
        })).unwrap();
        release.manifest_sha256 = hash_bytes(&manifest);
        fs::write(dir.join("lotus-next-manifest.json"), manifest).unwrap();
        let live = stage_live_release(root.path(), &dir, &release).unwrap();
        fs::write(&index, "other").unwrap();
        assert_eq!(
            fs::read(live.path().join("dist/index.html")).unwrap(),
            b"hello"
        );
        assert!(stage_live_release(root.path(), &dir, &release).is_err());
        #[cfg(unix)]
        {
            fs::remove_file(&index).unwrap();
            std::os::unix::fs::symlink(live.path().join("dist/index.html"), index).unwrap();
            assert!(stage_live_release(root.path(), &dir, &release).is_err());
        }
    }

    #[tokio::test]
    async fn only_a_current_verified_lotus_transition_can_commit_and_is_reversible() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open(dir.path()).unwrap();
        let manager = Manager::new(profile.clone()).unwrap();
        let active = component_channel::tests::initial_combination().await;
        let channel = component_channel::tests::fixture_channel_with_independent_updates();
        let mut update = SelectedUpdate {
            current_sequence: active.sequence,
            current: active.identity(),
            candidate: channel
                .select_updates(&active, None)
                .unwrap()
                .into_iter()
                .find(|c| c.update_kind(&active) == Some(UpdateKind::Lotus))
                .unwrap()
                .clone(),
        };
        Journal {
            active: Some(active.clone()),
            ..Default::default()
        }
        .save(&profile)
        .unwrap();
        assert!(manager.commit_lotus(&update).is_err());
        let target = update.candidate.clone();
        update.candidate.bamboo.version = "2026.12.10".into();
        journal::save_downloaded(&profile, &update.candidate).unwrap();
        assert!(manager.commit_lotus(&update).is_err());
        update.candidate = target.clone();
        journal::save_downloaded(&profile, &target).unwrap();
        journal::save_skipped(&profile, &[target.identity()]).unwrap();
        assert!(manager.commit_lotus(&update).is_err());
        journal::save_skipped(&profile, &[]).unwrap();
        manager.commit_lotus(&update).unwrap();
        assert!(manager.commit_lotus(&update).is_err());
        let journal = Journal::read(&profile).unwrap();
        assert_eq!(journal.lotus_rollback_target(), Some(&active));
        assert_eq!(journal.active, Some(target));
        assert!(journal.queued.is_none() && journal.trial.is_none());
        assert_eq!(journal.history.len(), 1);
        assert!(journal::read_downloaded(&profile).unwrap().is_none());
    }
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
#[tokio::test]
#[ignore = "requires the published macOS ARM64 Bamboo .5 and Lotus .10/.11 fixtures"]
async fn published_lotus_exchanges_on_one_owned_bamboo_process() {
    use crate::frontend::{hash_bytes, inspect_release_archive, stage_live_release};
    use std::fs;
    let source = PathBuf::from(std::env::var_os("BODHI_LIVE_TEST_DIR").unwrap());
    let kernel = source.join("bamboo-sample");
    assert_eq!(
        hash_bytes(&fs::read(&kernel).unwrap()),
        "41b77417bee4e9da7552a33e421839fca941eaee2629025446c3fe0f2518fa18"
    );
    let root = tempfile::tempdir().unwrap();
    let profile = Profile::open(root.path()).unwrap();
    let mut pair = component_channel::tests::initial_combination().await;
    pair.bamboo.version = "2026.12.5".into();
    pair.producer_release = true;
    let make = |version: &str, digest: &str| {
        let dir = tempfile::tempdir_in(root.path()).unwrap();
        let bytes = fs::read(source.join(format!("{version}.tgz"))).unwrap();
        assert_eq!(hash_bytes(&bytes), digest);
        let release = inspect_release_archive(version, &bytes, dir.path()).unwrap();
        let dist = dir.path().join("dist");
        let stage = stage_live_release(root.path(), &dist, &release).unwrap();
        let frontend = VerifiedFrontend {
            index_hash: Some(hash_bytes(&fs::read(dist.join("index.html")).unwrap())),
            static_dir: Some(dist),
            manifest_sha256: Some(release.manifest_sha256.clone()),
        };
        (
            dir,
            stage,
            release,
            Prepared {
                frontend,
                kernel: VerifiedKernel {
                    executable: kernel.clone(),
                    version: "2026.12.5".into(),
                },
                browser: None,
            },
        )
    };
    let (_old, live, original, old) = make(
        "2026.12.10",
        "1ebfe7771c14bdd74eb9bbf0bbf12a8a365820be787ac955840068dc20539250",
    );
    let (_new, next, candidate, new) = make(
        "2026.12.11",
        "b6bbdee49badcaa09a6e4e52d271d4f7d8a2698f6d07032165fecc07317caeab",
    );
    assert_ne!(old.frontend.index_hash, new.frontend.index_hash);
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let runtime = crate::sidecar::SidecarState::default();
    let mut child = std::process::Command::new(kernel);
    child
        .current_dir(root.path())
        .env_clear()
        .env("HOME", root.path())
        .env("CFFIXED_USER_HOME", root.path())
        .env("BAMBOO_JIANDU_DATA_DIR", root.path().join("jiandu"))
        .env("RUST_LOG", "info")
        .args([
            "serve",
            "--parent-pid",
            &std::process::id().to_string(),
            "--bind",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--workers",
            "1",
            "--data-dir",
        ])
        .arg(&profile.data)
        .arg("--static-dir")
        .arg(live.path().join("dist"));
    let owner = runtime
        .start(
            child,
            profile.writer().unwrap(),
            port,
            Some(&profile.state_dir),
        )
        .unwrap();
    let check: Result<(),String> = async {
        pair.lotus = original.clone();
        verify_owned_component(port,&owner,&pair,&old,30).await?;
        let mut swap = Swap::begin(live.path().to_owned(), next)?;
        pair.lotus = candidate;
        verify_owned_component(port,&owner,&pair,&new,5).await?;
        swap.restore()?;
        pair.lotus = original;
        verify_owned_component(port,&owner,&pair,&old,5).await?;
        assert!(owner.is_ready() && !runtime.owned_has_exited()? && profile.writer().is_err());
        eprintln!("Original child on port {port}, checked Lotus .10 to .11 and back with API health, live Bootstrap and index digest");
        Ok(())
    }.await;
    runtime.stop().await.unwrap();
    check.unwrap();
}
