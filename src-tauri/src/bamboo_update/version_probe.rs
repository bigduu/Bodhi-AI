use std::{path::Path, process::Stdio, time::Duration};

const VERSION_TIMEOUT: Duration = Duration::from_secs(10);

// macOS can queue the first execution of a newly written binary behind other
// XProtect scans. Keep the same verified file alive for one warm retry.
#[cfg(target_os = "macos")]
const STAGED_TIMEOUTS: &[Duration] = &[Duration::from_secs(60), VERSION_TIMEOUT];
#[cfg(not(target_os = "macos"))]
const STAGED_TIMEOUTS: &[Duration] = &[VERSION_TIMEOUT];

pub(super) async fn check_bundled(path: &Path, expected: &str) -> Result<(), String> {
    check(path, expected, &[VERSION_TIMEOUT]).await
}

pub(crate) async fn check_staged_executable_version(
    file: &tempfile::TempPath,
    expected: &str,
) -> Result<(), String> {
    check(file, expected, STAGED_TIMEOUTS).await
}

async fn check(path: &Path, expected: &str, attempts: &[Duration]) -> Result<(), String> {
    let mut cmd = tokio::process::Command::new(path);
    cmd.arg("--version").stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW

    for &limit in attempts {
        let Ok(output) = tokio::time::timeout(limit, cmd.output()).await else {
            log::warn!("Bamboo {expected} --version timed out after {limit:?}");
            continue;
        };
        let output = output.map_err(|e| format!("Cannot execute the Bamboo update: {e}"))?;
        if !output.status.success()
            || String::from_utf8_lossy(&output.stdout).trim() != format!("bamboo {expected}")
        {
            return Err("The downloaded Bamboo executable reports an unexpected version.".into());
        }
        return Ok(());
    }
    Err("The Bamboo version check timed out.".into())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn executable(dir: &Path, body: &str) -> tempfile::TempPath {
        let path = tempfile::NamedTempFile::new_in(dir)
            .unwrap()
            .into_temp_path();
        let script = format!(
            r#"#!/bin/sh
[ "$1" = --version ] || exit 2
echo called >> "$0.calls"
{body}
"#
        );
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    fn calls(path: &Path) -> usize {
        fs::read_to_string(format!("{}.calls", path.display()))
            .unwrap()
            .lines()
            .count()
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn cold_first_execution_can_exceed_the_bundled_limit_without_restarting() {
        let dir = tempfile::tempdir().unwrap();
        let file = executable(dir.path(), "sleep 11\necho 'bamboo 1.2.3'");
        check_staged_executable_version(&file, "1.2.3")
            .await
            .unwrap();
        assert_eq!(calls(&file), 1);
    }

    #[tokio::test]
    async fn only_timeout_retries_the_same_executable() {
        let dir = tempfile::tempdir().unwrap();
        let file = executable(
            dir.path(),
            r#"
            if [ ! -f "$0.ready" ]; then
                : > "$0.ready"
                exec sleep 30
            fi
            echo 'bamboo 1.2.3'"#,
        );
        check(&file, "1.2.3", &[Duration::from_secs(5), VERSION_TIMEOUT])
            .await
            .unwrap();
        assert_eq!(calls(&file), 2);
    }

    #[tokio::test]
    async fn exhausted_timeouts_still_fail() {
        let dir = tempfile::tempdir().unwrap();
        let file = executable(dir.path(), "exec sleep 30");
        let error = check(&file, "1.2.3", &[Duration::from_secs(5); 2])
            .await
            .unwrap_err();
        assert_eq!(error, "The Bamboo version check timed out.");
        assert_eq!(calls(&file), 2);
    }

    #[tokio::test]
    async fn failed_execution_is_not_a_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let error = check(&dir.path().join("missing"), "1.2.3", STAGED_TIMEOUTS)
            .await
            .unwrap_err();
        assert!(error.starts_with("Cannot execute the Bamboo update"));
    }

    #[tokio::test]
    async fn wrong_version_and_failed_exit_are_final() {
        let dir = tempfile::tempdir().unwrap();
        for body in ["echo 'bamboo 1.2.4'", "echo 'bamboo 1.2.3'; exit 1"] {
            let file = executable(dir.path(), body);
            let error = check(&file, "1.2.3", &[VERSION_TIMEOUT; 2])
                .await
                .unwrap_err();
            assert!(error.contains("unexpected version"));
            assert_eq!(calls(&file), 1);
        }
    }
}
