//! The backup file: raw profile pages as JSON. It holds nothing that
//! identifies a person or one particular controller.

use crate::profile::{CURVES_LEN, MAPPING_LEN};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

const FORMAT: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backup {
    pub format: u32,
    pub controller_model: String,
    pub firmware: String,
    /// Page number (two hex digits, `20` to `2b`) to page bytes in hex.
    pub pages: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackupError {
    /// Not JSON, or not shaped like a backup.
    Json(String),
    Format(u64),
    /// Not a profile page number.
    Page(String),
    /// This page is not hex of the right length.
    Data(String),
}

impl fmt::Display for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackupError::Json(why) => write!(f, "not a backup file: {why}"),
            BackupError::Format(n) => write!(f, "unknown backup format {n}"),
            BackupError::Page(page) => write!(f, "unknown page number {page:?}"),
            BackupError::Data(page) => write!(f, "page {page} has bad data or a wrong length"),
        }
    }
}

impl std::error::Error for BackupError {}

impl Backup {
    pub fn new(controller_model: &str, firmware: &str) -> Self {
        Backup {
            format: FORMAT,
            controller_model: controller_model.into(),
            firmware: firmware.into(),
            pages: BTreeMap::new(),
        }
    }

    pub fn insert_page(&mut self, page: u8, bytes: &[u8]) -> Result<(), BackupError> {
        let key = format!("{page:02x}");
        let len = page_len(&key).ok_or_else(|| BackupError::Page(key.clone()))?;
        if bytes.len() != len {
            return Err(BackupError::Data(key));
        }
        let data = bytes.iter().map(|b| format!("{b:02x}")).collect();
        self.pages.insert(key, data);
        Ok(())
    }

    /// The bytes of a page, if it is present and valid.
    pub fn page(&self, page: u8) -> Option<Vec<u8>> {
        let key = format!("{page:02x}");
        decode(self.pages.get(&key)?, page_len(&key)?)
    }

    pub fn verify(&self) -> Result<(), BackupError> {
        if self.format != FORMAT {
            return Err(BackupError::Format(self.format.into()));
        }
        for (key, data) in &self.pages {
            let len = page_len(key).ok_or_else(|| BackupError::Page(key.clone()))?;
            decode(data, len).ok_or_else(|| BackupError::Data(key.clone()))?;
        }
        Ok(())
    }

    pub fn to_json(&self) -> Result<String, BackupError> {
        self.verify()?;
        serde_json::to_string_pretty(self).map_err(json_error)
    }

    pub fn from_json(text: &str) -> Result<Self, BackupError> {
        let value: serde_json::Value = serde_json::from_str(text).map_err(json_error)?;
        // Format first: a newer format may have a different shape.
        if let Some(n) = value.get("format").and_then(|f| f.as_u64()) {
            if n != u64::from(FORMAT) {
                return Err(BackupError::Format(n));
            }
        }
        let backup: Backup = serde_json::from_value(value).map_err(json_error)?;
        backup.verify()?;
        Ok(backup)
    }
}

fn json_error(e: serde_json::Error) -> BackupError {
    BackupError::Json(e.to_string())
}

/// Even page numbers are mapping pages, odd ones curves pages.
fn page_len(key: &str) -> Option<usize> {
    let number = (0x20..=0x2b_u8).find(|n| format!("{n:02x}") == key)?;
    Some(if number % 2 == 0 {
        MAPPING_LEN
    } else {
        CURVES_LEN
    })
}

fn decode(hex: &str, len: usize) -> Option<Vec<u8>> {
    let digit = |c: u8| char::from(c).to_digit(16).map(|d| d as u8);
    let hex = hex.as_bytes();
    if hex.len() != len * 2 {
        return None;
    }
    hex.chunks(2)
        .map(|pair| Some(digit(pair[0])? << 4 | digit(pair[1])?))
        .collect()
}
