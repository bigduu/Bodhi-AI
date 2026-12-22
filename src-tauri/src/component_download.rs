//! Acquire immutable component artifacts using a profile-local partial file.
mod automatic;
mod parallel;
mod pinned;
mod settings;

pub use pinned::download_pinned;
pub(crate) use settings::{npm_cdn_redirect, DownloadSettings, DownloadSource, NPM_MIRROR};

use crate::bamboo_profile::{create_directory, is_link, open_state_file, Profile};
use crate::component_channel::Asset;
use crate::frontend::valid_sha256;
use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_RANGE, RANGE};
use reqwest::{Client, StatusCode, Url};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::{Builder, NamedTempFile, TempPath};
use tokio::sync::watch;

const MAX_ATTEMPTS: u64 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum NpmFallback {
    Catalog,
    Bamboo,
    BrowserRuntime,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum AssetDownloadError {
    #[error("The component download source returned HTTP 404.")]
    NotFound,
    #[error("{0}")]
    Other(String),
}

impl From<String> for AssetDownloadError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<&str> for AssetDownloadError {
    fn from(message: &str) -> Self {
        Self::Other(message.into())
    }
}

impl From<AssetDownloadError> for String {
    fn from(error: AssetDownloadError) -> Self {
        error.to_string()
    }
}

pub(crate) struct VerifiedDownload {
    pub file: NamedTempFile,
    // Protect the partial filename until its consumer publishes or drops it.
    _lock: File,
}

struct Partial {
    file: File,
    path: PathBuf,
    lock: File,
}

impl Partial {
    fn open(profile: &Profile, official: &Url, expected: &Asset) -> Result<Self, String> {
        Self::open_in(
            &profile.state_dir.join("downloads"),
            "transfer.lock",
            official.path().ends_with(".exe"),
            expected,
        )
    }

    fn open_in(
        directory: &Path,
        lock_name: &str,
        executable: bool,
        expected: &Asset,
    ) -> Result<Self, String> {
        if expected.size_bytes == 0 || !valid_sha256(&expected.sha256) {
            return Err("Invalid component download identity".into());
        }
        create_directory(directory).map_err(|error| error.to_string())?;
        let lock = open_state_file(&directory.join(lock_name), true).map_err(|error| {
            format!("Cannot lock component downloads for this profile: {error}")
        })?;
        let suffix = if executable { ".part.exe" } else { ".part" };
        let path = directory.join(format!("{}{suffix}", expected.sha256));
        let file = open_state_file(&path, false).map_err(|error| error.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if file.metadata().map_err(|e| e.to_string())?.nlink() != 1 {
                return Err("Expected an unshared component download file".into());
            }
        }
        Ok(Self { file, path, lock })
    }

    fn matches(&mut self, expected: &Asset) -> io::Result<bool> {
        self.file.rewind()?;
        let mut digest = Sha256::new();
        let length = io::copy(&mut self.file, &mut digest)?;
        if length != expected.size_bytes || format!("{:x}", digest.finalize()) != expected.sha256 {
            self.file.set_len(0)?;
            return Ok(false);
        }
        self.file.sync_all()?;
        self.file.rewind()?;
        Ok(true)
    }
}

pub(crate) async fn acquire_asset(
    profile: &Profile,
    official: &str,
    expected: &Asset,
    settings: watch::Receiver<DownloadSettings>,
    progress: impl FnMut(Option<DownloadSource>, u64, u64) + Send,
) -> Result<VerifiedDownload, AssetDownloadError> {
    acquire_asset_for_settings(profile, official, expected, settings, None, progress)
        .await?
        .ok_or_else(|| "The component download settings changed".into())
}

/// Cancel an obsolete transfer before restarting with a different artifact URL.
/// Once the transfer completes, its verification retains the lock until it settles.
pub(crate) async fn acquire_asset_for_settings(
    profile: &Profile,
    official: &str,
    expected: &Asset,
    mut settings: watch::Receiver<DownloadSettings>,
    bound: Option<&DownloadSettings>,
    mut progress: impl FnMut(Option<DownloadSource>, u64, u64) + Send,
) -> Result<Option<VerifiedDownload>, AssetDownloadError> {
    let official = Url::parse(official).map_err(|_| "Invalid official artifact URL")?;
    let mut partial = Partial::open(profile, &official, expected)?;
    let total = expected.size_bytes;
    loop {
        let selected = settings.borrow_and_update().clone();
        if bound.is_some_and(|bound| bound != &selected) {
            return Ok(None);
        }
        let complete = partial.file.metadata().map_err(|e| e.to_string())?.len() == total;
        let plan = automatic::plan(&selected, &official, total, complete);
        let Some(routes) = while_selected(&mut settings, &selected, plan).await else {
            continue;
        };
        let (checked, verified) = try_routes(
            partial,
            expected,
            &mut settings,
            &selected,
            routes?,
            &mut progress,
        )
        .await?;
        partial = checked;
        if verified {
            let path = TempPath::try_from_path(partial.path).map_err(|error| error.to_string())?;
            return Ok(Some(VerifiedDownload {
                file: NamedTempFile::from_parts(partial.file, path),
                _lock: partial.lock,
            }));
        }
    }
}

// Keep the profile lock and the existing partial file across source changes. A
// settings change cancels network work, but never interrupts file verification.
async fn try_routes(
    mut partial: Partial,
    expected: &Asset,
    settings: &mut watch::Receiver<DownloadSettings>,
    selected: &DownloadSettings,
    routes: Vec<automatic::Route>,
    progress: &mut (impl FnMut(Option<DownloadSource>, u64, u64) + Send),
) -> Result<(Partial, bool), AssetDownloadError> {
    let mut routes = routes.into_iter().peekable();
    while let Some(route) = routes.next() {
        for clean in [false, true] {
            let work = automatic::download(
                &route,
                &mut partial.file,
                expected.size_bytes,
                progress,
                !clean,
                routes.peek().is_some(),
            );
            let Some(result) = while_selected(settings, selected, work).await else {
                return Ok((partial, false));
            };
            let can_retry_clean = match result {
                Ok(value) => value,
                Err(error) if routes.peek().is_some() => {
                    log::info!(
                        "Component transfer failed on {:?} ({error}). Trying another source.",
                        route.source
                    );
                    break;
                }
                Err(error) => return Err(error),
            };
            let identity = expected.clone();
            let (checked, valid) = tokio::task::spawn_blocking(move || {
                let valid = partial.matches(&identity)?;
                Ok::<_, io::Error>((partial, valid))
            })
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
            partial = checked;
            if valid || *settings.borrow() != *selected {
                return Ok((partial, valid));
            }
            // matches() discarded the bad file. A resumed or parallel transfer
            // gets one clean serial retry, then only a different source can help.
            if !can_retry_clean {
                break;
            }
        }
    }
    Err("The downloaded bytes failed the component catalog SHA-256 check.".into())
}

/// Open an imported file without following links or reading special files.
pub(crate) fn open_local_file(path: &Path) -> io::Result<File> {
    fn require_regular(metadata: fs::Metadata) -> io::Result<()> {
        if metadata.is_file() && !is_link(&metadata) {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular local file",
        ))
    }

    require_regular(fs::symlink_metadata(path)?)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A replacement FIFO must also fail without blocking in open().
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    require_regular(file.metadata()?)?;
    Ok(file)
}

/// Import only the bytes authenticated by the expected release identity.
pub(crate) fn copy_local_asset(
    profile: &Profile,
    path: &Path,
    expected: &Asset,
) -> Result<NamedTempFile, String> {
    let invalid_size = || io::Error::new(io::ErrorKind::InvalidData, "unexpected file size");
    let copy = || -> io::Result<NamedTempFile> {
        let limit = expected
            .size_bytes
            .checked_add(1)
            .ok_or_else(invalid_size)?;
        let input = open_local_file(path)?;
        if input.metadata()?.len() != expected.size_bytes {
            return Err(invalid_size());
        }
        let mut builder = Builder::new();
        if path.extension().is_some_and(|extension| extension == "exe") {
            builder.suffix(".exe");
        }
        let mut staged = builder.tempfile_in(&profile.state_dir)?;
        let size = io::copy(&mut input.take(limit), &mut staged)?;
        if size != expected.size_bytes {
            return Err(invalid_size());
        }
        staged.as_file_mut().rewind()?;
        let mut digest = Sha256::new();
        io::copy(staged.as_file_mut(), &mut digest)?;
        if format!("{:x}", digest.finalize()) != expected.sha256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "file SHA-256 differs from the expected release digest",
            ));
        }
        staged.as_file().sync_all()?;
        staged.as_file_mut().rewind()?;
        Ok(staged)
    };
    copy().map_err(|error| {
        let name = path.file_name().unwrap_or(path.as_os_str());
        format!(
            "Cannot import local Bamboo asset {}: {error}",
            name.to_string_lossy()
        )
    })
}

pub(crate) async fn while_selected<T>(
    settings: &mut watch::Receiver<DownloadSettings>,
    selected: &DownloadSettings,
    work: impl std::future::Future<Output = T> + Send,
) -> Option<T> {
    tokio::pin!(work);
    tokio::select! {
        biased;
        changed = async { settings.wait_for(|settings| settings != selected).await.is_ok() } => {
            if changed { None } else { Some(work.await) }
        }
        output = &mut work => Some(output),
    }
}

async fn transfer_asset(
    client: &Client,
    url: &Url,
    file: &mut File,
    total: u64,
    progress: &mut (impl FnMut(u64) + Send),
    allow_parallel: bool,
) -> Result<bool, AssetDownloadError> {
    let size = file.metadata().map_err(|error| error.to_string())?.len();
    if allow_parallel
        && total.saturating_sub(size) >= parallel::MIN_REMAINING
        && parallel::transfer(client, url, file, total, progress, parallel::CHUNK_SIZE).await?
    {
        // If an origin serves inconsistent range bodies, retry from zero serially.
        return Ok(true);
    }
    transfer(client, url, file, total, progress)
        .await
        .map(|offset| offset != 0)
}

async fn transfer(
    client: &Client,
    url: &Url,
    file: &mut File,
    total: u64,
    progress: &mut (impl FnMut(u64) + Send),
) -> Result<u64, AssetDownloadError> {
    for attempt in 1..MAX_ATTEMPTS {
        match request(client, url, file, total, progress).await {
            Err(TransferError::Interrupted(_)) => {
                tokio::time::sleep(Duration::from_secs(attempt)).await;
            }
            result => return result.map_err(Into::into),
        }
    }
    request(client, url, file, total, progress)
        .await
        .map_err(Into::into)
}

#[derive(Debug)]
enum TransferError {
    Interrupted(String),
    Invalid(String),
    NotFound,
}

impl TransferError {
    fn network(error: reqwest::Error) -> Self {
        let retryable = !error.is_redirect() && !error.is_builder();
        let message = error.without_url().to_string();
        if retryable {
            Self::Interrupted(message)
        } else {
            Self::Invalid(message)
        }
    }
}

impl From<TransferError> for AssetDownloadError {
    fn from(error: TransferError) -> Self {
        match error {
            TransferError::Interrupted(message) => {
                format!("Component download interrupted: {message}").into()
            }
            TransferError::Invalid(message) => message.into(),
            TransferError::NotFound => Self::NotFound,
        }
    }
}

impl From<io::Error> for TransferError {
    fn from(error: io::Error) -> Self {
        Self::Invalid(error.to_string())
    }
}

async fn request(
    client: &Client,
    url: &Url,
    file: &mut File,
    total: u64,
    progress: &mut impl FnMut(u64),
) -> Result<u64, TransferError> {
    let mut offset = file.metadata()?.len();
    if offset > total {
        file.set_len(0)?;
        offset = 0;
    }
    progress(offset);
    if offset == total {
        return Ok(offset);
    }
    let mut range_start = offset;
    loop {
        let mut request = client.get(url.clone()).header(ACCEPT_ENCODING, "identity");
        if range_start > 0 {
            request = request.header(RANGE, format!("bytes={range_start}-"));
        }
        let mut response = request.send().await.map_err(TransferError::network)?;
        let resumed = match response.status() {
            StatusCode::OK => false,
            StatusCode::PARTIAL_CONTENT
                if range_start > 0 && valid_range(&response, range_start, total, total) =>
            {
                true
            }
            StatusCode::PARTIAL_CONTENT | StatusCode::RANGE_NOT_SATISFIABLE if range_start > 0 => {
                range_start = 0;
                continue;
            }
            StatusCode::NOT_FOUND => return Err(TransferError::NotFound),
            status => {
                return Err(TransferError::Invalid(format!(
                    "The component download source returned HTTP {status}."
                )));
            }
        };
        let start = if resumed { range_start } else { 0 };
        if !identity_encoding(&response)
            || response
                .content_length()
                .is_some_and(|length| length != total - start)
        {
            return Err(TransferError::Invalid(
                "The component response encoding or size differs from the catalog.".into(),
            ));
        }
        if start != offset {
            // Range ignored or rejected. Overwrite from byte zero without
            // truncating a longer prefix if this full response also breaks.
            // A stale tail can only be reused after whole-file verification.
            progress(0);
        }
        file.seek(SeekFrom::Start(start))?;
        let mut received = start;
        while let Some(chunk) = response.chunk().await.map_err(TransferError::network)? {
            if chunk.len() as u64 > total - received {
                file.set_len(0)?;
                return Err(TransferError::Invalid(
                    "The component download exceeds its catalog size.".into(),
                ));
            }
            file.write_all(&chunk)?;
            received += chunk.len() as u64;
            progress(received);
        }
        if received != total {
            return Err(TransferError::Interrupted(
                "the response ended before the catalog size was reached".into(),
            ));
        }
        return Ok(start);
    }
}

fn identity_encoding(response: &reqwest::Response) -> bool {
    response
        .headers()
        .get_all(CONTENT_ENCODING)
        .iter()
        .all(|value| value.as_bytes().eq_ignore_ascii_case(b"identity"))
}

fn valid_range(response: &reqwest::Response, start: u64, end: u64, total: u64) -> bool {
    let expected = format!("bytes {start}-{}/{total}", end - 1);
    let mut ranges = response.headers().get_all(CONTENT_RANGE).iter();
    ranges
        .next()
        .is_some_and(|range| range == expected.as_str())
        && ranges.next().is_none()
}

#[cfg(test)]
mod tests;
