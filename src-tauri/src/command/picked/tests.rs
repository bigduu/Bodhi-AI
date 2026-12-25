use super::*;
use formats::{MAX_BINARY, MAX_TEXT};
use std::fs;
use std::io::{Cursor, Write};

fn scope() -> Scope {
    Scope::new(
        &tauri::test::mock_app(),
        &tauri::utils::config::FsScope::AllowedPaths(vec![]),
    )
    .unwrap()
}

fn directory() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let root = dir.path().canonicalize().unwrap();
    #[cfg(windows)]
    let root = dir.path().to_owned();
    (dir, root)
}

#[test]
fn requires_exact_file_grant_and_honors_revocation() {
    let (_dir, root) = directory();
    let scope = scope();
    let path = root.join("试验 [1].TXT");
    fs::write(&path, "正文").unwrap();
    assert_eq!(preview(&scope, &path).unwrap_err(), DENIED);
    scope.allow_directory(&root, true).unwrap();
    assert!(scope.is_allowed(&path));
    assert_eq!(preview(&scope, &path).unwrap_err(), DENIED);
    scope.allow_file(&path).unwrap();
    let result = preview(&scope, &path).unwrap();
    assert_eq!(result.mime, "text/plain");
    assert_eq!(result.base64, STANDARD.encode("正文"));
    assert_eq!(
        preview(&scope, &root.join("other.txt")).unwrap_err(),
        DENIED
    );
    scope.forbid_file(&path).unwrap();
    assert_eq!(preview(&scope, &path).unwrap_err(), DENIED);
}

#[test]
fn rejects_unsafe_paths_and_nonregular_files() {
    let (_dir, root) = directory();
    let scope = scope();
    let path = root.join("private.txt");
    fs::write(&path, "private").unwrap();
    let hardlink = root.join("hardlink.txt");
    fs::hard_link(&path, &hardlink).unwrap();
    let dir = root.join("folder.txt");
    fs::create_dir(&dir).unwrap();
    for file in [&dir, &hardlink] {
        scope.allow_file(file).unwrap();
        assert_eq!(preview(&scope, file).unwrap_err(), DENIED);
    }
    assert!(check_grant(&scope, Path::new("relative.txt")).is_err());
    let parent = dir.join("..").join("private.txt");
    scope.allow_file(&parent).unwrap();
    assert_eq!(check_grant(&scope, &parent), Err(DENIED));
}

#[cfg(unix)]
#[test]
fn rejects_links_in_the_file_or_its_parent_even_with_a_grant() {
    use std::os::unix::fs::symlink;
    let (_dir, root) = directory();
    let scope = scope();
    let path = root.join("file.txt");
    fs::write(&path, "private").unwrap();
    symlink(&root, root.join("alias")).unwrap();
    symlink(&path, root.join("linked.txt")).unwrap();
    for file in [root.join("alias/file.txt"), root.join("linked.txt")] {
        scope.allow_file(&file).unwrap();
        assert!(preview(&scope, &file).is_err());
    }
}

#[test]
fn limits_both_advertised_size_and_actual_read() {
    assert_eq!(bounded(&b"ok"[..], 2, 2).unwrap(), b"ok");
    assert_eq!(bounded(&b"ok"[..], 42, 2), Err(LARGE));
    assert_eq!(bounded(&b"grown"[..], 2, 2), Err(LARGE));
    let (_dir, root) = directory();
    let scope = scope();
    for (name, size) in [("large.txt", MAX_TEXT), ("large.pdf", MAX_BINARY)] {
        let path = root.join(name);
        fs::File::create(&path).unwrap().set_len(size + 1).unwrap();
        scope.allow_file(&path).unwrap();
        assert_eq!(preview(&scope, &path).unwrap_err(), LARGE);
    }
}

#[test]
fn validates_format_before_returning_content() {
    let (_dir, root) = directory();
    let scope = scope();
    for (name, bytes, mime) in [
        ("a.mp4", &b"\0\0\0\x18ftypisom"[..], "video/mp4"),
        ("a.mp3", &b"ID3"[..], "audio/mpeg"),
        ("a.pdf", &b"%PDF-1.7"[..], "application/pdf"),
        ("a.jpg", &b"\xff\xd8\xff"[..], "image/jpeg"),
        ("a.png", &b"\x89PNG\r\n\x1a\n"[..], "image/png"),
        ("a.gif", &b"GIF89a"[..], "image/gif"),
        ("a.webp", &b"RIFF1234WEBP"[..], "image/webp"),
    ] {
        let path = root.join(name);
        fs::write(&path, bytes).unwrap();
        scope.allow_file(&path).unwrap();
        let result = preview(&scope, &path).unwrap();
        assert_eq!(result.mime, mime);
        assert_eq!(result.base64, STANDARD.encode(bytes));
    }
    for name in ["a.pdf", "a.jpg", "a.txt", "a.doc", "a.docx", "a.svg"] {
        let path = root.join(name);
        fs::write(&path, b"\x00bad").unwrap();
        scope.allow_file(&path).unwrap();
        assert_eq!(preview(&scope, &path).unwrap_err(), UNSUPPORTED);
    }
}

fn docx(body: &[u8]) -> Vec<u8> {
    use zip::write::SimpleFileOptions;
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    writer.start_file("[Content_Types].xml", opts).unwrap();
    writer.write_all(b"<Types/>").unwrap();
    writer
        .start_file("word/_rels/document.xml.rels", opts)
        .unwrap();
    writer.write_all(b"private relationship data").unwrap();
    writer.start_file("word/document.xml", opts).unwrap();
    writer.write_all(body).unwrap();
    writer.finish().unwrap().into_inner()
}

#[test]
fn returns_only_bounded_word_body_and_rejects_entities() {
    let (_dir, root) = directory();
    let scope = scope();
    let path = root.join("proposal.DOCX");
    let body = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:t>Draft</w:t></w:document>"#;
    fs::write(&path, docx(body)).unwrap();
    scope.allow_file(&path).unwrap();
    let result = preview(&scope, &path).unwrap();
    assert_eq!(
        result.mime,
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"
    );
    assert_eq!(result.base64, STANDARD.encode(body));
    for prefix in [b"<!DOCTYPE foo>".as_slice(), b"<!ENTITY foo>"] {
        fs::write(&path, docx(&[prefix, body].concat())).unwrap();
        assert_eq!(preview(&scope, &path).unwrap_err(), UNSUPPORTED);
    }
    fs::write(&path, docx(&vec![b'a'; MAX_TEXT as usize + 1])).unwrap();
    assert_eq!(preview(&scope, &path).unwrap_err(), LARGE);
}

#[tokio::test]
async fn serializes_one_ipc_payload_at_a_time_without_extra_fields() {
    let response = PreviewResponse {
        content: Preview {
            mime: "video/mp4",
            base64: "AQ==".into(),
        },
        _guard: PREVIEW_LOCK.lock().await,
    };
    assert!(PREVIEW_LOCK.try_lock().is_err());
    assert_eq!(
        serde_json::to_value(response).unwrap(),
        serde_json::json!({"mime": "video/mp4", "base64": "AQ=="})
    );
    assert!(PREVIEW_LOCK.try_lock().is_ok());
}

#[cfg(windows)]
#[test]
fn denies_remote_device_and_stream_paths() {
    for path in [
        r"\\host\share\movie.mp4",
        r"\\?\C:\file.txt",
        r"\\.\NUL",
        r"C:\aux.txt",
        r"C:\COM1.pdf",
        r"C:\music.mp3:zone.txt",
    ] {
        assert!(!local_windows_path(Path::new(path)));
    }
    assert!(local_windows_path(Path::new(r"C:\docs\business.docx")));
}

fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for &(name, bytes) in entries {
        writer.start_file(name, opts).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn zip_selection_checks_the_grant_again_and_opens_only_selected_text() {
    let (_dir, root) = directory();
    let path = root.join("report.ZIP");
    let scope = scope();
    let bytes = archive(&[
        ("data/表.TXT", "说明".as_bytes()),
        ("skip.bin", b"binary"),
        ("invalid.md", &[255]),
    ]);
    fs::write(&path, &bytes).unwrap();
    scope.allow_directory(&root, true).unwrap();
    let pick = |names: &[String]| text_zip::select(&scope, &path, names);
    assert_eq!(pick(&[]).unwrap_err(), DENIED);
    scope.allow_file(&path).unwrap();
    assert_eq!(
        serde_json::to_value(pick(&[]).unwrap()).unwrap(),
        serde_json::json!({"entries":[{"name":"data/表.TXT","size":6},{"name":"invalid.md","size":1}]})
    );
    let selected = ["data/表.TXT".to_string()];
    assert_eq!(
        serde_json::to_value(pick(&selected).unwrap()).unwrap(),
        serde_json::json!({"entries":[{"name":"data/表.TXT","size":6,"text":"说明"}]})
    );
    assert_eq!(pick(&["invalid.md".into()]).unwrap_err(), UNSUPPORTED);
    assert_eq!(pick(&["skip.bin".into()]).unwrap_err(), UNAVAILABLE);
    assert_eq!(
        pick(&["data/表.TXT".into(), "data/表.TXT".into()]).unwrap_err(),
        UNSUPPORTED
    );
    fs::write(&path, archive(&[("other.md", b"changed")])).unwrap();
    assert_eq!(pick(&selected).unwrap_err(), UNAVAILABLE);
    scope.forbid_file(&path).unwrap();
    assert_eq!(pick(&selected).unwrap_err(), DENIED);
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn zip_selection_bounds_the_whole_request_and_rejects_unsafe_archives() {
    let (_dir, root) = directory();
    let path = root.join("sample.zip");
    let scope = scope();
    scope.allow_file(&path).unwrap();
    let pick = |bytes: &[u8], names: &[String]| {
        fs::write(&path, bytes).unwrap();
        text_zip::select(&scope, &path, names)
    };
    let bytes = archive(&[
        ("a.md", &vec![b'a'; 256 * 1024]),
        ("b.txt", b"!"),
        ("c.txt", &vec![b'c'; 256 * 1024 + 1]),
    ]);
    assert_eq!(
        serde_json::to_value(pick(&bytes, &[]).unwrap()).unwrap()["entries"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(pick(&bytes, &["a.md".into()]).is_ok());
    assert_eq!(
        pick(&bytes, &["a.md".into(), "b.txt".into()]).unwrap_err(),
        LARGE
    );
    assert_eq!(
        pick(&archive(&[("a.txt", b"x\0y")]), &["a.txt".into()]).unwrap_err(),
        UNSUPPORTED
    );
    assert_eq!(pick(b"damaged", &[]).unwrap_err(), UNSUPPORTED);
    for name in [
        "../bad.txt",
        "d/../bad.txt",
        "/bad.txt",
        "C:/bad.txt",
        "dir\\bad.txt",
        "a//bad.txt",
    ] {
        assert_eq!(
            pick(&archive(&[(name, b"no")]), &[]).unwrap_err(),
            UNSUPPORTED
        );
    }
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .add_symlink(
            "alias.txt",
            "../other",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
    assert_eq!(
        pick(&writer.finish().unwrap().into_inner(), &[]).unwrap_err(),
        UNSUPPORTED
    );
    let mut duplicate = archive(&[("a.txt", b"ok"), ("b.txt", b"no")]);
    for i in 0..duplicate.len() - 4 {
        if &duplicate[i..i + 5] == b"b.txt" {
            duplicate[i] = b'a';
        }
    }
    assert_eq!(pick(&duplicate, &[]).unwrap_err(), UNSUPPORTED);
    let mut encrypted = archive(&[("a.txt", b"ok")]);
    encrypted[6] |= 1;
    let offset = encrypted
        .windows(4)
        .position(|w| w == b"PK\x01\x02")
        .unwrap();
    encrypted[offset + 8] |= 1;
    assert_eq!(pick(&encrypted, &[]).unwrap_err(), "zip_encrypted");
}
