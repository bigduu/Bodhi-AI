use super::picked::{read_granted_file, trusted_scope};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::path::Path;
use tauri::{fs::Scope, Url, WebviewWindow};

const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

pub(super) fn trusted_chat_origin(url: &Url, backend_port: u16, debug_build: bool) -> bool {
    if url.scheme() != "http" {
        return false;
    }
    if !matches!(url.host_str(), Some("localhost" | "127.0.0.1")) {
        return false;
    }
    url.port_or_known_default() == Some(backend_port)
        || (debug_build && url.port_or_known_default() == Some(1420))
}

fn raster_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn read_image_data_url(scope: &Scope, path: &Path) -> Result<String, &'static str> {
    let bytes = read_granted_file(scope, path, MAX_IMAGE_BYTES)?;
    let mime = raster_mime(&bytes).ok_or("preview_unsupported")?;
    Ok(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
}

/// The managed chat uses the same bounded file grant as the native picker.
/// A path in a message alone never grants access to an image.
#[tauri::command]
pub async fn read_local_image(window: WebviewWindow, path: String) -> Result<String, &'static str> {
    let scope = trusted_scope(&window)?;
    tokio::task::spawn_blocking(move || read_image_data_url(&scope, Path::new(&path)))
        .await
        .map_err(|_| "preview_unavailable")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_acl_only_allows_chat_images_on_the_managed_window() {
        use tauri::ipc::Origin;
        let mut context = crate::desktop_context();
        let acl = context.runtime_authority_mut();
        let allowed = |cmd, label, origin| acl.resolve_access(cmd, label, label, &origin).is_some();
        let remote = |url| Origin::Remote {
            url: Url::parse(url).unwrap(),
        };
        for url in ["http://127.0.0.1:9562/", "http://localhost:29562/"] {
            assert!(allowed("read_local_image", "main", remote(url)));
            assert!(!allowed(
                "read_local_image",
                "component-updates",
                remote(url)
            ));
            assert!(!allowed("component_snapshot", "main", remote(url)));
            assert!(!allowed("read_picked_file_preview", "main", remote(url)));
        }
        assert!(!allowed(
            "read_local_image",
            "main",
            remote("https://example.org/")
        ));
        assert!(allowed("component_snapshot", "main", Origin::Local));
        assert!(allowed(
            "component_snapshot",
            "component-updates",
            Origin::Local
        ));
        assert!(allowed("retry_component_startup", "main", Origin::Local));
    }

    #[test]
    fn accepts_only_the_managed_chat_origin() {
        let url = |value: &str| Url::parse(value).unwrap();
        assert!(trusted_chat_origin(
            &url("http://127.0.0.1:9562/chat"),
            9562,
            false
        ));
        assert!(trusted_chat_origin(
            &url("http://localhost:1420/"),
            9562,
            true
        ));
        assert!(!trusted_chat_origin(
            &url("http://localhost:1420/"),
            9562,
            false
        ));
        assert!(!trusted_chat_origin(
            &url("http://localhost:9999/"),
            9562,
            true
        ));
        assert!(!trusted_chat_origin(
            &url("https://localhost:9562/"),
            9562,
            true
        ));
        assert!(!trusted_chat_origin(
            &url("http://example.com:9562/"),
            9562,
            true
        ));
    }

    fn fixture() -> (tempfile::TempDir, Scope, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let root = dir.path().canonicalize().unwrap();
        #[cfg(windows)]
        let root = dir.path().to_owned();
        let scope = Scope::new(
            &tauri::test::mock_app(),
            &tauri::utils::config::FsScope::AllowedPaths(vec![]),
        )
        .unwrap();
        (dir, scope, root.join("界面 [1].png"))
    }

    #[test]
    fn requires_an_exact_unrevoked_drop_or_dialog_grant() {
        let (_dir, scope, path) = fixture();
        let png = include_bytes!("../../icons/32x32.png");
        std::fs::write(&path, png).unwrap();
        let read = || read_image_data_url(&scope, &path);
        assert_eq!(read(), Err("preview_denied"));
        scope.allow_directory(path.parent().unwrap(), true).unwrap();
        assert_eq!(read(), Err("preview_denied"));
        scope.allow_file(&path).unwrap();
        assert_eq!(
            read().unwrap(),
            format!("data:image/png;base64,{}", STANDARD.encode(png))
        );
        scope.forbid_file(&path).unwrap();
        assert_eq!(read(), Err("preview_denied"));
    }

    #[test]
    fn reads_supported_raster_bytes_as_data_url() {
        let (_dir, scope, path) = fixture();
        for (bytes, mime) in [
            (b"\x89PNG\r\n\x1a\nimage".as_slice(), "image/png"),
            (b"\xff\xd8\xffimage".as_slice(), "image/jpeg"),
            (b"GIF89aimage".as_slice(), "image/gif"),
            (b"RIFF1234WEBPimage".as_slice(), "image/webp"),
        ] {
            std::fs::write(&path, bytes).unwrap();
            scope.allow_file(&path).unwrap();
            assert_eq!(
                read_image_data_url(&scope, &path).unwrap(),
                format!("data:{mime};base64,{}", STANDARD.encode(bytes))
            );
        }
    }

    #[test]
    fn rejects_relative_non_image_and_oversized_files() {
        let (_dir, scope, path) = fixture();
        assert!(read_image_data_url(&scope, Path::new("relative.png")).is_err());
        std::fs::write(&path, b"<svg onload=alert(1) />").unwrap();
        scope.allow_file(&path).unwrap();
        assert_eq!(
            read_image_data_url(&scope, &path),
            Err("preview_unsupported")
        );
        std::fs::File::create(&path)
            .unwrap()
            .set_len(MAX_IMAGE_BYTES + 1)
            .unwrap();
        assert_eq!(read_image_data_url(&scope, &path), Err("preview_large"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_named_pipes_without_waiting_for_a_writer() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let (_dir, scope, fifo) = fixture();
        let c_path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        scope.allow_file(&fifo).unwrap();
        assert_eq!(read_image_data_url(&scope, &fifo), Err("preview_denied"));
    }

    #[cfg(windows)]
    #[test]
    fn rejects_unc_and_device_paths_before_opening_them() {
        let (_dir, scope, _) = fixture();
        for path in [
            r"\\server\share\image.png",
            r"\\?\C:\image.png",
            r"C:\NUL.png",
        ] {
            assert_eq!(
                read_image_data_url(&scope, Path::new(path)),
                Err("preview_denied")
            );
        }
    }
}
