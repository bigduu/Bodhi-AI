//! A deliberately narrow interchange format. Only JSON selected by the user;
//! no browser database access, cookie enumeration, or export to the WebView.
use super::read_regular;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashSet, path::Path};
use tauri::Url;

const MAX_FILE: usize = 512 * 1024;
const MAX_COOKIES: usize = 180;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cookie {
    name: String,
    value: String,
    domain: Option<String>,
    url: Option<String>,
    path: Option<String>,
    secure: Option<bool>,
    http_only: Option<bool>,
    host_only: Option<bool>,
    same_site: Option<String>,
    #[serde(alias = "expirationDate")]
    expires: Option<f64>,
    session: Option<bool>,
    // Common extension metadata. Never use a foreign cookie store ID.
    #[serde(rename = "storeId")]
    _store_id: Option<String>,
    #[serde(rename = "id")]
    _id: Option<u64>,
}

pub(super) fn site(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !url.username().is_empty()
        || url.password().is_some()
        || url.host_str()?.ends_with('.')
        || !(url.scheme() == "https" || (local && url.scheme() == "http"))
    {
        return None;
    }
    Some(url)
}

fn parameter(c: Cookie, target: &Url, now: f64) -> Option<Value> {
    let host = target.host_str()?;
    if c.host_only == Some(false) || (c.domain.is_none() && c.url.is_none()) {
        return None;
    }
    if let Some(domain) = c.domain {
        if !domain.eq_ignore_ascii_case(host) {
            return None;
        }
    }
    if let Some(url) = c.url {
        if site(&url)?.origin() != target.origin() {
            return None;
        }
    }
    let path = c.path.as_deref().unwrap_or("/");
    let secure = c.secure.unwrap_or(target.scheme() == "https");
    let http_only = c.http_only.unwrap_or(false);
    if c.name.is_empty()
        || c.name.len() + c.value.len() > 4096
        || !c
            .name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        || !c
            .value
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b"\";,\\".contains(&b))
        || !path.starts_with('/')
        || path.len() > 1024
        || !path.bytes().all(|b| b.is_ascii_graphic() && b != b';')
        || (secure && target.scheme() != "https")
        || (c.name.starts_with("__Host-") && (path != "/" || !secure))
        || (c.name.starts_with("__Secure-") && !secure)
        || ((c.name.starts_with("__Http-") || c.name.starts_with("__Host-Http-"))
            && (!secure || !http_only))
    {
        return None;
    }
    // Omitting domain forces a host-only cookie. The current page's path,
    // query, credentials and fragment never enter the network parameter.
    let mut parameter = json!({
        "name": c.name, "value": c.value, "url": format!("{}/", target.origin().ascii_serialization()),
        "path": path, "secure": secure, "httpOnly": http_only,
    });
    match c
        .same_site
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("strict") => parameter["sameSite"] = json!("Strict"),
        Some("lax") => parameter["sameSite"] = json!("Lax"),
        Some("none" | "no_restriction") if secure => parameter["sameSite"] = json!("None"),
        None | Some("unspecified") => {}
        _ => return None,
    }
    match c.expires {
        None | Some(-1.0) if c.session != Some(false) => {}
        Some(seconds)
            if c.session != Some(true) && seconds > now && seconds <= 253_402_300_799.0 =>
        {
            parameter["expires"] = json!(seconds);
        }
        _ => return None,
    }
    Some(parameter)
}

pub(super) fn read(path: &Path, target: &Url) -> Option<Vec<Value>> {
    let raw = read_regular(path, MAX_FILE)?;
    let input: Vec<Cookie> = serde_json::from_slice(&raw).ok()?;
    if input.is_empty() || input.len() > MAX_COOKIES {
        return None;
    }
    let mut keys = HashSet::new();
    let now = chrono::Utc::now().timestamp() as f64;
    input
        .into_iter()
        .map(|cookie| {
            let key = (
                cookie.name.clone(),
                cookie.path.clone().unwrap_or_else(|| "/".into()),
            );
            if !keys.insert(key) {
                return None;
            }
            parameter(cookie, target, now)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn import(data: Value) -> Option<Vec<Value>> {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().canonicalize().unwrap().join("sample.json");
        std::fs::write(&file, data.to_string()).unwrap();
        read(
            &file,
            &site("https://demo.test/private?query=omitted").unwrap(),
        )
    }

    #[test]
    fn imports_exact_site_and_keeps_attributes() {
        let data = json!([{"name":"sample", "value":"123", "domain":"demo.test", "path":"/work",
            "httpOnly":true, "sameSite":"lax", "expirationDate":4102444800u64},
            {"name":"second", "value":"", "url":"https://demo.test/", "expires":-1}]);
        let out = import(data).unwrap();
        assert_eq!(
            out[0],
            json!({"name":"sample", "value":"123", "url":"https://demo.test/",
            "path":"/work", "httpOnly":true, "secure":true, "sameSite":"Lax", "expires":4102444800.0})
        );
        assert!(out[1].get("expires").is_none());
        assert!(site("http://demo.test").is_none());
        assert!(site("http://127.0.0.1:6789").is_some());
        assert!(site("https://name@demo.test").is_none());
    }

    #[test]
    fn rejects_entire_ambiguous_or_mixed_site_batch() {
        let valid = json!({"name":"sample","value":"abc","domain":"demo.test"});
        for invalid in [
            json!({"domain":".demo.test"}),
            json!({"domain":"sub.demo.test"}),
            json!({"domain":"other.test"}),
            json!({"domain":null}),
            json!({"hostOnly":false}),
            json!({"url":"https://demo.test:8080"}),
            json!({"url":"https://other.test"}),
            json!({"expires":1}),
            json!({"value":"abc;bad"}),
            json!({"sameSite":"None","secure":false}),
            json!({"name":"__Host-abc","path":"/foo"}),
            json!({"partitionKey":"unknown"}),
        ] {
            let mut bad = valid.clone();
            bad["name"] = json!("other");
            bad.as_object_mut()
                .unwrap()
                .extend(invalid.as_object().unwrap().clone());
            assert!(import(json!([valid, bad])).is_none());
        }
        assert!(import(json!([valid, valid])).is_none());
        assert!(import(json!([])).is_none());
    }
}
