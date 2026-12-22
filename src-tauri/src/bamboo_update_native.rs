use super::*;
use serde_json::{json, Value};
use std::net::TcpListener;

const BASELINE: &str = "2026.11.19";
const BASELINE_MANIFEST_SHA: &str =
    "2cb847499ba187ccc3da0eb76f9779a3c3dce9ac2f46725cf312186c5aca7f21";
const ARM_BASELINE: &str = "2026.11.22";
const ARM_BASELINE_MANIFEST_SHA: &str =
    "b50c37033e436a020fcf89f6a21361e0c55892e7bf1b14215a4529c6f88a6a78";

struct PublishedBaseline {
    version: &'static str,
    manifest_sha: &'static str,
    schema: u32,
}

fn published_baseline() -> PublishedBaseline {
    if matches!(
        TARGET,
        "aarch64-unknown-linux-gnu" | "aarch64-pc-windows-msvc"
    ) {
        PublishedBaseline {
            version: ARM_BASELINE,
            manifest_sha: ARM_BASELINE_MANIFEST_SHA,
            schema: 3,
        }
    } else {
        PublishedBaseline {
            version: BASELINE,
            manifest_sha: BASELINE_MANIFEST_SHA,
            schema: 2,
        }
    }
}

struct DesktopRuntime(SidecarState);

impl Drop for DesktopRuntime {
    fn drop(&mut self) {
        self.0.exit();
    }
}

fn bamboo_command(
    profile: &Profile,
    binary: &Path,
    frontend: &Path,
    scratch: &Path,
    port: u16,
) -> Command {
    let mut command = Command::new(binary);
    command.env_clear().envs(
        [
            "PATH",
            "SystemRoot",
            "SYSTEMROOT",
            "TEMP",
            "TMP",
            "TMPDIR",
            "LANG",
        ]
        .into_iter()
        .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
    );
    command
        .env("BAMBOO_JIANDU_DATA_DIR", scratch.join("jiandu"))
        .env("CFFIXED_USER_HOME", scratch)
        .env("USERPROFILE", scratch)
        .env("XDG_CONFIG_HOME", scratch.join("config"))
        .env("XDG_DATA_HOME", scratch.join("local-data"))
        .env("RUST_LOG", "warn,bamboo_server::server::entrypoints=info")
        .current_dir(scratch)
        .args([
            "serve",
            "--parent-pid",
            &std::process::id().to_string(),
            "--bind",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--data-dir",
        ])
        .arg(&profile.data)
        .arg("--static-dir")
        .arg(frontend);
    command
}

// Run explicitly on the staged native assembly. Each copy has a fresh file
// identity, so an earlier version probe cannot warm the platform's launch cache.
#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "starts four cold copies of the real bundled sidecar in isolated profiles"]
async fn concurrent_cold_starts_validate_the_serving_process() {
    let executable = std::env::current_exe().unwrap();
    let assembly = executable.parent().unwrap().parent().unwrap();
    let receipt = fs::read(assembly.join("frontend/receipt.json")).unwrap();
    let lock: Value = serde_json::from_str(BUNDLED_LOCK.unwrap()).unwrap();
    let expected = lock["version"].as_str().unwrap();
    let mut starts = Vec::new();
    for _ in 0..4 {
        let scratch = tempfile::tempdir().unwrap();
        let profile = Profile::open(scratch.path()).unwrap();
        let frontend = crate::frontend::resolve_profile(assembly, &receipt, &profile).unwrap();
        let binary = scratch.path().join("bamboo");
        let mut input = fs::File::open(assembly.join("bamboo")).unwrap();
        let mut output = fs::File::create(&binary).unwrap();
        std::io::copy(&mut input, &mut output).unwrap();
        output
            .set_permissions(input.metadata().unwrap().permissions())
            .unwrap();
        drop(output);
        starts.push(async move {
            let port = TcpListener::bind(("127.0.0.1", 0))
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            let runtime = DesktopRuntime(SidecarState::default());
            let command = bamboo_command(
                &profile,
                &binary,
                frontend.static_dir.as_ref().unwrap(),
                scratch.path(),
                port,
            );
            let start = std::time::Instant::now();
            let owner = runtime
                .0
                .start(command, profile.writer().unwrap(), port, None)
                .unwrap();
            sidecar::wait_for_owned_health(
                port,
                60,
                frontend.index_hash.as_deref(),
                &owner,
                expected,
            )
            .await
            .unwrap();
            eprintln!("Cold Bamboo {expected} ready after {:?}", start.elapsed());
            runtime.0.stop().await.unwrap();
            assert!(profile.writer().is_ok());
        });
    }
    futures_util::future::join_all(starts).await;
}

#[tokio::test]
async fn signed_lotus_update_reuses_the_same_owned_bamboo_and_profile() {
    let native_assembly = std::env::var("BAMBOO_SIDECAR_SOURCE").as_deref() == Ok("release")
        && std::env::var("LOTUS_SOURCE").as_deref() == Ok("package");
    if !native_assembly {
        return;
    }
    let [old, new] = crate::component_channel::tests::lotus_fixtures().await;
    let scratch = tempfile::tempdir().unwrap();
    let data = scratch.path().join("profile");
    fs::create_dir(&data).unwrap();
    let profile = Profile::open(&data).unwrap();
    let executable = std::env::current_exe().unwrap();
    let assembly = executable.parent().unwrap().parent().unwrap();
    let bamboo = assembly.join(format!("bamboo{}", std::env::consts::EXE_SUFFIX));
    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let runtime = DesktopRuntime(SidecarState::default());

    let (_, settings) =
        tokio::sync::watch::channel(crate::component_download::DownloadSettings::default());
    let frontend =
        crate::frontend::prepare_release(&profile.data, &old, settings.clone(), |_, _, _| {})
            .await
            .unwrap();
    let status = runtime
        .0
        .start(
            bamboo_command(
                &profile,
                &bamboo,
                frontend.static_dir.as_deref().unwrap(),
                scratch.path(),
                port,
            ),
            profile.writer().unwrap(),
            port,
            None,
        )
        .unwrap();
    sidecar::wait_for_health(port, 45, Some(&status), frontend.index_hash.as_deref())
        .await
        .unwrap();
    let bamboo_version = sidecar::owned_version(port, &status).await.unwrap();

    let mut progress = 0;
    let candidate = crate::frontend::prepare_release(
        &profile.data,
        &new,
        settings.clone(),
        |_, bytes, total| {
            assert_eq!(total, new.tarball.size_bytes);
            assert!(bytes >= progress && bytes <= new.tarball.size_bytes);
            progress = bytes;
        },
    )
    .await
    .unwrap();
    assert_eq!(progress, new.tarball.size_bytes);
    assert_ne!(frontend.static_dir, candidate.static_dir);
    let cached = crate::frontend::prepare_release(&profile.data, &new, settings, |_, _, _| {
        panic!("a verified Lotus Next cache should need no download");
    })
    .await
    .unwrap();
    assert_eq!(cached.index_hash, candidate.index_hash);
    sidecar::wait_for_health(port, 3, Some(&status), frontend.index_hash.as_deref())
        .await
        .unwrap();

    runtime.0.stop().await.unwrap();
    let status = runtime
        .0
        .start(
            bamboo_command(
                &profile,
                &bamboo,
                cached.static_dir.as_deref().unwrap(),
                scratch.path(),
                port,
            ),
            profile.writer().unwrap(),
            port,
            None,
        )
        .unwrap();
    sidecar::wait_for_health(port, 45, Some(&status), cached.index_hash.as_deref())
        .await
        .unwrap();
    assert_eq!(
        sidecar::owned_version(port, &status).await.unwrap(),
        bamboo_version
    );
    runtime.0.stop().await.unwrap();
}

#[tokio::test]
async fn published_kernel_update_preserves_profile_on_native_assembly() {
    // The canonical native feature jobs set both variables, stage verified
    // resources, and run this in the usual debug/test compilation. Bare Rust
    // checks deliberately lack those runtime inputs.
    let native_assembly = std::env::var("BAMBOO_SIDECAR_SOURCE").as_deref() == Ok("release")
        && std::env::var("LOTUS_SOURCE").as_deref() == Ok("package");
    if !native_assembly {
        return;
    }
    let baseline_release = published_baseline();
    // The update must match the browser host staged by this assembly.
    let locked: Value = serde_json::from_str(
        BUNDLED_LOCK.expect("native bundled assembly must have a Bamboo lock"),
    )
    .unwrap();
    let candidate_version = locked["version"].as_str().expect("locked Bamboo version");

    let scratch = tempfile::tempdir().unwrap();
    let profile = scratch.path().join("bamboo-data");
    fs::create_dir(&profile).unwrap();
    fs::write(profile.join("config.json"), b"{}\n").unwrap();
    let profile = Profile::open(&profile).unwrap();
    let executable = std::env::current_exe().unwrap();
    let assembly = executable.parent().unwrap().parent().unwrap();
    let receipt = fs::read(assembly.join("frontend/receipt.json")).unwrap();
    let empty_bundle = scratch.path().join("without-bundled-frontend");
    let cached = crate::frontend::resolve_or_download(&empty_bundle, &receipt, &profile)
        .await
        .unwrap();
    let reused = crate::frontend::resolve_profile(&empty_bundle, &receipt, &profile).unwrap();
    assert_eq!(reused.static_dir, cached.static_dir);
    assert_eq!(reused.index_hash, cached.index_hash);
    let frontend = cached.static_dir.unwrap();
    let index = cached.index_hash.unwrap();
    let lotus = cached.manifest_sha256.unwrap();
    assert!(frontend.starts_with(&profile.state_dir));

    let client = release_client().unwrap();
    let base = format!("{RELEASES}/v{}", baseline_release.version);
    let (schema, manifest) = download_manifest(&client, &base, baseline_release.manifest_sha)
        .await
        .unwrap();
    assert_eq!(schema, baseline_release.schema);
    let manifest: Manifest = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(manifest.schema_version, schema);
    assert_eq!(manifest.version, baseline_release.version);
    let mut artifacts = manifest
        .artifacts
        .into_iter()
        .filter(|asset| asset.target == TARGET);
    let artifact = artifacts.next().expect("native baseline artifact");
    assert!(artifacts.next().is_none());
    check_artifact(&artifact).unwrap();
    let baseline = scratch.path().join(binary_asset());
    install_binary(&client, &base, &baseline, &artifact)
        .await
        .unwrap();

    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let runtime = DesktopRuntime(SidecarState::default());
    let writer = profile.writer().unwrap();
    let surviving_writer = writer.try_clone().unwrap();
    let old_status = runtime
        .0
        .start(
            bamboo_command(&profile, &baseline, &frontend, scratch.path(), port),
            writer,
            port,
            None,
        )
        .unwrap();
    sidecar::wait_for_health(port, 45, Some(&old_status), Some(&index))
        .await
        .unwrap();
    let old_version = sidecar::owned_version(port, &old_status).await.unwrap();
    assert_eq!(old_version, baseline_release.version);
    assert!(
        Profile::open(&profile.data).unwrap().writer().is_err(),
        "a running child must own the profile even with a different port"
    );

    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let response = http
        .post(format!("http://127.0.0.1:{port}/api/v1/sessions"))
        .json(&json!({"title": "Bodhi native kernel test", "workspace_path": scratch.path()}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let session: Value = response.json().await.unwrap();
    assert_eq!(status, reqwest::StatusCode::CREATED, "{session}");
    let session_id = session["session"]["id"].as_str().unwrap();

    let updates = Updates {
        profile: profile.clone(),
        root: scratch.path().join("kernels/profile"),
        bodhi_version: "0.0.0".into(),
        lotus_manifest_sha256: lotus.clone(),
        bundled_version: old_version.clone(),
        running_version: Mutex::new(None),
    };
    updates.mark_ready(old_version, old_status);
    let mut upgrade = Upgrade {
        schema_version: 1,
        bodhi_version: "0.0.0".into(),
        lotus_manifest_sha256: lotus.into(),
        from_bamboo_version: baseline_release.version.into(),
        bamboo_version: candidate_version.into(),
        source_revision: locked["sourceRevision"]
            .as_str()
            .expect("locked Bamboo source")
            .into(),
        manifest_sha256: "a".repeat(64),
    };
    assert!(updates
        .stage(upgrade.clone())
        .await
        .unwrap_err()
        .contains("SHA-256"));
    assert!(ProfileState::read(&profile).unwrap().pending.is_none());
    upgrade.manifest_sha256 = locked["manifestSha256"]
        .as_str()
        .expect("locked Bamboo manifest digest")
        .into();
    updates.stage(upgrade).await.unwrap();
    let staged = ProfileState::read(&profile).unwrap();
    assert!(staged.selection.is_none() && staged.started_version.is_none());
    assert!(
        updates.prepare_launch().unwrap().is_none(),
        "staging alone must not activate even on relaunch"
    );
    let context = ActivationContext {
        port,
        index_hash: Some(&index),
        locale: Locale::English,
    };
    let candidate = updates.activation_target(&staged, context.locale).unwrap();
    let mut stale = candidate.clone();
    stale.upgrade.manifest_sha256 = "d".repeat(64);
    assert!(updates
        .activate(
            &stale,
            &runtime.0,
            context,
            async |_| panic!("stale approval reached process setup"),
            |_| panic!("stale approval reached page restore"),
        )
        .await
        .is_err());
    let unable_to_park = updates
        .activate(
            candidate,
            &runtime.0,
            context,
            async |_| Err("update page did not commit".into()),
            |_| panic!("failed page transition reached page restore"),
        )
        .await
        .unwrap_err();
    assert_eq!(unable_to_park, "update page did not commit");
    assert_eq!(
        sidecar::reported_version(port).await.unwrap(),
        baseline_release.version
    );
    assert_eq!(
        updates.verify_running(port, Some(&index)).await.unwrap(),
        baseline_release.version
    );

    let command = |kernel: &Kernel| {
        Ok(bamboo_command(
            &profile,
            &kernel.executable,
            &frontend,
            scratch.path(),
            port,
        ))
    };
    // A descendant can outlive the old server while retaining an inherited
    // lease. A separate handle with the same lifetime demonstrates the fence.
    let blocked = updates
        .activate(
            candidate,
            &runtime.0,
            context,
            async |kernel| command(kernel),
            |_| panic!("writer conflict reached page restore"),
        )
        .await
        .unwrap_err();
    assert!(
        blocked.contains("Cannot open the Bamboo profile"),
        "{blocked}"
    );
    let retry = ProfileState::read(&profile).unwrap();
    assert!(retry.pending.as_ref() == Some(candidate) && retry.started_version.is_none());
    assert!(updates.verify_running(port, Some(&index)).await.is_err());
    drop(surviving_writer);

    // Emulate a release that passes artifact checks but serves an unexpected
    // runtime. Stopping it must release the profile for a retry of the same pin.
    let wrong_version = updates
        .activate(
            candidate,
            &runtime.0,
            context,
            async |_| {
                Ok(bamboo_command(
                    &profile,
                    &baseline,
                    &frontend,
                    scratch.path(),
                    port,
                ))
            },
            |_| panic!("wrong version reached page restore"),
        )
        .await
        .unwrap_err();
    assert!(
        wrong_version.contains(baseline_release.version),
        "{wrong_version}"
    );
    assert!(wrong_version.contains(candidate_version), "{wrong_version}");
    assert!(profile.writer().is_ok());
    assert!(sidecar::require_available_port(port).is_ok());
    assert!(updates.verify_running(port, Some(&index)).await.is_err());
    let retry = ProfileState::read(&profile).unwrap();
    assert!(updates.activation_target(&retry, context.locale).unwrap() == candidate);
    assert!(retry.require_kernel(baseline_release.version).is_err());

    let active = updates
        .activate(
            candidate,
            &runtime.0,
            context,
            async |kernel| command(kernel),
            |version| {
                assert_eq!(version, candidate_version);
                let (observed, owner) = updates.running()?.unwrap();
                assert_eq!(observed, version);
                assert!(owner.is_ready());
                Ok(())
            },
        )
        .await
        .unwrap();
    assert_eq!(active, candidate_version);
    assert_eq!(sidecar::reported_version(port).await.unwrap(), active);
    let state = ProfileState::read(&profile).unwrap();
    assert!(state.pending.is_none());
    assert_eq!(state.started_version.as_deref(), Some(active.as_str()));
    assert!(
        updates.activation_target(&state, context.locale).is_err(),
        "successful activation clears the pending update"
    );
    let list = http
        .get(format!("http://127.0.0.1:{port}/api/v1/sessions"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        list.contains(session_id),
        "previous session survives the upgrade"
    );
    runtime.0.stop().await.unwrap();
    assert!(
        profile.writer().is_ok(),
        "the exited child releases its writer lease"
    );
}
