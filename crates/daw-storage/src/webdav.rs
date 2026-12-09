// SPDX-License-Identifier: AGPL-3.0-or-later

//! WebDAV adapter over an injected synchronous transport.
//!
//! The adapter owns path canonicalization, conditional-write mapping and
//! status-code normalization.  It deliberately does not implement HTTP,
//! authentication or TLS: those belong to the browser / Go gateway boundary.
//! A transport implementation only has to turn a `DavRequest` into a
//! `DavResponse`.

use std::cell::RefCell;
use std::collections::BTreeMap;

use crate::{etag_for, StorageError, StorageProvider, WebDavPath};

/// A transport-neutral WebDAV request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DavRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

impl DavRequest {
    #[must_use]
    pub fn new(method: &str, path: impl Into<String>) -> Self {
        Self {
            method: method.to_string(),
            path: path.into(),
            headers: Vec::new(),
            body: None,
        }
    }

    #[must_use]
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    #[must_use]
    pub fn with_body(mut self, body: Vec<u8>) -> Self {
        self.body = Some(body);
        self
    }

    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// A transport-neutral WebDAV response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DavResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl DavResponse {
    #[must_use]
    pub fn new(status: u16) -> Self {
        Self {
            status,
            headers: BTreeMap::new(),
            body: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.insert(name.to_string(), value.to_string());
        self
    }

    #[must_use]
    pub fn with_body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }

    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Synchronous transport used by `WebDavStorage`.
pub trait DavTransport {
    fn request(&mut self, request: DavRequest) -> Result<DavResponse, StorageError>;
}

/// WebDAV-backed storage with strong local ETags and conditional writes.
pub struct WebDavStorage {
    transport: RefCell<Box<dyn DavTransport>>,
    base: String,
}

impl WebDavStorage {
    /// Binds a transport to a WebDAV collection root.
    pub fn new(transport: Box<dyn DavTransport>, base: &str) -> Result<Self, StorageError> {
        let base = base.trim().trim_end_matches('/');
        if base.is_empty() {
            return Err(StorageError::InvalidPath(base.to_string()));
        }
        Ok(Self {
            transport: RefCell::new(transport),
            base: base.to_string(),
        })
    }

    #[must_use]
    pub fn base(&self) -> &str {
        &self.base
    }

    fn full_path(&self, path: &str) -> Result<String, StorageError> {
        let relative = path.trim_matches('/');
        if relative.is_empty() {
            return Err(StorageError::InvalidPath(path.to_string()));
        }
        Ok(WebDavPath::parse(&self.base, relative)?.into_string())
    }

    fn send(&self, request: DavRequest) -> Result<DavResponse, StorageError> {
        self.transport.borrow_mut().request(request)
    }

    fn backend(method: &str, path: &str, status: u16) -> StorageError {
        StorageError::Backend(format!("{method} {path}: {status}"))
    }
}

impl StorageProvider for WebDavStorage {
    fn get(&self, path: &str) -> Result<Option<Vec<u8>>, StorageError> {
        // `get` is part of the immutable trait signature but the transport is
        // stateful; use interior-free access by keeping the request local.
        let full = self.full_path(path)?;
        let response = self.send(DavRequest::new("GET", full))?;
        match response.status {
            200..=299 => Ok(Some(response.body)),
            404 => Ok(None),
            status => Err(Self::backend("GET", path, status)),
        }
    }

    fn put(
        &mut self,
        path: &str,
        bytes: &[u8],
        if_match: Option<&str>,
    ) -> Result<String, StorageError> {
        let full = self.full_path(path)?;
        let mut request = DavRequest::new("PUT", full).with_body(bytes.to_vec());
        if let Some(expected) = if_match {
            request = request.with_header("If-Match", expected);
        }
        let response = self.send(request)?;
        match response.status {
            200..=204 => Ok(etag_for(bytes)),
            412 => Err(StorageError::PreconditionFailed),
            status => Err(Self::backend("PUT", path, status)),
        }
    }

    fn put_if_absent(&mut self, path: &str, bytes: &[u8]) -> Result<String, StorageError> {
        let full = self.full_path(path)?;
        let request = DavRequest::new("PUT", full)
            .with_header("If-None-Match", "*")
            .with_body(bytes.to_vec());
        let response = self.send(request)?;
        match response.status {
            200..=204 => Ok(etag_for(bytes)),
            412 => match self.get(path)? {
                Some(existing) if existing == bytes => Ok(etag_for(bytes)),
                _ => Err(StorageError::PreconditionFailed),
            },
            status => Err(Self::backend("PUT", path, status)),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<String>, StorageError> {
        let relative = path.trim_matches('/');
        let request_path = if relative.is_empty() {
            self.base.clone()
        } else {
            self.full_path(relative)?
        };
        let response = self.send(
            DavRequest::new("PROPFIND", request_path.clone())
                .with_header("Depth", "1")
                .with_header("Content-Type", "application/xml")
                .with_body(
                    br#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:"><d:prop><d:getetag/></d:prop></d:propfind>"#
                        .to_vec(),
                ),
        )?;
        if !(200..=299).contains(&response.status) {
            return Err(Self::backend("PROPFIND", path, response.status));
        }
        let text = String::from_utf8_lossy(&response.body);
        let mut out = Vec::new();
        for href in extract_hrefs(&text) {
            let href = normalize_href(&href);
            let absolute = if href.starts_with('/') {
                href
            } else {
                format!("{request_path}/{href}")
            };
            let Some(remainder) = absolute.strip_prefix(&request_path) else {
                continue;
            };
            let remainder = remainder.trim_start_matches('/');
            if remainder.is_empty() {
                continue;
            }
            let key = if relative.is_empty() {
                remainder.to_string()
            } else {
                format!("{relative}/{remainder}")
            };
            out.push(key);
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    fn delete(&mut self, path: &str) -> Result<(), StorageError> {
        let full = self.full_path(path)?;
        let response = self.send(DavRequest::new("DELETE", full))?;
        match response.status {
            200..=299 | 404 => Ok(()),
            status => Err(Self::backend("DELETE", path, status)),
        }
    }

    fn delete_if_match(&mut self, path: &str, if_match: &str) -> Result<(), StorageError> {
        let full = self.full_path(path)?;
        let request = DavRequest::new("DELETE", full).with_header("If-Match", if_match);
        let response = self.send(request)?;
        match response.status {
            200..=299 | 404 => Ok(()),
            412 => match self.get(path)? {
                None => Ok(()),
                Some(_) => Err(StorageError::PreconditionFailed),
            },
            status => Err(Self::backend("DELETE", path, status)),
        }
    }
}

fn extract_hrefs(xml: &str) -> Vec<String> {
    let lower = xml.to_ascii_lowercase();
    let mut values = Vec::new();
    for (open, close) in [("<d:href", "</d:href>"), ("<href", "</href>")] {
        let mut search = 0;
        while let Some(start) = lower[search..].find(open) {
            let start = search + start;
            let Some(tag_end) = lower[start..].find('>') else {
                break;
            };
            let content_start = start + tag_end + 1;
            let Some(close_at) = lower[content_start..].find(close) else {
                break;
            };
            values.push(xml[content_start..content_start + close_at].to_string());
            search = content_start + close_at + close.len();
        }
    }
    values
}

fn normalize_href(href: &str) -> String {
    let href = href
        .trim()
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&apos;", "'");
    let href = match href.find(['?', '#']) {
        Some(index) => &href[..index],
        None => href.as_str(),
    };
    let path = if let Some(rest) = href.strip_prefix("https://") {
        rest.find('/').map_or("/", |index| &rest[index..])
    } else if let Some(rest) = href.strip_prefix("http://") {
        rest.find('/').map_or("/", |index| &rest[index..])
    } else {
        href
    };
    percent_decode(path)
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                out.push((high << 4) | low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    #[derive(Default)]
    struct FakeDav {
        files: BTreeMap<String, Vec<u8>>,
        requests: Vec<DavRequest>,
        forced_status: Option<u16>,
        propfind_body: Option<String>,
    }

    impl DavTransport for FakeDav {
        fn request(&mut self, request: DavRequest) -> Result<DavResponse, StorageError> {
            self.requests.push(request.clone());
            if let Some(status) = self.forced_status {
                return Ok(DavResponse::new(status));
            }
            let path = request.path.clone();
            match request.method.as_str() {
                "GET" => match self.files.get(&path) {
                    Some(bytes) => Ok(DavResponse::new(200).with_body(bytes.clone())),
                    None => Ok(DavResponse::new(404)),
                },
                "PUT" => {
                    if request.header("If-None-Match") == Some("*")
                        && self.files.contains_key(&path)
                    {
                        return Ok(DavResponse::new(412));
                    }
                    if let Some(expected) = request.header("If-Match") {
                        match self.files.get(&path) {
                            Some(existing) if etag_for(existing) == expected => {}
                            _ => return Ok(DavResponse::new(412)),
                        }
                    }
                    self.files
                        .insert(path, request.body.clone().unwrap_or_default());
                    Ok(DavResponse::new(201))
                }
                "PROPFIND" => {
                    if let Some(body) = &self.propfind_body {
                        return Ok(DavResponse::new(207).with_body(body.clone().into_bytes()));
                    }
                    let prefix = if path.ends_with('/') {
                        path.clone()
                    } else {
                        format!("{path}/")
                    };
                    let mut body = String::from("<d:multistatus>");
                    for key in self.files.keys() {
                        if key.starts_with(&prefix) {
                            body.push_str(&format!(
                                "<d:response><d:href>{key}</d:href></d:response>"
                            ));
                        }
                    }
                    body.push_str("</d:multistatus>");
                    Ok(DavResponse::new(207).with_body(body.into_bytes()))
                }
                "DELETE" => {
                    if let Some(expected) = request.header("If-Match") {
                        match self.files.get(&path) {
                            Some(existing) if etag_for(existing) == expected => {}
                            Some(_) => return Ok(DavResponse::new(412)),
                            None => return Ok(DavResponse::new(404)),
                        }
                    }
                    if self.files.remove(&path).is_some() {
                        Ok(DavResponse::new(204))
                    } else {
                        Ok(DavResponse::new(404))
                    }
                }
                _ => Ok(DavResponse::new(405)),
            }
        }
    }

    struct SharedDav(Rc<RefCell<FakeDav>>);

    impl DavTransport for SharedDav {
        fn request(&mut self, request: DavRequest) -> Result<DavResponse, StorageError> {
            self.0.borrow_mut().request(request)
        }
    }

    fn storage() -> (WebDavStorage, Rc<RefCell<FakeDav>>) {
        let fake = Rc::new(RefCell::new(FakeDav::default()));
        let storage = WebDavStorage::new(Box::new(SharedDav(fake.clone())), "/dav/root").unwrap();
        (storage, fake)
    }

    #[test]
    fn webdav_put_if_absent_is_idempotent() {
        let (mut storage, fake) = storage();
        let first = storage.put_if_absent("projects/p/x", b"same").unwrap();
        assert_eq!(
            storage.put_if_absent("projects/p/x", b"same").unwrap(),
            first
        );
        assert!(matches!(
            storage.put_if_absent("projects/p/x", b"other"),
            Err(StorageError::PreconditionFailed)
        ));
        assert_eq!(
            fake.borrow().files.get("/dav/root/projects/p/x"),
            Some(&b"same".to_vec())
        );
    }

    #[test]
    fn webdav_if_match_rejects_stale_writers() {
        let (mut storage, _) = storage();
        let first = storage.put("projects/p/x", b"one", None).unwrap();
        assert!(matches!(
            storage.put("projects/p/x", b"two", Some("\"sha256:nope\"")),
            Err(StorageError::PreconditionFailed)
        ));
        let second = storage.put("projects/p/x", b"two", Some(&first)).unwrap();
        assert_ne!(first, second);
        assert_eq!(storage.get("projects/p/x").unwrap(), Some(b"two".to_vec()));
    }

    #[test]
    fn webdav_list_returns_relative_paths() {
        let (storage, fake) = {
            let (storage, fake) = storage();
            fake.borrow_mut().files.insert(
                "/dav/root/projects/p/.dawol/collab/updates/a.crdt".into(),
                b"a".to_vec(),
            );
            fake.borrow_mut().files.insert(
                "/dav/root/projects/p/.dawol/collab/updates/b.crdt".into(),
                b"b".to_vec(),
            );
            (storage, fake)
        };
        assert_eq!(
            storage.list("projects/p/.dawol/collab/updates").unwrap(),
            vec![
                "projects/p/.dawol/collab/updates/a.crdt".to_string(),
                "projects/p/.dawol/collab/updates/b.crdt".to_string()
            ]
        );
        assert_eq!(fake.borrow().requests.len(), 1);
    }

    #[test]
    fn webdav_delete_missing_is_success() {
        let (mut storage, _) = storage();
        storage.delete("projects/p/missing").unwrap();
        storage.put("projects/p/x", b"one", None).unwrap();
        storage.delete("projects/p/x").unwrap();
        assert_eq!(storage.get("projects/p/x").unwrap(), None);
    }

    #[test]
    fn webdav_delete_if_match_rejects_stale_and_is_idempotent() {
        let (mut storage, _) = storage();
        let first = storage.put("projects/p/x", b"one", None).unwrap();
        assert!(matches!(
            storage.delete_if_match("projects/p/x", "\"sha256:nope\""),
            Err(StorageError::PreconditionFailed)
        ));
        assert_eq!(storage.get("projects/p/x").unwrap(), Some(b"one".to_vec()));

        storage.delete_if_match("projects/p/x", &first).unwrap();
        assert_eq!(storage.get("projects/p/x").unwrap(), None);
        // A repeated release with the old ETag stays a no-op.
        storage.delete_if_match("projects/p/x", &first).unwrap();
    }

    #[test]
    fn webdav_rejects_escaping_paths() {
        let (mut storage, _) = storage();
        assert!(storage.get("../x").is_err());
        assert!(storage.put("a/%2F/b", b"x", None).is_err());
    }

    #[test]
    fn webdav_list_normalizes_absolute_and_encoded_hrefs() {
        let (storage, fake) = storage();
        fake.borrow_mut().propfind_body = Some(
            r#"<d:multistatus>
              <d:response><d:href>https://example.com/dav/root/projects/p/a%20b.crdt?x=1</d:href></d:response>
              <d:response><d:href>/dav/root/projects/p/c.crdt</d:href></d:response>
            </d:multistatus>"#
                .to_string(),
        );
        assert_eq!(
            storage.list("projects/p").unwrap(),
            vec![
                "projects/p/a b.crdt".to_string(),
                "projects/p/c.crdt".to_string()
            ]
        );
    }

    #[test]
    fn webdav_maps_backend_status() {
        let (mut storage, fake) = storage();
        fake.borrow_mut().forced_status = Some(500);
        assert!(matches!(
            storage.get("projects/p/x"),
            Err(StorageError::Backend(_))
        ));
        assert!(matches!(
            storage.put("projects/p/x", b"x", None),
            Err(StorageError::Backend(_))
        ));
        assert!(matches!(
            storage.list("projects/p"),
            Err(StorageError::Backend(_))
        ));
        assert!(matches!(
            storage.delete("projects/p/x"),
            Err(StorageError::Backend(_))
        ));
    }
}
