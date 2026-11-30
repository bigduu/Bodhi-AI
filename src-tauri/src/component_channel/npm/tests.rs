use super::*;
use crate::component_channel::{tests as fixtures, BrowserRuntimeArtifact};
use flate2::{write::GzEncoder, Compression};
use serde_json::json;
use std::io::Write;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn identity(bytes: &[u8]) -> Asset {
    Asset {
        sha256: format!("{:x}", Sha256::digest(bytes)),
        size_bytes: bytes.len() as u64,
    }
}

fn package(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (name, data) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, name, *data).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

#[tokio::test]
async fn binds_transport_to_the_approved_release_and_original_browser_receipt() {
    let mut pair = fixtures::initial_combination().await;
    let manifest = b"original published sidecar manifest";
    let receipt = b"original published browser receipt";
    let browser = b"original browser archive";
    let archive = identity(b"packaged npm archive");
    pair.bamboo.manifest = identity(manifest);
    let target = pair.candidate().unwrap().artifact.target.clone();
    pair.bamboo
        .artifacts
        .iter_mut()
        .find(|native| native.target == target)
        .unwrap()
        .browser_runtime = Some(BrowserRuntimeArtifact {
        asset_name: format!("bamboo-browser-runtime-v1-{target}.tar.gz"),
        archive: identity(browser),
        receipt_sha256: identity(receipt).sha256,
    });
    let candidate = pair.candidate().unwrap();
    let mut index = json!({
        "schemaVersion": 1,
        "version": pair.bamboo.version,
        "sourceRevision": pair.bamboo.source_revision,
        "bambooManifestSha256": pair.bamboo.manifest.sha256,
        "artifacts": { (target.clone()): {
            "executable": archive, "browserRuntime": archive, "browserReceipt": STANDARD.encode(receipt)
        }}
    });
    let pack = |index: &serde_json::Value| {
        package(&[
            (BAMBOO_MANIFEST, manifest),
            (NPM_MANIFEST, &serde_json::to_vec(index).unwrap()),
        ])
    };
    let npm = bamboo_package(&pack(&index), &candidate).unwrap();
    assert_eq!(npm.receipt, receipt);
    assert!(npm.executable.url.contains(platform(&target).unwrap()));
    assert_eq!(npm.browser.unwrap().original, identity(browser));

    index["artifacts"][&target]["browserReceipt"] = json!(STANDARD.encode(b"changed receipt"));
    assert!(bamboo_package(&pack(&index), &candidate).is_err());
    index["artifacts"][&target]["browserReceipt"] = json!(STANDARD.encode(receipt));
    index["sourceRevision"] = json!("a different source");
    assert!(bamboo_package(&pack(&index), &candidate).is_err());
}

#[test]
fn unpacks_the_exact_original_member_as_a_verified_local_file() {
    let scratch = tempfile::tempdir().unwrap();
    let profile = Profile::open(scratch.path()).unwrap();
    let asset = b"original executable";
    let member = "package/bin/bamboo.exe";
    let valid = package(&[("package/LICENSE", b"license"), (member, asset)]);
    let reference = Component {
        url: "unused".into(),
        archive: identity(&valid),
        member: member.into(),
        original: identity(asset),
    };
    let unpack = |bytes: Vec<u8>| {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&bytes).unwrap();
        file.rewind().unwrap();
        reference.unpack(&profile, &mut file)
    };
    let file = unpack(valid).unwrap();
    assert_eq!(std::fs::read(file.path()).unwrap(), asset);
    assert_eq!(file.path().extension().unwrap(), "exe");
    assert!(unpack(package(&[(member, b"original executablf")])).is_err());
    assert!(unpack(package(&[(member, asset), (member, asset)])).is_err());
}

#[tokio::test]
async fn consumes_exact_registry_metadata_and_rejects_missing_or_modified_archives() {
    let bytes = package(&[("package/bamboo-v1.json", b"{\"revision\":42}\n")]);
    for (status, archive, failure) in [
        ("200 OK", bytes.as_slice(), None),
        ("200 OK", b"unexpected package", Some("integrity")),
        ("404 Not Found", b"", Some("not available on npm Registry")),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let registry = format!("http://{}", listener.local_addr().unwrap());
        let version = "1.0.42";
        let metadata = serde_json::to_vec(&json!({
            "name": "@bigduu/bodhi-stable-catalog", "version": version,
            "dist": {
                "tarball": archive_url(&registry, CATALOG_PACKAGE, version),
                "integrity": format!("sha512-{}", STANDARD.encode(Sha512::digest(&bytes))),
            },
        }))
        .unwrap();
        let fixture = archive.to_vec();
        let server = tokio::spawn(async move {
            for (path, status, payload) in [
                ("/@bigduu%2fbodhi-stable-catalog/latest", "200 OK", metadata),
                (
                    "/@bigduu/bodhi-stable-catalog/-/bodhi-stable-catalog-1.0.42.tgz",
                    status,
                    fixture,
                ),
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.unwrap());
                }
                assert!(String::from_utf8_lossy(&request).starts_with(&format!("GET {path} ")));
                let headers = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                stream.write_all(headers.as_bytes()).await.unwrap();
                stream.write_all(&payload).await.unwrap();
            }
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let result = fetch_package(&client, &registry, CATALOG_PACKAGE, "latest").await;
        if let Some(failure) = failure {
            assert!(result.unwrap_err().to_string().contains(failure));
        } else {
            assert_eq!(
                read_members(&result.unwrap(), ["package/bamboo-v1.json"]).unwrap()[0],
                b"{\"revision\":42}\n"
            );
        }
        server.await.unwrap();
    }
}

#[test]
fn npm_route_requires_the_registry_and_reports_the_selected_source() {
    let settings = DownloadSettings {
        source: DownloadSource::Npm,
        ..Default::default()
    };
    let registry =
        Url::parse("https://registry.npmjs.org/@bigduu/lotus-next/-/lotus-next-1.0.0.tgz").unwrap();
    assert_eq!(
        settings.route(&registry).unwrap(),
        (registry, Some(DownloadSource::Npm))
    );
    assert!(settings
        .route(&Url::parse("https://github.com/bigduu/Bamboo-agent").unwrap())
        .is_err());
}
