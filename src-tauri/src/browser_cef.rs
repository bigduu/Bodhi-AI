//! A native view is created by one authenticated Bamboo host. Lotus may only
//! position it or ask for a user-mediated profile operation, never issue CDP.
mod storage;
mod transport;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    ffi::{c_char, c_void, CStr, CString},
    fs,
    io::Read,
    os::unix::{fs::PermissionsExt, net::UnixListener},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicU32, Ordering},
        OnceLock,
    },
    time::Duration,
};
use tauri::{App, Manager, Runtime, WebviewWindow};
use tokio::sync::oneshot;
use uuid::Uuid;

const RESERVED: u32 = 2_000_000_000;
type Callback = extern "C" fn(*const c_char, *const u8, usize);
extern "C" {
    fn bodhi_start(
        view: *mut c_void,
        root: *const c_char,
        extensions: *const c_char,
        callback: Callback,
        open_popup: Callback,
    ) -> bool;
    fn bodhi_create(id: *const c_char, context: *const c_char) -> bool;
    fn bodhi_release(context: *const c_char);
    fn bodhi_send(id: *const c_char, data: *const u8, len: usize) -> bool;
    fn bodhi_close(id: *const c_char);
    fn bodhi_position(id: *const c_char, rect: *const f64) -> bool;
    fn bodhi_url(id: *const c_char) -> *const c_char;
    fn bodhi_stop() -> bool;
}
struct Endpoint {
    storage: storage::Storage,
    root: PathBuf,
    directory: tempfile::TempDir,
    token: String,
}
static ENDPOINT: OnceLock<Endpoint> = OnceLock::new();
static STARTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static INITIALIZED: OnceLock<bool> = OnceLock::new();

pub(crate) fn root() -> Option<PathBuf> {
    ENDPOINT.get().map(|v| v.root.clone())
}
pub(crate) fn install<R: Runtime>(app: &App<R>, state: &Path) -> std::io::Result<()> {
    let root = state.join("BodhiCEF");
    if state.file_name().is_some_and(|s| s == ".bodhi-kernel") {
        if let Some(data) = state.parent() {
            if let Err(e) = storage::recover(data) {
                log::warn!("Keeping CEF writer protection: {e}");
            }
        }
    }
    #[cfg(not(bodhi_cef_fixture))]
    if state.file_name().is_some_and(|s| s == ".bodhi-kernel") {
        use tauri_plugin_fs::FsExt;
        app.fs_scope()
            .forbid_directory(state.with_file_name("browser-storage-v1"), true)
            .map_err(std::io::Error::other)?;
    }
    crate::bamboo_profile::create_directory(&root)?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    let directory = tempfile::Builder::new()
        .prefix("bodhi-view-")
        .tempdir_in("/tmp")?;
    fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))?;
    let listener = UnixListener::bind(directory.path().join("host"))?;
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    ENDPOINT
        .set(Endpoint {
            root,
            storage: storage::Storage::default(),
            directory,
            token,
        })
        .map_err(|_| std::io::Error::other("CEF already installed"))?;
    transport::listen(app.handle().clone(), listener);
    Ok(())
}

// Only an explicitly compatible managed pair can consume this private channel.
pub(crate) fn provision(command: &mut Command, host: &Path) -> bool {
    let Some(endpoint) = ENDPOINT.get() else {
        return false;
    };
    let mut header = [0u8; 256];
    if fs::File::open(host)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_err()
        || !header
            .split(|b| *b == b'\n')
            .take(6)
            .any(|line| line == b"// BAMBOO_BROWSER_CEF_V1")
    {
        return false;
    }
    let Ok(mut probe) = Command::new(command.get_program())
        .arg("--managed-browser-cef-protocol")
        .env_remove("BODHI_CEF_SOCKET")
        .env_remove("BODHI_CEF_TOKEN")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match probe.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            _ => {
                let _ = probe.kill();
                let _ = probe.wait();
                return false;
            }
        }
    }
    let Ok(output) = probe.wait_with_output() else {
        return false;
    };
    if output.status.success() && output.stdout == b"1\n" {
        command
            .env("BODHI_CEF_SOCKET", endpoint.directory.path().join("host"))
            .env("BODHI_CEF_TOKEN", &endpoint.token);
        return true;
    }
    false
}

fn initialize<R: Runtime>(app: &tauri::AppHandle<R>) -> bool {
    let Some(endpoint) = ENDPOINT.get() else {
        return false;
    };
    let Ok(cache) = endpoint.storage.cache() else {
        return false;
    };
    *INITIALIZED.get_or_init(|| {
        let Some(root) = root() else { return false };
        let Some(view) = app
            .get_webview_window("main")
            .and_then(|w| w.ns_view().ok())
        else {
            return false;
        };
        let paths = crate::browser_manage::extension_paths(&root)
            .into_iter()
            .filter_map(|p| p.to_str().filter(|s| !s.contains(',')).map(str::to_owned))
            .collect::<Vec<_>>();
        let Some(path) = cache.to_str().and_then(|s| CString::new(s).ok()) else {
            return false;
        };
        let Ok(paths) = CString::new(paths.join(",")) else {
            return false;
        };
        // AppKit main queue, container is borrowed. CEF keeps only a weak reference.
        STARTING.store(true, Ordering::Release);
        let started = unsafe {
            bodhi_start(
                view,
                path.as_ptr(),
                paths.as_ptr(),
                transport::receive,
                transport::popup,
            )
        };
        STARTING.store(false, Ordering::Release);
        started
    })
}
pub(crate) fn stop() {
    static EXIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if EXIT.swap(true, Ordering::AcqRel) {
        return;
    }
    // The Node launch fence covers only its own process group. This desktop
    // owns the CEF writer across Host restarts and confirms its exit separately.
    let stopped = match INITIALIZED.get() {
        Some(true) => unsafe { bodhi_stop() },
        Some(false) => true,
        // AppKit can re-enter the exit handler while CefInitialize is running.
        None => !STARTING.load(Ordering::Acquire),
    };
    if let Some(endpoint) = ENDPOINT.get() {
        endpoint.storage.finish_shutdown(stopped);
        if !stopped {
            log::warn!("CEF shutdown unconfirmed, retaining profile locks until process exit");
        }
        let _ = fs::remove_file(endpoint.directory.path().join("host"));
        let _ = fs::remove_dir(endpoint.directory.path());
    }
}
fn valid(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn view_id(id: &str) -> Result<CString, String> {
    if !valid(id) {
        return Err("Invalid native page".into());
    }
    CString::new(id).map_err(|_| "Invalid page".into())
}

pub(crate) fn authorize(window: &WebviewWindow) -> Result<(), String> {
    let url = crate::bamboo_update_page::webview_url(window).ok_or("No desktop page")?;
    if window.label() == "main"
        && url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port_or_known_default() == Some(crate::web_service_port())
        && matches!(url.path(), "/" | "/index.html")
    {
        Ok(())
    } else {
        Err("Only the managed Lotus window can access the browser".into())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Surface {
    id: String,
    action: String,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default)]
    width: f64,
    #[serde(default)]
    height: f64,
    #[serde(default)]
    window_width: f64,
    #[serde(default)]
    window_height: f64,
}
impl Surface {
    fn rect(&self) -> Result<Option<[f64; 6]>, String> {
        if self.action == "hide" {
            return Ok(None);
        }
        let values = [
            self.x,
            self.y,
            self.width,
            self.height,
            self.window_width,
            self.window_height,
        ];
        if self.action != "show"
            || !values
                .iter()
                .all(|v| v.is_finite() && *v >= 0. && *v <= 32768.)
            || self.width < 1.
            || self.height < 1.
            || self.window_width < 1.
            || self.window_height < 1.
            || self.x + self.width > self.window_width + 1.
            || self.y + self.height > self.window_height + 1.
        {
            return Err("Invalid native viewport".into());
        }
        Ok(Some(values))
    }
}
async fn main<T: Send + 'static>(
    window: &WebviewWindow,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = oneshot::channel();
    window
        .run_on_main_thread(move || {
            let _ = tx.send(f());
        })
        .map_err(|_| "Desktop closed")?;
    rx.await.map_err(|_| "Desktop closed".into())
}
#[tauri::command]
pub(crate) async fn browser_surface(
    window: WebviewWindow,
    request: Surface,
) -> Result<bool, String> {
    authorize(&window)?;
    let key = view_id(&request.id)?;
    let rect = request.rect()?;
    main(&window, move || unsafe {
        bodhi_position(
            key.as_ptr(),
            rect.as_ref().map_or(std::ptr::null(), |r| r.as_ptr()),
        )
    })
    .await
}
fn read_url(key: &CStr) -> Result<String, String> {
    let url = unsafe { bodhi_url(key.as_ptr()) };
    if url.is_null() {
        return Err("Page no longer open".into());
    }
    Ok(unsafe { CStr::from_ptr(url) }
        .to_string_lossy()
        .into_owned())
}
pub(crate) async fn page_url(window: &WebviewWindow, id: &str) -> Result<String, String> {
    let key = view_id(id)?;
    main(window, move || read_url(&key)).await?
}
pub(crate) async fn set_cookies(
    window: &WebviewWindow,
    id: &str,
    url: &str,
    cookies: Vec<Value>,
) -> Result<(), String> {
    static NEXT: AtomicU32 = AtomicU32::new(RESERVED + 1);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let key = view_id(id)?;
    let expected = url.to_owned();
    let packet = serde_json::to_vec(
        &json!({"id":seq,"method":"Network.setCookies","params":{"cookies":cookies}}),
    )
    .map_err(|_| "Invalid cookies")?;
    let (tx, rx) = oneshot::channel();
    let accepted = main(window, move || {
        if read_url(&key).as_ref() != Ok(&expected) {
            return false;
        }
        transport::register(seq, key.to_str().unwrap(), tx);
        unsafe { bodhi_send(key.as_ptr(), packet.as_ptr(), packet.len()) }
    })
    .await?;
    let ok = accepted
        && matches!(
            tokio::time::timeout(Duration::from_secs(8), rx).await,
            Ok(Ok(true))
        );
    transport::remove(seq);
    if ok {
        Ok(())
    } else {
        Err("Cookie import could not be confirmed".into())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn constrain_view() {
        let mut v:Surface=serde_json::from_value(json!({"action":"show","id":"a".repeat(32),"x":0,"y":80,"width":400,"height":500,"windowWidth":400,"windowHeight":580})).unwrap();
        assert!(v.rect().is_ok());
        v.x = 3.;
        assert!(v.rect().is_err());
        v.action = "hide".into();
        assert_eq!(v.rect().unwrap(), None);
        assert!(!valid("../slot"));
        assert!(valid(&v.id));
    }
}
#[cfg(bodhi_cef_fixture)]
pub(crate) fn fixture_command(cmd: &mut Command) {
    let endpoint = ENDPOINT.get().unwrap();
    cmd.env("BODHI_CEF_SOCKET", endpoint.directory.path().join("host"))
        .env("BODHI_CEF_TOKEN", &endpoint.token);
}

pub(crate) fn plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("bodhi-browser")
        .invoke_handler(tauri::generate_handler![
            browser_surface,
            crate::browser_manage::browser_manage
        ])
        .build()
}
