use super::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const READY: &str = r#"{"status":"ok","version":"2026.12.31"}"#;

async fn check(
    status: u16,
    ready: &str,
    index: Option<&str>,
    exit_on_ready: bool,
) -> Result<(), ReadinessError> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let owner = StartupStatus::ready_for_test();
    let server = async {
        let mut routes = vec![("/api/v1/health", 200, "OK"), ("/readyz", status, ready)];
        if index.is_some() {
            routes.push(("/index.html", 200, "verified index"));
        }
        for (path, code, body) in routes {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = BufReader::new(&mut stream).lines();
            let first = request.next_line().await.unwrap().unwrap();
            assert_eq!(first, format!("GET {path} HTTP/1.1"));
            while !request.next_line().await.unwrap().unwrap().is_empty() {}
            if exit_on_ready && path == "/readyz" {
                owner.0.store(2, Ordering::SeqCst);
            }
            let response = format!(
                "HTTP/1.1 {code} fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    };
    let health = wait_for_owned_health(port, 3, index, &owner, "2026.12.31");
    let (_, result) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(server, health)
    })
    .await
    .unwrap();
    result
}

#[tokio::test]
async fn health_requires_the_exact_version_and_verified_index() {
    let hash = crate::frontend::hash_bytes(b"verified index");
    check(200, READY, Some(&hash), false).await.unwrap();
    let bad = check(200, READY, Some("different"), false)
        .await
        .unwrap_err();
    assert!(bad.to_string().contains("index"));
    let wrong = check(
        200,
        r#"{"status":"ok","version":"2026.12.30"}"#,
        None,
        false,
    )
    .await;
    assert!(
        matches!(wrong, Err(ReadinessError::WrongVersion { expected, reported })
        if expected == "2026.12.31" && reported == "2026.12.30")
    );
}

#[tokio::test]
async fn health_alone_cannot_admit_an_invalid_readiness_response() {
    for (code, body) in [
        (200, "OK"),
        (200, r#"{"status":"ok"}"#),
        (200, r#"{"status":"starting","version":"2026.12.31"}"#),
        (302, READY),
        (503, READY),
    ] {
        assert!(
            matches!(
                check(code, body, None, false).await,
                Err(ReadinessError::Unavailable(_))
            ),
            "{code} {body}"
        );
    }
}

#[tokio::test]
async fn a_matching_response_cannot_certify_an_exited_child() {
    let error = check(200, READY, None, true).await.unwrap_err();
    assert!(error.to_string().contains("exited"));
}
