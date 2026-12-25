//! Immutable component identities and the component catalogs.
mod bamboo_release;
pub(crate) use bamboo_release::{
    load_manual_bamboo_release, read_local_bamboo_manifest, test_github_update_token,
};
mod github_api;
pub(crate) mod github_token;
pub(crate) mod lotus_release;
pub(crate) mod npm;
pub(crate) mod producer;
pub(crate) mod release_notes;
pub(crate) mod stable;

use crate::bamboo_update::version as bamboo_version;
use crate::component_download::{DownloadSettings, NpmFallback};
use reqwest::{redirect::Policy, Client, Response, StatusCode, Url};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Clone, Debug, thiserror::Error)]
pub(crate) enum ReleaseCheckError {
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Rejected(String),
    #[error("npm Registry returned HTTP 404 for {0}.")]
    NpmNotFound(String),
}

impl From<String> for ReleaseCheckError {
    fn from(message: String) -> Self {
        Self::Rejected(message)
    }
}

impl From<&str> for ReleaseCheckError {
    fn from(message: &str) -> Self {
        Self::Rejected(message.into())
    }
}

impl From<ReleaseCheckError> for String {
    fn from(error: ReleaseCheckError) -> Self {
        error.to_string()
    }
}

pub const STABLE_CATALOG_URL: &str =
    "https://raw.githubusercontent.com/bigduu/Bodhi-AI/components-stable/channel-v1.json";
const MAX_CHANNEL_BYTES: usize = 1024 * 1024;
pub const SHELL_PROTOCOL: u32 = 1;
pub const NATIVE_TARGETS: [&str; 5] = [
    "aarch64-apple-darwin",
    "aarch64-pc-windows-msvc",
    "aarch64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Asset {
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeArtifact {
    pub target: String,
    pub asset_name: String,
    pub executable: Asset,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_runtime: Option<BrowserRuntimeArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserRuntimeArtifact {
    pub asset_name: String,
    pub archive: Asset,
    pub receipt_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BambooRelease {
    pub version: String,
    pub source_revision: String,
    pub manifest: Asset,
    pub browser_host: Asset,
    pub artifacts: Vec<NativeArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LotusRelease {
    pub version: String,
    pub source_revision: String,
    pub manifest_sha256: String,
    pub resources_sha256: String,
    pub tarball: Asset,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairIdentity {
    pub bamboo_manifest_sha256: String,
    pub lotus_manifest_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Changes {
    pub bamboo: Vec<String>,
    pub lotus: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum UpdateKind {
    Bamboo,
    Lotus,
    Pair,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Combination {
    pub sequence: u64,
    pub bootstrap: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) producer_release: bool,
    accepts: Vec<PairIdentity>,
    pub bamboo: BambooRelease,
    pub lotus: LotusRelease,
    pub changes: Changes,
}

impl Combination {
    pub fn identity(&self) -> PairIdentity {
        PairIdentity {
            bamboo_manifest_sha256: self.bamboo.manifest.sha256.clone(),
            lotus_manifest_sha256: self.lotus.manifest_sha256.clone(),
        }
    }

    pub(crate) fn update_kind(&self, current: &Combination) -> Option<UpdateKind> {
        match (self.bamboo != current.bamboo, self.lotus != current.lotus) {
            (true, false) => Some(UpdateKind::Bamboo),
            (false, true) => Some(UpdateKind::Lotus),
            (true, true) => Some(UpdateKind::Pair),
            (false, false) => None,
        }
    }

    fn accepts_update_from(&self, sequence: u64, identity: &PairIdentity) -> bool {
        self.sequence > sequence && self.identity() != *identity && self.accepts.contains(identity)
    }

    pub(crate) fn candidate(&self) -> Result<Candidate<'_>, String> {
        let target = env!("BODHI_BUILD_TARGET");
        let mut artifacts = self
            .bamboo
            .artifacts
            .iter()
            .filter(|artifact| artifact.target == target);
        let artifact = artifacts
            .next()
            .ok_or("The component release has no native asset for this target")?;
        if artifacts.next().is_some() {
            return Err("The component release contains duplicate native assets".into());
        }
        Ok(Candidate {
            combination: self,
            artifact,
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Channel {
    schema_version: u32,
    shell_protocol: u32,
    combinations: Vec<Combination>,
}

#[derive(Debug)]
pub struct VerifiedChannel(Channel);

#[derive(Debug)]
pub struct Candidate<'a> {
    pub combination: &'a Combination,
    pub artifact: &'a NativeArtifact,
}

impl VerifiedChannel {
    pub(crate) fn select_updates(
        &self,
        current: &Combination,
        suppressed_lotus: Option<&str>,
    ) -> Result<Vec<&Combination>, String> {
        native_target_index(env!("BODHI_BUILD_TARGET"))?;
        let identity = current.identity();
        let active_bamboo =
            bamboo_version(&current.bamboo.version).ok_or("Invalid active Bamboo version")?;
        let mut bamboo = BTreeMap::<[u32; 3], Option<&Combination>>::new();
        let mut lotus = None;
        let mut pair = None;
        for combination in &self.0.combinations {
            if !combination.accepts_update_from(current.sequence, &identity)
                || (combination.lotus != current.lotus
                    && suppressed_lotus == Some(combination.lotus.manifest_sha256.as_str()))
            {
                continue;
            }
            match combination.update_kind(current) {
                Some(UpdateKind::Bamboo) => {
                    let Some(version) = bamboo_version(&combination.bamboo.version) else {
                        continue;
                    };
                    if version > active_bamboo {
                        bamboo
                            .entry(version)
                            .and_modify(|earliest| {
                                // Keep the first equivalent offer. Once any record conflicts,
                                // an additional record cannot restore the ambiguous version.
                                if earliest
                                    .is_some_and(|record| record.bamboo != combination.bamboo)
                                {
                                    *earliest = None;
                                }
                            })
                            .or_insert(Some(combination));
                    }
                }
                Some(UpdateKind::Lotus) => lotus = Some(combination),
                Some(UpdateKind::Pair) => pair = Some(combination),
                None => {}
            }
        }
        let mut updates: Vec<_> = bamboo.into_values().rev().flatten().collect();
        updates.extend(lotus);
        if updates.is_empty() {
            updates.extend(pair);
        }
        Ok(updates)
    }

    pub fn select(
        &self,
        current: Option<(u64, &PairIdentity)>,
    ) -> Result<Option<Candidate<'_>>, String> {
        self.select_for_target(current, env!("BODHI_BUILD_TARGET"))
    }

    fn select_for_target(
        &self,
        current: Option<(u64, &PairIdentity)>,
        target: &str,
    ) -> Result<Option<Candidate<'_>>, String> {
        let target_index = native_target_index(target)?;
        Ok(self.0.combinations.iter().rev().find_map(|combination| {
            let compatible = match current {
                None => combination.bootstrap,
                Some((sequence, identity)) => combination.accepts_update_from(sequence, identity),
            };
            compatible.then(|| Candidate {
                combination,
                artifact: &combination.bamboo.artifacts[target_index],
            })
        }))
    }
}

fn native_target_index(target: &str) -> Result<usize, String> {
    NATIVE_TARGETS
        .iter()
        .position(|supported| *supported == target)
        .ok_or_else(|| "The component channel does not support this native target".into())
}

/// The catalog comes from the official repository over HTTPS. Download
/// mirrors apply to archives whose size and digest the catalog already fixes.
pub(crate) async fn load_stable(
    settings: &DownloadSettings,
    on_fallback: impl FnOnce(NpmFallback) + Send,
) -> Result<VerifiedChannel, ReleaseCheckError> {
    if let Some([bytes]) =
        npm::load_catalog_files(settings, ["package/channel-v1.json"], on_fallback).await?
    {
        return Ok(parse(&bytes)?);
    }
    let client = producer_client(settings, "Bodhi bootstrap catalog")?;
    let url = Url::parse(STABLE_CATALOG_URL).map_err(|error| error.to_string())?;
    let bytes = read_limited(&client, url, MAX_CHANNEL_BYTES, "The component catalog").await?;
    Ok(parse(&bytes)?)
}

fn producer_client(settings: &DownloadSettings, label: &str) -> Result<Client, String> {
    let redirects = if settings.registry_override() == Some(crate::component_download::NPM_MIRROR) {
        Policy::custom(|attempt| {
            if crate::component_download::npm_cdn_redirect(attempt.previous(), attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        })
    } else {
        Policy::none()
    };
    settings
        .client()?
        .user_agent("Bodhi component updater")
        .referer(false)
        .redirect(redirects)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|error| format!("{label}: {}", error.without_url()))
}

pub(crate) async fn read_limited(
    client: &Client,
    url: Url,
    limit: usize,
    label: &str,
) -> Result<Vec<u8>, ReleaseCheckError> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|error| read_error(error, label))?;
    if response.status() != StatusCode::OK {
        return Err(format!("{label} returned HTTP {}", response.status()).into());
    }
    read_bounded_body(response, limit, label).await
}

fn read_error(error: reqwest::Error, label: &str) -> ReleaseCheckError {
    let unavailable = error.is_request() || error.is_timeout() || error.is_body();
    let message = format!("{label}: {}", error.without_url());
    if unavailable {
        ReleaseCheckError::Unavailable(message)
    } else {
        ReleaseCheckError::Rejected(message)
    }
}

pub(crate) async fn read_bounded_body(
    mut response: Response,
    limit: usize,
    label: &str,
) -> Result<Vec<u8>, ReleaseCheckError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| read_error(error, label))?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(format!("{label} exceeds its size limit").into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn parse(bytes: &[u8]) -> Result<VerifiedChannel, String> {
    let channel: Channel = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if channel.schema_version != 1 || channel.shell_protocol != SHELL_PROTOCOL {
        return Err("The component channel requires a different Bodhi protocol".into());
    }
    if !(1..=64).contains(&channel.combinations.len())
        || !channel
            .combinations
            .iter()
            .any(|combination| combination.bootstrap)
    {
        return Err("Invalid component catalog inventory".into());
    }
    let mut sequence = 0;
    for combination in &channel.combinations {
        if combination.producer_release || combination.sequence <= sequence {
            return Err("Invalid component release identity".into());
        }
        validate_lotus_release(&combination.lotus)?;
        validate_bamboo_release(&combination.bamboo)?;
        if combination.accepts.len() > 64
            || !combination.accepts.iter().all(|identity| {
                hex(&identity.bamboo_manifest_sha256, 64)
                    && hex(&identity.lotus_manifest_sha256, 64)
            })
            || !notes(&combination.changes.bamboo)
            || !notes(&combination.changes.lotus)
        {
            return Err("Invalid compatibility or change record".into());
        }
        sequence = combination.sequence;
    }
    Ok(VerifiedChannel(channel))
}

fn validate_bamboo_release(bamboo: &BambooRelease) -> Result<&str, String> {
    if !stable_version(&bamboo.version)
        || !hex(&bamboo.source_revision, 40)
        || !asset(&bamboo.manifest, 1, 1024 * 1024)
        || !asset(&bamboo.browser_host, 1, 8 * 1024 * 1024)
    {
        return Err("Invalid component release identity".into());
    }
    if bamboo.artifacts.len() != NATIVE_TARGETS.len()
        || !bamboo
            .artifacts
            .iter()
            .zip(NATIVE_TARGETS)
            .all(|(artifact, target)| {
                artifact.target == target
                    && artifact.asset_name == native_asset_name(target)
                    && asset(&artifact.executable, 65_536, 1024 * 1024 * 1024)
                    && artifact.browser_runtime.as_ref().is_none_or(|runtime| {
                        runtime.asset_name == format!("bamboo-browser-runtime-v1-{target}.tar.gz")
                            && asset(&runtime.archive, 1, 768 * 1024 * 1024)
                            && hex(&runtime.receipt_sha256, 64)
                    })
            })
    {
        return Err("Invalid Bamboo native artifact inventory".into());
    }
    Ok(&bamboo.version)
}

fn validate_lotus_release(lotus: &LotusRelease) -> Result<&str, String> {
    if !stable_version(&lotus.version)
        || !hex(&lotus.source_revision, 40)
        || !hex(&lotus.manifest_sha256, 64)
        || !hex(&lotus.resources_sha256, 64)
        || !asset(&lotus.tarball, 1, 32 * 1024 * 1024)
    {
        return Err("Invalid component release identity".into());
    }
    Ok(&lotus.version)
}

fn native_asset_name(target: &str) -> String {
    let suffix = if target.ends_with("-windows-msvc") {
        ".exe"
    } else {
        ""
    };
    format!("bamboo-{target}{suffix}")
}

fn hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn stable_version(version: &str) -> bool {
    Version::parse(version)
        .is_ok_and(|parsed| parsed.major > 0 && parsed.pre.is_empty() && parsed.build.is_empty())
}

pub(crate) fn asset(value: &Asset, min: u64, max: u64) -> bool {
    (min..=max).contains(&value.size_bytes) && hex(&value.sha256, 64)
}

fn notes(lines: &[String]) -> bool {
    lines.len() <= 64
        && lines
            .iter()
            .all(|line| line.len() <= 2048 && !line.trim().is_empty())
}

#[cfg(test)]
pub(crate) mod tests;
