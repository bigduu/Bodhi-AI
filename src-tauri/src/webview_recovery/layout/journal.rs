use super::{record, Sample};
use chrono::{DateTime, Utc};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const NAME: &str = "webview-layout.jsonl";
const LIMIT: u64 = 128 * 1024;

pub(super) fn write(
    directory: Option<PathBuf>,
    at: DateTime<Utc>,
    reason: &'static str,
    before: Sample,
    after: Option<Sample>,
) {
    let outcome = after.as_ref().map_or("unconfirmed", |s| s.layout.outcome());
    record(&format!("Main WebView alignment after {reason}: {outcome}"));
    tauri::async_runtime::spawn_blocking(move || {
        let Some(dir) = directory else {
            record("App log directory unavailable for WebView geometry");
            return;
        };
        let event = serde_json::json!({
            "at": at, "version": env!("CARGO_PKG_VERSION"), "trigger": reason,
            "outcome": outcome, "before": before, "after": after,
        });
        if let Err(error) = append(&dir, &format!("{event}\n")) {
            record(&format!(
                "Could not log WebView geometry ({})",
                error.kind()
            ));
        }
    });
}

fn append(dir: &Path, line: &str) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join(NAME);
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if !meta.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if meta.len() + line.len() as u64 > LIMIT {
            fs::rename(&path, dir.join("webview-layout.previous.jsonl"))?;
        }
    }
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?
        .write_all(line.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn rotates_a_private_log_and_keeps_only_one_previous_file() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("logs");
        let path = dir.join(NAME);
        append(&dir, "first\n").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        let block = "x".repeat(LIMIT as usize);
        append(&dir, &block).unwrap();
        append(&dir, "new\n").unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        assert_eq!(
            fs::read_to_string(dir.join("webview-layout.previous.jsonl")).unwrap(),
            block
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "new\n");
    }

    #[test]
    fn never_appends_to_a_redirected_log() {
        let temp = tempfile::tempdir().unwrap();
        let other = temp.path().join("other");
        fs::write(&other, "untouched").unwrap();
        symlink(&other, temp.path().join(NAME)).unwrap();
        assert!(append(temp.path(), "line\n").is_err());
        assert_eq!(fs::read_to_string(other).unwrap(), "untouched");
    }
}
