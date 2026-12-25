use super::{check_grant, formats, read_file, Scope, LARGE, UNAVAILABLE, UNSUPPORTED};
use std::{collections::HashSet, io::Cursor, path::Path};
use zip::ZipArchive;

const MAX_ENTRIES: usize = 256;
const MAX_SELECTION: u64 = 256 * 1024;

#[derive(Debug, serde::Serialize)]
pub struct Selection {
    entries: Vec<Entry>,
}

#[derive(Debug, serde::Serialize)]
struct Entry {
    name: String,
    size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

pub(super) fn select(
    scope: &Scope,
    path: &Path,
    names: &[String],
) -> Result<Selection, &'static str> {
    check_grant(scope, path)?;
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        return Err(UNSUPPORTED);
    }
    if names.len() > MAX_ENTRIES {
        return Err(LARGE);
    }
    let mut wanted: HashSet<_> = names.iter().map(String::as_str).collect();
    if wanted.len() != names.len() {
        return Err(UNSUPPORTED);
    }
    let bytes = read_file(scope, path, formats::MAX_BINARY)?;
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|_| UNSUPPORTED)?;
    if zip.len() > MAX_ENTRIES {
        return Err(LARGE);
    }
    if zip.has_duplicate_names() || zip.has_overlapping_entries().map_err(|_| UNSUPPORTED)? {
        return Err(UNSUPPORTED);
    }

    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let mut remaining = MAX_SELECTION;
    for index in 0..zip.len() {
        let item = zip.by_index_data(index).map_err(|_| UNSUPPORTED)?;
        if item.encrypted() {
            return Err("zip_encrypted");
        }
        let name = item.name().map_err(|_| UNSUPPORTED)?.into_owned();
        let trimmed = name.strip_suffix('/').unwrap_or(&name);
        if item.is_symlink()
            || name.contains(['\\', ':'])
            || name.chars().any(char::is_control)
            || trimmed
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
            || !seen.insert(trimmed.to_owned())
        {
            return Err(UNSUPPORTED);
        }
        let size = item.size();
        let ext = Path::new(&name)
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        if !item.is_file()
            || formats::classify(&ext.to_ascii_lowercase()) != Some(formats::Format::Text)
        {
            continue;
        }
        let text = if names.is_empty() {
            if size > MAX_SELECTION {
                continue;
            }
            None
        } else if wanted.remove(name.as_str()) {
            let file = zip.by_index(index).map_err(|_| UNSUPPORTED)?;
            let bytes = super::bounded(file, size, remaining)?;
            if bytes.len() as u64 != size || bytes.contains(&0) {
                return Err(UNSUPPORTED);
            }
            remaining -= size;
            Some(String::from_utf8(bytes).map_err(|_| UNSUPPORTED)?)
        } else {
            continue;
        };
        entries.push(Entry { name, size, text });
    }
    if !wanted.is_empty() {
        return Err(UNAVAILABLE);
    }
    Ok(Selection { entries })
}
