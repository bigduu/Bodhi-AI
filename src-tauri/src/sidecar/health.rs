//! Check the serving process before exposing a workspace or committing an update.
use super::{Ordering, StartupStatus};
use std::time::Duration;

/// Local source builds and the explicit legacy launcher have no release pin.
pub async fn wait_for_health(
    port: u16,
    max_secs: u64,
    owned: Option<&StartupStatus>,
    index_hash: Option<&str>,
) -> Result<(), String> {
    poll_health(port, max_secs, owned, index_hash, None)
        .await
        .map_err(Into::into)
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ReadinessError {
    #[error("{0}")]
    Unavailable(String),
    #[error("The managed Bamboo reported version {reported}, expected {expected}.")]
    WrongVersion { expected: String, reported: String },
}

impl From<String> for ReadinessError {
    fn from(message: String) -> Self {
        Self::Unavailable(message)
    }
}

impl From<ReadinessError> for String {
    fn from(error: ReadinessError) -> Self {
        error.to_string()
    }
}

/// Release startup, reattachment and isolated compatibility checks must all
/// prove the version of the child actually serving this port.
pub(crate) async fn wait_for_owned_health(
    port: u16,
    max_secs: u64,
    index_hash: Option<&str>,
    owner: &StartupStatus,
    expected: &str,
) -> Result<(), ReadinessError> {
    poll_health(port, max_secs, Some(owner), index_hash, Some(expected)).await
}

fn health_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|e| e.to_string())
}

async fn poll_health(
    port: u16,
    max_secs: u64,
    owned: Option<&StartupStatus>,
    index_hash: Option<&str>,
    expected_version: Option<&str>,
) -> Result<(), ReadinessError> {
    let url = format!("http://127.0.0.1:{port}/api/v1/health");
    let client = health_client()?;
    let poll = async {
        loop {
            match owned.map(|status| status.0.load(Ordering::SeqCst)) {
                Some(2) => {
                    return Err(ReadinessError::Unavailable(
                        "The managed Bamboo process exited before startup completed.".into(),
                    ))
                }
                Some(1) | None
                    if client
                        .get(&url)
                        .send()
                        .await
                        .is_ok_and(|r| r.status().is_success()) =>
                {
                    break
                }
                _ => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
        // /api/v1/health only reports "OK". Read the version from the serving child.
        if let Some(expected) = expected_version {
            let reported = read_ready_version(&client, port).await?;
            if reported != expected {
                return Err(ReadinessError::WrongVersion {
                    expected: expected.into(),
                    reported,
                });
            }
        }
        if let Some(expected) = index_hash {
            let response = client
                .get(format!("http://127.0.0.1:{port}/index.html"))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !response.status().is_success()
                || crate::frontend::hash_bytes(&response.bytes().await.map_err(|e| e.to_string())?)
                    != expected
            {
                return Err(ReadinessError::Unavailable(
                    "The managed backend did not serve this app's verified Lotus Next index. Startup stopped.".into(),
                ));
            }
        }
        if owned.is_some_and(|owner| !owner.is_ready()) {
            return Err(ReadinessError::Unavailable(
                "The managed Bamboo process exited during readiness checks.".into(),
            ));
        }
        Ok(())
    };
    tokio::time::timeout(Duration::from_secs(max_secs), poll)
        .await
        .map_err(|_| {
            format!("The local engine did not become ready on port {port} within {max_secs}s.")
        })?
}

async fn read_ready_version(client: &reqwest::Client, port: u16) -> Result<String, String> {
    #[derive(serde::Deserialize)]
    struct Ready {
        status: String,
        version: String,
    }

    let response = client
        .get(format!("http://127.0.0.1:{port}/readyz"))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!(
            "Bamboo readiness returned HTTP {}.",
            response.status()
        ));
    }
    let ready = response.json::<Ready>().await.map_err(|e| e.to_string())?;
    if ready.status != "ok" || ready.version.is_empty() {
        return Err("Bamboo did not report a ready runtime and version.".into());
    }
    Ok(ready.version)
}

pub(crate) async fn reported_version(port: u16) -> Result<String, String> {
    let client = health_client()?;
    read_ready_version(&client, port).await
}

pub(crate) async fn owned_version(port: u16, owner: &StartupStatus) -> Result<String, String> {
    let version = reported_version(port).await?;
    if !owner.is_ready() {
        return Err("The managed Bamboo exited while checking its version.".into());
    }
    Ok(version)
}

#[cfg(test)]
#[path = "health_tests.rs"]
mod tests;
