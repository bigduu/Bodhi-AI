//! Read a bounded preview under an existing native file grant. Never grant access here.
mod formats;
mod text_zip;

use super::image::trusted_chat_origin;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use tauri::fs::{Pattern, Scope};
use tauri_plugin_fs::FsExt;

const DENIED: &str = "preview_denied";
const UNSUPPORTED: &str = "preview_unsupported";
const LARGE: &str = "preview_large";
const UNAVAILABLE: &str = "preview_unavailable";

#[derive(Debug, serde::Serialize)]
struct Preview {
    mime: &'static str,
    base64: String,
}

// Bound concurrent video allocations through the completion of JSON serialization.
static PREVIEW_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(serde::Serialize)]
pub struct PreviewResponse {
    #[serde(flatten)]
    content: Preview,
    #[serde(skip)]
    _guard: tokio::sync::MutexGuard<'static, ()>,
}

#[tauri::command]
pub async fn read_picked_file_preview(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<PreviewResponse, &'static str> {
    let guard = PREVIEW_LOCK.lock().await;
    let scope = trusted_scope(&window)?;
    let content = tokio::task::spawn_blocking(move || preview(&scope, Path::new(&path)))
        .await
        .map_err(|_| UNAVAILABLE)??;
    Ok(PreviewResponse {
        content,
        _guard: guard,
    })
}

pub(super) fn trusted_scope(window: &tauri::WebviewWindow) -> Result<Scope, &'static str> {
    if window.label() != "main"
        || !trusted_chat_origin(
            &window.url().map_err(|_| DENIED)?,
            crate::web_service_port(),
            cfg!(debug_assertions),
        )
    {
        return Err(DENIED);
    }
    window.try_fs_scope().ok_or(DENIED)
}

#[tauri::command]
pub async fn read_picked_zip_text(
    window: tauri::WebviewWindow,
    path: String,
    entries: Vec<String>,
) -> Result<text_zip::Selection, &'static str> {
    let _guard = PREVIEW_LOCK.lock().await;
    let scope = trusted_scope(&window)?;
    tokio::task::spawn_blocking(move || text_zip::select(&scope, Path::new(&path), &entries))
        .await
        .map_err(|_| UNAVAILABLE)?
}

#[cfg(windows)]
fn local_windows_path(path: &Path) -> bool {
    use std::path::Prefix;
    if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
    {
        return false;
    }
    path.components().all(|c| {
        let Component::Normal(part) = c else {
            return true;
        };
        let value = part.to_string_lossy();
        let name = value
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        !value.contains(':')
            && !value.ends_with(['.', ' '])
            && !matches!(
                name.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            && !["COM", "LPT"].iter().any(|prefix| {
                name.strip_prefix(*prefix).is_some_and(|n| {
                    matches!(
                        n,
                        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
            })
    })
}

fn check_grant(scope: &Scope, path: &Path) -> Result<(), &'static str> {
    let raw = path.to_str().ok_or(DENIED)?;
    if !path.is_absolute()
        || raw.starts_with("//")
        || raw.starts_with(r"\\")
        || raw.chars().any(char::is_control)
        || path.components().any(|c| c == Component::ParentDir)
    {
        return Err(DENIED);
    }
    #[cfg(windows)]
    if !local_windows_path(path) {
        return Err(DENIED);
    }
    // Dialog and drag/drop use allow_file, which escapes glob characters.
    // A directory grant alone must not let the composer enumerate its contents.
    let normalized: PathBuf = path.components().collect();
    let literal = Pattern::escape(normalized.to_str().ok_or(DENIED)?);
    if !scope
        .allowed_patterns()
        .iter()
        .any(|p| p.as_str() == literal)
    {
        return Err(DENIED);
    }
    Ok(())
}

fn open_error(error: std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::NotFound => "preview_missing",
        std::io::ErrorKind::PermissionDenied => DENIED,
        _ => UNAVAILABLE,
    }
}

pub(super) fn read_granted_file(
    scope: &Scope,
    path: &Path,
    limit: u64,
) -> Result<Vec<u8>, &'static str> {
    check_grant(scope, path)?;
    read_file(scope, path, limit)
}

fn read_file(scope: &Scope, path: &Path, limit: u64) -> Result<Vec<u8>, &'static str> {
    // Anchor each step to an open directory to avoid following a swapped link.
    let root = path.ancestors().last().ok_or(DENIED)?;
    let mut dir = Dir::open_ambient_dir(root, ambient_authority()).map_err(open_error)?;
    let parent = path
        .parent()
        .ok_or(DENIED)?
        .strip_prefix(root)
        .map_err(|_| DENIED)?;
    for part in parent {
        dir = dir.open_dir_nofollow(part).map_err(open_error)?;
    }
    let leaf = path.file_name().ok_or(DENIED)?;
    let named = dir.symlink_metadata(leaf).map_err(open_error)?;
    // Scope checks canonicalize paths. Reject links before that lookup.
    if !named.is_file() || !scope.is_allowed(path) {
        return Err(DENIED);
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = dir.open_with(leaf, &options).map_err(open_error)?;
    let opened = file.metadata().map_err(open_error)?;
    if !opened.is_file() || opened.nlink() != 1 {
        return Err(DENIED);
    }
    #[cfg(unix)]
    if opened.dev() != named.dev() || opened.ino() != named.ino() {
        return Err(DENIED);
    }
    bounded(file, opened.len(), limit)
}

fn bounded(reader: impl Read, size: u64, limit: u64) -> Result<Vec<u8>, &'static str> {
    if size > limit {
        return Err(LARGE);
    }
    let mut bytes = Vec::with_capacity(size as usize);
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNAVAILABLE)?;
    if bytes.len() as u64 > limit {
        return Err(LARGE);
    }
    Ok(bytes)
}

fn preview(scope: &Scope, path: &Path) -> Result<Preview, &'static str> {
    check_grant(scope, path)?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .ok_or(UNSUPPORTED)?
        .to_ascii_lowercase();
    let format = formats::classify(&ext).ok_or(UNSUPPORTED)?;
    let bytes = read_file(scope, path, format.limit())?;
    let (mime, content) = format.validate(bytes).map_err(|error| match error {
        formats::Error::Unsupported => UNSUPPORTED,
        formats::Error::TooLarge => LARGE,
    })?;
    Ok(Preview {
        mime,
        base64: STANDARD.encode(content),
    })
}

#[cfg(test)]
mod tests;
