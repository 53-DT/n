//! S3 and S3-compatible storage (AWS, MinIO, Wasabi, Backblaze B2, R2, ...).
//! Signature V4. Folders are emulated with '/' prefixes and zero-byte "dir/" markers.
//! With no bucket configured, "/" lists the buckets.
use crate::backend::*;
use crate::httpc::*;
use crate::util::*;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Read;
use url::Url;

type HmacSha256 = Hmac<Sha256>;

pub struct S3 {
    scheme: String,
    host: String,       // host without port
    port: Option<u16>,  // explicit non-default port
    aws: bool,
    region: String,
    ak: String,
    sk: String,
    bucket: String,
    agent: ureq::Agent,
}

fn hmac_sha256(key: &[u8], data: &str) -> Vec<u8> {
    let mut m = HmacSha256::new_from_slice(key).expect("hmac key");
    m.update(data.as_bytes());
    m.finalize().into_bytes().to_vec()
}

fn sha256_hex(b: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b);
    hex(&h.finalize())
}

fn child_text(n: roxmltree::Node, name: &str) -> Option<String> {
    n.children().find(|c| c.is_element() && c.tag_name().name() == name).and_then(|c| c.text()).map(|t| t.to_string())
}

pub enum Body {
    Empty,
    Bytes(Vec<u8>),
    Stream(Box<dyn Read + Send>, u64),
}

impl S3 {
    pub fn new(cfg: &Value) -> R<S3> {
        let s = |k: &str| cfg.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let mut ep = s("endpoint");
        if ep.is_empty() {
            ep = "https://s3.amazonaws.com".into();
        }
        if !ep.contains("://") {
            ep = format!("https://{}", ep);
        }
        let u = Url::parse(&ep).map_err(|e| err("EBADREQ", format!("Bad endpoint: {}", e)))?;
        let host = u.host_str().ok_or_else(|| err("EBADREQ", "Bad endpoint"))?.to_string();
        let mut region = s("region");
        if region.is_empty() {
            region = "us-east-1".into();
        }
        let aws = host.ends_with("amazonaws.com");
        let mut host = host;
        if host == "s3.amazonaws.com" && region != "us-east-1" {
            host = format!("s3.{}.amazonaws.com", region);
        }
        Ok(S3 {
            scheme: u.scheme().to_string(),
            host,
            port: u.port(),
            aws,
            region,
            ak: s("accessKey"),
            sk: cfg.get("secretKey").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            bucket: s("bucket").trim_matches('/').to_string(),
            agent: agent(),
        })
    }

    /// (bucket, key)
    fn split(&self, p: &str) -> (String, String) {
        let t = p.trim_matches('/');
        if !self.bucket.is_empty() {
            return (self.bucket.clone(), t.to_string());
        }
        match t.find('/') {
            Some(i) => (t[..i].to_string(), t[i + 1..].to_string()),
            None => (t.to_string(), String::new()),
        }
    }

    fn request(&self, bucket: &str, key: &str, method: &str, query: &[(&str, String)], extra: &[(&str, String)], body: Body) -> R<ureq::Response> {
        let virtual_host = self.aws && !bucket.is_empty() && !bucket.contains('.');
        let host = if virtual_host { format!("{}.{}", bucket, self.host) } else { self.host.clone() };
        let host_hdr = match self.port {
            Some(p) => format!("{}:{}", host, p),
            None => host.clone(),
        };
        let mut path = String::from("/");
        if !virtual_host && !bucket.is_empty() {
            path.push_str(&enc_strict(bucket));
            if !key.is_empty() {
                path.push('/');
            }
        }
        if !key.is_empty() {
            path.push_str(&enc_path(key));
        }
        let mut q: Vec<(String, String)> = query.iter().map(|(k, v)| (enc_strict(k), enc_strict(v))).collect();
        q.sort();
        let qs = q.iter().map(|(k, v)| format!("{}={}", k, v)).collect::<Vec<_>>().join("&");

        let payload_hash = match &body {
            Body::Empty => sha256_hex(b""),
            Body::Bytes(b) => sha256_hex(b),
            Body::Stream(..) => "UNSIGNED-PAYLOAD".to_string(),
        };
        let (date, stamp) = amz_dates();
        // signed headers (sorted): host, x-amz-content-sha256, x-amz-date (+ x-amz-* extras)
        let mut signed: Vec<(String, String)> = vec![
            ("host".into(), host_hdr.clone()),
            ("x-amz-content-sha256".into(), payload_hash.clone()),
            ("x-amz-date".into(), stamp.clone()),
        ];
        for (k, v) in extra {
            if k.to_ascii_lowercase().starts_with("x-amz-") {
                signed.push((k.to_ascii_lowercase(), v.trim().to_string()));
            }
        }
        signed.sort();
        let canon_headers: String = signed.iter().map(|(k, v)| format!("{}:{}\n", k, v)).collect();
        let signed_names = signed.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
        let canon = format!("{}\n{}\n{}\n{}\n{}\n{}", method, path, qs, canon_headers, signed_names, payload_hash);
        let scope = format!("{}/{}/s3/aws4_request", date, self.region);
        let to_sign = format!("AWS4-HMAC-SHA256\n{}\n{}\n{}", stamp, scope, sha256_hex(canon.as_bytes()));
        let k_date = hmac_sha256(format!("AWS4{}", self.sk).as_bytes(), &date);
        let k_region = hmac_sha256(&k_date, &self.region);
        let k_service = hmac_sha256(&k_region, "s3");
        let k_sign = hmac_sha256(&k_service, "aws4_request");
        let sig = {
            let mut m = HmacSha256::new_from_slice(&k_sign).expect("hmac key");
            m.update(to_sign.as_bytes());
            hex(&m.finalize().into_bytes())
        };
        let auth = format!("AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={}, Signature={}", self.ak, scope, signed_names, sig);

        let url = format!("{}://{}{}{}", self.scheme, host_hdr, path, if qs.is_empty() { String::new() } else { format!("?{}", qs) });
        let mut req = self.agent.request(method, &url).set("x-amz-date", &stamp).set("x-amz-content-sha256", &payload_hash).set("Authorization", &auth);
        for (k, v) in extra {
            req = req.set(k, v);
        }
        match body {
            Body::Empty => send(req, Payload::None),
            Body::Bytes(b) => send(req, Payload::Bytes(b)),
            Body::Stream(rd, n) => send(req.set("Content-Length", &n.to_string()), Payload::Stream(rd)),
        }
    }

    /// Turns an error response into an FsError; passes success through.
    fn check(&self, resp: ureq::Response, what: &str) -> R<ureq::Response> {
        let st = resp.status();
        if st < 300 {
            return Ok(resp);
        }
        let text = body_text(resp, 65536).unwrap_or_default();
        let code = roxmltree::Document::parse(&text).ok().and_then(|d| d.descendants().find(|n| n.is_element() && n.tag_name().name() == "Code").and_then(|n| n.text()).map(|s| s.to_string())).unwrap_or_default();
        let msg = format!("{}: HTTP {} {}", what, st, code);
        let c = match code.as_str() {
            "NoSuchKey" | "NoSuchBucket" | "NotFound" => "ENOENT",
            "InvalidAccessKeyId" | "SignatureDoesNotMatch" | "ExpiredToken" | "InvalidToken" => "EAUTH",
            "AccessDenied" | "AllAccessDisabled" => "EACCES",
            "BucketNotEmpty" => "ENOTEMPTY",
            "BucketAlreadyExists" | "BucketAlreadyOwnedByYou" => "EEXIST",
            "PreconditionFailed" => "EEXIST",
            _ => match st {
                401 => "EAUTH",
                403 => "EACCES",
                404 => "ENOENT",
                409 => "EEXIST",
                412 => "EEXIST",
                _ => "EIO",
            },
        };
        Err(err(c, msg))
    }

    fn list_prefix(&self, bucket: &str, prefix: &str, delimiter: bool, limit: Option<u32>) -> R<(Vec<Entry>, Vec<String>)> {
        // returns (entries relative to prefix, full keys of files)
        let mut entries = Vec::new();
        let mut keys = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut q: Vec<(&str, String)> = vec![("list-type", "2".into()), ("prefix", prefix.to_string())];
            if delimiter {
                q.push(("delimiter", "/".into()));
            }
            if let Some(l) = limit {
                q.push(("max-keys", l.to_string()));
            }
            if let Some(t) = &token {
                q.push(("continuation-token", t.clone()));
            }
            let resp = self.request(bucket, "", "GET", &q, &[], Body::Empty)?;
            let resp = self.check(resp, "list")?;
            let text = body_text(resp, 64 * 1024 * 1024)?;
            let doc = roxmltree::Document::parse(&text).map_err(|e| err("EIO", format!("Bad S3 answer: {}", e)))?;
            let root = doc.root_element();
            for n in root.children().filter(|c| c.is_element()) {
                match n.tag_name().name() {
                    "Contents" => {
                        let key = child_text(n, "Key").unwrap_or_default();
                        if key == prefix || key.is_empty() {
                            continue;
                        }
                        let rel = key[prefix.len()..].to_string();
                        if rel.ends_with('/') && !delimiter {
                            keys.push(key.clone());
                            continue;
                        }
                        let size: u64 = child_text(n, "Size").and_then(|s| s.parse().ok()).unwrap_or(0);
                        let mtime = child_text(n, "LastModified").map(|s| parse_iso(&s)).unwrap_or(0);
                        keys.push(key.clone());
                        entries.push(Entry::new(rel, false, size, mtime));
                    }
                    "CommonPrefixes" => {
                        if let Some(p) = child_text(n, "Prefix") {
                            let name = p[prefix.len()..].trim_end_matches('/').to_string();
                            if !name.is_empty() {
                                entries.push(Entry::new(name, true, 0, 0));
                            }
                        }
                    }
                    _ => {}
                }
            }
            let truncated = child_text(root, "IsTruncated").map(|s| s == "true").unwrap_or(false);
            token = child_text(root, "NextContinuationToken");
            if !truncated || token.is_none() || limit.is_some() {
                break;
            }
        }
        Ok((entries, keys))
    }

    fn copy_key(&self, bucket: &str, from: &str, to: &str) -> R<()> {
        let src = format!("/{}/{}", bucket, from);
        let hdr = enc_path(&src);
        let resp = self.request(bucket, to, "PUT", &[], &[("x-amz-copy-source", hdr)], Body::Empty)?;
        let resp = self.check(resp, "copy")?;
        // CopyObject can return 200 with an <Error> body
        let text = body_text(resp, 65536).unwrap_or_default();
        if text.contains("<Error>") {
            return Err(err("EIO", "copy failed"));
        }
        Ok(())
    }

    fn delete_key(&self, bucket: &str, key: &str) -> R<()> {
        let resp = self.request(bucket, key, "DELETE", &[], &[], Body::Empty)?;
        let st = resp.status();
        if st == 404 {
            return Ok(());
        }
        self.check(resp, "delete").map(|_| ())
    }
}

impl Backend for S3 {
    fn test(&self) -> R<Value> {
        if self.bucket.is_empty() {
            let resp = self.request("", "", "GET", &[], &[], Body::Empty)?;
            self.check(resp, "list buckets")?;
        } else {
            self.list_prefix(&self.bucket, "", true, Some(1))?;
        }
        Ok(json!({ "server": self.host, "region": self.region }))
    }

    fn list(&self, p: &str) -> R<Vec<Entry>> {
        let (bucket, key) = self.split(p);
        if bucket.is_empty() {
            let resp = self.request("", "", "GET", &[], &[], Body::Empty)?;
            let resp = self.check(resp, "list buckets")?;
            let text = body_text(resp, 8 * 1024 * 1024)?;
            let doc = roxmltree::Document::parse(&text).map_err(|e| err("EIO", format!("Bad S3 answer: {}", e)))?;
            let mut out = Vec::new();
            for b in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "Bucket") {
                if let Some(name) = child_text(b, "Name") {
                    let mut e = Entry::new(name, true, 0, child_text(b, "CreationDate").map(|s| parse_iso(&s)).unwrap_or(0));
                    e.is_share = Some(true);
                    out.push(e);
                }
            }
            return Ok(out);
        }
        let prefix = if key.is_empty() { String::new() } else { format!("{}/", key) };
        Ok(self.list_prefix(&bucket, &prefix, true, None)?.0)
    }

    fn stat(&self, p: &str) -> R<Stat> {
        let (bucket, key) = self.split(p);
        if key.is_empty() {
            return Ok(Stat { is_directory: true, size: 0, mtime: 0 });
        }
        let resp = self.request(&bucket, &key, "HEAD", &[], &[], Body::Empty)?;
        if resp.status() < 300 {
            let size = resp.header("Content-Length").and_then(|s| s.parse().ok()).unwrap_or(0);
            let mtime = resp.header("Last-Modified").map(parse_http_date).unwrap_or(0);
            return Ok(Stat { is_directory: false, size, mtime });
        }
        if resp.status() != 404 && resp.status() != 403 {
            self.check(resp, "stat")?;
        }
        // maybe a folder
        let (e, _) = self.list_prefix(&bucket, &format!("{}/", key), true, Some(1))?;
        if !e.is_empty() {
            return Ok(Stat { is_directory: true, size: 0, mtime: 0 });
        }
        Err(err("ENOENT", "Not found"))
    }

    fn read(&self, p: &str, start: u64, end: Option<u64>) -> R<Box<dyn Read + Send>> {
        let (bucket, key) = self.split(p);
        let mut hdrs: Vec<(&str, String)> = Vec::new();
        if start > 0 || end.is_some() {
            hdrs.push(("Range", match end {
                Some(e) => format!("bytes={}-{}", start, e),
                None => format!("bytes={}-", start),
            }));
        }
        let resp = self.request(&bucket, &key, "GET", &[], &hdrs, Body::Empty)?;
        let resp = self.check(resp, "GET")?;
        let st = resp.status();
        let mut rd = resp.into_reader();
        if st == 200 && start > 0 {
            std::io::copy(&mut (&mut rd).take(start), &mut std::io::sink())?;
        }
        match end {
            Some(e) => Ok(Box::new(rd.take(e + 1 - start))),
            None => Ok(Box::new(rd)),
        }
    }

    fn mkdir(&self, p: &str) -> R<()> {
        let (bucket, key) = self.split(p);
        if bucket.is_empty() {
            return Err(err("EPERM", "Cannot create a bucket here"));
        }
        if key.is_empty() {
            let resp = self.request(&bucket, "", "PUT", &[], &[], Body::Empty)?;
            return self.check(resp, "create bucket").map(|_| ());
        }
        let resp = self.request(&bucket, &format!("{}/", key), "PUT", &[], &[], Body::Empty)?;
        self.check(resp, "mkdir").map(|_| ())
    }

    fn can_rename(&self, _from: &str, _to: &str) -> bool {
        false
    }

    fn rename(&self, from: &str, to: &str) -> R<()> {
        let (b1, k1) = self.split(from);
        let (b2, k2) = self.split(to);
        if b1 != b2 || k1.is_empty() || k2.is_empty() {
            return Err(err("EXDEV", "Cannot move between buckets"));
        }
        let st = self.stat(from)?;
        if st.is_directory {
            let (_, keys) = self.list_prefix(&b1, &format!("{}/", k1), false, None)?;
            for key in &keys {
                let rel = &key[k1.len() + 1..];
                self.copy_key(&b1, key, &format!("{}/{}", k2, rel))?;
            }
            for key in &keys {
                self.delete_key(&b1, key)?;
            }
            Ok(())
        } else {
            self.copy_key(&b1, &k1, &k2)?;
            self.delete_key(&b1, &k1)
        }
    }

    fn remove(&self, p: &str) -> R<()> {
        let (bucket, key) = self.split(p);
        if key.is_empty() {
            return Err(err("EPERM", "Cannot delete a bucket here"));
        }
        let st = self.stat(p)?;
        if st.is_directory {
            let (_, keys) = self.list_prefix(&bucket, &format!("{}/", key), false, None)?;
            for k in &keys {
                self.delete_key(&bucket, k)?;
            }
            self.delete_key(&bucket, &format!("{}/", key))
        } else {
            self.delete_key(&bucket, &key)
        }
    }

    fn put(&self, p: &str, data: Box<dyn Read + Send>, size: Option<u64>, overwrite: bool) -> R<()> {
        let (bucket, key) = self.split(p);
        if bucket.is_empty() || key.is_empty() {
            return Err(err("EPERM", "Invalid path"));
        }
        if !overwrite {
            match self.stat(p) {
                Ok(_) => return Err(err("EEXIST", "Already exists")),
                Err(e) if e.code == "ENOENT" => {}
                Err(e) => return Err(e),
            }
        }
        const BUFFER_MAX: u64 = 32 * 1024 * 1024;
        let https = self.scheme == "https";
        let body = match size {
            Some(0) => Body::Empty,
            Some(n) if https || n > BUFFER_MAX => Body::Stream(data, n),
            _ => {
                let mut buf = Vec::new();
                let mut data = data;
                (&mut data).take(BUFFER_MAX + 1).read_to_end(&mut buf)?;
                if buf.len() as u64 > BUFFER_MAX {
                    return Err(err("EFBIG", "File too large for a plain-HTTP upload"));
                }
                Body::Bytes(buf)
            }
        };
        let resp = self.request(&bucket, &key, "PUT", &[], &[], body)?;
        self.check(resp, "PUT").map(|_| ())
    }
}
