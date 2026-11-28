//! The contract every protocol implements (see the original CONTRACT.md).
use crate::util::*;
use serde::Serialize;
use std::io::Read;
use std::sync::Arc;

#[derive(Serialize, Clone, Debug)]
pub struct Entry {
    pub name: String,
    #[serde(rename = "isDirectory")]
    pub is_directory: bool,
    pub size: u64,
    pub mtime: u64,
    pub hidden: bool,
    #[serde(rename = "isShare", skip_serializing_if = "Option::is_none")]
    pub is_share: Option<bool>,
}

impl Entry {
    pub fn new(name: String, is_directory: bool, size: u64, mtime: u64) -> Entry {
        let hidden = name.starts_with('.');
        Entry { name, is_directory, size, mtime, hidden, is_share: None }
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Stat {
    #[serde(rename = "isDirectory")]
    pub is_directory: bool,
    pub size: u64,
    pub mtime: u64,
}

pub trait Backend: Send + Sync {
    /// Must really log in. Returns a small info object.
    fn test(&self) -> R<serde_json::Value>;
    fn list(&self, p: &str) -> R<Vec<Entry>>;
    fn stat(&self, p: &str) -> R<Stat>;
    /// Bytes start..=end (end None = to EOF).
    fn read(&self, p: &str, start: u64, end: Option<u64>) -> R<Box<dyn Read + Send>>;
    fn mkdir(&self, p: &str) -> R<()>;
    fn rename(&self, from: &str, to: &str) -> R<()>;
    fn can_rename(&self, _from: &str, _to: &str) -> bool {
        true
    }
    fn remove(&self, p: &str) -> R<()>;
    /// Upload everything `data` yields. overwrite=false must not clobber (EEXIST).
    fn put(&self, p: &str, data: Box<dyn Read + Send>, size: Option<u64>, overwrite: bool) -> R<()>;
    /// (total, free)
    fn space(&self, _p: &str) -> R<Option<(u64, u64)>> {
        Ok(None)
    }
    fn close(&self) {}
}

pub fn read_file(b: &Arc<dyn Backend>, p: &str, max: u64) -> R<Vec<u8>> {
    let st = b.stat(p)?;
    if st.is_directory {
        return Err(err("EINVAL", "Is a folder"));
    }
    if st.size > max {
        return Err(err("EFBIG", "File too large"));
    }
    let mut r = b.read(p, 0, None)?;
    let mut out = Vec::new();
    r.by_ref().take(max + 1).read_to_end(&mut out)?;
    if out.len() as u64 > max {
        return Err(err("EFBIG", "File too large"));
    }
    Ok(out)
}
