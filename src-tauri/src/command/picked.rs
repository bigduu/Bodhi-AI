//! Read a bounded preview under an existing native file grant. Never grant access here.
use super::image::{raster_mime, trusted_chat_origin};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use tauri::fs::{Pattern, Scope};
use tauri_plugin_fs::FsExt;

const FILE_LIMIT: u64 = 12 * 1024 * 1024;
const TEXT_LIMIT: u64 = 2 * 1024 * 1024;
const WORD_XML: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
const DENIED: &str = "preview_denied";
const UNSUPPORTED: &str = "preview_unsupported";
const LARGE: &str = "preview_large";
const UNAVAILABLE: &str = "preview_unavailable";

#[derive(Debug, serde::Serialize)]
pub struct Preview {
    mime: &'static str,
    base64: String,
}

#[tauri::command]
pub async fn read_picked_file_preview(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<Preview, &'static str> {
    if window.label() != "main"
        || !trusted_chat_origin(
            &window.url().map_err(|_| DENIED)?,
            crate::web_service_port(),
            cfg!(debug_assertions),
        )
    {
        return Err(DENIED);
    }
    let scope = window.try_fs_scope().ok_or(DENIED)?;
    tokio::task::spawn_blocking(move || preview(&scope, Path::new(&path)))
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
        || !scope.is_allowed(path)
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

fn read_file(path: &Path, limit: u64) -> Result<Vec<u8>, &'static str> {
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
    if !named.is_file() {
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

fn text(bytes: &[u8]) -> Result<&str, &'static str> {
    if bytes.contains(&0) {
        return Err(UNSUPPORTED);
    }
    std::str::from_utf8(bytes).map_err(|_| UNSUPPORTED)
}

fn word_document(bytes: Vec<u8>) -> Result<Vec<u8>, &'static str> {
    // Do not extract to disk, resolve relationships, or process embedded media.
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| UNSUPPORTED)?;
    let xml = archive
        .by_name("word/document.xml")
        .map_err(|_| UNSUPPORTED)?;
    if !xml.is_file() || xml.encrypted() {
        return Err(UNSUPPORTED);
    }
    let size = xml.size();
    let bytes = bounded(xml, size, TEXT_LIMIT)?;
    let body = text(&bytes)?;
    if body.trim().is_empty() || body.contains("<!DOCTYPE") || body.contains("<!ENTITY") {
        return Err(UNSUPPORTED);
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
    let mime = match ext.as_str() {
        "txt" | "md" | "markdown" | "csv" | "tsv" | "json" | "jsonl" | "yaml" | "yml" | "xml"
        | "toml" | "log" | "html" | "css" | "js" | "jsx" | "ts" | "tsx" | "py" | "rs" | "go"
        | "java" | "c" | "h" | "cpp" | "sh" | "sql" => "text/plain",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "docx" => WORD_XML,
        _ => return Err(UNSUPPORTED),
    };
    let limit = if mime == "text/plain" {
        TEXT_LIMIT
    } else {
        FILE_LIMIT
    };
    let bytes = read_file(path, limit)?;
    let content = match mime {
        WORD_XML => word_document(bytes)?,
        "text/plain" => {
            text(&bytes)?;
            bytes
        }
        "application/pdf" if bytes.starts_with(b"%PDF-") => bytes,
        _ if raster_mime(&bytes) == Some(mime) => bytes,
        _ => return Err(UNSUPPORTED),
    };
    Ok(Preview {
        mime,
        base64: STANDARD.encode(content),
    })
}

#[cfg(test)]
mod tests;
