use super::*;
use std::io::Read;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const BODY: &[u8] = b"abcdefghij";

#[cfg(unix)]
#[tokio::test]
async fn pinned_runtime_refuses_linked_partial_without_touching_target() {
    let dir = tempfile::tempdir().unwrap();
    let sha = identity().sha256;
    let target = dir.path().join("existing");
    let partial = dir.path().join(format!("{sha}.part"));
    fs::write(&target, BODY).unwrap();
    for symlink in [false, true] {
        if symlink {
            std::os::unix::fs::symlink(&target, &partial).unwrap();
        } else {
            fs::hard_link(&target, &partial).unwrap();
        }
        let failed = download_pinned(
            "https://example.com/runtime.zip",
            dir.path(),
            &sha,
            10,
            |_, _| panic!("linked prefix"),
        )
        .await;
        assert!(failed.is_err());
        assert_eq!(fs::read(&target).unwrap(), BODY);
        fs::remove_file(&partial).unwrap();
    }
}

fn identity() -> Asset {
    Asset {
        size_bytes: BODY.len() as u64,
        sha256: format!("{:x}", Sha256::digest(BODY)),
    }
}

#[test]
fn imports_only_the_exact_local_payload_into_a_private_copy() {
    let profile_dir = tempfile::tempdir().unwrap();
    let source_dir = tempfile::tempdir().unwrap();
    let profile = Profile::open(profile_dir.path()).unwrap();
    let path = source_dir.path().join("bamboo-test-target.exe");
    let expected = identity();
    fs::write(&path, BODY).unwrap();

    let mut staged = copy_local_asset(&profile, &path, &expected).unwrap();
    assert!(staged.path().starts_with(&profile.state_dir));
    assert_eq!(staged.path().extension().unwrap(), "exe");
    fs::write(&path, b"abcdefghik").unwrap();
    let mut bytes = Vec::new();
    staged.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, BODY);
    let error = copy_local_asset(&profile, &path, &expected).unwrap_err();
    assert!(error.contains("SHA-256"), "{error}");

    fs::write(&path, b"short").unwrap();
    let error = copy_local_asset(&profile, &path, &expected).unwrap_err();
    assert!(error.contains("unexpected file size"), "{error}");
    fs::write(&path, b"abcdefghijk").unwrap();
    let error = copy_local_asset(&profile, &path, &expected).unwrap_err();
    assert!(error.contains("unexpected file size"), "{error}");
}

#[test]
fn local_asset_open_rejects_a_directory() {
    let directory = tempfile::tempdir().unwrap();
    assert_eq!(
        open_local_file(directory.path()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[cfg(unix)]
#[test]
fn local_asset_open_rejects_a_symlink_to_an_otherwise_valid_file() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source");
    let link = directory.path().join("link");
    fs::write(&source, BODY).unwrap();
    std::os::unix::fs::symlink(source, &link).unwrap();
    assert_eq!(
        open_local_file(&link).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

async fn serve(responses: &[&'static str]) -> (Url, JoinHandle<Vec<String>>) {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/asset", server.local_addr().unwrap())).unwrap();
    let responses = responses.to_vec();
    let requests = tokio::spawn(async move {
        let mut requests = Vec::new();
        for response in responses {
            let (stream, _) = server.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut request = String::new();
            loop {
                let mut line = String::new();
                if stream.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                    break;
                }
                request.push_str(&line);
            }
            stream.write_all(response.as_bytes()).await.unwrap();
            if response.ends_with("\r\n\r\nabc") {
                // Let the consumer keep the prefix before closing the socket.
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            stream.shutdown().await.unwrap();
            requests.push(request);
        }
        requests
    });
    (url, requests)
}

fn local_client() -> Client {
    Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

#[tokio::test]
async fn interrupted_bytes_survive_reopening_and_resume_from_another_source() {
    let (first, first_requests) =
        serve(&["HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc"]).await;
    let dir = tempfile::tempdir().unwrap();
    let expected = identity();
    let client = local_client();
    {
        let profile = Profile::open(dir.path()).unwrap();
        let mut partial = Partial::open(&profile, &first, &expected).unwrap();
        assert!(Partial::open(&profile, &first, &expected).is_err());
        let failure = request(&client, &first, &mut partial.file, 10, &mut |_| {}).await;
        assert!(matches!(failure, Err(TransferError::Interrupted(_))));
        assert_eq!(partial.file.metadata().unwrap().len(), 3);
    }
    let initial = first_requests.await.unwrap()[0].to_ascii_lowercase();
    assert!(!initial.contains("\r\nrange:"));
    assert!(initial.contains("\r\naccept-encoding: identity"));

    let (second, second_requests) = serve(&[
        "HTTP/1.1 206 Partial Content\r\nContent-Length: 7\r\nContent-Range: bytes 3-9/10\r\n\r\ndefghij",
    ])
    .await;
    let profile = Profile::open(dir.path()).unwrap();
    let mut partial = Partial::open(&profile, &second, &expected).unwrap();
    let mut progress = Vec::new();
    let offset = request(&client, &second, &mut partial.file, 10, &mut |received| {
        progress.push(received);
    })
    .await
    .unwrap();
    assert_eq!(offset, 3);
    assert_eq!(progress.first(), Some(&3));
    assert_eq!(progress.last(), Some(&10));
    assert!(second_requests.await.unwrap()[0]
        .to_ascii_lowercase()
        .contains("\r\nrange: bytes=3-"));
    assert!(partial.matches(&expected).unwrap());
    let mut bytes = Vec::new();
    partial.file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, BODY);
}

#[tokio::test]
async fn probes_stop_after_a_valid_prefix_even_when_the_origin_ignores_ranges() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/asset", listener.local_addr().unwrap())).unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut request = String::new();
        while !request.ends_with("\r\n\r\n") {
            assert!(stream.read_line(&mut request).await.unwrap() > 0);
        }
        assert!(request.to_lowercase().contains("range: bytes=0-8191"));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 999999\r\n\r\n")
            .await
            .unwrap();
        stream.write_all(&[0x1f, 0x8b, 0x08]).await.unwrap();
        stream.write_all(&[0; 8189]).await.unwrap();
        stream
    });
    let route = automatic::Route {
        client: local_client(),
        url,
        source: Some(DownloadSource::Tencent),
    };
    assert!(route.sample(999999).await.is_some());
    drop(server.await.unwrap());
}

#[tokio::test]
async fn probes_reject_http_errors_html_and_mismatched_content_ranges() {
    for response in [
        "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabcdefghij",
        "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-9/11\r\nContent-Length: 10\r\n\r\nabcdefghij",
    ] {
        let (url, requests) = serve(&[response]).await;
        let route = automatic::Route { client: local_client(), url, source: Some(DownloadSource::Npm) };
        assert!(route.sample(10).await.is_none());
        assert!(requests.await.unwrap()[0].to_lowercase().contains("range: bytes=0-9"));
    }
}

#[tokio::test]
async fn a_stalled_connection_yields_to_the_next_route_with_a_bounded_wait() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/asset", listener.local_addr().unwrap())).unwrap();
    let route = automatic::Route {
        client: Client::builder().no_proxy().build().unwrap(),
        url,
        source: Some(DownloadSource::Tencent),
    };
    let mut file = tempfile::tempfile().unwrap();
    let mut report = |_, _, _| {};
    let pending = automatic::download(&route, &mut file, 10, &mut report, true, true);
    tokio::pin!(pending);
    let _socket = tokio::select! {
        socket = listener.accept() => socket.unwrap(),
        result = &mut pending => panic!("unexpected transfer result {result:?}"),
    };
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(26)).await;
    assert_eq!(
        pending.await.unwrap_err().to_string(),
        "Component download stalled"
    );
}

#[tokio::test]
async fn a_failed_or_corrupt_mirror_uses_the_official_bytes_under_the_same_profile_lock() {
    for bad in [
        "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789",
        "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\n\r\n",
    ] {
        let (mirror, first) = serve(&[bad]).await;
        let (url, second) =
            serve(&["HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabcdefghij"]).await;
        let scratch = tempfile::tempdir().unwrap();
        let profile = Profile::open(scratch.path()).unwrap();
        let partial = Partial::open(&profile, &url, &identity()).unwrap();
        let selected = DownloadSettings {
            source: DownloadSource::Auto,
            ..Default::default()
        };
        let (_sender, mut settings) = watch::channel(selected.clone());
        let routes = vec![
            automatic::Route {
                client: local_client(),
                url: mirror,
                source: Some(DownloadSource::Tencent),
            },
            automatic::Route {
                client: local_client(),
                url,
                source: Some(DownloadSource::Npm),
            },
        ];
        let mut seen = vec![];
        let (partial, valid) = try_routes(
            partial,
            &identity(),
            &mut settings,
            &selected,
            routes,
            &mut |source, _, _| seen.push(source.unwrap()),
        )
        .await
        .unwrap();
        assert!(valid);
        assert_eq!(fs::read(partial.path).unwrap(), BODY);
        seen.dedup();
        assert_eq!(seen, [DownloadSource::Tencent, DownloadSource::Npm]);
        assert_eq!(first.await.unwrap().len(), 1);
        assert_eq!(second.await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_source_change_keeps_completed_bytes_and_releases_the_transfer_lock() {
    let scratch = tempfile::tempdir().unwrap();
    let profile = Profile::open(scratch.path()).unwrap();
    let url = Url::parse("https://registry.npmjs.org/@bigduu/bamboo-agent/-/test.tgz").unwrap();
    let expected = identity();
    let mut partial = Partial::open(&profile, &url, &expected).unwrap();
    partial.file.write_all(BODY).unwrap();
    drop(partial);

    let npm = DownloadSettings {
        source: DownloadSource::Npm,
        ..Default::default()
    };
    let (change, settings) = watch::channel(npm.clone());
    let download = acquire_asset_for_settings(
        &profile,
        url.as_str(),
        &expected,
        settings.clone(),
        Some(&npm),
        |source, received, total| {
            assert_eq!(source, Some(DownloadSource::Npm));
            assert_eq!(received, total);
            change.send_replace(DownloadSettings::default());
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(fs::read(download.file.path()).unwrap(), BODY);
    assert_eq!(settings.borrow().source, DownloadSource::GitHub);
    drop(download);

    assert!(acquire_asset_for_settings(
        &profile,
        url.as_str(),
        &expected,
        settings,
        Some(&npm),
        |_, _, _| panic!("The obsolete route must be cancelled before transfer"),
    )
    .await
    .unwrap()
    .is_none());
    assert!(Partial::open(&profile, &url, &expected).is_ok());
}

#[tokio::test]
async fn transfer_distinguishes_a_missing_archive_from_other_http_failures() {
    for (response, missing) in [
        ("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n", true),
        ("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n", false),
    ] {
        let (url, requests) = serve(&[response]).await;
        let mut file = tempfile::tempfile().unwrap();
        let error = transfer_asset(&local_client(), &url, &mut file, 10, &mut |_| {}, true)
            .await
            .unwrap_err();
        assert_eq!(matches!(error, AssetDownloadError::NotFound), missing);
        assert_eq!(requests.await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn automatic_retry_requests_only_the_missing_bytes() {
    let (url, requests) = serve(&[
        "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc",
        "HTTP/1.1 206 Partial Content\r\nContent-Length: 7\r\nContent-Range: bytes 3-9/10\r\n\r\ndefghij",
    ])
    .await;
    let mut file = tempfile::tempfile().unwrap();
    assert_eq!(
        transfer(&local_client(), &url, &mut file, 10, &mut |_| {})
            .await
            .unwrap(),
        3
    );
    assert!(requests.await.unwrap()[1]
        .to_ascii_lowercase()
        .contains("\r\nrange: bytes=3-"));
    file.rewind().unwrap();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, BODY);
}

#[tokio::test]
async fn a_full_response_replaces_the_partial_instead_of_appending() {
    let (url, requests) = serve(&["HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabcdefghij"]).await;
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"old").unwrap();
    let mut progress = Vec::new();
    let offset = request(&local_client(), &url, &mut file, 10, &mut |received| {
        progress.push(received);
    })
    .await
    .unwrap();
    assert_eq!(offset, 0);
    assert_eq!(progress[..2], [3, 0]);
    assert!(requests.await.unwrap()[0]
        .to_ascii_lowercase()
        .contains("\r\nrange: bytes=3-"));
    file.rewind().unwrap();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, BODY);
}

#[tokio::test]
async fn an_invalid_content_range_or_416_gets_a_clean_retry() {
    for invalid in [
        "HTTP/1.1 206 Partial Content\r\nContent-Length: 7\r\nContent-Range: bytes 2-8/10\r\n\r\nunknown",
        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */10\r\nContent-Length: 0\r\n\r\n",
    ] {
        let (url, requests) = serve(&[
            invalid,
            "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabcdefghij",
        ])
        .await;
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"old").unwrap();
        let offset = request(&local_client(), &url, &mut file, 10, &mut |_| {})
            .await
            .unwrap();
        let requests = requests.await.unwrap();
        assert!(requests[0].to_ascii_lowercase().contains("\r\nrange: bytes=3-"));
        assert!(!requests[1].to_ascii_lowercase().contains("\r\nrange:"));
        assert_eq!(offset, 0);
        file.rewind().unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, BODY);
    }
}

#[tokio::test]
async fn a_failed_full_fallback_preserves_the_partial() {
    let (url, requests) = serve(&[
        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n",
    ])
    .await;
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"abc").unwrap();
    let result = request(&local_client(), &url, &mut file, 10, &mut |_| {}).await;
    assert!(matches!(result, Err(TransferError::Invalid(_))));
    assert_eq!(file.metadata().unwrap().len(), 3);
    assert!(!requests.await.unwrap()[1]
        .to_ascii_lowercase()
        .contains("\r\nrange:"));
}

#[test]
fn a_complete_but_corrupt_partial_is_discarded() {
    let dir = tempfile::tempdir().unwrap();
    let profile = Profile::open(dir.path()).unwrap();
    let official = Url::parse("https://github.com/example/asset.exe").unwrap();
    let expected = identity();
    let mut partial = Partial::open(&profile, &official, &expected).unwrap();
    partial.file.write_all(b"zzzdefghij").unwrap();
    assert!(!partial.matches(&expected).unwrap());
    assert_eq!(partial.file.metadata().unwrap().len(), 0);
    assert_eq!(partial.path.extension().unwrap(), "exe");
}

#[tokio::test]
async fn saving_a_new_route_cancels_the_selected_request() {
    let original = DownloadSettings::default();
    let (sender, mut receiver) = watch::channel(original.clone());
    let next = DownloadSettings {
        proxy_url: Some("socks5h://localhost:1080".into()),
        ..DownloadSettings::default()
    };
    let result = while_selected(&mut receiver, &original, async {
        sender.send(next.clone()).unwrap();
        std::future::pending::<()>().await;
    })
    .await;
    assert!(result.is_none());
    assert_eq!(*receiver.borrow_and_update(), next);
}

#[test]
fn settings_preserve_presets_and_map_both_artifact_types_to_the_custom_mirror() {
    let github =
        Url::parse("https://github.com/bigduu/Bamboo-agent/releases/download/v1.0.0/bamboo.exe")
            .unwrap();
    let npm =
        Url::parse("https://registry.npmjs.org/@bigduu/lotus-next/-/lotus-next-1.0.0.tgz").unwrap();
    let mut settings = DownloadSettings::default();
    assert_eq!(
        settings.route(&github).unwrap(),
        (github.clone(), Some(DownloadSource::GitHub))
    );
    for (source, host) in [
        (DownloadSource::GhProxy, "gh-proxy.com"),
        (DownloadSource::GhFast, "ghfast.top"),
    ] {
        settings.source = source;
        assert_eq!(
            settings.route(&github).unwrap().0.as_str(),
            format!("https://{host}/{github}")
        );
        assert_eq!(settings.route(&npm).unwrap(), (npm.clone(), None));
    }
    settings.source = DownloadSource::Custom;
    settings.mirror_url = Some(" https://mirror.example.test/bodhi/ ".into());
    let settings = settings.validated().unwrap();
    for official in [github, npm] {
        let (url, source) = settings.route(&official).unwrap();
        assert_eq!(source, Some(DownloadSource::Custom));
        assert_eq!(
            url.as_str(),
            format!(
                "https://mirror.example.test/bodhi/{}{}",
                official.host_str().unwrap(),
                official.path()
            )
        );
    }
}

#[test]
fn npm_registry_routes_only_npm_artifacts_and_preserves_path_prefixes() {
    let mut settings: DownloadSettings =
        serde_json::from_str(r#"{"source":"npm","proxyUrl":null,"mirrorUrl":null}"#).unwrap();
    assert_eq!(settings.npm_registry_url, None);
    settings.npm_registry_url = Some("  https://cache.example.org:8443/repository/npm/  ".into());
    let mut settings = settings.validated().unwrap();
    for name in [
        "lotus-next",
        "bamboo-agent-linux-x64",
        "bamboo-browser-runtime-darwin-arm64",
    ] {
        let path = format!("/@bigduu/{name}/-/{name}-2026.12.12.tgz");
        let official = Url::parse(&format!("https://registry.npmjs.org{path}")).unwrap();
        let (selected, source) = settings.route(&official).unwrap();
        assert_eq!(source, Some(DownloadSource::Npm));
        assert_eq!(
            selected.as_str(),
            format!("https://cache.example.org:8443/repository/npm{path}")
        );
    }
    let github =
        Url::parse("https://github.com/bigduu/Bamboo-agent/releases/download/v1/file").unwrap();
    assert_eq!(settings.route(&github).unwrap().0, github);
    let official = Url::parse("https://registry.npmjs.org/@bigduu/lotus-next").unwrap();
    settings.source = DownloadSource::GitHub;
    assert_eq!(settings.route(&official).unwrap().0, official);
    settings.source = DownloadSource::Npm;
    settings.npm_registry_url = Some(" ".into());
    assert_eq!(
        settings.validated().unwrap().route(&official).unwrap().0,
        official
    );
    for invalid in [
        "http://cache.example.org",
        "https://user@mirror.test/",
        "https://mirror.test/?key=value",
        "https://mirror.test/#x",
    ] {
        assert!(DownloadSettings {
            npm_registry_url: Some(invalid.into()),
            ..Default::default()
        }
        .validated()
        .is_err());
    }
}

#[test]
fn malformed_proxies_and_credential_bearing_mirrors_are_rejected() {
    for proxy in [
        "ftp://localhost:1234",
        "socks5://localhost",
        "https://localhost:1234/path",
        "http://user:secret@localhost:1234/?query=1",
        "http://user:secret@localhost:1234/#fragment",
    ] {
        let settings = DownloadSettings {
            proxy_url: Some(proxy.into()),
            ..DownloadSettings::default()
        };
        assert!(settings.validated().is_err());
    }
    for url in [
        "http://example.test",
        "https://example.test/token?q=1",
        "https://user:secret@example.test",
        "https://user@example.test",
    ] {
        let settings = DownloadSettings {
            source: DownloadSource::Custom,
            mirror_url: Some(url.into()),
            ..DownloadSettings::default()
        };
        assert!(settings.validated().is_err());
    }
}

#[test]
fn proxy_settings_accept_authentication_for_supported_schemes() {
    for scheme in ["http", "https", "socks5", "socks5h"] {
        let proxy = format!("{scheme}://tester%40example.test:secret%21@localhost:1234");
        let settings = DownloadSettings {
            proxy_url: Some(proxy.clone()),
            ..DownloadSettings::default()
        }
        .validated()
        .unwrap();
        assert_eq!(settings.proxy_url.as_deref(), Some(proxy.as_str()));
        assert!(settings.client().unwrap().build().is_ok());
    }
}

#[tokio::test]
async fn the_configured_forward_proxy_authenticates_catalog_and_mirror_requests() {
    let (endpoint, requests) = serve(&[
        "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n",
    ])
    .await;
    let proxy = format!(
        "http://tester%40example.test:secret%21@{}:{}",
        endpoint.host_str().unwrap(),
        endpoint.port().unwrap()
    );
    let settings = DownloadSettings {
        source: DownloadSource::Custom,
        proxy_url: Some(proxy),
        mirror_url: Some("https://mirror.example.test/bodhi/".into()),
        ..Default::default()
    }
    .validated()
    .unwrap();
    assert!(
        crate::component_channel::stable::load_lotus(&settings, |_| {
            panic!("custom mirrors read the GitHub catalog directly");
        })
        .await
        .is_err()
    );
    let official =
        Url::parse("https://registry.npmjs.org/@bigduu/lotus-next/-/lotus-next-1.0.0.tgz").unwrap();
    let selected = settings.route(&official).unwrap().0;
    let client = settings.artifact_client(&official, &selected).unwrap();
    assert!(client.get(selected).send().await.is_err());
    let requests = requests.await.unwrap();
    assert!(requests[0].starts_with("CONNECT raw.githubusercontent.com:443 "));
    assert!(requests[1].starts_with("CONNECT mirror.example.test:443 "));
    for request in requests {
        assert!(request.lines().any(|line| {
            line.split_once(':').is_some_and(|(name, value)| {
                name.eq_ignore_ascii_case("proxy-authorization")
                    && value.trim() == "Basic dGVzdGVyQGV4YW1wbGUudGVzdDpzZWNyZXQh"
            })
        }));
    }
}

#[tokio::test]
async fn pinned_runtime_retries_dropped_response_and_rejects_corrupt_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let expected = identity();
    let (url, requests) = serve(&[
        "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc",
        "HTTP/1.1 206 Partial Content\r\nContent-Length: 7\r\nContent-Range: bytes 3-9/10\r\n\r\ndefghij",
    ]).await;
    let verified = download_pinned(url.as_str(), dir.path(), &expected.sha256, 10, |_, _| {})
        .await
        .unwrap();
    assert!(requests.await.unwrap()[1]
        .to_ascii_lowercase()
        .contains("\r\nrange: bytes=3-"));
    assert_eq!(fs::read(verified.path()).unwrap(), BODY);

    let (url, requests) = serve(&["HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabcdefghiX"]).await;
    let error = download_pinned(url.as_str(), dir.path(), &expected.sha256, 10, |_, _| {})
        .await
        .unwrap_err();
    assert!(error.contains("SHA-256"), "{error}");
    requests.await.unwrap();
    assert_eq!(fs::read(verified.path()).unwrap(), BODY);
    let partial = dir.path().join(format!("{}.part", expected.sha256));
    assert_eq!(partial.metadata().unwrap().len(), 0);
}

#[tokio::test]
async fn range_ignored_then_dropped_does_not_lose_the_longer_prefix() {
    let (url, requests) = serve(&["HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc"]).await;
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&BODY[..6]).unwrap();
    let failure = request(&local_client(), &url, &mut file, 10, &mut |_| {}).await;
    assert!(matches!(failure, Err(TransferError::Interrupted(_))));
    assert!(requests.await.unwrap()[0]
        .to_ascii_lowercase()
        .contains("\r\nrange: bytes=6-"));
    file.rewind().unwrap();
    let mut retained = vec![];
    file.read_to_end(&mut retained).unwrap();
    assert_eq!(retained, &BODY[..6]);
}

#[tokio::test]
async fn pinned_runtime_rejects_unsafe_origins_and_untrusted_paths_before_transfer() {
    let dir = tempfile::tempdir().unwrap();
    let sha = identity().sha256;
    for (url, digest) in [
        ("http://example.com/runtime.zip", sha.as_str()),
        ("https://u:p@example.com/archive", sha.as_str()),
        ("file:///etc/passwd", sha.as_str()),
        ("https://example.com/runtime.zip", "../escape"),
    ] {
        assert!(download_pinned(url, dir.path(), digest, 10, |_, _| panic!(
            "unexpected download"
        ))
        .await
        .is_err());
    }
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}
