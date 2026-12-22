//! Resolve producer tags at the official registry. A configured mirror may
//! deliver package bytes, but never supplies version policy or integrity.
use super::*;
use crate::component_channel::{
    bamboo_release, bamboo_version,
    stable::{self, StableCatalog},
    validate_lotus_release, BambooRelease, LotusRelease, MAX_CHANNEL_BYTES,
};
use std::sync::Mutex;

pub(super) const LOTUS: &str = "lotus-next";
const RUNTIMES: &str = "package/bamboo-desktop-browser-runtimes-v1.json";
type ResultOf<T> = Result<T, ReleaseCheckError>;

fn stable_version(text: &str) -> ResultOf<Version> {
    let [major, minor, patch] = bamboo_version(text).ok_or("Invalid stable npm version")?;
    Ok(Version::new(major.into(), minor.into(), patch.into()))
}

fn lotus_tip(tags: &BTreeMap<String, String>, active: &str) -> ResultOf<Version> {
    let latest = stable_version(tags.get("latest").ok_or("Missing Lotus latest tag")?)?;
    let active = stable_version(active)?;
    let paired = |v: &Version| {
        tags.get(&format!("chat-cutover-{}", v.to_string().replace('.', "-")))
            .is_some_and(|value| value == &v.to_string())
    };
    // Do not silently move a latest installation to a separate release track.
    if active <= latest || !paired(&active) {
        return Ok(latest);
    }
    Ok(tags
        .values()
        .filter_map(|value| stable_version(value).ok())
        .filter(paired)
        .max()
        .unwrap_or(latest))
}

fn retained(staged: Option<&str>, tip: &Version) -> Option<Version> {
    staged
        .and_then(|v| stable_version(v).ok())
        .filter(|v| v < tip)
}

fn available(metadata: &RegistryVersion) -> bool {
    metadata
        .deprecated
        .as_deref()
        .is_none_or(|reason| reason.trim().is_empty())
}

async fn previous(
    client: &Client,
    package: &str,
    version: Version,
) -> ResultOf<Option<RegistryVersion>> {
    match fetch_metadata(client, REGISTRY, package, &version.to_string()).await {
        Ok(metadata) => Ok(available(&metadata).then_some(metadata)),
        Err(ReleaseCheckError::NpmNotFound(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

fn inspect_bamboo(bytes: &[u8], version: &str) -> ResultOf<Option<BambooRelease>> {
    let [sidecars, runtime, index] =
        optional_members(bytes, [BAMBOO_MANIFEST, RUNTIMES, NPM_MANIFEST])?;
    let sidecars = sidecars.ok_or("Missing Bamboo sidecar manifest")?;
    let index = index.ok_or("Missing Bamboo transport index")?;
    // Old launchers contain only transport hashes. Never substitute those
    // hashes for the original archives or downgrade a malformed manifest.
    let Some(runtime) = runtime else {
        return Ok(None);
    };
    let release = bamboo_release::verify_manual_manifests(version, &sidecars, &runtime)?;
    let mut index = verified_index(&sidecars, &index, &release)?;
    for native in &release.artifacts {
        take_transport(&mut index, native)?;
    }
    if !index.artifacts.is_empty() {
        return Err("Unexpected Bamboo npm target".into());
    }
    Ok(Some(release))
}

async fn bamboo_release(
    client: &Client,
    mirror: &str,
    metadata: &RegistryVersion,
) -> ResultOf<Option<BambooRelease>> {
    let bytes = fetch_verified(client, REGISTRY, mirror, BAMBOO_PACKAGE, metadata).await?;
    inspect_bamboo(&bytes, &metadata.version)
}

// The official version and integrity are read again on every confirmation.
// Cache only a successfully inspected identity, never a mutable tag or file.
#[derive(Default)]
struct VerifiedLotus(Vec<(String, LotusRelease)>);

impl VerifiedLotus {
    fn get(&self, metadata: &RegistryVersion) -> Option<LotusRelease> {
        self.0
            .iter()
            .find(|(integrity, release)| {
                integrity == &metadata.dist.integrity && release.version == metadata.version
            })
            .map(|(_, release)| release.clone())
    }

    fn remember(&mut self, integrity: String, release: LotusRelease) {
        // One current recommendation and at most one previously staged release.
        self.0.retain(|(_, known)| known.version != release.version);
        self.0.insert(0, (integrity, release));
        self.0.truncate(2);
    }
}
static VERIFIED_LOTUS: Mutex<VerifiedLotus> = Mutex::new(VerifiedLotus(Vec::new()));

async fn lotus_release(
    client: &Client,
    mirror: &str,
    metadata: &RegistryVersion,
) -> ResultOf<LotusRelease> {
    if let Some(release) = VERIFIED_LOTUS
        .lock()
        .ok()
        .and_then(|cache| cache.get(metadata))
    {
        return Ok(release);
    }
    let bytes = fetch_verified(client, REGISTRY, mirror, LOTUS, metadata).await?;
    let version = metadata.version.clone();
    let release = tokio::task::spawn_blocking(move || -> Result<LotusRelease, String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let release = crate::frontend::inspect_release_archive(&version, &bytes, dir.path())?;
        validate_lotus_release(&release)?;
        Ok(release)
    })
    .await
    .map_err(|e| e.to_string())??;
    if let Ok(mut cache) = VERIFIED_LOTUS.lock() {
        cache.remember(metadata.dist.integrity.clone(), release.clone());
    }
    Ok(release)
}

async fn direct_lotus(
    settings: &DownloadSettings,
    active: &str,
    staged: Option<&str>,
) -> ResultOf<StableCatalog<LotusRelease>> {
    let client = producer_client(settings, "Lotus npm discovery")?;
    let mirror = settings.registry_override().unwrap_or(REGISTRY);
    let tags = fetch(
        &client,
        &format!("{REGISTRY}/-/package/@bigduu%2f{LOTUS}/dist-tags"),
        MAX_CHANNEL_BYTES,
    )
    .await?;
    let tags = serde_json::from_slice(&tags).map_err(|_| "Invalid Lotus dist-tags")?;
    let tip = lotus_tip(&tags, active)?;
    let metadata = fetch_metadata(&client, REGISTRY, LOTUS, &tip.to_string()).await?;
    if !available(&metadata) {
        return Err("Lotus npm tag selects a deprecated package".into());
    }
    let release = lotus_release(&client, mirror, &metadata).await?;
    let mut saved = None;
    if let Some(version) = retained(staged, &tip) {
        if let Some(metadata) = previous(&client, LOTUS, version.clone()).await? {
            saved = Some((version, lotus_release(&client, mirror, &metadata).await?));
        }
    }
    StableCatalog::from_npm((tip, release), saved)
}

async fn direct_bamboo(
    settings: &DownloadSettings,
    staged: Option<&str>,
) -> ResultOf<Option<StableCatalog<BambooRelease>>> {
    let client = producer_client(settings, "Bamboo npm discovery")?;
    let mirror = settings.registry_override().unwrap_or(REGISTRY);
    let metadata = fetch_metadata(&client, REGISTRY, BAMBOO_PACKAGE, "latest").await?;
    let tip = stable_version(&metadata.version)?;
    if !available(&metadata) {
        return Err("Bamboo npm tag selects a deprecated package".into());
    }
    let Some(release) = bamboo_release(&client, mirror, &metadata).await? else {
        return Ok(None);
    };
    let mut saved = None;
    if let Some(version) = retained(staged, &tip) {
        if let Some(metadata) = previous(&client, BAMBOO_PACKAGE, version.clone()).await? {
            saved = match bamboo_release(&client, mirror, &metadata).await? {
                Some(release) => Some((version, release)),
                None => stable::load_bamboo(settings, |_| {})
                    .await?
                    .find(&version.to_string())
                    .map(|e| (version, e.release.clone())),
            };
        }
    }
    StableCatalog::from_npm((tip, release), saved).map(Some)
}

pub(crate) async fn bamboo(
    settings: &DownloadSettings,
    staged: Option<&str>,
    fallback: impl FnOnce(NpmFallback) + Send,
) -> ResultOf<StableCatalog<BambooRelease>> {
    if settings.uses_npm() {
        match direct_bamboo(settings, staged).await {
            Ok(Some(catalog)) => return Ok(catalog),
            Ok(None) => {}
            Err(ReleaseCheckError::Unavailable(_)) if settings.source == DownloadSource::Auto => {}
            Err(error) => return Err(error),
        }
    }
    stable::load_bamboo(settings, fallback).await
}

pub(crate) async fn lotus(
    settings: &DownloadSettings,
    active: &str,
    staged: Option<&str>,
    fallback: impl FnOnce(NpmFallback) + Send,
) -> ResultOf<StableCatalog<LotusRelease>> {
    if settings.uses_npm() {
        match direct_lotus(settings, active, staged).await {
            Err(ReleaseCheckError::Unavailable(_)) if settings.source == DownloadSource::Auto => {}
            result => return result,
        }
    }
    stable::load_lotus(settings, fallback).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component_channel::npm::tests::package;
    use serde_json::json;

    #[tokio::test]
    async fn cached_lotus_requires_both_version_and_integrity_and_keeps_the_staged_peer() {
        let [old, new] = crate::component_channel::tests::lotus_fixtures().await;
        let mut cache = VerifiedLotus::default();
        let mut metadata = RegistryVersion {
            name: format!("@bigduu/{LOTUS}"),
            version: old.version.clone(),
            dist: RegistryArchive {
                tarball: String::new(),
                integrity: "original".into(),
            },
            deprecated: None,
        };
        assert!(cache.get(&metadata).is_none());
        cache.remember("original".into(), old.clone());
        cache.remember("new".into(), new.clone());
        assert_eq!(cache.get(&metadata), Some(old.clone()));
        metadata.dist.integrity = "new".into();
        assert!(cache.get(&metadata).is_none());
        metadata.version = new.version.clone();
        assert_eq!(cache.get(&metadata), Some(new));
        metadata.deprecated = Some("withdrawn".into());
        assert!(!available(&metadata));
    }

    #[test]
    fn selects_numeric_pairs_only_on_an_already_paired_installation() {
        let mut tags: BTreeMap<String, String> = serde_json::from_value(json!({
            "latest":"2026.12.6",
            "chat-cutover-2026-12-9":"2026.12.9",
            "chat-cutover-2026-12-31":"2026.12.31",
            "chat-cutover-2026-12-32":"2026.12.33",
            "chat-cutover-2026-12-34":"2026.12.34-beta",
            "next":"2027.1.1"
        }))
        .unwrap();
        let tip = |active| lotus_tip(&tags, active).unwrap().to_string();
        assert_eq!(tip("2026.12.9"), "2026.12.31");
        assert_eq!(tip("2026.12.6"), "2026.12.6");
        assert_eq!(tip("2026.12.8"), "2026.12.6");
        tags.insert("latest".into(), "2027.1.1".into());
        assert_eq!(
            lotus_tip(&tags, "2026.12.31").unwrap(),
            Version::new(2027, 1, 1)
        );
        tags.insert("latest".into(), "2027.1.1-rc.1".into());
        assert!(lotus_tip(&tags, "2026.12.31").is_err());
    }

    #[test]
    fn bamboo_requires_original_archives_and_matching_receipts_for_all_targets() {
        let (sidecars, mut runtime) = bamboo_release::tests::fixture();
        let version = sidecars["version"].as_str().unwrap();
        let manifest = serde_json::to_vec(&sidecars).unwrap();
        let digest = format!("{:x}", Sha256::digest(&manifest));
        runtime["bambooManifestSha256"] = json!(digest);
        let mut index = json!({"schemaVersion":1,"version":version,
            "sourceRevision":sidecars["sourceRevision"],"bambooManifestSha256":digest,"artifacts":{}});
        let transport = json!({"sizeBytes":100,"sha256":"b".repeat(64)});
        for entry in runtime["artifacts"].as_array_mut().unwrap() {
            let target = entry["target"].as_str().unwrap().to_owned();
            entry["receiptSha256"] = json!(format!("{:x}", Sha256::digest(&target)));
            index["artifacts"][&target] = json!({"browserReceipt":STANDARD.encode(&target),"executable":transport,"browserRuntime":transport});
        }
        let pack = |index: &serde_json::Value, runtime: &serde_json::Value| {
            package(&[
                (BAMBOO_MANIFEST, &manifest),
                (NPM_MANIFEST, &serde_json::to_vec(index).unwrap()),
                (RUNTIMES, &serde_json::to_vec(runtime).unwrap()),
            ])
        };
        let legacy = package(&[
            (BAMBOO_MANIFEST, &manifest),
            (NPM_MANIFEST, &serde_json::to_vec(&index).unwrap()),
        ]);
        assert!(inspect_bamboo(&legacy, version).unwrap().is_none());
        let verified = inspect_bamboo(&pack(&index, &runtime), version)
            .unwrap()
            .unwrap();
        assert_eq!(verified.artifacts.len(), 5);
        assert_ne!(
            verified.artifacts[0]
                .browser_runtime
                .as_ref()
                .unwrap()
                .archive
                .sha256,
            transport["sha256"]
        );
        assert!(inspect_bamboo(&pack(&index, &json!({})), version).is_err());
        index["artifacts"]["x86_64-pc-windows-msvc"]["browserReceipt"] =
            json!(STANDARD.encode("changed"));
        assert!(inspect_bamboo(&pack(&index, &runtime), version).is_err());
    }

    #[tokio::test]
    #[ignore = "requires the public npm registry and original release manifests in BODHI_NPM_PROOF"]
    async fn compare_live_npm_with_reviewed_identities() {
        let dir = std::path::PathBuf::from(std::env::var_os("BODHI_NPM_PROOF").unwrap());
        let read = |name: &str| std::fs::read(dir.join(name)).unwrap();
        let settings = DownloadSettings {
            source: DownloadSource::Npm,
            ..Default::default()
        };
        let expected = stable::parse_lotus(&read("lotus-v1.json")).unwrap();
        let active = std::env::var("BODHI_NPM_ACTIVE_LOTUS").unwrap();
        let lotus = direct_lotus(&settings, &active, None).await.unwrap();
        assert_eq!(
            lotus.recommended().unwrap().release,
            expected.recommended().unwrap().release
        );
        let expected = stable::parse_bamboo(&read("bamboo-v1.json")).unwrap();
        let client = producer_client(&settings, "test").unwrap();
        let metadata = fetch_metadata(&client, REGISTRY, BAMBOO_PACKAGE, "latest")
            .await
            .unwrap();
        let launcher = fetch_verified(&client, REGISTRY, REGISTRY, BAMBOO_PACKAGE, &metadata)
            .await
            .unwrap();
        let release = match inspect_bamboo(&launcher, &metadata.version).unwrap() {
            Some(release) => release,
            None => {
                let [manifest, index] =
                    read_members(&launcher, [BAMBOO_MANIFEST, NPM_MANIFEST]).unwrap();
                let original = read("bamboo-desktop-browser-runtimes-v1.json");
                let fixture = package(&[
                    (BAMBOO_MANIFEST, &manifest),
                    (NPM_MANIFEST, &index),
                    (RUNTIMES, &original),
                ]);
                inspect_bamboo(&fixture, &metadata.version)
                    .unwrap()
                    .unwrap()
            }
        };
        assert_eq!(release, expected.recommended().unwrap().release);
    }
}
