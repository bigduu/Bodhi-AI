use crate::bamboo_profile::{is_link, persist, Profile};
use crate::component_channel::stable::StableCatalog;
use crate::component_channel::{Combination, LotusRelease, PairIdentity, UpdateKind};
use crate::component_download::{DownloadSettings, DownloadSource};
use chrono::Utc;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};

const JOURNAL: &str = "components-v1.json";
const DOWNLOAD_SETTINGS: &str = "component-download-settings-v1.json";
const CHECK_INTERVAL: &str = "component-check-interval-v1.json";
const CHECK_POLICY: &str = "component-check-policy-v2.json";
const VERIFIED_DOWNLOAD: &str = "component-verified-download-v1.json";
const LOCAL_BAMBOO_DOWNLOAD: &str = "component-local-bamboo-download-v1.json";
const BAMBOO_CATALOG_CHECKPOINT: &str = "component-bamboo-catalog-checkpoint-v1.json";
const LOTUS_CATALOG_CHECKPOINT: &str = "component-lotus-catalog-checkpoint-v1.json";
const SKIPPED_VERSIONS: &str = "component-skipped-versions-v1.json";
const MAX_STATE: u64 = 2 * 1024 * 1024;
const HISTORY_LIMIT: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Versions {
    pub bamboo: String,
    pub lotus: String,
}

impl From<&Combination> for Versions {
    fn from(pair: &Combination) -> Self {
        Self {
            bamboo: pair.bamboo.version.clone(),
            lotus: pair.lotus.version.clone(),
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct History {
    pub sequence: u64,
    pub at: String,
    pub from: Option<Versions>,
    pub to: Versions,
    pub effective: Option<Versions>,
    pub error: Option<String>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Journal {
    pub active: Option<Combination>,
    pub queued: Option<Combination>,
    pub trial: Option<Combination>,
    pub history: Vec<History>,
    #[serde(default)]
    pub source: DownloadSource,
    #[serde(default)]
    pub last_check: Option<String>,
    #[serde(default)]
    pub remind_after: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_lotus: Option<Combination>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suppressed_lotus: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolled_back_lotus: Option<LotusRelease>,
}

impl Journal {
    pub fn read(profile: &Profile) -> Result<Self, String> {
        Ok(read_json(profile, JOURNAL)?.unwrap_or_default())
    }

    pub fn save(&self, profile: &Profile) -> Result<(), String> {
        save_json(profile, JOURNAL, self)
    }

    pub fn next(&self) -> Option<&Combination> {
        self.trial
            .as_ref()
            .or(self.queued.as_ref())
            .or(self.active.as_ref())
    }

    pub(super) fn lotus_rollback_target(&self) -> Option<&Combination> {
        let active = self.active.as_ref()?;
        let previous = self.previous_lotus.as_ref()?;
        (previous.sequence < active.sequence
            && previous.bamboo == active.bamboo
            && previous.lotus != active.lotus)
            .then_some(previous)
    }

    pub(super) fn activate(&mut self, pair: &Combination) {
        if let Some(active) = &self.active {
            if self.lotus_rollback_target() == Some(pair) {
                self.suppressed_lotus = Some(active.lotus.manifest_sha256.clone());
                self.rolled_back_lotus = Some(active.lotus.clone());
                self.previous_lotus = None;
            } else if active.bamboo != pair.bamboo || active.lotus != pair.lotus {
                self.previous_lotus = (active.bamboo == pair.bamboo
                    && active.lotus != pair.lotus
                    && pair.sequence > active.sequence)
                    .then(|| active.clone());
                if active.lotus != pair.lotus {
                    self.suppressed_lotus = None;
                }
            }
        }
        self.active = Some(pair.clone());
        self.trial = None;
        self.queued = None;
    }

    pub fn record(&mut self, selected: &Combination, error: Option<String>) {
        let from = self.active.as_ref().map(Versions::from);
        if error.is_none()
            && self
                .active
                .as_ref()
                .is_some_and(|active| active.identity() == selected.identity())
        {
            return;
        }
        self.history.push(History {
            sequence: selected.sequence,
            at: Utc::now().to_rfc3339(),
            from,
            to: Versions::from(selected),
            effective: error.is_none().then(|| Versions::from(selected)),
            error,
        });
        if self.history.len() > HISTORY_LIMIT {
            self.history.drain(..self.history.len() - HISTORY_LIMIT);
        }
    }
}

pub(super) fn read_settings(profile: &Profile) -> Result<DownloadSettings, String> {
    if let Some(settings) = read_json::<DownloadSettings>(profile, DOWNLOAD_SETTINGS)? {
        return settings.validated();
    }
    // Old journals always wrote GitHub for untouched profiles. An explicit
    // selection (including GitHub) lives in DOWNLOAD_SETTINGS and wins above.
    let source = match Journal::read(profile)?.source {
        DownloadSource::GitHub => DownloadSource::Auto,
        legacy => legacy,
    };
    Ok(DownloadSettings {
        source,
        ..DownloadSettings::default()
    })
}

pub(super) fn save_settings(profile: &Profile, settings: &DownloadSettings) -> Result<(), String> {
    save_json(profile, DOWNLOAD_SETTINGS, settings)
}

#[test]
fn auto_is_only_the_unsaved_default_and_never_changes_a_saved_source() {
    let root = tempfile::tempdir().unwrap();
    let profile = Profile::open(root.path()).unwrap();
    assert_eq!(
        read_settings(&profile).unwrap().source,
        DownloadSource::Auto
    );
    Journal::default().save(&profile).unwrap();
    assert_eq!(
        read_settings(&profile).unwrap().source,
        DownloadSource::Auto
    );
    for source in [
        DownloadSource::GitHub,
        DownloadSource::Npm,
        DownloadSource::NpmMirror,
        DownloadSource::Auto,
    ] {
        let saved = DownloadSettings {
            source,
            proxy_url: Some("http://127.0.0.1:2180".into()),
            ..Default::default()
        };
        save_settings(&profile, &saved).unwrap();
        assert_eq!(read_settings(&profile).unwrap(), saved);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CheckPolicy {
    pub hours: u16,
    pub auto_lotus: bool,
}

pub(super) fn read_check_policy(profile: &Profile) -> Result<CheckPolicy, String> {
    if let Some(policy) = read_json(profile, CHECK_POLICY)? {
        return Ok(policy);
    }
    Ok(CheckPolicy {
        hours: read_json(profile, CHECK_INTERVAL)?.unwrap_or(3),
        auto_lotus: false,
    })
}

pub(super) fn save_check_policy(profile: &Profile, policy: CheckPolicy) -> Result<(), String> {
    save_json(profile, CHECK_POLICY, &policy)
}

pub(super) fn read_downloaded(profile: &Profile) -> Result<Option<Combination>, String> {
    read_json(profile, VERIFIED_DOWNLOAD)
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CatalogCheckpoint {
    revision: u64,
    digest: String,
    releases: BTreeMap<String, String>,
}

pub(super) struct CatalogDownload<'a> {
    pub pair: &'a Combination,
    pub version: &'a str,
    pub digest: String,
    pub local_identity: Option<String>,
}

pub(super) fn record_catalog<T>(
    profile: &Profile,
    kind: UpdateKind,
    catalog: &StableCatalog<T>,
    staged: Option<CatalogDownload<'_>>,
    active: Option<(&str, String)>,
) -> Result<(), String> {
    let path = match kind {
        UpdateKind::Bamboo => BAMBOO_CATALOG_CHECKPOINT,
        UpdateKind::Lotus => LOTUS_CATALOG_CHECKPOINT,
        UpdateKind::Pair => return Err("The stable catalog is for a single component".into()),
    };
    let _lock = profile.update_lock()?;
    let mut previous = read_json::<CatalogCheckpoint>(profile, path)?.unwrap_or_default();
    let (revision, digest) = catalog
        .checkpoint
        .clone()
        .unwrap_or_else(|| (previous.revision, previous.digest.clone()));
    if revision < previous.revision {
        return Err("The Bodhi stable catalog returned an older revision".into());
    }
    if revision == previous.revision && digest != previous.digest {
        return Err("The Bodhi stable catalog changed an existing revision".into());
    }
    let releases = catalog.release_digests();
    let staged = match staged {
        Some(staged)
            if !staged
                .local_identity
                .as_deref()
                .map_or(Ok(false), |identity| {
                    matches_local_bamboo_download(profile, staged.pair, identity)
                })? =>
        {
            Some(staged)
        }
        _ => None,
    };
    if let Some(staged) = &staged {
        // Retire the exact download before recording the withdrawal. A crash
        // after the checkpoint must leave no receipt that could apply offline.
        if releases.get(staged.version) != Some(&staged.digest) {
            clear_downloaded(profile, staged.pair)?;
        }
    }
    let known = previous.releases.len();
    for (version, digest) in active.into_iter().chain(
        staged
            .iter()
            .map(|staged| (staged.version, staged.digest.clone())),
    ) {
        previous
            .releases
            .entry(version.to_owned())
            .or_insert(digest);
    }
    let changed: Vec<_> = releases
        .iter()
        .filter(|(version, digest)| {
            previous
                .releases
                .get(*version)
                .is_some_and(|old| old != *digest)
        })
        .map(|(version, _)| version.clone())
        .collect();
    if !changed.is_empty() {
        if previous.releases.len() != known {
            save_json(profile, path, &previous)?;
        }
        return Err(format!(
            "The Bodhi stable catalog changed the identity of an admitted version ({})",
            changed.join(", ")
        ));
    }
    if revision == previous.revision
        && previous.releases.len() == known
        && releases.keys().all(|v| previous.releases.contains_key(v))
    {
        return Ok(());
    }
    previous.releases.extend(releases.clone());
    save_json(
        profile,
        path,
        &CatalogCheckpoint {
            revision,
            digest,
            releases: previous.releases,
        },
    )
}

pub(super) fn save_downloaded(profile: &Profile, pair: &Combination) -> Result<(), String> {
    save_json(profile, VERIFIED_DOWNLOAD, pair)?;
    clear_local_bamboo_receipt(profile);
    Ok(())
}

pub(super) fn save_local_bamboo_download(
    profile: &Profile,
    pair: &Combination,
    identity: &str,
) -> Result<(), String> {
    save_json(profile, LOCAL_BAMBOO_DOWNLOAD, &identity)?;
    save_json(profile, VERIFIED_DOWNLOAD, pair)
}

pub(super) fn matches_local_bamboo_download(
    profile: &Profile,
    pair: &Combination,
    identity: &str,
) -> Result<bool, String> {
    if read_downloaded(profile)?.as_ref() != Some(pair) {
        return Ok(false);
    }
    match read_json::<String>(profile, LOCAL_BAMBOO_DOWNLOAD) {
        Ok(receipt) => Ok(receipt.as_deref() == Some(identity)),
        Err(_) => {
            log::warn!("Unreadable local Bamboo import receipt. Checking the stable catalog.");
            Ok(false)
        }
    }
}

fn clear_local_bamboo_receipt(profile: &Profile) {
    if let Err(error) = fs::remove_file(profile.state_dir.join(LOCAL_BAMBOO_DOWNLOAD)) {
        if error.kind() != io::ErrorKind::NotFound {
            log::warn!("Cannot remove the local Bamboo import receipt: {error}");
        }
    }
}

pub(super) fn read_skipped(profile: &Profile) -> Result<Vec<PairIdentity>, String> {
    Ok(read_json(profile, SKIPPED_VERSIONS)?.unwrap_or_default())
}

pub(super) fn save_skipped(profile: &Profile, pairs: &[PairIdentity]) -> Result<(), String> {
    save_json(profile, SKIPPED_VERSIONS, &pairs)
}

pub(super) fn clear_downloaded(profile: &Profile, pair: &Combination) -> Result<(), String> {
    if read_downloaded(profile)?.as_ref() == Some(pair) {
        fs::remove_file(profile.state_dir.join(VERIFIED_DOWNLOAD)).map_err(|e| e.to_string())?;
        clear_local_bamboo_receipt(profile);
    }
    Ok(())
}

pub(super) fn read_json<T: DeserializeOwned>(
    profile: &Profile,
    name: &str,
) -> Result<Option<T>, String> {
    let path = profile.state_dir.join(name);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if !metadata.is_file() || is_link(&metadata) || metadata.len() > MAX_STATE {
        return Err(format!("Invalid component profile state file: {name}"));
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|error| error.to_string())?
        .take(MAX_STATE + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_STATE {
        return Err("The component profile state exceeds its size limit".into());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|error| error.to_string())
}

pub(super) fn save_json(
    profile: &Profile,
    name: &str,
    state: &impl Serialize,
) -> Result<(), String> {
    let bytes = serde_json::to_vec(state).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_STATE {
        return Err("The component profile state exceeds its size limit".into());
    }
    let mut file =
        tempfile::NamedTempFile::new_in(&profile.state_dir).map_err(|error| error.to_string())?;
    io::Write::write_all(&mut file, &bytes).map_err(|error| error.to_string())?;
    file.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    persist(file.into_temp_path(), &profile.state_dir.join(name)).map_err(|error| error.to_string())
}
