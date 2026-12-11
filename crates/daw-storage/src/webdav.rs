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

use daw_model::AssetRef;
use sha2::{Digest, Sha256};

use crate::{etag_for, RangeRequest, Sf2Source, StorageError, StorageProvider, WebDavPath};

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

    /// Fetches an end-exclusive byte range with a WebDAV `Range` header.
    ///
    /// Servers may ignore `Range` and answer `200` with the whole object; that
    /// response is sliced when it covers the requested range. A `206` body must
    /// match the requested length exactly. `416` maps to `InvalidRange`.
    pub fn fetch_range(&self, path: &str, range: RangeRequest) -> Result<Vec<u8>, StorageError> {
        if range.start >= range.end {
            return Err(StorageError::InvalidRange);
        }
        let full = self.full_path(path)?;
        let request = DavRequest::new("GET", full)
            .with_header("Range", &format!("bytes={}-{}", range.start, range.end - 1));
        let response = self.send(request)?;
        let expected = range.end - range.start;
        match response.status {
            206 => {
                if response.body.len() == expected {
                    Ok(response.body)
                } else {
                    Err(StorageError::InvalidRange)
                }
            }
            200 => {
                if response.body.len() >= range.end {
                    Ok(response.body[range.start..range.end].to_vec())
                } else {
                    Err(StorageError::InvalidRange)
                }
            }
            404 => Err(StorageError::NotFound(path.to_string())),
            416 => Err(StorageError::InvalidRange),
            status => Err(Self::backend("GET", path, status)),
        }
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

/// Sequential WebDAV range reader for a content-addressed SF2 asset.
///
/// `fetch_range` is append-only: callers first read a small header range, then
/// continue from `downloaded()`. `finish` downloads the remaining bytes and
/// verifies the declared SHA-256 before returning the full buffer. Random
/// access is intentionally rejected so a caller cannot silently skip bytes.
pub struct WebDavSf2Source {
    storage: WebDavStorage,
    path: String,
    asset: AssetRef,
    bytes: Vec<u8>,
}

impl WebDavSf2Source {
    pub fn new(storage: WebDavStorage, path: &str, asset: AssetRef) -> Result<Self, StorageError> {
        let path = path.trim_matches('/').to_string();
        if path.is_empty() {
            return Err(StorageError::InvalidPath(path));
        }
        // Validate the relative path through the same canonicalizer as writes.
        let _ = storage.full_path(&path)?;
        let capacity = usize::try_from(asset.bytes)
            .unwrap_or(usize::MAX)
            .min(16 * 1024 * 1024);
        Ok(Self {
            storage,
            path,
            asset,
            bytes: Vec::with_capacity(capacity),
        })
    }

    #[must_use]
    pub fn downloaded(&self) -> usize {
        self.bytes.len()
    }

    fn expected_len(&self) -> Result<usize, StorageError> {
        usize::try_from(self.asset.bytes).map_err(|_| StorageError::InvalidRange)
    }
}

impl Sf2Source for WebDavSf2Source {
    fn asset_ref(&self) -> &AssetRef {
        &self.asset
    }

    fn fetch_range(&mut self, range: RangeRequest) -> Result<Vec<u8>, StorageError> {
        let expected = self.expected_len()?;
        if range.start >= range.end || range.end > expected {
            return Err(StorageError::InvalidRange);
        }
        if range.start < self.bytes.len() {
            if range.end <= self.bytes.len() {
                return Ok(self.bytes[range.start..range.end].to_vec());
            }
            return Err(StorageError::InvalidRange);
        }
        if range.start != self.bytes.len() {
            return Err(StorageError::InvalidRange);
        }
        let chunk = self.storage.fetch_range(&self.path, range)?;
        if chunk.len() != range.end - range.start {
            return Err(StorageError::InvalidRange);
        }
        self.bytes.extend_from_slice(&chunk);
        Ok(chunk)
    }

    fn finish(mut self) -> Result<Vec<u8>, StorageError> {
        let expected = self.expected_len()?;
        if self.bytes.len() > expected {
            return Err(StorageError::InvalidRange);
        }
        if self.bytes.len() < expected {
            let range = RangeRequest::new(self.bytes.len(), expected);
            let chunk = self.storage.fetch_range(&self.path, range)?;
            if chunk.len() != expected - self.bytes.len() {
                return Err(StorageError::InvalidRange);
            }
            self.bytes.extend_from_slice(&chunk);
        }
        let digest = Sha256::digest(&self.bytes);
        if hex::encode(digest) != self.asset.sha256 {
            return Err(StorageError::HashMismatch(self.asset.sha256));
        }
        Ok(self.bytes)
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
    use crate::MemorySf2Source;

    #[derive(Default)]
    struct FakeDav {
        files: BTreeMap<String, Vec<u8>>,
        requests: Vec<DavRequest>,
        forced_status: Option<u16>,
        propfind_body: Option<String>,
        ignore_range: bool,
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
                    Some(bytes) => {
                        if !self.ignore_range {
                            if let Some(value) = request.header("Range") {
                                let Some((start, end)) = parse_range(value) else {
                                    return Ok(DavResponse::new(416));
                                };
                                if start >= end || end > bytes.len() {
                                    return Ok(DavResponse::new(416));
                                }
                                return Ok(DavResponse::new(206)
                                    .with_header(
                                        "Content-Range",
                                        &format!("bytes {start}-{}/{}", end - 1, bytes.len()),
                                    )
                                    .with_body(bytes[start..end].to_vec()));
                            }
                        }
                        Ok(DavResponse::new(200).with_body(bytes.clone()))
                    }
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

    fn parse_range(value: &str) -> Option<(usize, usize)> {
        let rest = value.trim().strip_prefix("bytes=")?;
        let (start, end) = rest.split_once('-')?;
        let start: usize = start.parse().ok()?;
        let end: usize = end.parse().ok()?;
        if end < start {
            return None;
        }
        Some((start, end + 1))
    }

    fn sf2_fixture() -> Vec<u8> {
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((0_u8..60).collect::<Vec<_>>());
        bytes
    }

    #[test]
    fn webdav_sf2_source_streams_ranges_and_verifies_hash() {
        let bytes = sf2_fixture();
        let asset = MemorySf2Source::asset_for(&bytes);
        let (mut storage, fake) = storage();
        storage.put("assets/a.sf2", &bytes, None).unwrap();

        let mut source = WebDavSf2Source::new(storage, "assets/a.sf2", asset).unwrap();
        assert_eq!(
            source.fetch_range(RangeRequest::new(0, 4)).unwrap(),
            b"RIFF"
        );
        assert_eq!(source.downloaded(), 4);
        assert_eq!(
            source.fetch_range(RangeRequest::new(4, 8)).unwrap(),
            &bytes[4..8]
        );
        // Cached prefix reads do not hit the transport again.
        assert_eq!(source.fetch_range(RangeRequest::new(0, 2)).unwrap(), b"RI");
        assert!(matches!(
            source.fetch_range(RangeRequest::new(6, 10)),
            Err(StorageError::InvalidRange)
        ));
        assert_eq!(source.finish().unwrap(), bytes);

        let fake = fake.borrow();
        let gets: Vec<&DavRequest> = fake
            .requests
            .iter()
            .filter(|request| request.method == "GET")
            .collect();
        assert_eq!(gets.len(), 3);
        assert_eq!(gets[0].header("Range"), Some("bytes=0-3"));
        assert_eq!(gets[1].header("Range"), Some("bytes=4-7"));
        assert_eq!(gets[2].header("Range"), Some("bytes=8-63"));
    }

    #[test]
    fn webdav_sf2_source_accepts_server_ignoring_range() {
        let bytes = sf2_fixture();
        let asset = MemorySf2Source::asset_for(&bytes);
        let (mut storage, fake) = storage();
        storage.put("assets/a.sf2", &bytes, None).unwrap();
        fake.borrow_mut().ignore_range = true;

        let mut source = WebDavSf2Source::new(storage, "assets/a.sf2", asset).unwrap();
        assert_eq!(
            source.fetch_range(RangeRequest::new(0, 4)).unwrap(),
            b"RIFF"
        );
        assert_eq!(
            source.fetch_range(RangeRequest::new(4, 8)).unwrap(),
            &bytes[4..8]
        );
        assert_eq!(source.finish().unwrap(), bytes);
    }

    #[test]
    fn webdav_sf2_source_maps_missing_and_unsatisfiable_ranges() {
        let bytes = sf2_fixture();
        let asset = MemorySf2Source::asset_for(&bytes);
        let (storage, fake) = storage();
        let mut source = WebDavSf2Source::new(storage, "assets/missing.sf2", asset).unwrap();
        assert!(matches!(
            source.fetch_range(RangeRequest::new(0, 4)),
            Err(StorageError::NotFound(_))
        ));
        fake.borrow_mut().forced_status = Some(416);
        assert!(matches!(
            source.fetch_range(RangeRequest::new(0, 4)),
            Err(StorageError::InvalidRange)
        ));
        fake.borrow_mut().forced_status = Some(500);
        assert!(matches!(
            source.fetch_range(RangeRequest::new(0, 4)),
            Err(StorageError::Backend(_))
        ));
    }
}
