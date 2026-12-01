use crate::bamboo_profile::Profile;
use crate::component_channel::{asset, read_bounded_body, Asset, Candidate, ReleaseCheckError};
use crate::component_download::{
    acquire_asset_for_settings, while_selected, AssetDownloadError, DownloadSettings,
    DownloadSource, VerifiedDownload,
};
use flate2::bufread::GzDecoder;
use reqwest::{header::ACCEPT_ENCODING, Client, StatusCode, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek};
use std::time::Duration;
use tempfile::{Builder, NamedTempFile};
use tokio::sync::watch;

const MANIFEST: &str = "bamboo-executable-downloads-v1.json";
const KIND: &str = "bamboo-executable-downloads/v1";
const MAX_MANIFEST: usize = 16 * 1024;
const MAX_ARCHIVE: u64 = 1024 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DownloadManifest {
    kind: String,
    version: String,
    source_revision: String,
    bamboo_manifest_sha256: String,
    artifacts: Vec<GzipArtifact>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GzipArtifact {
    target: String,
    asset_name: String,
    archive: Asset,
}

pub(super) async fn download(
    profile: &Profile,
    candidate: &Candidate<'_>,
    release: &str,
    settings: &mut watch::Receiver<DownloadSettings>,
    selected: &DownloadSettings,
    mut progress: impl FnMut(Option<DownloadSource>, u64, u64) + Send,
) -> Result<Option<VerifiedDownload>, String> {
    let official = Url::parse(&format!("{release}/{MANIFEST}"))
        .map_err(|_| "Invalid Bamboo download manifest URL")?;
    let (url, _) = selected.route(&official)?;
    let client = selected.artifact_client(&official, &url)?;
    let probe = tokio::time::timeout(Duration::from_secs(10), read_manifest(&client, url));
    let Some(manifest) = while_selected(settings, selected, probe).await else {
        return Ok(None);
    };
    let bytes = match manifest {
        Ok(result) => result?,
        Err(_) => None,
    };
    if let Some(bytes) = bytes {
        let gzip = select_archive(&bytes, candidate)?;
        let url = format!("{release}/{}", gzip.asset_name);
        match acquire_asset_for_settings(
            profile,
            &url,
            &gzip.archive,
            settings.clone(),
            Some(selected),
            &mut progress,
        )
        .await
        {
            Ok(Some(mut download)) => {
                let profile = profile.clone();
                let original = candidate.artifact.executable.clone();
                return tokio::task::spawn_blocking(move || {
                    download.file = unpack(&profile, download.file.as_file_mut(), &original)
                        .map_err(|error| {
                            format!("Cannot unpack verified Bamboo archive: {error}")
                        })?;
                    Ok(Some(download))
                })
                .await
                .map_err(|error| error.to_string())?;
            }
            Ok(None) => return Ok(None),
            Err(AssetDownloadError::NotFound) => {}
            Err(error) => return Err(error.into()),
        }
    }
    acquire_asset_for_settings(
        profile,
        &format!("{release}/{}", candidate.artifact.asset_name),
        &candidate.artifact.executable,
        settings.clone(),
        Some(selected),
        progress,
    )
    .await
    .map_err(Into::into)
}

// An unavailable companion is an optional optimization. A response claiming to
// be a manifest must still pass its version, source, target and digest checks.
async fn read_manifest(client: &Client, url: Url) -> Result<Option<Vec<u8>>, String> {
    let Ok(response) = client
        .get(url)
        .header(ACCEPT_ENCODING, "identity")
        .send()
        .await
    else {
        return Ok(None);
    };
    let status = response.status();
    if status == StatusCode::NOT_FOUND
        || status == StatusCode::FORBIDDEN
        || status == StatusCode::TOO_MANY_REQUESTS
        || status.is_server_error()
    {
        return Ok(None);
    }
    if status != StatusCode::OK {
        return Err(format!("Bamboo download manifest returned HTTP {status}"));
    }
    match read_bounded_body(response, MAX_MANIFEST, "Bamboo download manifest").await {
        Ok(bytes) => Ok(Some(bytes)),
        Err(ReleaseCheckError::Unavailable(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn select_archive(bytes: &[u8], candidate: &Candidate<'_>) -> Result<GzipArtifact, String> {
    let manifest: DownloadManifest = serde_json::from_slice(bytes)
        .map_err(|error| format!("Invalid Bamboo download manifest: {error}"))?;
    let release = &candidate.combination.bamboo;
    if manifest.kind != KIND
        || manifest.version != release.version
        || manifest.source_revision != release.source_revision
        || manifest.bamboo_manifest_sha256 != release.manifest.sha256
        || manifest.artifacts.len() != release.artifacts.len()
    {
        return Err("Bamboo download manifest differs from the approved release".into());
    }
    let mut targets = BTreeSet::new();
    let mut selected = None;
    for gzip in manifest.artifacts {
        let original = release
            .artifacts
            .iter()
            .find(|original| original.target == gzip.target)
            .ok_or("Unexpected Bamboo download target")?;
        if !targets.insert(gzip.target.clone())
            || gzip.asset_name != format!("{}.gz", original.asset_name)
            || !asset(&gzip.archive, 1, MAX_ARCHIVE)
        {
            return Err("Invalid Bamboo compressed archive identity".into());
        }
        if gzip.target == candidate.artifact.target {
            selected = Some(gzip);
        }
    }
    selected.ok_or_else(|| "Bamboo download manifest lacks the current platform".into())
}

fn unpack(profile: &Profile, file: &mut File, original: &Asset) -> io::Result<NamedTempFile> {
    let mut builder = Builder::new();
    builder.suffix(std::env::consts::EXE_SUFFIX);
    let mut output = builder.tempfile_in(&profile.state_dir)?;
    let mut gzip = GzDecoder::new(BufReader::new(file));
    let length = io::copy(&mut (&mut gzip).take(original.size_bytes + 1), &mut output)?;
    if length != original.size_bytes || !gzip.into_inner().fill_buf()?.is_empty() {
        return Err(io::Error::other(
            "Unexpected Bamboo gzip payload size or trailing bytes",
        ));
    }
    output.as_file_mut().rewind()?;
    let mut hash = Sha256::new();
    io::copy(output.as_file_mut(), &mut hash)?;
    if format!("{:x}", hash.finalize()) != original.sha256 {
        return Err(io::Error::other(
            "Expanded Bamboo executable differs from the approved SHA-256",
        ));
    }
    output.as_file().sync_all()?;
    output.as_file_mut().rewind()?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component_channel::tests::fixture_channel;
    use flate2::{write::GzEncoder, Compression};
    use serde_json::{json, Value};
    use std::io::Write;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    fn manifest(candidate: &Candidate<'_>) -> Value {
        let release = &candidate.combination.bamboo;
        let artifacts: Vec<_> = release
            .artifacts
            .iter()
            .map(|artifact| {
                json!({
                    "target": artifact.target,
                    "assetName": format!("{}.gz", artifact.asset_name),
                    "archive": {"sizeBytes": 100, "sha256": "a".repeat(64)}
                })
            })
            .collect();
        json!({
            "kind": KIND,
            "version": release.version,
            "sourceRevision": release.source_revision,
            "bambooManifestSha256": release.manifest.sha256,
            "artifacts": artifacts
        })
    }

    #[tokio::test]
    async fn selects_only_the_current_target_from_the_approved_release() {
        let channel = fixture_channel().await;
        let candidate = channel.select(None).unwrap().unwrap();
        let value = manifest(&candidate);
        let selected = select_archive(&serde_json::to_vec(&value).unwrap(), &candidate).unwrap();
        assert_eq!(selected.target, candidate.artifact.target);
        assert_eq!(
            selected.asset_name,
            format!("{}.gz", candidate.artifact.asset_name)
        );

        let mut foreign = value.clone();
        for key in ["version", "sourceRevision", "bambooManifestSha256"] {
            foreign[key] = json!("different");
            assert!(select_archive(&serde_json::to_vec(&foreign).unwrap(), &candidate).is_err());
            foreign[key] = value[key].clone();
        }
        let mut duplicate = value.clone();
        duplicate["artifacts"][1] = value["artifacts"][0].clone();
        assert!(select_archive(&serde_json::to_vec(&duplicate).unwrap(), &candidate).is_err());
        let mut invalid = value;
        invalid["artifacts"][0]["assetName"] = json!("https://example.invalid/bamboo.gz");
        assert!(select_archive(&serde_json::to_vec(&invalid).unwrap(), &candidate).is_err());
    }

    #[tokio::test]
    async fn an_unavailable_manifest_allows_raw_but_a_success_response_is_bounded() {
        async fn response(status: &str, body: Vec<u8>) -> Result<Option<Vec<u8>>, String> {
            let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url =
                Url::parse(&format!("http://{}/manifest", server.local_addr().unwrap())).unwrap();
            let headers = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            tokio::spawn(async move {
                let (stream, _) = server.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                while stream.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
                    line.clear();
                }
                stream
                    .get_mut()
                    .write_all(headers.as_bytes())
                    .await
                    .unwrap();
                stream.get_mut().write_all(&body).await.unwrap();
                stream.get_mut().shutdown().await.unwrap();
            });
            read_manifest(&Client::builder().no_proxy().build().unwrap(), url).await
        }
        assert_eq!(response("404 Not Found", Vec::new()).await.unwrap(), None);
        assert_eq!(
            response("503 Service Unavailable", Vec::new())
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            response("200 OK", b"{}".to_vec()).await.unwrap(),
            Some(b"{}".to_vec())
        );
        assert!(response("200 OK", vec![b'a'; MAX_MANIFEST + 1])
            .await
            .is_err());
    }

    #[test]
    fn gzip_produces_only_the_exact_approved_executable() {
        fn compress(bytes: &[u8]) -> Vec<u8> {
            let mut stream = GzEncoder::new(Vec::new(), Compression::default());
            stream.write_all(bytes).unwrap();
            stream.finish().unwrap()
        }
        fn stage(profile: &Profile, bytes: &[u8], asset: &Asset) -> io::Result<NamedTempFile> {
            let mut archive = tempfile::tempfile()?;
            archive.write_all(bytes)?;
            archive.rewind()?;
            unpack(profile, &mut archive, asset)
        }
        let scratch = tempfile::tempdir().unwrap();
        let profile = Profile::open(scratch.path()).unwrap();
        let original = b"approved Bamboo bytes";
        let asset = Asset {
            size_bytes: original.len() as u64,
            sha256: format!("{:x}", Sha256::digest(original)),
        };
        let valid = compress(original);
        let mut output = stage(&profile, &valid, &asset).unwrap();
        assert!(output.path().starts_with(&profile.state_dir));
        assert!(output
            .path()
            .to_string_lossy()
            .ends_with(std::env::consts::EXE_SUFFIX));
        let mut bytes = Vec::new();
        output.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes.as_slice(), original);

        for invalid in [
            compress(&[0; 1024 * 1024]),
            compress(&[0; b"approved Bamboo bytes".len()]),
            valid[..valid.len() - 1].to_vec(),
            [valid.clone(), compress(b"")].concat(),
            [valid, vec![1]].concat(),
        ] {
            assert!(stage(&profile, &invalid, &asset).is_err());
        }
    }
}
