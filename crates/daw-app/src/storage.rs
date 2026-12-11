// SPDX-License-Identifier: AGPL-3.0-or-later

//! `StorageProvider` over the browser's synchronous `localStorage`.

use daw_storage::{etag_for, StorageError, StorageProvider};
use web_sys::Storage;

const PREFIX: &str = "dawol/storage/";

/// Synchronous local storage backend used for the M2 offline shell.
#[derive(Clone)]
pub struct BrowserStorage {
    storage: Storage,
}

impl BrowserStorage {
    #[must_use]
    pub fn new(storage: Storage) -> Self {
        Self { storage }
    }

    fn key(&self, path: &str) -> String {
        format!("{PREFIX}{path}")
    }

    fn backend(message: impl Into<String>) -> StorageError {
        StorageError::Backend(message.into())
    }
}

impl StorageProvider for BrowserStorage {
    fn get(&self, path: &str) -> Result<Option<Vec<u8>>, StorageError> {
        self.storage
            .get_item(&self.key(path))
            .map(|value| value.map(String::into_bytes))
            .map_err(|_| Self::backend("localStorage getItem failed"))
    }

    fn put(
        &mut self,
        path: &str,
        bytes: &[u8],
        if_match: Option<&str>,
    ) -> Result<String, StorageError> {
        if let Some(expected) = if_match {
            match self.get(path)? {
                Some(current) if etag_for(&current) == expected => {}
                _ => return Err(StorageError::PreconditionFailed),
            }
        }
        let value = String::from_utf8(bytes.to_vec())
            .map_err(|_| Self::backend("localStorage value is not UTF-8"))?;
        self.storage
            .set_item(&self.key(path), &value)
            .map_err(|_| Self::backend("localStorage setItem failed (quota?)"))?;
        Ok(etag_for(bytes))
    }

    fn list(&self, path: &str) -> Result<Vec<String>, StorageError> {
        let prefix = if path.ends_with('/') {
            path.to_string()
        } else {
            format!("{path}/")
        };
        let length = self
            .storage
            .length()
            .map_err(|_| Self::backend("localStorage length failed"))?;
        let mut result = Vec::new();
        for index in 0..length {
            let Some(key) = self
                .storage
                .key(index)
                .map_err(|_| Self::backend("localStorage key failed"))?
            else {
                continue;
            };
            let Some(relative) = key.strip_prefix(PREFIX) else {
                continue;
            };
            if relative.starts_with(&prefix) {
                result.push(relative.to_string());
            }
        }
        result.sort();
        Ok(result)
    }

    fn delete(&mut self, path: &str) -> Result<(), StorageError> {
        self.storage
            .remove_item(&self.key(path))
            .map_err(|_| Self::backend("localStorage removeItem failed"))
    }
}
