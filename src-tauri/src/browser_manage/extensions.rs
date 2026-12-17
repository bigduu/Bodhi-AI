//! Content-addressed immutable snapshots of unpacked extensions. A manifest
//! review and activation both cover the same bytes, never a live source path.
use super::read_regular;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 1024;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_EXTENSIONS: usize = 16;
const DIRECTORY: &str = "approved-mv3";

#[derive(Serialize)]
pub(crate) struct Extension {
    pub(super) id: String,
    pub(super) name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    manifest_version: u8,
    name: String,
    version: String,
    #[serde(rename = "description")]
    _description: Option<String>,
    #[serde(default)]
    icons: BTreeMap<String, String>,
    #[serde(default)]
    permissions: Vec<String>,
    #[serde(default)]
    host_permissions: Vec<String>,
    #[serde(default)]
    content_scripts: Vec<ContentScript>,
    background: Option<Background>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Background {
    service_worker: String,
    #[serde(rename = "type")]
    worker_type: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContentScript {
    matches: Vec<String>,
    #[serde(default)]
    js: Vec<String>,
    #[serde(default)]
    css: Vec<String>,
    run_at: Option<String>,
    #[serde(rename = "all_frames")]
    _all_frames: Option<bool>,
}

pub(super) struct Snapshot {
    files: BTreeMap<String, Vec<u8>>,
    pub(super) extension: Extension,
    pub(super) grants: String,
}

fn collect(
    base: &Path,
    folder: &Path,
    files: &mut BTreeMap<String, Vec<u8>>,
    entries: &mut usize,
    remaining: &mut usize,
    depth: usize,
) -> Option<()> {
    if depth > 8 || !folder.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    for item in fs::read_dir(folder).ok()? {
        *entries = entries.checked_sub(1)?;
        let item = item.ok()?;
        let kind = item.file_type().ok()?;
        let file = item.path();
        let name = file.file_name()?.to_str()?;
        if kind.is_file() && name == ".DS_Store" {
            continue;
        }
        if name.starts_with('.') || name.chars().any(char::is_control) || name.contains('\\') {
            return None;
        }
        if kind.is_dir() {
            collect(base, &file, files, entries, remaining, depth + 1)?;
        } else if kind.is_file() {
            let rel = file.strip_prefix(base).ok()?.to_str()?;
            let bytes = read_regular(&file, *remaining)?;
            *remaining = remaining.checked_sub(bytes.len())?;
            files.insert(rel.to_owned(), bytes);
        } else {
            return None;
        }
    }
    Some(())
}

// Restrict version one to extensions with reviewable, site-specific
// permissions. Never silently accept a new manifest capability.
fn validate(manifest: &Manifest, files: &BTreeMap<String, Vec<u8>>) -> Option<String> {
    if manifest.manifest_version != 3
        || manifest.name.is_empty()
        || manifest.name.len() > 128
        || !manifest
            .name
            .chars()
            .all(|c| c.is_alphanumeric() || " ._-()".contains(c))
        || manifest.name.trim().is_empty()
        || manifest
            .icons
            .values()
            .any(|name| !files.contains_key(name))
        || manifest
            .version
            .bytes()
            .any(|b| !b.is_ascii_digit() && b != b'.')
        || manifest.version.split('.').count() > 4
        || manifest
            .version
            .split('.')
            .any(|n| n.parse::<u16>().is_err() || (n.starts_with('0') && n.len() > 1))
        || !manifest
            .version
            .bytes()
            .any(|b| b.is_ascii_digit() && b != b'0')
        || manifest
            .permissions
            .iter()
            .any(|p| !matches!(p.as_str(), "storage" | "alarms"))
    {
        return None;
    }
    let mut grants: BTreeSet<String> = manifest.permissions.iter().cloned().collect();
    if let Some(bg) = &manifest.background {
        if !files.contains_key(&bg.service_worker)
            || !matches!(bg.worker_type.as_deref(), None | Some("module"))
        {
            return None;
        }
        grants.insert("service_worker".into());
    }
    if manifest.content_scripts.is_empty() && manifest.background.is_none() {
        return None;
    }
    for script in &manifest.content_scripts {
        if script.matches.is_empty()
            || (script.js.is_empty() && script.css.is_empty())
            || script
                .js
                .iter()
                .chain(&script.css)
                .any(|name| !files.contains_key(name))
            || !matches!(
                script.run_at.as_deref(),
                None | Some("document_start" | "document_end" | "document_idle")
            )
        {
            return None;
        }
    }
    for pattern in manifest
        .host_permissions
        .iter()
        .chain(manifest.content_scripts.iter().flat_map(|s| &s.matches))
    {
        let (scheme, rest) = pattern.split_once("://")?;
        let (host, _) = rest.split_once('/')?;
        if !matches!(scheme, "http" | "https")
            || host.is_empty()
            || host.len() > 128
            || !host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
            || tauri::Url::parse(pattern).ok()?.host_str()? != host
        {
            return None;
        }
        grants.insert(format!("{scheme}://{host}"));
    }
    let grants = grants.into_iter().collect::<Vec<_>>().join(", ");
    if grants.len() > 512 {
        return None;
    }
    Some(grants)
}

pub(super) fn review(folder: &Path) -> Option<Snapshot> {
    if !folder.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let base = folder.canonicalize().ok()?;
    let folder = base.as_path();
    let mut files = BTreeMap::new();
    let (mut entries, mut remaining) = (MAX_ENTRIES, MAX_BYTES);
    collect(folder, folder, &mut files, &mut entries, &mut remaining, 0)?;
    let raw = files.get("manifest.json")?;
    if raw.len() > 64 * 1024 {
        return None;
    }
    let manifest: Manifest = serde_json::from_slice(raw).ok()?;
    let grants = validate(&manifest, &files)?;
    let mut hash = Sha256::new();
    for (name, bytes) in &files {
        hash.update((name.len() as u64).to_be_bytes());
        hash.update(name);
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }
    let id = format!("{:x}", hash.finalize());
    let extension = Extension {
        id,
        name: format!("{} ({})", manifest.name, manifest.version),
    };
    Some(Snapshot {
        files,
        extension,
        grants,
    })
}

fn directory(root: &Path) -> Option<PathBuf> {
    let folder = root.join(DIRECTORY);
    // CEF parses a comma-delimited list without escaping.
    if folder.to_str()?.contains(',') || !folder.is_absolute() {
        return None;
    }
    if !folder.exists() {
        fs::DirBuilder::new().mode(0o700).create(&folder).ok()?;
    }
    folder.symlink_metadata().ok()?.is_dir().then_some(folder)
}

fn valid_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub(super) fn install(root: &Path, snapshot: Snapshot) -> Option<()> {
    let folder = directory(root)?;
    let destination = folder.join(&snapshot.extension.id);
    if destination.exists()
        || fs::read_dir(&folder).ok()?.take(MAX_EXTENSIONS).count() >= MAX_EXTENSIONS
    {
        return None;
    }
    let stage = tempfile::tempdir_in(&folder).ok()?;
    for (name, bytes) in snapshot.files {
        let file = stage.path().join(name);
        fs::create_dir_all(file.parent()?).ok()?;
        fs::File::create_new(file).ok()?.write_all(&bytes).ok()?;
    }
    // Verify the resulting filesystem representation too, including any
    // case-folding and file name normalization performed by the volume.
    if review(stage.path())?.extension.id != snapshot.extension.id {
        return None;
    }
    fs::rename(stage.path(), destination).ok()
}

pub(super) fn list(root: &Path) -> Option<Vec<Extension>> {
    let folder = directory(root)?;
    let mut result = Vec::new();
    for item in fs::read_dir(folder).ok()?.take(MAX_EXTENSIONS) {
        let item = item.ok()?;
        let id = item.file_name().into_string().ok()?;
        if valid_id(&id) {
            if let Some(snapshot) = review(&item.path()) {
                if snapshot.extension.id == id {
                    result.push(snapshot.extension);
                }
            }
        }
    }
    result.sort_by(|a, b| a.id.cmp(&b.id));
    Some(result)
}

pub(crate) fn extension_paths(root: &Path) -> Vec<PathBuf> {
    list(root)
        .unwrap_or_default()
        .into_iter()
        .map(|ext| root.join(DIRECTORY).join(ext.id))
        .collect()
}

pub(super) fn remove(root: &Path, id: &str) -> Option<()> {
    if !valid_id(id) {
        return None;
    }
    let dir = directory(root)?.join(id);
    if !dir.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    fs::remove_dir_all(dir).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn source() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let manifest = json!({"manifest_version":3,"name":"测试 Marker","version":"1.0",
            "background":{"service_worker":"worker.js"},
            "content_scripts":[{"matches":["http://127.0.0.1/*"],"js":["mark.js"]}]});
        fs::write(dir.path().join("manifest.json"), manifest.to_string()).unwrap();
        fs::write(dir.path().join("mark.js"), "original").unwrap();
        fs::write(dir.path().join("worker.js"), "background").unwrap();
        dir
    }

    #[test]
    fn approval_covers_one_snapshot_and_rechecks_it_at_launch() {
        let root = tempfile::tempdir().unwrap();
        let source = source();
        let snapshot = review(source.path()).unwrap();
        let id = snapshot.extension.id.clone();
        assert!(snapshot.grants.contains("http://127.0.0.1"));
        fs::write(source.path().join("mark.js"), "different").unwrap();
        install(root.path(), snapshot).unwrap();
        let installed = extension_paths(root.path()).pop().unwrap();
        assert_eq!(
            fs::read_to_string(installed.join("mark.js")).unwrap(),
            "original"
        );
        fs::write(installed.join("mark.js"), "tampered").unwrap();
        assert!(extension_paths(root.path()).is_empty());
        assert!(remove(root.path(), "../other").is_none());
        remove(root.path(), &id).unwrap();
        assert!(!installed.exists());
    }

    #[test]
    fn rejects_links_and_unreviewed_access() {
        let dir = source();
        let symlink = dir.path().join("alias.js");
        std::os::unix::fs::symlink("mark.js", &symlink).unwrap();
        assert!(review(dir.path()).is_none());
        fs::remove_file(symlink).unwrap();
        let path = dir.path().join("manifest.json");
        let raw = fs::read_to_string(&path).unwrap();
        for bad in [
            raw.replace("http://127.0.0.1/*", "<all_urls>"),
            raw.replace("mark.js", "../mark.js"),
            raw.replace("\"manifest_version\":3", "\"manifest_version\":2"),
            raw.replace(
                "\"manifest_version\":3",
                "\"manifest_version\":3,\"permissions\":[\"nativeMessaging\"]",
            ),
        ] {
            fs::write(&path, bad).unwrap();
            assert!(review(dir.path()).is_none());
        }
    }
}
