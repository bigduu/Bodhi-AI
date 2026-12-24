use super::*;
use std::fs;
use std::io::Write;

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
    for (name, size) in [("large.txt", TEXT_LIMIT), ("large.pdf", FILE_LIMIT)] {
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
    let body = b"<w:document><w:t>Draft</w:t></w:document>";
    fs::write(&path, docx(body)).unwrap();
    scope.allow_file(&path).unwrap();
    let result = preview(&scope, &path).unwrap();
    assert_eq!(result.mime, WORD_XML);
    assert_eq!(result.base64, STANDARD.encode(body));
    assert_eq!(word_document(docx(b"<!DOCTYPE foo>")), Err(UNSUPPORTED));
    assert_eq!(word_document(docx(b"<!ENTITY foo>")), Err(UNSUPPORTED));
    assert_eq!(
        word_document(docx(&vec![b'a'; TEXT_LIMIT as usize + 1])),
        Err(LARGE)
    );
}
