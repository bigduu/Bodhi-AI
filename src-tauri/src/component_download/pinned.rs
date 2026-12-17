//! Runtime bootstrap runs before a Bamboo profile exists. Share its transfer
//! and verification machinery, but scope partials to the caller's cache.
use super::{automatic::Route, try_routes, Asset, DownloadSettings, Partial};
use reqwest::{Client, Url};
use std::{fs, path::Path};
use tempfile::NamedTempFile;
use tokio::sync::watch;

fn client(url: &Url) -> Result<Client, String> {
    if url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("Invalid runtime URL".into());
    }
    // Only a debug/test build may use the on-device fixture. Never proxy or
    // redirect that connection, and never resolve an arbitrary DNS name.
    #[cfg(any(debug_assertions, test))]
    if url.scheme() == "http"
        && url.host_str().is_some_and(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        })
    {
        return Client::builder()
            .no_proxy()
            .no_gzip()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| e.without_url().to_string());
    }
    if url.scheme() != "https" {
        return Err("Runtime downloads require HTTPS".into());
    }
    DownloadSettings::default().artifact_client(url, url)
}

/// Fetch an archive pinned by a trusted manifest. The caller owns the verified
/// temporary file and publishes its extracted contents. Failed/cancelled
/// downloads retain a digest-addressed prefix in the private transfer cache.
pub async fn download_pinned(
    url: &str,
    dest_cache: &Path,
    sha256: &str,
    bytes: u64,
    mut progress: impl FnMut(u64, u64) + Send,
) -> Result<NamedTempFile, String> {
    let url = Url::parse(url).map_err(|_| "Invalid runtime URL")?;
    let route = Route {
        client: client(&url)?,
        url,
        source: None,
    };
    let expected = Asset {
        sha256: sha256.to_owned(),
        size_bytes: bytes,
    };
    let partial = Partial::open_in(dest_cache, &format!("{sha256}.lock"), false, &expected)?;
    let selected = DownloadSettings::default();
    let (_tx, mut settings) = watch::channel(selected.clone());
    let (partial, valid) = try_routes(
        partial,
        &expected,
        &mut settings,
        &selected,
        vec![route],
        &mut |_, received, total| progress(received, total),
    )
    .await?;
    if !valid {
        return Err("Runtime verification was interrupted".into());
    }
    // Move off the stable partial path before releasing the digest lock.
    // A second installer must not rewrite bytes in the caller's open file.
    let temp = NamedTempFile::new_in(dest_cache)
        .map_err(|e| e.to_string())?
        .into_temp_path();
    fs::rename(&partial.path, &temp).map_err(|e| e.to_string())?;
    Ok(NamedTempFile::from_parts(partial.file, temp))
}
