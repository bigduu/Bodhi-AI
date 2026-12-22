//! Read approved component identities and archive bytes from the official npm registry.

pub(crate) mod discovery;
#[cfg(test)]
mod tests;

use super::{asset, producer_client, Asset, Candidate, ReleaseCheckError};
use crate::bamboo_profile::Profile;
use crate::component_download::{
    acquire_asset_for_settings, AssetDownloadError, DownloadSettings, DownloadSource, NpmFallback,
    VerifiedDownload,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::read::GzDecoder;
use reqwest::{Client, StatusCode, Url};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256, Sha512};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek};
use tempfile::{Builder, NamedTempFile};
use tokio::sync::watch;

const REGISTRY: &str = "https://registry.npmjs.org";
const CATALOG_PACKAGE: &str = "bodhi-stable-catalog";
const BAMBOO_PACKAGE: &str = "bamboo-agent";
const BAMBOO_MANIFEST: &str = "package/bamboo-sidecars-v3.json";
const NPM_MANIFEST: &str = "package/bamboo-npm-assets-v1.json";
const MAX_PACKAGE: usize = 4 * 1024 * 1024;
const MAX_ARTIFACT: u64 = 1024 * 1024 * 1024;

#[derive(Deserialize)]
struct RegistryVersion {
    name: String,
    version: String,
    dist: RegistryArchive,
    deprecated: Option<String>,
}

#[derive(Deserialize)]
struct RegistryArchive {
    tarball: String,
    integrity: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Index {
    schema_version: u32,
    version: String,
    source_revision: String,
    bamboo_manifest_sha256: String,
    artifacts: BTreeMap<String, Transport>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Transport {
    executable: Asset,
    browser_runtime: Asset,
    browser_receipt: String,
}

pub(crate) struct BambooPackage {
    pub executable: Component,
    pub browser: Option<Component>,
    pub receipt: Vec<u8>,
}

pub(crate) struct Component {
    url: String,
    archive: Asset,
    member: String,
    original: Asset,
}

fn archive_url(registry: &str, package: &str, version: &str) -> String {
    format!("{registry}/@bigduu/{package}/-/{package}-{version}.tgz")
}

async fn fetch(client: &Client, address: &str, limit: usize) -> Result<Vec<u8>, ReleaseCheckError> {
    let url = Url::parse(address).map_err(|_| "Invalid npm component URL")?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|error| super::read_error(error, "npm Registry"))?;
    let status = response.status();
    if status == StatusCode::OK {
        return super::read_bounded_body(response, limit, "npm Registry").await;
    }
    if status == StatusCode::NOT_FOUND {
        return Err(ReleaseCheckError::NpmNotFound(address.into()));
    }
    let error = format!("npm Registry returned HTTP {status}");
    if status.is_server_error()
        || matches!(
            status,
            StatusCode::FORBIDDEN | StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
        )
    {
        return Err(ReleaseCheckError::Unavailable(error));
    }
    Err(error.into())
}

async fn fetch_package(
    client: &Client,
    registry: &str,
    archive_registry: &str,
    package: &str,
    reference: &str,
) -> Result<Vec<u8>, ReleaseCheckError> {
    let metadata = fetch_metadata(client, registry, package, reference).await?;
    fetch_verified(client, registry, archive_registry, package, &metadata).await
}

async fn fetch_metadata(
    client: &Client,
    registry: &str,
    package: &str,
    reference: &str,
) -> Result<RegistryVersion, ReleaseCheckError> {
    let metadata_url = format!("{registry}/@bigduu%2f{package}/{reference}");
    let bytes = fetch(client, &metadata_url, super::MAX_CHANNEL_BYTES).await?;
    let metadata: RegistryVersion =
        serde_json::from_slice(&bytes).map_err(|_| "Invalid npm component package metadata")?;
    let version = Version::parse(&metadata.version).map_err(|_| "Invalid npm component version")?;
    if metadata.name != format!("@bigduu/{package}")
        || version.to_string() != metadata.version
        || !version.pre.is_empty()
        || !version.build.is_empty()
        || (reference != "latest" && reference != metadata.version)
        || (package == CATALOG_PACKAGE && (version.major != 1 || version.minor != 0))
    {
        return Err("npm component package identity does not match the request".into());
    }
    let location = archive_url(registry, package, &metadata.version);
    // A proxy registry may retain the original npm tarball address. Never
    // follow a location supplied by metadata or change the package path.
    if metadata.dist.tarball != location
        && metadata.dist.tarball != archive_url(REGISTRY, package, &metadata.version)
    {
        return Err("Unexpected npm component archive URL".into());
    }
    Ok(metadata)
}

async fn fetch_verified(
    client: &Client,
    registry: &str,
    archive_registry: &str,
    package: &str,
    metadata: &RegistryVersion,
) -> Result<Vec<u8>, ReleaseCheckError> {
    let location = archive_url(registry, package, &metadata.version);
    let integrity = metadata
        .dist
        .integrity
        .strip_prefix("sha512-")
        .and_then(|encoded| STANDARD.decode(encoded).ok())
        .filter(|digest| digest.len() == 64)
        .ok_or("Invalid npm component archive integrity")?;
    let selected = archive_url(archive_registry, package, &metadata.version);
    let limit = if package == discovery::LOTUS {
        32 * 1024 * 1024
    } else {
        MAX_PACKAGE
    };
    let archive = match fetch(client, &selected, limit).await {
        Err(ReleaseCheckError::NpmNotFound(_)) if selected != location => {
            fetch(client, &location, limit).await?
        }
        result => result?,
    };
    if Sha512::digest(&archive)[..] != integrity[..] {
        return Err("The npm package failed its integrity check".into());
    }
    Ok(archive)
}

fn optional_members<const N: usize>(
    bytes: &[u8],
    names: [&str; N],
) -> Result<[Option<Vec<u8>>; N], String> {
    let mut archive = tar::Archive::new(GzDecoder::new(bytes).take(2 * MAX_PACKAGE as u64));
    let mut contents: [Option<Vec<u8>>; N] = std::array::from_fn(|_| None);
    for entry in archive.entries().map_err(|error| error.to_string())? {
        let mut entry = entry.map_err(|error| error.to_string())?;
        if let Some(index) = names
            .iter()
            .position(|name| entry.path_bytes() == name.as_bytes())
        {
            if contents[index].is_some()
                || !entry.header().entry_type().is_file()
                || !(1..=super::MAX_CHANNEL_BYTES as u64).contains(&entry.size())
            {
                return Err("Invalid member in the npm component package".into());
            }
            let mut bytes = Vec::with_capacity(entry.size() as usize);
            entry
                .read_to_end(&mut bytes)
                .map_err(|error| error.to_string())?;
            contents[index] = Some(bytes);
        }
    }
    Ok(contents)
}

fn read_members<const N: usize>(bytes: &[u8], names: [&str; N]) -> Result<[Vec<u8>; N], String> {
    let contents = optional_members(bytes, names)?;
    let mut result = std::array::from_fn(|_| Vec::new());
    for (index, bytes) in contents.into_iter().enumerate() {
        result[index] = bytes.ok_or_else(|| format!("The npm package lacks {}", names[index]))?;
    }
    Ok(result)
}

pub(super) async fn load_catalog_files<const N: usize>(
    settings: &DownloadSettings,
    names: [&str; N],
    on_fallback: impl FnOnce(NpmFallback) + Send,
) -> Result<Option<[Vec<u8>; N]>, ReleaseCheckError> {
    if !settings.uses_npm() {
        return Ok(None);
    }
    let client = producer_client(settings, "npm component catalog")?;
    // The official registry fixes the approved catalog version and SHA-512.
    // Mirrors transport those bytes but cannot choose a new release identity.
    let result = fetch_catalog(
        &client,
        REGISTRY,
        settings.registry_override().unwrap_or(REGISTRY),
        names,
        on_fallback,
    )
    .await;
    match result {
        Err(ReleaseCheckError::Unavailable(_)) if settings.source == DownloadSource::Auto => {
            log::info!("Official npm catalog unavailable. Trying the official GitHub catalog.");
            Ok(None)
        }
        result => result,
    }
}

async fn fetch_catalog<const N: usize>(
    client: &Client,
    registry: &str,
    archive_registry: &str,
    names: [&str; N],
    on_fallback: impl FnOnce(NpmFallback) + Send,
) -> Result<Option<[Vec<u8>; N]>, ReleaseCheckError> {
    match fetch_package(
        client,
        registry,
        archive_registry,
        CATALOG_PACKAGE,
        "latest",
    )
    .await
    {
        Ok(package) => Ok(Some(read_members(&package, names)?)),
        Err(ReleaseCheckError::NpmNotFound(address)) => {
            log::info!("npm Registry returned HTTP 404 for {address}. Trying GitHub.");
            on_fallback(NpmFallback::Catalog);
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn platform(target: &str) -> Result<&'static str, String> {
    match target {
        "aarch64-apple-darwin" => Ok("darwin-arm64"),
        "aarch64-unknown-linux-gnu" => Ok("linux-arm64"),
        "x86_64-unknown-linux-gnu" => Ok("linux-x64"),
        "aarch64-pc-windows-msvc" => Ok("win32-arm64"),
        "x86_64-pc-windows-msvc" => Ok("win32-x64"),
        _ => Err("The current platform has no Bamboo npm package".into()),
    }
}

fn bamboo_package(bytes: &[u8], candidate: &Candidate<'_>) -> Result<BambooPackage, String> {
    let [manifest, index] = read_members(bytes, [BAMBOO_MANIFEST, NPM_MANIFEST])?;
    let release = &candidate.combination.bamboo;
    let mut index = verified_index(&manifest, &index, release)?;
    let native = candidate.artifact;
    let platform = platform(&native.target)?;
    let (transport, receipt) = take_transport(&mut index, native)?;
    let executable = Component {
        url: archive_url(
            REGISTRY,
            &format!("{BAMBOO_PACKAGE}-{platform}"),
            &release.version,
        ),
        archive: transport.executable,
        member: format!("package/bin/{}", native.asset_name),
        original: native.executable.clone(),
    };
    let browser = native.browser_runtime.as_ref().map(|runtime| Component {
        url: archive_url(
            REGISTRY,
            &format!("bamboo-browser-runtime-{platform}"),
            &release.version,
        ),
        archive: transport.browser_runtime,
        member: format!("package/{}", runtime.asset_name),
        original: runtime.archive.clone(),
    });
    Ok(BambooPackage {
        executable,
        browser,
        receipt,
    })
}

pub(crate) async fn load_bamboo(
    settings: &DownloadSettings,
    candidate: &Candidate<'_>,
) -> Result<Option<BambooPackage>, String> {
    let client = producer_client(settings, "npm Bamboo component")?;
    let registry = settings.registry_override().unwrap_or(REGISTRY);
    let package = fetch_package(
        &client,
        registry,
        registry,
        BAMBOO_PACKAGE,
        &candidate.combination.bamboo.version,
    )
    .await;
    match package {
        Ok(package) => bamboo_package(&package, candidate).map(Some),
        Err(ReleaseCheckError::Unavailable(_)) if settings.source == DownloadSource::Auto => {
            log::info!("Official Bamboo npm metadata unavailable. Trying GitHub.");
            Ok(None)
        }
        Err(ReleaseCheckError::NpmNotFound(address)) => {
            log::info!("npm Registry returned HTTP 404 for {address}. Trying GitHub.");
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

impl Component {
    pub(crate) async fn download(
        self,
        profile: &Profile,
        settings: watch::Receiver<DownloadSettings>,
        selected: &DownloadSettings,
        progress: impl FnMut(Option<DownloadSource>, u64, u64) + Send,
    ) -> Result<Option<VerifiedDownload>, AssetDownloadError> {
        let Some(mut download) = acquire_asset_for_settings(
            profile,
            &self.url,
            &self.archive,
            settings,
            Some(selected),
            progress,
        )
        .await?
        else {
            return Ok(None);
        };
        let profile = profile.clone();
        tokio::task::spawn_blocking(move || {
            download.file = self
                .unpack(&profile, download.file.as_file_mut())
                .map_err(|error| error.to_string())?;
            Ok(Some(download))
        })
        .await
        .map_err(|error| error.to_string())?
    }

    fn unpack(&self, profile: &Profile, input: &mut File) -> io::Result<NamedTempFile> {
        let decoder = GzDecoder::new(input);
        let mut archive =
            tar::Archive::new(decoder.take(self.original.size_bytes + MAX_PACKAGE as u64));
        let mut staged = None;
        for entry in archive.entries()? {
            let mut entry = entry?;
            if entry.path_bytes() == self.member.as_bytes() {
                if staged.is_some()
                    || !entry.header().entry_type().is_file()
                    || entry.size() != self.original.size_bytes
                {
                    return Err(io::Error::other("Invalid Bamboo member in the npm archive"));
                }
                let mut builder = Builder::new();
                if self.member.ends_with(".exe") {
                    builder.suffix(".exe");
                }
                let mut output = builder.tempfile_in(&profile.state_dir)?;
                let length = io::copy(&mut entry, &mut output)?;
                output.as_file_mut().rewind()?;
                let mut hash = Sha256::new();
                io::copy(output.as_file_mut(), &mut hash)?;
                if length != self.original.size_bytes
                    || format!("{:x}", hash.finalize()) != self.original.sha256
                {
                    return Err(io::Error::other(
                        "The npm payload differs from the approved Bamboo asset",
                    ));
                }
                output.as_file().sync_all()?;
                output.as_file_mut().rewind()?;
                staged = Some(output);
            }
        }
        staged.ok_or_else(|| io::Error::other("The npm archive lacks the approved Bamboo asset"))
    }
}

fn verified_index(
    manifest: &[u8],
    index: &[u8],
    release: &super::BambooRelease,
) -> Result<Index, String> {
    let manifest_sha256 = format!("{:x}", Sha256::digest(manifest));
    let index: Index =
        serde_json::from_slice(index).map_err(|_| "Invalid Bamboo npm artifact manifest")?;
    if index.schema_version != 1
        || index.version != release.version
        || index.source_revision != release.source_revision
        || index.bamboo_manifest_sha256 != manifest_sha256
        || release.manifest.sha256 != manifest_sha256
        || manifest.len() as u64 != release.manifest.size_bytes
    {
        return Err("Bamboo npm artifacts do not match the approved release".into());
    }
    Ok(index)
}

fn take_transport(
    index: &mut Index,
    native: &super::NativeArtifact,
) -> Result<(Transport, Vec<u8>), String> {
    let transport = index
        .artifacts
        .remove(&native.target)
        .ok_or("The Bamboo npm manifest lacks the current platform")?;
    if !asset(&transport.executable, 1, MAX_ARTIFACT)
        || !asset(&transport.browser_runtime, 1, MAX_ARTIFACT)
    {
        return Err("Invalid Bamboo npm archive size or digest".into());
    }
    let receipt = STANDARD
        .decode(&transport.browser_receipt)
        .map_err(|_| "Invalid Bamboo npm browser receipt")?;
    if let Some(runtime) = &native.browser_runtime {
        if receipt.len() > crate::browser_runtime::MAX_RECEIPT_BYTES
            || format!("{:x}", Sha256::digest(&receipt)) != runtime.receipt_sha256
        {
            return Err("The npm browser receipt differs from the approved release".into());
        }
    }
    Ok((transport, receipt))
}
