use crate::backend::Backend;
use crate::util::*;
use serde_json::Value;
use std::sync::Arc;

pub mod ftp;
pub mod s3;
pub mod smb;
pub mod webdav;

/// Protocols this build can talk to (the UI hides the others).
pub const SUPPORTED: &[&str] = &["smb", "ftp", "webdav", "s3"];

pub fn make(cfg: &Value) -> R<Arc<dyn Backend>> {
    let t = cfg.get("type").and_then(|v| v.as_str()).unwrap_or("smb");
    match t {
        "smb" => Ok(Arc::new(smb::Smb::new(cfg)?)),
        "ftp" => Ok(Arc::new(ftp::Ftp::new(cfg)?)),
        "webdav" => Ok(Arc::new(webdav::WebDav::new(cfg)?)),
        "s3" => Ok(Arc::new(s3::S3::new(cfg)?)),
        "ftps" => Err(err("EBADREQ", "FTPS is not available in this build yet")),
        "sftp" | "dlna" | "gdrive" | "onedrive" | "dropbox" | "mega" => {
            Err(err("EBADREQ", format!("{} is not available in this build yet", t.to_uppercase())))
        }
        other => Err(err("EBADREQ", format!("Unsupported type {}", other))),
    }
}
