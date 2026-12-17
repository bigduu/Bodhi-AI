//! Each connection owns its own page IDs. Dropping the connection retires
//! those views, including after a Bamboo restart or an interrupted creation.
use super::*;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{
        mpsc::{self, SyncSender},
        Arc, LazyLock, Mutex,
    },
    thread,
};
const LIMIT: usize = 16 * 1024 * 1024;
type CookieRequest = (String, oneshot::Sender<bool>);
static IMPORTS: LazyLock<Mutex<HashMap<u32, CookieRequest>>> = LazyLock::new(Default::default);
pub(super) fn register(n: u32, id: &str, reply: oneshot::Sender<bool>) {
    IMPORTS.lock().unwrap().insert(n, (id.into(), reply));
}
pub(super) fn remove(n: u32) {
    IMPORTS.lock().unwrap().remove(&n);
}
struct Owner {
    stream: UnixStream,
    out: SyncSender<Vec<u8>>,
}
impl Owner {
    fn send(&self, mut bytes: Vec<u8>) {
        bytes.push(b'\n');
        if bytes.len() > LIMIT || self.out.try_send(bytes).is_err() {
            let _ = self.stream.shutdown(Shutdown::Both);
        }
    }
}
static TABS: LazyLock<Mutex<HashMap<String, Arc<Owner>>>> = LazyLock::new(Default::default);
pub(super) extern "C" fn popup(key: *const c_char, data: *const u8, len: usize) {
    if data.is_null() || len > 8192 {
        return;
    }
    // Both buffers are borrowed for this synchronous native callback.
    let Ok(id) = unsafe { CStr::from_ptr(key) }.to_str() else {
        return;
    };
    let Ok(url) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(data, len) }) else {
        return;
    };
    if !reqwest::Url::parse(url).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https") && u.username().is_empty() && u.password().is_none()
    }) {
        return;
    }
    if let Some(owner) = TABS.lock().unwrap().get(id).cloned() {
        owner.send(
            json!({"op":"popup","id":id,"url":url,"userGesture":true})
                .to_string()
                .into_bytes(),
        );
    }
}

pub(super) extern "C" fn receive(key: *const c_char, data: *const u8, len: usize) {
    // The CEF observer lends these buffers only for this synchronous call.
    let Ok(id) = unsafe { CStr::from_ptr(key) }.to_str() else {
        return;
    };
    let owner = {
        let mut pages = TABS.lock().unwrap();
        if data.is_null() {
            pages.remove(id)
        } else {
            pages.get(id).cloned()
        }
    };
    let Some(owner) = owner else { return };
    if data.is_null() {
        owner.send(json!({"op":"closed","id":id}).to_string().into_bytes());
        return;
    }
    if len > LIMIT {
        let _ = owner.stream.shutdown(Shutdown::Both);
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
    // Parse only response IDs. Do not deserialize every streamed JPEG on the UI thread.
    #[derive(Deserialize)]
    struct Header {
        id: Option<u32>,
    }
    if let Ok(Header { id: Some(n) }) = serde_json::from_slice::<Header>(bytes) {
        if n >= RESERVED {
            let response: Value = serde_json::from_slice(bytes).unwrap_or(Value::Null);
            if n == RESERVED {
                if let Some(target) = response
                    .pointer("/result/targetInfo/targetId")
                    .and_then(Value::as_str)
                {
                    owner.send(
                        json!({"op":"created","id":id,"target":target})
                            .to_string()
                            .into_bytes(),
                    );
                } else {
                    owner.send(json!({"op":"error","id":id}).to_string().into_bytes());
                }
            } else if let Some((page, tx)) = IMPORTS.lock().unwrap().remove(&n) {
                let _ = tx.send(
                    page == id && response["result"].is_object() && response.get("error").is_none(),
                );
            }
            return;
        }
    }
    let mut record = format!(r#"{{"op":"cdp","id":"{id}","message":"#).into_bytes();
    record.extend_from_slice(bytes);
    record.push(b'}');
    owner.send(record)
}
fn line(reader: &mut BufReader<UnixStream>, max: usize) -> Option<Value> {
    let mut bytes = Vec::new();
    reader.take(max as u64).read_until(b'\n', &mut bytes).ok()?;
    if bytes.last() != Some(&b'\n') {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}
fn dispatch<R: Runtime>(
    app: &tauri::AppHandle<R>,
    owner: &Arc<Owner>,
    contexts: &mut HashMap<String, CString>,
    record: Value,
) -> Option<()> {
    let id = record["id"].as_str()?.to_owned();
    let key = view_id(&id).ok()?;
    let op = record["op"].as_str()?;
    if op == "release" {
        if let Some(group) = contexts.remove(&id) {
            app.run_on_main_thread(move || unsafe { bodhi_release(group.as_ptr()) })
                .ok()?;
        }
        return Some(());
    }
    let mut group = CString::default();
    if op == "create" {
        let tag = record["context"].as_str()?;
        if tag != "shared" {
            if !valid(tag) || (!contexts.contains_key(tag) && contexts.len() >= 16) {
                return None;
            }
            // Never accept a Host-supplied key as a cross-connection identity.
            group = contexts
                .entry(tag.to_owned())
                .or_insert_with(|| CString::new(Uuid::new_v4().simple().to_string()).unwrap())
                .clone();
        }
    }
    {
        let mut pages = TABS.lock().ok()?;
        if op == "create" {
            if pages.len() >= 32 || pages.contains_key(&id) {
                return None;
            }
            pages.insert(id.clone(), owner.clone());
        } else if !pages
            .get(&id)
            .is_some_and(|entry| Arc::ptr_eq(entry, owner))
        {
            // A trailing frame ack may cross a close. Never route it to a
            // different owner or tear down other live pages on the socket.
            owner.send(json!({"op":"closed","id":id}).to_string().into_bytes());
            return Some(());
        }
    }
    let (tx, rx) = mpsc::channel();
    let handle = app.clone();
    let create = op == "create";
    let close = op == "close";
    let message = if create || close {
        Vec::new()
    } else {
        if op != "cdp" || record["message"]["id"].as_u64()? >= RESERVED as u64 {
            return None;
        }
        serde_json::to_vec(&record["message"]).ok()?
    };
    app.run_on_main_thread(move || {
        let ok = if create {
            initialize(&handle) && unsafe { bodhi_create(key.as_ptr(), group.as_ptr()) }
        } else if close {
            unsafe { bodhi_close(key.as_ptr()) };
            true
        } else {
            unsafe { bodhi_send(key.as_ptr(), message.as_ptr(), message.len()) }
        };
        let _ = tx.send(ok);
    })
    .ok()?;
    if !rx.recv_timeout(Duration::from_secs(15)).ok()? {
        if create {
            TABS.lock().ok()?.remove(&id);
        }
        owner.send(json!({"op":"error","id":id}).to_string().into_bytes());
    }
    Some(())
}
fn serve<R: Runtime>(app: tauri::AppHandle<R>, stream: UnixStream) -> Option<()> {
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let hello = line(&mut reader, 1024)?;
    if hello["op"] != "hello" || hello["token"].as_str()? != ENDPOINT.get()?.token {
        return None;
    }
    let endpoint = ENDPOINT.get()?;
    if let Err(err) = endpoint.storage.admit(&endpoint.root, &hello["storage"]) {
        log::warn!("CEF profile admission refused: {err}");
        return None;
    }
    stream.set_read_timeout(None).ok()?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .ok()?;
    let mut writer = stream.try_clone().ok()?;
    writer
        .write_all(b"{\"op\":\"ready\",\"contexts\":true}\n")
        .ok()?;
    let (out, rx) = mpsc::sync_channel::<Vec<u8>>(64);
    let owner = Arc::new(Owner { stream, out });
    thread::spawn(move || {
        while let Ok(bytes) = rx.recv() {
            if writer.write_all(&bytes).is_err() {
                let _ = writer.shutdown(Shutdown::Both);
                break;
            }
        }
    });
    let mut contexts = HashMap::new();
    while let Some(msg) = line(&mut reader, LIMIT) {
        if dispatch(&app, &owner, &mut contexts, msg).is_none() {
            break;
        }
    }
    let _ = owner.stream.shutdown(Shutdown::Both);
    let mut keys = Vec::new();
    TABS.lock().ok()?.retain(|id, entry| {
        if !Arc::ptr_eq(entry, &owner) {
            return true;
        }
        keys.push(id.clone());
        false
    });
    let _ = app.run_on_main_thread(move || {
        for group in contexts.into_values() {
            unsafe { bodhi_release(group.as_ptr()) }
        }
        for id in keys {
            if let Ok(key) = view_id(&id) {
                unsafe { bodhi_close(key.as_ptr()) }
            }
        }
    });
    Some(())
}
pub(super) fn listen<R: Runtime>(app: tauri::AppHandle<R>, listener: UnixListener) {
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let app = app.clone();
            thread::spawn(move || {
                serve(app, stream);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_requires_bounded_newline_terminated_records() {
        let (mut writer, reader) = UnixStream::pair().unwrap();
        writer.write_all(b"{}\n{}\n{}").unwrap();
        writer.shutdown(Shutdown::Write).unwrap();
        let mut input = BufReader::new(reader);
        assert_eq!(line(&mut input, 3), Some(json!({})));
        assert_eq!(line(&mut input, 2), None);
        assert_eq!(line(&mut input, 3), None);
        assert_eq!(line(&mut input, 3), None);
    }

    #[test]
    fn cookie_reply_is_page_scoped_and_never_forwarded() {
        let (stream, _peer) = UnixStream::pair().unwrap();
        let (out, rx) = mpsc::sync_channel(4);
        let key = CString::new("a".repeat(32)).unwrap();
        let id = key.to_str().unwrap();
        TABS.lock()
            .unwrap()
            .insert(id.to_owned(), Arc::new(Owner { stream, out }));
        let n = RESERVED + 42;
        for (reply_page, expected) in [(id, true), ("another-page", false)] {
            let (tx, mut reply) = oneshot::channel();
            register(n, reply_page, tx);
            let bytes = json!({"id":n,"result":{}}).to_string();
            receive(key.as_ptr(), bytes.as_ptr(), bytes.len());
            assert_eq!(reply.try_recv(), Ok(expected));
            assert!(rx.try_recv().is_err());
        }
        receive(key.as_ptr(), std::ptr::null(), 0);
        let record: Value = serde_json::from_slice(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(record, json!({"op":"closed","id":id}));
        assert!(!TABS.lock().unwrap().contains_key(id));
    }
}
