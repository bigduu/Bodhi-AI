//! Install a target-specific browser runtime from a published Bamboo release.
use crate::bamboo_profile::{persist, publish_directory, Profile};
use crate::bamboo_update::RELEASES;
use crate::browser_runtime::{
    published_files_sha256, read_receipt, verify_contents, verify_published, MAX_RECEIPT_BYTES,
};
use crate::component_channel::{npm, read_limited, BrowserRuntimeArtifact, Candidate};
pub use crate::component_download::download_pinned;
use crate::component_download::{
    acquire_asset_for_settings, copy_local_asset, while_selected, AssetDownloadError,
    DownloadSettings, DownloadSource, NpmFallback,
};
use crate::frontend::{safe_relative, valid_sha256};
use flate2::read::GzDecoder;
use reqwest::Url;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::watch;

const TARGET: &str = env!("BODHI_BUILD_TARGET");
const MAX_ARCHIVE: u64 = 768 * 1024 * 1024;
const MAX_UNPACKED: u64 = 2 * 1024 * 1024 * 1024;

/// The signed macOS CEF app carries its pinned Host and dependencies.
/// Resolve those even when a Bamboo catalog also offers a headless runtime.
fn native_runtime() -> Result<Option<[PathBuf; 3]>, String> {
    #[cfg(all(bodhi_cef, not(bodhi_cef_fixture), not(test)))]
    {
        let binary = std::env::current_exe().map_err(|e| e.to_string())?;
        let contents = binary
            .parent()
            .and_then(Path::parent)
            .ok_or("Missing app bundle")?;
        return crate::browser_runtime::resolve(&contents.join("Resources")).map(Some);
    }
    #[cfg(any(not(bodhi_cef), bodhi_cef_fixture, test))]
    Ok(None)
}

pub(crate) fn reopen_runtime(
    profile: &Profile,
    candidate: &Candidate<'_>,
) -> Result<Option<[PathBuf; 3]>, String> {
    if let Some(paths) = native_runtime()? {
        return Ok(Some(paths));
    }
    candidate
        .artifact
        .browser_runtime
        .as_ref()
        .map(|artifact| {
            validate_artifact(&candidate.artifact.target, artifact)?;
            reopen_cached_runtime(profile, artifact)
        })
        .transpose()
}

pub(crate) async fn prepare_runtime(
    profile_data: &Path,
    candidate: &Candidate<'_>,
    mut settings: watch::Receiver<DownloadSettings>,
    mut on_fallback: impl FnMut(NpmFallback) + Send,
    mut progress: impl FnMut(Option<DownloadSource>, u64, u64) + Send,
) -> Result<[PathBuf; 3], String> {
    if let Some(paths) = native_runtime()? {
        return Ok(paths);
    }
    let artifact = runtime_artifact(candidate)?;
    let profile = Profile::open(profile_data).map_err(|error| error.to_string())?;
    if let Ok(paths) = reopen_cached_runtime(&profile, artifact) {
        return Ok(paths);
    }
    let version = semver::Version::parse(&candidate.combination.bamboo.version)
        .map_err(|error| error.to_string())?;
    let url = format!("{RELEASES}/v{version}/{}", artifact.asset_name);
    let download = loop {
        let selected = settings.borrow_and_update().clone();
        let has_cache = cache_slots(&profile.state_dir).next().is_some();
        if selected.uses_npm() {
            let load = npm::load_bamboo(&selected, candidate);
            let Some(package) = while_selected(&mut settings, &selected, load).await else {
                continue;
            };
            if let Some(package) = package? {
                if has_cache {
                    if let Ok(paths) = reuse_runtime(&profile, artifact, &package.receipt) {
                        return Ok(paths);
                    }
                }
                let browser = package
                    .browser
                    .ok_or("The Bamboo npm package has no browser runtime")?;
                match browser
                    .download(&profile, settings.clone(), &selected, &mut progress)
                    .await
                {
                    Ok(Some(download)) => break download,
                    Ok(None) => continue,
                    Err(AssetDownloadError::NotFound) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            on_fallback(NpmFallback::BrowserRuntime);
        }
        if has_cache {
            let receipt_url =
                Url::parse(&format!("{RELEASES}/v{version}/{}", receipt_asset_name()))
                    .map_err(|_| "Invalid Bamboo browser receipt URL")?;
            if let Some(bytes) = download_receipt(&receipt_url, &selected, &mut settings).await {
                if let Ok(paths) = reuse_runtime(&profile, artifact, &bytes) {
                    return Ok(paths);
                }
            }
        }
        if let Some(download) = acquire_asset_for_settings(
            &profile,
            &url,
            &artifact.archive,
            settings.clone(),
            Some(&selected),
            &mut progress,
        )
        .await?
        {
            break download;
        }
    };
    let expected = artifact.clone();
    tokio::task::spawn_blocking(move || {
        let download = download;
        install(
            &profile,
            download.file.reopen().map_err(|error| error.to_string())?,
            &expected,
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

pub(crate) async fn prepare_local_runtime(
    profile_data: &Path,
    candidate: &Candidate<'_>,
    directory: &Path,
) -> Result<[PathBuf; 3], String> {
    if let Some(paths) = native_runtime()? {
        return Ok(paths);
    }
    let artifact = runtime_artifact(candidate)?.clone();
    let profile = Profile::open(profile_data).map_err(|error| error.to_string())?;
    let directory = directory.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if let Ok(paths) = reopen_cached_runtime(&profile, &artifact) {
            return Ok(paths);
        }
        if let Ok(bytes) = read_receipt(&directory.join(receipt_asset_name())) {
            if let Ok(paths) = reuse_runtime(&profile, &artifact, &bytes) {
                return Ok(paths);
            }
        }
        let staged = copy_local_asset(
            &profile,
            &directory.join(&artifact.asset_name),
            &artifact.archive,
        )?;
        let file = staged.reopen().map_err(|error| error.to_string())?;
        install(&profile, file, &artifact)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn runtime_artifact<'a>(
    candidate: &'a Candidate<'_>,
) -> Result<&'a BrowserRuntimeArtifact, String> {
    let artifact = candidate
        .artifact
        .browser_runtime
        .as_ref()
        .ok_or("The component release has no browser runtime for this target")?;
    validate_artifact(candidate.artifact.target.as_str(), artifact)?;
    Ok(artifact)
}

fn validate_artifact(target: &str, artifact: &BrowserRuntimeArtifact) -> Result<(), String> {
    if target != TARGET
        || artifact.asset_name != format!("bamboo-browser-runtime-v1-{TARGET}.tar.gz")
        || !(1..=MAX_ARCHIVE).contains(&artifact.archive.size_bytes)
        || !valid_sha256(&artifact.archive.sha256)
        || !valid_sha256(&artifact.receipt_sha256)
    {
        return Err("The browser runtime does not match the current platform".into());
    }
    Ok(())
}

fn cache_slot(profile: &Profile, artifact: &BrowserRuntimeArtifact) -> PathBuf {
    profile
        .state_dir
        .join(format!("browser-{}", artifact.archive.sha256))
}

fn receipt_asset_name() -> String {
    format!("bamboo-browser-runtime-v1-{TARGET}.receipt.json")
}

fn cached_receipt_path(profile: &Profile, artifact: &BrowserRuntimeArtifact) -> PathBuf {
    profile
        .state_dir
        .join(format!("browser-receipt-{}.json", artifact.receipt_sha256))
}

/// Read-only discovery for the pre-launch installer. Never create a profile
/// or trust a slot name as proof of the files it contains.
pub fn cached_runtime_candidates(data: &Path) -> impl Iterator<Item = PathBuf> {
    data.canonicalize()
        .ok()
        .map(|data| data.join(".bodhi-kernel"))
        .filter(|dir| dir.symlink_metadata().is_ok_and(|m| m.is_dir()))
        .into_iter()
        .flat_map(|dir| cache_slots(&dir))
}

fn cache_slots(state_dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(state_dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix("browser-"))
                .is_some_and(valid_sha256)
                && entry.file_type().is_ok_and(|t| t.is_dir())
        })
        .map(|entry| entry.path())
}

fn find_runtime_by_receipt(
    profile: &Profile,
    artifact: &BrowserRuntimeArtifact,
    bytes: &[u8],
) -> Result<[PathBuf; 3], String> {
    // The catalog pins the new release's receipt. Only its file inventory
    // can authorize cached files from another release.
    let files_sha256 = published_files_sha256(bytes, &artifact.receipt_sha256)?;
    cache_slots(&profile.state_dir)
        .find_map(|slot| verify_contents(&slot, &files_sha256).ok())
        .ok_or_else(|| "No cached browser runtime matches the published file inventory".into())
}

fn reopen_cached_runtime(
    profile: &Profile,
    artifact: &BrowserRuntimeArtifact,
) -> Result<[PathBuf; 3], String> {
    verify_published(&cache_slot(profile, artifact), &artifact.receipt_sha256).or_else(|error| {
        let Ok(bytes) = read_receipt(&cached_receipt_path(profile, artifact)) else {
            return Err(error);
        };
        find_runtime_by_receipt(profile, artifact, &bytes)
    })
}

fn reuse_runtime(
    profile: &Profile,
    artifact: &BrowserRuntimeArtifact,
    bytes: &[u8],
) -> Result<[PathBuf; 3], String> {
    let paths = find_runtime_by_receipt(profile, artifact, bytes)?;
    // Retain the publisher's exact receipt so later startup can verify the
    // cached files offline, after the update selection is committed.
    let mut staged =
        tempfile::NamedTempFile::new_in(&profile.state_dir).map_err(|error| error.to_string())?;
    staged.write_all(bytes).map_err(|error| error.to_string())?;
    staged
        .as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    persist(
        staged.into_temp_path(),
        &cached_receipt_path(profile, artifact),
    )
    .map_err(|error| error.to_string())?;
    Ok(paths)
}

async fn download_receipt(
    official: &Url,
    selected: &DownloadSettings,
    settings: &mut watch::Receiver<DownloadSettings>,
) -> Option<Vec<u8>> {
    let (url, _) = selected.route(official).ok()?;
    let client = selected.artifact_client(official, &url).ok()?;
    let read = read_limited(&client, url, MAX_RECEIPT_BYTES, "Bamboo browser receipt");
    let probe = tokio::time::timeout(Duration::from_secs(5), read);
    while_selected(settings, selected, probe).await?.ok()?.ok()
}

fn install(
    profile: &Profile,
    mut file: File,
    artifact: &BrowserRuntimeArtifact,
) -> Result<[PathBuf; 3], String> {
    let mut digest = Sha256::new();
    let length = io::copy(
        &mut (&mut file).take(artifact.archive.size_bytes + 1),
        &mut digest,
    )
    .map_err(|error| error.to_string())?;
    if length != artifact.archive.size_bytes
        || format!("{:x}", digest.finalize()) != artifact.archive.sha256
    {
        return Err("Browser runtime archive differs from the component catalog".into());
    }
    file.rewind().map_err(|error| error.to_string())?;
    let directory = tempfile::tempdir_in(&profile.state_dir).map_err(|error| error.to_string())?;
    extract(file, directory.path()).map_err(|error| error.to_string())?;
    publish_directory(
        profile,
        &directory.path().join("browser-runtime"),
        &cache_slot(profile, artifact),
        |root| verify_published(root, &artifact.receipt_sha256),
    )
}

fn extract(reader: impl Read, directory: &Path) -> io::Result<()> {
    let mut archive = tar::Archive::new(GzDecoder::new(reader).take(MAX_UNPACKED + 1));
    for (index, item) in archive.entries()?.enumerate() {
        let mut entry = item?;
        let bytes = entry.path_bytes();
        let name = std::str::from_utf8(&bytes)
            .map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "non-UTF8 browser runtime path")
            })?
            .trim_end_matches('/');
        let kind = entry.header().entry_type();
        if index >= 32_768
            || !safe_relative(name)
            || !(kind.is_dir() || kind.is_file())
            || !(name.starts_with("browser-runtime/") || name == "browser-runtime" && kind.is_dir())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid browser runtime archive entry",
            ));
        }
        let path = directory.join(name);
        if kind.is_dir() {
            fs::create_dir_all(path)?;
            continue;
        }
        fs::create_dir_all(path.parent().expect("browser runtime parent"))?;
        let mut file = OpenOptions::new().create_new(true).write(true).open(path)?;
        io::copy(&mut entry, &mut file)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if entry.header().mode()? & 0o111 != 0 {
                file.set_permissions(fs::Permissions::from_mode(0o755))?;
            }
        }
    }
    let mut unpacked = archive.into_inner();
    io::copy(&mut unpacked, &mut io::sink())?;
    if unpacked.limit() == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "browser runtime archive is too large",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_runtime::tests::fixture;
    use crate::component_channel::{tests::initial_combination, Asset, Combination};
    use crate::frontend::hash_bytes;

    #[test]
    fn migration_discovers_only_real_runtime_slots_without_creating_a_profile() {
        let data = tempfile::tempdir().unwrap();
        let state = data.path().join(".bodhi-kernel");
        assert!(cached_runtime_candidates(data.path()).next().is_none());
        assert!(!state.exists());
        fs::create_dir(&state).unwrap();
        let slot = state.join(format!("browser-{}", "a".repeat(64)));
        fs::create_dir(&slot).unwrap();
        fs::create_dir(state.join("browser-staging")).unwrap();
        fs::write(state.join(format!("browser-{}", "b".repeat(64))), b"").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&slot, state.join(format!("browser-{}", "c".repeat(64))))
            .unwrap();
        assert_eq!(
            cached_runtime_candidates(data.path()).collect::<Vec<_>>(),
            vec![slot.canonicalize().unwrap()]
        );
    }

    fn runtime_artifact_fixture(archive: &[u8], receipt: &[u8]) -> BrowserRuntimeArtifact {
        BrowserRuntimeArtifact {
            asset_name: format!("bamboo-browser-runtime-v1-{TARGET}.tar.gz"),
            archive: Asset {
                sha256: hash_bytes(archive),
                size_bytes: archive.len() as u64,
            },
            receipt_sha256: hash_bytes(receipt),
        }
    }

    async fn release_with_runtime(artifact: BrowserRuntimeArtifact) -> Combination {
        let mut release = initial_combination().await;
        release.bamboo.version = "2026.11.100".into();
        release
            .bamboo
            .artifacts
            .iter_mut()
            .find(|asset| asset.target == TARGET)
            .unwrap()
            .browser_runtime = Some(artifact);
        release
    }

    #[tokio::test]
    async fn update_reuses_an_older_archive_and_reopens_offline_with_the_new_receipt() {
        let profile_dir = tempfile::tempdir().unwrap();
        let profile = Profile::open(profile_dir.path()).unwrap();
        let old_slot = profile
            .state_dir
            .join(format!("browser-{}", hash_bytes(b"previous archive")));
        let old_receipt = fixture(&old_slot);
        let mut receipt: serde_json::Value = serde_json::from_slice(&old_receipt).unwrap();
        receipt["sourceRevision"] = "a".repeat(40).into();
        let new_receipt = serde_json::to_vec(&receipt).unwrap();
        let artifact = runtime_artifact_fixture(b"new archive", &new_receipt);
        let release = release_with_runtime(artifact.clone()).await;
        let candidate = release.candidate().unwrap();
        let import = tempfile::tempdir().unwrap();
        let receipt_asset = import.path().join(receipt_asset_name());
        fs::write(&receipt_asset, &old_receipt).unwrap();
        assert!(
            prepare_local_runtime(&profile.data, &candidate, import.path())
                .await
                .is_err()
        );
        assert!(!cached_receipt_path(&profile, &artifact).exists());

        fs::write(&receipt_asset, &new_receipt).unwrap();
        let paths = prepare_local_runtime(&profile.data, &candidate, import.path())
            .await
            .unwrap();
        assert!(paths.iter().all(|path| path.starts_with(&old_slot)));
        assert!(!cache_slot(&profile, &artifact).exists());
        assert_eq!(
            fs::read(old_slot.join("receipt.json")).unwrap(),
            old_receipt
        );
        fs::remove_file(receipt_asset).unwrap();
        assert_eq!(reopen_runtime(&profile, &candidate).unwrap(), Some(paths));

        fs::write(old_slot.join("host.cjs"), "damaged host").unwrap();
        assert!(reopen_runtime(&profile, &candidate).is_err());
    }

    #[tokio::test]
    async fn changed_runtime_is_installed_from_the_verified_archive() {
        let profile_dir = tempfile::tempdir().unwrap();
        let profile = Profile::open(profile_dir.path()).unwrap();
        let old_slot = profile
            .state_dir
            .join(format!("browser-{}", hash_bytes(b"previous archive")));
        fixture(&old_slot);
        let new_root = tempfile::tempdir().unwrap();
        fs::write(new_root.path().join("additional-resource"), "new bytes").unwrap();
        let receipt = fixture(new_root.path());
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut tar = tar::Builder::new(gzip);
        tar.append_dir_all("browser-runtime", new_root.path())
            .unwrap();
        let archive = tar.into_inner().unwrap().finish().unwrap();
        let artifact = runtime_artifact_fixture(&archive, &receipt);
        let release = release_with_runtime(artifact.clone()).await;
        let candidate = release.candidate().unwrap();
        let import = tempfile::tempdir().unwrap();
        fs::write(import.path().join(receipt_asset_name()), &receipt).unwrap();
        fs::write(import.path().join(&artifact.asset_name), &archive).unwrap();

        let paths = prepare_local_runtime(&profile.data, &candidate, import.path())
            .await
            .unwrap();
        assert!(paths
            .iter()
            .all(|path| path.starts_with(cache_slot(&profile, &artifact))));
        assert!(!cached_receipt_path(&profile, &artifact).exists());
        assert_eq!(reopen_runtime(&profile, &candidate).unwrap(), Some(paths));
    }

    #[test]
    #[ignore = "requires an independently packed native browser runtime"]
    fn packed_runtime_starts_the_real_browser_after_cache_installation() {
        let artifact_dir = PathBuf::from(std::env::var_os("BODHI_TEST_BROWSER_ASSETS").unwrap());
        let record: serde_json::Value =
            serde_json::from_slice(&fs::read(artifact_dir.join("record.json")).unwrap()).unwrap();
        let artifact: BrowserRuntimeArtifact =
            serde_json::from_value(record["artifact"].clone()).unwrap();
        validate_artifact(record["target"].as_str().unwrap(), &artifact).unwrap();
        let profile_dir = tempfile::tempdir().unwrap();
        let profile = Profile::open(profile_dir.path()).unwrap();
        let file = File::open(artifact_dir.join(&artifact.asset_name)).unwrap();
        let paths = install(&profile, file, &artifact).unwrap();
        let root = cache_slot(&profile, &artifact);
        assert!(paths.iter().all(|path| path.starts_with(&root)));
        let tool =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/browser-bundle-smoke.cjs");
        assert!(std::process::Command::new("node")
            .arg(tool)
            .arg(TARGET)
            .arg(root)
            .status()
            .unwrap()
            .success());
    }
}
