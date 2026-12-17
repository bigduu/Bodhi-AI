//! Native-only account management. Lotus may request an operation on a live
//! view. Paths, cookie values and extension code never cross the WebView IPC.
mod cookies;
mod extensions;

use crate::{browser_cef, i18n};
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use tauri::{Manager, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tokio::sync::{oneshot, Mutex};

pub(crate) use extensions::extension_paths;

static MANAGING: Mutex<()> = Mutex::const_new(());

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Action {
    ImportCookies,
    AddExtension,
    ListExtensions,
    RemoveExtension,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    action: Action,
    id: String,
    extension: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Response {
    message: String,
    extensions: Vec<extensions::Extension>,
}

// Pin the entire path at open and bound reads even when the source changes
// between metadata inspection and read. Never follow links inside a bundle.
fn read_regular(path: &Path, max: usize) -> Option<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW_ANY)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > max as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= max).then_some(bytes)
}

async fn choose(
    window: &WebviewWindow,
    folder: bool,
    title: &str,
) -> Result<Option<PathBuf>, String> {
    let dialog = window.dialog().file().set_parent(window).set_title(title);
    let (send, receive) = oneshot::channel();
    if folder {
        dialog.pick_folder(move |path| {
            let _ = send.send(path);
        });
    } else {
        dialog.add_filter("JSON", &["json"]).pick_file(move |path| {
            let _ = send.send(path);
        });
    }
    let Some(path) = receive.await.map_err(|_| "Dialog unavailable")? else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|_| "Local files only")?;
    // macOS aliases /var to /private/var. Resolve the parent selected in
    // the picker once and retain the final no-follow check on the item.
    let parent = path
        .parent()
        .and_then(|p| p.canonicalize().ok())
        .ok_or("Folder unavailable")?;
    Ok(Some(
        parent.join(path.file_name().ok_or("Invalid selection")?),
    ))
}

async fn confirm(window: &WebviewWindow, message: String) -> bool {
    let (send, receive) = oneshot::channel();
    window
        .dialog()
        .message(message)
        .title("Bodhi · Chromium")
        .parent(window)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancel)
        .show(move |answer| {
            let _ = send.send(answer);
        });
    receive.await.unwrap_or(false)
}

async fn entries(root: &Path) -> Result<Vec<extensions::Extension>, String> {
    let dir = root.to_path_buf();
    tokio::task::spawn_blocking(move || extensions::list(&dir))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Extension storage unavailable".into())
}

#[tauri::command]
pub(crate) async fn browser_manage(
    window: WebviewWindow,
    request: Request,
) -> Result<Response, String> {
    browser_cef::authorize(&window)?;
    let zh = matches!(
        i18n::active(window.app_handle()),
        i18n::Locale::SimplifiedChinese | i18n::Locale::TraditionalChinese
    );
    let tr = |cn: &'static str, en: &'static str| if zh { cn } else { en };
    let _operation = MANAGING
        .try_lock()
        .map_err(|_| tr("请先完成当前操作", "Another operation is in progress"))?;
    let root = browser_cef::root().ok_or("CEF unavailable")?;
    let id = &request.id;
    let url = browser_cef::page_url(&window, id).await?;
    let cancelled = || Response {
        message: String::new(),
        extensions: vec![],
    };
    let restart = tr(
        "扩展列表已更新，重启 Bodhi 后生效。",
        "Extensions changed. Restart Bodhi to apply.",
    );
    let message = match request.action {
        Action::ImportCookies => {
            let site = cookies::site(&url).ok_or(tr(
                "请打开 HTTPS 网站或本地测试页",
                "Open an HTTPS site or local test page",
            ))?;
            let origin = site.origin().ascii_serialization();
            let Some(path) = choose(
                &window,
                false,
                tr(
                    "选择当前站点的 Cookie JSON 数组",
                    "Select a JSON cookie array for this site",
                ),
            )
            .await?
            else {
                return Ok(cancelled());
            };
            let payload = tokio::task::spawn_blocking(move || cookies::read(&path, &site))
                .await
                .ok()
                .flatten()
                .ok_or(tr(
                    "请选择有效的单站点 Cookie JSON 数组，仅接受当前主机的 Cookie。",
                    "Select a valid JSON array of cookies scoped to this exact host.",
                ))?;
            let count = payload.len();
            let warning = if zh {
                format!("将 {count} 个 Cookie 导入 {origin}？\n\n这可能替换该站点的登录状态。使用此共享账户的所有聊天和 Agent 均可在该主机上使用该状态。仅导入你信任的文件。")
            } else {
                format!("Import {count} cookies for {origin}?\n\nThis may replace the sign-in for this host. Every chat and agent using this shared account can use that sign-in. Only import a file you trust.")
            };
            if !confirm(&window, warning).await {
                return Ok(cancelled());
            }
            browser_cef::authorize(&window)?;
            browser_cef::set_cookies(&window, id, &url, payload)
                .await
                .map_err(|_| tr("导入失败或页面已改变", "Import failed or the page changed"))?;
            // Do not automatically reload and discard an in-progress form.
            return Ok(Response {
                message: tr(
                    "Cookie 已导入，刷新网页后生效。",
                    "Cookies imported. Reload the page to use them.",
                )
                .into(),
                extensions: vec![],
            });
        }
        Action::ListExtensions => "",
        Action::AddExtension => {
            let Some(path) = choose(
                &window,
                true,
                tr(
                    "选择已解压的 Manifest V3 扩展文件夹",
                    "Choose an unpacked Manifest V3 folder",
                ),
            )
            .await?
            else {
                return Ok(cancelled());
            };
            let unsupported = tr(
                "扩展无效或权限不受支持。仅支持指定站点的 Manifest V3 脚本、storage 和 alarms。",
                "Invalid extension. Use Manifest V3 scripts for explicit hosts, storage and alarms.",
            );
            let snapshot = tokio::task::spawn_blocking(move || extensions::review(&path))
                .await
                .ok()
                .flatten()
                .ok_or(unsupported)?;
            let name = &snapshot.extension.name;
            let grants = &snapshot.grants;
            let warning = if zh {
                format!("安装本地扩展「{name}」？\n\n权限及站点\n{grants}\n\n扩展可能读取或修改共享账户中匹配页面的数据，影响所有使用此账户的聊天和 Agent。仅安装你已审核的代码。重启 Bodhi 后生效。")
            } else {
                format!("Install local extension “{name}”?\n\nPermissions and sites\n{grants}\n\nThis may read or change matching pages in every chat and agent using this shared account. Only install code you have reviewed. Restart Bodhi to apply.")
            };
            if !confirm(&window, warning).await {
                return Ok(cancelled());
            }
            browser_cef::authorize(&window)?;
            browser_cef::page_url(&window, id).await?;
            let dir = root.clone();
            tokio::task::spawn_blocking(move || extensions::install(&dir, snapshot))
                .await
                .ok()
                .flatten()
                .ok_or(tr(
                    "安装失败，请检查是否已安装或已达数量上限。",
                    "Install failed. Check for a duplicate or the extension limit.",
                ))?;
            restart
        }
        Action::RemoveExtension => {
            let key = request.extension.ok_or("Missing extension")?;
            let extension = entries(&root)
                .await?
                .into_iter()
                .find(|e| e.id == key)
                .ok_or("Unknown extension")?;
            let warning = if zh {
                format!(
                    "从共享账户移除「{}」？重启 Bodhi 后完全停用。",
                    extension.name
                )
            } else {
                format!(
                    "Remove “{}” from the shared account? Restart Bodhi to fully disable it.",
                    extension.name
                )
            };
            if !confirm(&window, warning).await {
                return Ok(cancelled());
            }
            browser_cef::authorize(&window)?;
            browser_cef::page_url(&window, id).await?;
            let dir = root.clone();
            tokio::task::spawn_blocking(move || extensions::remove(&dir, &key))
                .await
                .ok()
                .flatten()
                .ok_or(tr("无法移除该扩展", "Cannot remove extension"))?;
            restart
        }
    };
    Ok(Response {
        message: message.into(),
        extensions: entries(&root).await?,
    })
}

// Only the isolated native E2E assembly supplies fixtures instead of the
// OS picker. Neither path-taking function is exposed as a Tauri command.
#[cfg(bodhi_cef_fixture)]
pub(crate) fn fixture_install(root: &Path, folder: &Path) -> bool {
    extensions::review(folder)
        .and_then(|snapshot| extensions::install(root, snapshot))
        .is_some()
}

#[cfg(bodhi_cef_fixture)]
pub(crate) fn fixture_read(file: &Path, url: &str) -> Option<Vec<serde_json::Value>> {
    let path = file.parent()?.canonicalize().ok()?.join(file.file_name()?);
    cookies::read(&path, &cookies::site(url)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_file_path_or_cookie_payload_in_webview_commands() {
        let request = json!({"action":"importCookies", "id":"sample"});
        assert!(serde_json::from_value::<Request>(request.clone()).is_ok());
        for key in ["path", "cookies", "profile", "raw", "directory"] {
            let mut invalid = request.clone();
            invalid[key] = json!("untrusted");
            assert!(serde_json::from_value::<Request>(invalid).is_err());
        }
        assert!(
            serde_json::from_value::<Request>(json!({"action":"exportCookies","id":"sample"}))
                .is_err()
        );
    }

    #[test]
    fn rejects_oversized_files_and_links() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let file = dir.join("cookie.json");
        std::fs::write(&file, b"[]").unwrap();
        assert!(read_regular(&file, 1).is_none());
        let alias = dir.join("linked");
        std::os::unix::fs::symlink(&file, &alias).unwrap();
        assert!(read_regular(&alias, 8).is_none());
        std::fs::hard_link(&file, dir.join("duplicate")).unwrap();
        assert!(read_regular(&file, 8).is_none());
        assert!(read_regular(&dir, 8).is_none());
    }
}
