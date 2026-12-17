use super::super::{transfer as transfer_serial, Partial};
use super::transfer;
use crate::bamboo_profile::Profile;
use crate::component_channel::Asset;
use reqwest::{Client, Url};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::time::timeout;

const DEADLINE: Duration = Duration::from_secs(10);

async fn listen() -> (TcpListener, Url) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!(
        "http://{}/component",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    (listener, url)
}

fn client() -> Client {
    Client::builder()
        .no_proxy()
        .no_gzip()
        .timeout(DEADLINE)
        .build()
        .unwrap()
}

async fn accept_range(listener: &TcpListener) -> (String, BufReader<TcpStream>) {
    let (stream, _) = listener.accept().await.unwrap();
    let mut stream = BufReader::new(stream);
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        headers.push_str(&line.to_ascii_lowercase());
    }
    assert!(headers.contains("\r\naccept-encoding: identity\r\n"));
    let range = headers
        .lines()
        .find_map(|line| line.strip_prefix("range: "))
        .expect("expected one range request")
        .to_owned();
    (range, stream)
}

async fn reply(
    mut stream: BufReader<TcpStream>,
    status: &str,
    range: Option<&str>,
    length: usize,
    body: &[u8],
) -> std::io::Result<()> {
    let mut headers =
        format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {length}\r\n");
    if let Some(range) = range {
        headers.push_str(&format!("Content-Range: {range}\r\n"));
    }
    headers.push_str("\r\n");
    stream.write_all(headers.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.shutdown().await
}

async fn probe(listener: &TcpListener, body: &[u8], offset: usize) {
    let (range, stream) = accept_range(listener).await;
    assert_eq!(range, format!("bytes={offset}-{offset}"));
    let content_range = format!("bytes {offset}-{offset}/{}", body.len());
    reply(
        stream,
        "206 Partial Content",
        Some(&content_range),
        1,
        &body[offset..=offset],
    )
    .await
    .unwrap();
}

fn partial(prefix: &[u8]) -> File {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(prefix).unwrap();
    file.rewind().unwrap();
    file
}

fn contents(file: &mut File) -> Vec<u8> {
    file.rewind().unwrap();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    bytes
}

#[tokio::test]
async fn four_requests_overlap_and_append_to_a_legacy_prefix_in_order() {
    const BODY: &[u8] = b"abcdefghijklmn";
    let (listener, url) = listen().await;
    let server = tokio::spawn(async move {
        probe(&listener, BODY, 2).await;
        let mut requests = Vec::new();
        // Reply only after all four chunk requests have arrived. A serial
        // downloader cannot reach the reply loop under this test's deadline.
        for _ in 0..4 {
            requests.push(accept_range(&listener).await);
        }
        for (start, end) in [(11, 13), (8, 10), (5, 7), (2, 4)] {
            let requested = format!("bytes={start}-{end}");
            let index = requests
                .iter()
                .position(|(range, _)| range == &requested)
                .unwrap();
            let (_, stream) = requests.swap_remove(index);
            let range = format!("bytes {start}-{end}/{}", BODY.len());
            reply(
                stream,
                "206 Partial Content",
                Some(&range),
                end - start + 1,
                &BODY[start..=end],
            )
            .await
            .unwrap();
        }
    });
    let mut file = partial(&BODY[..2]);
    let mut progress = Vec::new();
    let completed = timeout(
        DEADLINE,
        transfer(
            &client(),
            &url,
            &mut file,
            BODY.len() as u64,
            &mut |size| progress.push(size),
            3,
        ),
    )
    .await
    .expect("expected concurrent requests")
    .unwrap();
    assert!(completed);
    timeout(DEADLINE, server).await.unwrap().unwrap();
    assert_eq!(contents(&mut file), BODY);
    assert_eq!(progress.first(), Some(&2));
    assert_eq!(progress.last(), Some(&(BODY.len() as u64)));
    assert!(progress.windows(2).all(|sizes| sizes[0] <= sizes[1]));
}

#[tokio::test]
async fn an_ignored_or_rejected_probe_preserves_the_existing_prefix() {
    const BODY: &[u8] = b"abcdefgh";
    for (status, content_range, payload) in [
        ("200 OK", None, BODY),
        (
            "416 Range Not Satisfiable",
            Some("bytes */8"),
            b"".as_slice(),
        ),
        ("206 Partial Content", Some("bytes 3-3/8"), b"d".as_slice()),
    ] {
        let (listener, url) = listen().await;
        let server = tokio::spawn(async move {
            let (request, stream) = accept_range(&listener).await;
            assert_eq!(request, "bytes=2-2");
            // The client may drop the response as soon as it sees the headers.
            let _ = reply(stream, status, content_range, payload.len(), payload).await;
        });
        let mut file = partial(&BODY[..2]);
        let completed = timeout(
            DEADLINE,
            transfer(
                &client(),
                &url,
                &mut file,
                BODY.len() as u64,
                &mut |_| {},
                3,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            !completed,
            "{status} should fall back to the serial downloader"
        );
        timeout(DEADLINE, server).await.unwrap().unwrap();
        assert_eq!(contents(&mut file), &BODY[..2]);
    }
}

#[tokio::test]
async fn a_malformed_or_disconnected_chunk_resumes_from_the_committed_prefix() {
    const BODY: &[u8] = b"abcdefgh";
    for (content_range, payload, saved) in [
        ("bytes 5-7/9", b"fgh".as_slice(), 5),
        ("bytes 5-7/8", b"fg".as_slice(), 7),
    ] {
        let (listener, url) = listen().await;
        let committed = Arc::new(Notify::new());
        let server_committed = committed.clone();
        let server = tokio::spawn(async move {
            probe(&listener, BODY, 2).await;
            let first = accept_range(&listener).await;
            let second = accept_range(&listener).await;
            let (first, second) = if first.0 == "bytes=2-4" {
                (first, second)
            } else {
                (second, first)
            };
            assert_eq!(first.0, "bytes=2-4");
            assert_eq!(second.0, "bytes=5-7");
            reply(
                first.1,
                "206 Partial Content",
                Some("bytes 2-4/8"),
                3,
                b"cde",
            )
            .await
            .unwrap();
            // A malformed range cannot contribute bytes. When a valid range
            // breaks mid-body, preserve every byte up to the disconnect.
            server_committed.notified().await;
            let mut socket = second.1;
            let headers = format!("HTTP/1.1 206 Partial Content\r\nContent-Range: {content_range}\r\nContent-Length: 3\r\n\r\n");
            socket.write_all(headers.as_bytes()).await.unwrap();
            let _ = socket.write_all(payload).await;
            if saved > 5 {
                server_committed.notified().await;
            }
        });
        let directory = tempfile::tempdir().unwrap();
        let profile = Profile::open(directory.path()).unwrap();
        let expected = Asset {
            size_bytes: BODY.len() as u64,
            sha256: format!("{:x}", Sha256::digest(BODY)),
        };
        let mut pending = Partial::open(&profile, &url, &expected).unwrap();
        pending.file.write_all(&BODY[..2]).unwrap();
        let completed = timeout(
            DEADLINE,
            transfer(
                &client(),
                &url,
                &mut pending.file,
                expected.size_bytes,
                &mut |size| {
                    if size == 5 || size == 7 {
                        committed.notify_one();
                    }
                },
                3,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!completed);
        timeout(DEADLINE, server).await.unwrap().unwrap();
        assert_eq!(contents(&mut pending.file), &BODY[..saved]);
        let path = pending.path.clone();
        drop(pending);

        let (listener, recovery_url) = listen().await;
        let recovery = tokio::spawn(async move {
            let (request, stream) = accept_range(&listener).await;
            assert_eq!(request, format!("bytes={saved}-"));
            reply(
                stream,
                "206 Partial Content",
                Some(&format!("bytes {saved}-7/8")),
                BODY.len() - saved,
                &BODY[saved..],
            )
            .await
            .unwrap();
        });
        let mut pending = Partial::open(&profile, &recovery_url, &expected).unwrap();
        assert_eq!(pending.path, path);
        let offset = timeout(
            DEADLINE,
            transfer_serial(
                &client(),
                &recovery_url,
                &mut pending.file,
                expected.size_bytes,
                &mut |_| {},
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(offset, saved as u64);
        timeout(DEADLINE, recovery).await.unwrap().unwrap();
        assert!(pending.matches(&expected).unwrap());
        assert_eq!(contents(&mut pending.file), BODY);
    }
}

#[tokio::test]
async fn buffered_range_bytes_keep_a_busy_route_alive_without_a_complete_range() {
    use super::super::automatic::{download, Route};
    use super::{CHUNK_SIZE, CONCURRENT_RANGES, MIN_REMAINING};

    const SAMPLE: u64 = 256 * 1024;
    let (listener, url) = listen().await;
    let route = Route {
        client: Client::builder().no_proxy().build().unwrap(),
        url,
        source: None,
    };
    let server = async {
        let (_, stream) = accept_range(&listener).await;
        let range = format!("bytes 0-0/{MIN_REMAINING}");
        reply(stream, "206 Partial Content", Some(&range), 1, b"a")
            .await
            .unwrap();
        let mut sockets = Vec::new();
        for _ in 0..CONCURRENT_RANGES {
            let (range, mut socket) = accept_range(&listener).await;
            let range = range.strip_prefix("bytes=").unwrap();
            let headers = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {CHUNK_SIZE}\r\nContent-Range: bytes {range}/{MIN_REMAINING}\r\n\r\n"
            );
            socket.write_all(headers.as_bytes()).await.unwrap();
            socket
                .write_all(&vec![1; SAMPLE as usize / CONCURRENT_RANGES])
                .await
                .unwrap();
            sockets.push(socket);
        }
        sockets
    };
    let mut file = partial(&[]);
    let prefix = file.try_clone().unwrap();
    let buffered = Notify::new();
    let mut report = |_, current, _| {
        if current == SAMPLE {
            buffered.notify_one();
        }
    };
    let pending = download(&route, &mut file, MIN_REMAINING, &mut report, true, true);
    tokio::pin!(pending);
    let _sockets = tokio::select! {
        sockets = timeout(DEADLINE, async {
            let sockets = server.await;
            buffered.notified().await;
            sockets
        }) => sockets.expect("report bytes before a complete range arrives"),
        result = &mut pending => panic!("unexpected transfer result {result:?}"),
    };
    assert_eq!(
        prefix.metadata().unwrap().len(),
        SAMPLE / CONCURRENT_RANGES as u64
    );
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(26)).await;
    assert!(futures_util::poll!(&mut pending).is_pending());
    // No more bytes arrived in the second window. It must still time out.
    tokio::time::advance(Duration::from_secs(26)).await;
    assert_eq!(
        pending.await.unwrap_err().to_string(),
        "Component download stalled"
    );
}

#[tokio::test]
async fn pinned_runtime_reopens_cancelled_parallel_transfer_at_the_first_hole() {
    use super::super::download_pinned;
    use super::{CHUNK_SIZE, CONCURRENT_RANGES, MIN_REMAINING};
    const SENT: usize = 64 * 1024;
    let body: Arc<[u8]> = vec![0x5a; MIN_REMAINING as usize].into();
    let sha = format!("{:x}", Sha256::digest(&body));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(format!("{sha}.part"));
    let (listener, url) = listen().await;
    let server = async {
        probe(&listener, &body, 0).await;
        let mut sockets = Vec::new();
        for _ in 0..CONCURRENT_RANGES {
            let (range, mut socket) = accept_range(&listener).await;
            let range = range.strip_prefix("bytes=").unwrap();
            let headers = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {CHUNK_SIZE}\r\nContent-Range: bytes {range}/{MIN_REMAINING}\r\n\r\n"
            );
            socket.write_all(headers.as_bytes()).await.unwrap();
            socket.write_all(&body[..SENT]).await.unwrap();
            sockets.push(socket);
        }
        sockets
    };
    {
        let arrived = Notify::new();
        let pending = download_pinned(
            url.as_str(),
            dir.path(),
            &sha,
            MIN_REMAINING,
            |received, total| {
                assert_eq!(total, MIN_REMAINING);
                if received == (SENT * CONCURRENT_RANGES) as u64 {
                    arrived.notify_one();
                }
            },
        );
        tokio::pin!(pending);
        let _sockets = tokio::select! {
            sockets = timeout(DEADLINE, async {
                let sockets = server.await;
                arrived.notified().await;
                sockets
            }) => sockets.expect("a partial runtime range"),
            result = &mut pending => panic!("unexpected transfer result {result:?}"),
        };
        // Another launch cannot change the partial while this one owns it.
        let second = download_pinned(url.as_str(), dir.path(), &sha, MIN_REMAINING, |_, _| {})
            .await
            .unwrap_err();
        assert!(second.contains("lock"), "{second}");
    }
    assert_eq!(std::fs::read(&path).unwrap(), &body[..SENT]);
    let (listener, url) = listen().await;
    let remaining = body.clone();
    let server = tokio::spawn(async move {
        let (request, stream) = accept_range(&listener).await;
        assert_eq!(request, format!("bytes={SENT}-"));
        let range = format!("bytes {SENT}-{}/{MIN_REMAINING}", MIN_REMAINING - 1);
        reply(
            stream,
            "206 Partial Content",
            Some(&range),
            remaining.len() - SENT,
            &remaining[SENT..],
        )
        .await
        .unwrap();
    });
    let mut progress = Vec::new();
    let mut verified = timeout(
        Duration::from_secs(30),
        download_pinned(url.as_str(), dir.path(), &sha, MIN_REMAINING, |read, _| {
            progress.push(read)
        }),
    )
    .await
    .unwrap()
    .unwrap();
    timeout(DEADLINE, server).await.unwrap().unwrap();
    assert_eq!(progress[0], SENT as u64);
    assert_eq!(progress.last(), Some(&MIN_REMAINING));
    assert_eq!(verified.stream_position().unwrap(), 0);
    assert_eq!(contents(verified.as_file_mut()), body.as_ref());
    assert!(!path.exists());
    let temporary = verified.path().to_owned();
    drop(verified);
    assert!(!temporary.exists());
}
