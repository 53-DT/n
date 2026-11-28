//! Maps the generic "/share/dir/file" path model onto the SMB client.
use crate::backend::*;
use crate::smb::client::SmbClient;
use crate::util::*;
use serde_json::{json, Value};
use std::io::Read;
use std::sync::Arc;

pub struct Smb {
    client: Arc<SmbClient>,
    fixed_share: String,
}

impl Smb {
    pub fn new(cfg: &Value) -> R<Smb> {
        let s = |k: &str| cfg.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let host = s("host");
        if host.is_empty() {
            return Err(err("EBADREQ", "Missing host"));
        }
        let port = cfg.get("port").and_then(|v| v.as_u64()).unwrap_or(445) as u16;
        let share = s("share").trim_matches(|c| c == '\\' || c == '/').to_string();
        Ok(Smb { client: Arc::new(SmbClient::new(&host, port, &s("user"), &s("password"), &s("domain"))), fixed_share: share })
    }

    /// (share, path inside the share)
    fn split(&self, p: &str) -> (String, String) {
        let segs: Vec<&str> = p.split('/').filter(|x| !x.is_empty()).collect();
        if !self.fixed_share.is_empty() {
            return (self.fixed_share.clone(), segs.join("/"));
        }
        (segs.get(0).map(|x| x.to_string()).unwrap_or_default(), segs.iter().skip(1).cloned().collect::<Vec<_>>().join("/"))
    }
}

fn dialect_name(d: u16) -> &'static str {
    match d {
        0x202 => "2.0.2",
        0x210 => "2.1",
        0x300 => "3.0",
        0x302 => "3.0.2",
        _ => "?",
    }
}

impl Backend for Smb {
    fn test(&self) -> R<Value> {
        let (guest, dialect, signing) = self.client.connect_info()?;
        Ok(json!({ "guest": guest, "dialect": dialect_name(dialect), "signing": signing, "encrypted": false }))
    }

    fn list(&self, p: &str) -> R<Vec<Entry>> {
        let (share, rel) = self.split(p);
        if share.is_empty() {
            return Ok(self
                .client
                .list_shares()?
                .into_iter()
                .map(|(name, hidden)| {
                    let mut e = Entry::new(name, true, 0, 0);
                    e.hidden = hidden;
                    e.is_share = Some(true);
                    e
                })
                .collect());
        }
        self.client.readdir(&share, &rel)
    }

    fn stat(&self, p: &str) -> R<Stat> {
        let (share, rel) = self.split(p);
        if share.is_empty() || rel.is_empty() {
            return Ok(Stat { is_directory: true, size: 0, mtime: 0 });
        }
        self.client.stat(&share, &rel)
    }

    fn read(&self, p: &str, start: u64, end: Option<u64>) -> R<Box<dyn Read + Send>> {
        let (share, rel) = self.split(p);
        if share.is_empty() || rel.is_empty() {
            return Err(err("EINVAL", "Is a folder"));
        }
        Ok(Box::new(self.client.open_read(&share, &rel, start, end)?))
    }

    fn mkdir(&self, p: &str) -> R<()> {
        let (share, rel) = self.split(p);
        if rel.is_empty() {
            return Err(err("EPERM", "Cannot create a share"));
        }
        self.client.mkdir(&share, &rel)
    }

    fn rename(&self, from: &str, to: &str) -> R<()> {
        let (s1, a) = self.split(from);
        let (s2, b) = self.split(to);
        if a.is_empty() || b.is_empty() {
            return Err(err("EPERM", "Cannot rename a share"));
        }
        if s1.to_lowercase() != s2.to_lowercase() {
            return Err(err("EXDEV", "Different shares"));
        }
        self.client.rename(&s1, &a, &b)
    }

    fn can_rename(&self, from: &str, to: &str) -> bool {
        let (s1, a) = self.split(from);
        let (s2, b) = self.split(to);
        !a.is_empty() && !b.is_empty() && s1.to_lowercase() == s2.to_lowercase()
    }

    fn remove(&self, p: &str) -> R<()> {
        let (share, rel) = self.split(p);
        if rel.is_empty() {
            return Err(err("EPERM", "Cannot delete a share"));
        }
        self.client.remove(&share, &rel)
    }

    fn put(&self, p: &str, data: Box<dyn Read + Send>, _size: Option<u64>, overwrite: bool) -> R<()> {
        let (share, rel) = self.split(p);
        if rel.is_empty() {
            return Err(err("EPERM", "Invalid path"));
        }
        let mut data = data;
        self.client.put(&share, &rel, &mut data, overwrite)
    }

    fn space(&self, p: &str) -> R<Option<(u64, u64)>> {
        let (share, _) = self.split(p);
        if share.is_empty() {
            return Ok(None);
        }
        Ok(Some(self.client.disk_space(&share)?))
    }

    fn close(&self) {
        self.client.close();
    }
}
