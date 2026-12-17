//! Browser executables and dependencies owned by the desktop application.
use crate::bamboo_profile::is_link;
use crate::component_download::open_local_file;
use crate::frontend::{hash_bytes, valid_sha256};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

const COMPILED_RECEIPT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/browser-receipt.json"));
pub(crate) const MAX_RECEIPT_BYTES: usize = 64 * 1024;

enum ReceiptIdentity<'a> {
    Compiled(&'a [u8]),
    Native(&'a [u8]),
    Published(&'a str),
    Contents(&'a str),
}

pub(crate) fn host_hashes() -> Result<[String; 2], String> {
    let receipt: serde_json::Value =
        serde_json::from_slice(COMPILED_RECEIPT).map_err(|e| e.to_string())?;
    let hash = |key: &str| {
        receipt[key]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "The bundled browser host has no verified identity.".to_string())
    };
    Ok([hash("hostSha256")?, hash("packageLockSha256")?])
}

fn platform() -> Result<(&'static str, &'static str), String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok(("aarch64-apple-darwin", "mac-arm64")),
        ("macos", "x86_64") => Ok(("x86_64-apple-darwin", "mac-x64")),
        ("linux", "aarch64") => Ok(("aarch64-unknown-linux-gnu", "linux-arm64")),
        ("linux", "x86_64") => Ok(("x86_64-unknown-linux-gnu", "linux64")),
        ("windows", "aarch64") => Ok(("aarch64-pc-windows-msvc", "win64")),
        ("windows", "x86_64") => Ok(("x86_64-pc-windows-msvc", "win64")),
        _ => Err("unsupported desktop browser target".into()),
    }
}

fn inventory(root: &Path, dir: &Path, files: &mut BTreeMap<String, String>) -> Result<(), String> {
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let metadata = entry.metadata().map_err(|e| e.to_string())?;
        if is_link(&metadata) {
            return Err("browser runtime contains a symlink".into());
        }
        if metadata.is_dir() {
            inventory(root, &path, files)?;
        } else if metadata.is_file() {
            if path == root.join("receipt.json") {
                continue;
            }
            let name = path
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .to_str()
                .ok_or("non-UTF8 browser resource path")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
            let mut digest = Sha256::new();
            let mut buffer = [0u8; 65536];
            loop {
                let length = file.read(&mut buffer).map_err(|e| e.to_string())?;
                if length == 0 {
                    break;
                }
                digest.update(&buffer[..length]);
            }
            files.insert(name, format!("{:x}", digest.finalize()));
        } else {
            return Err("browser resource is not a regular file".into());
        }
    }
    Ok(())
}

fn verify(
    root: &Path,
    expected: ReceiptIdentity<'_>,
    target: &str,
    browser_platform: &str,
) -> Result<[PathBuf; 3], String> {
    let metadata = std::fs::symlink_metadata(root).map_err(|e| e.to_string())?;
    if !metadata.is_dir() || is_link(&metadata) {
        return Err("browser runtime is not an owned directory".into());
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let receipt = read_receipt(&root.join("receipt.json"))?;
    let files_sha256 = receipt_files_sha256(&receipt, target)?;
    match expected {
        ReceiptIdentity::Compiled(bytes) | ReceiptIdentity::Native(bytes) if receipt != bytes => {
            return Err("browser runtime identity does not match this executable".into());
        }
        ReceiptIdentity::Published(sha256) => verify_receipt_digest(&receipt, sha256)?,
        ReceiptIdentity::Contents(sha256) if files_sha256 != sha256 => {
            return Err("Cached browser runtime has a different file inventory".into());
        }
        _ => {}
    }
    if files_sha256 != inventory_sha256(&root)? {
        return Err("browser runtime files do not match their receipt".into());
    }
    let mut paths = runtime_paths(&root, target, browser_platform);
    // Empty third slot denotes an in-process engine, never an executable to spawn.
    if matches!(expected, ReceiptIdentity::Native(_)) {
        if serde_json::from_slice::<serde_json::Value>(&receipt).map_err(|e| e.to_string())?
            ["engine"]
            != "cef"
            || root
                .join("chromium")
                .try_exists()
                .map_err(|e| e.to_string())?
        {
            return Err("Expected a CEF-only browser runtime".into());
        }
        paths[2] = PathBuf::new();
    }
    for (index, path) in paths.iter().enumerate() {
        if index == 2 && path.as_os_str().is_empty() {
            break;
        }
        let metadata =
            std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if !metadata.is_file() || is_link(&metadata) {
            return Err("browser path is not a regular file".into());
        }
        #[cfg(unix)]
        if index != 1 {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return Err("browser file is not executable".into());
            }
        }
        #[cfg(not(unix))]
        let _ = index;
    }
    Ok(paths)
}

fn inventory_sha256(root: &Path) -> Result<String, String> {
    let mut files = BTreeMap::new();
    inventory(root, root, &mut files)?;
    let mut digest = Sha256::new();
    for (name, hash) in files {
        digest.update(format!("{name}\0{hash}\n").as_bytes());
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn runtime_paths(root: &Path, target: &str, browser_platform: &str) -> [PathBuf; 3] {
    let windows = target.contains("windows");
    [
        root.join(if windows {
            "node/node.exe"
        } else {
            "node/node"
        }),
        root.join("host.cjs"),
        root.join(format!(
            "chromium/chrome-headless-shell-{browser_platform}/{}",
            if windows {
                "chrome-headless-shell.exe"
            } else {
                "chrome-headless-shell"
            }
        )),
    ]
}

pub fn resolve(resources: &Path) -> Result<[PathBuf; 3], String> {
    let (target, browser_platform) = platform()?;
    verify(
        &resources.join("browser-runtime"),
        if cfg!(bodhi_cef) { ReceiptIdentity::Native(COMPILED_RECEIPT) } else { ReceiptIdentity::Compiled(COMPILED_RECEIPT) },
        target,
        browser_platform,
    )
    .map_err(|e| format!("Browser runtime is unavailable or damaged: {e}. Rebuild with npm run tauri:dev or npm run tauri:build."))
}

pub(crate) fn read_receipt(path: &Path) -> Result<Vec<u8>, String> {
    let file = open_local_file(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_RECEIPT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_RECEIPT_BYTES {
        return Err("Invalid browser runtime receipt".into());
    }
    Ok(bytes)
}

fn receipt_files_sha256(bytes: &[u8], target: &str) -> Result<String, String> {
    let receipt: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if receipt["schemaVersion"] != 1 || receipt["target"] != target {
        return Err("browser runtime target does not match this executable".into());
    }
    receipt["filesSha256"]
        .as_str()
        .filter(|sha256| valid_sha256(sha256))
        .map(str::to_owned)
        .ok_or_else(|| "Invalid browser runtime file inventory digest".into())
}

fn verify_receipt_digest(bytes: &[u8], receipt_sha256: &str) -> Result<(), String> {
    if hash_bytes(bytes) != receipt_sha256 {
        return Err("Browser runtime receipt differs from the component catalog".into());
    }
    Ok(())
}

pub(crate) fn published_files_sha256(bytes: &[u8], receipt_sha256: &str) -> Result<String, String> {
    verify_receipt_digest(bytes, receipt_sha256)?;
    receipt_files_sha256(bytes, platform()?.0)
}

pub(crate) fn verify_published(root: &Path, receipt_sha256: &str) -> Result<[PathBuf; 3], String> {
    let (target, browser_platform) = platform()?;
    verify(
        root,
        ReceiptIdentity::Published(receipt_sha256),
        target,
        browser_platform,
    )
}

pub(crate) fn verify_contents(root: &Path, files_sha256: &str) -> Result<[PathBuf; 3], String> {
    let (target, browser_platform) = platform()?;
    verify(
        root,
        ReceiptIdentity::Contents(files_sha256),
        target,
        browser_platform,
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn fixture(root: &Path) -> Vec<u8> {
        let (target, browser_platform) = platform().unwrap();
        for path in runtime_paths(root, target, browser_platform) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "browser fixture").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let receipt = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1,
            "target": target,
            "filesSha256": inventory_sha256(root).unwrap(),
        }))
        .unwrap();
        std::fs::write(root.join("receipt.json"), &receipt).unwrap();
        receipt
    }

    #[test]
    fn single_engine_requires_native_receipt_and_no_headless_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut receipt: serde_json::Value = serde_json::from_slice(&fixture(root)).unwrap();
        let (target, platform) = platform().unwrap();
        receipt["engine"] = "cef".into();
        let pinned = |mut receipt: serde_json::Value| {
            receipt["filesSha256"] = inventory_sha256(root).unwrap().into();
            let bytes = serde_json::to_vec(&receipt).unwrap();
            std::fs::write(root.join("receipt.json"), &bytes).unwrap();
            verify(root, ReceiptIdentity::Native(&bytes), target, platform)
        };
        assert!(pinned(receipt.clone()).is_err());
        std::fs::remove_dir_all(root.join("chromium")).unwrap();
        assert!(pinned(receipt.clone()).unwrap()[2].as_os_str().is_empty());
        receipt["engine"] = "headless".into();
        assert!(pinned(receipt).is_err());
    }

    #[test]
    fn bundled_paths_remain_available_without_the_source_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let receipt = fixture(temp.path());
        let expected = || ReceiptIdentity::Compiled(&receipt);
        let (target, browser_platform) = platform().unwrap();
        let paths = verify(temp.path(), expected(), target, browser_platform).unwrap();
        let root = temp.path().canonicalize().unwrap();
        assert!(paths
            .iter()
            .all(|p| p.is_absolute() && p.starts_with(&root)));
        assert!(
            verify(temp.path(), expected(), "other-target", browser_platform)
                .unwrap_err()
                .contains("target")
        );
        std::fs::write(temp.path().join("host.cjs"), "changed host").unwrap();
        assert!(verify(temp.path(), expected(), target, browser_platform)
            .unwrap_err()
            .contains("files"));
    }
}
