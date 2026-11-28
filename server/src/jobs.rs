//! Background copy/move jobs between any two connections. Data streams
//! through the TV; nothing is stored on it. Jobs run one after another.
use crate::backend::*;
use crate::util::*;
use serde_json::{json, Value};
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

pub type Getter = Arc<dyn Fn(&str) -> R<Arc<dyn Backend>> + Send + Sync>;

pub struct Spec {
    pub op: String,
    pub c: String,
    pub paths: Vec<String>,
    pub dest_c: String,
    pub dest_p: String,
}

pub struct Job {
    id: u64,
    op: String,
    items: usize,
    dest_c: String,
    dest_p: String,
    created: u64,
    state: Mutex<String>,
    files: AtomicU64,
    files_done: AtomicU64,
    bytes: AtomicU64,
    bytes_done: AtomicU64,
    current: Mutex<String>,
    error: Mutex<Option<Value>>,
    finished: AtomicU64,
    cancel: AtomicBool,
}

impl Job {
    fn to_json(&self) -> Value {
        let mut v = json!({
            "id": self.id,
            "op": self.op,
            "state": *self.state.lock().unwrap(),
            "files": self.files.load(Ordering::Relaxed),
            "filesDone": self.files_done.load(Ordering::Relaxed),
            "bytes": self.bytes.load(Ordering::Relaxed),
            "bytesDone": self.bytes_done.load(Ordering::Relaxed),
            "current": *self.current.lock().unwrap(),
            "error": *self.error.lock().unwrap(),
            "items": self.items,
            "dest": { "c": self.dest_c, "p": self.dest_p },
            "created": self.created,
        });
        let f = self.finished.load(Ordering::Relaxed);
        if f > 0 {
            v["finished"] = json!(f);
        }
        v
    }
}

pub struct Jobs {
    list: Mutex<Vec<Arc<Job>>>,
    next: AtomicU64,
    tx: Mutex<Sender<(Arc<Job>, Spec)>>,
}

/// Counts bytes, honours cancellation.
struct Counting {
    inner: Box<dyn Read + Send>,
    job: Arc<Job>,
}

impl Read for Counting {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.job.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Other, "Cancelled"));
        }
        let n = self.inner.read(buf)?;
        self.job.bytes_done.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

fn with_suffix(name: &str, n: u32) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{} ({}){}", &name[..i], n, &name[i..]),
        _ => format!("{} ({})", name, n),
    }
}

fn exists(b: &Arc<dyn Backend>, p: &str) -> R<bool> {
    match b.stat(p) {
        Ok(_) => Ok(true),
        Err(e) if e.code == "ENOENT" => Ok(false),
        Err(e) => Err(e),
    }
}

fn free_name(b: &Arc<dyn Backend>, p: &str) -> R<String> {
    if !exists(b, p)? {
        return Ok(p.to_string());
    }
    let dir = parent_of(p);
    let name = base_name(p);
    for n in 2..1000 {
        let q = join_path(&dir, &with_suffix(&name, n));
        if !exists(b, &q)? {
            return Ok(q);
        }
    }
    Err(err("EEXIST", "No free name"))
}

fn copy_item(job: &Arc<Job>, src: &Arc<dyn Backend>, from: &str, dst: &Arc<dyn Backend>, to: &str) -> R<()> {
    if job.cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    let st = src.stat(from)?;
    if st.is_directory {
        if !exists(dst, to)? {
            dst.mkdir(to)?;
        }
        for e in src.list(from)? {
            copy_item(job, src, &join_path(from, &e.name), dst, &join_path(to, &e.name))?;
        }
        return Ok(());
    }
    let to = free_name(dst, to)?;
    job.files.fetch_add(1, Ordering::Relaxed);
    job.bytes.fetch_add(st.size, Ordering::Relaxed);
    *job.current.lock().unwrap() = base_name(from);
    let rd = src.read(from, 0, None)?;
    let counting = Counting { inner: rd, job: job.clone() };
    let res = dst.put(&to, Box::new(counting), Some(st.size), false);
    match res {
        Ok(()) => {
            job.files_done.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        Err(e) => {
            let _ = dst.remove(&to);
            if job.cancel.load(Ordering::Relaxed) { Ok(()) } else { Err(e) }
        }
    }
}

fn run(job: &Arc<Job>, spec: &Spec, get: &Getter) {
    *job.state.lock().unwrap() = "running".into();
    let result = (|| -> R<()> {
        let src = get(&spec.c)?;
        let dst = get(&spec.dest_c)?;
        for p in &spec.paths {
            if job.cancel.load(Ordering::Relaxed) {
                break;
            }
            let target = join_path(&spec.dest_p, &base_name(p));
            let src_prefix = format!("{}/", p.trim_end_matches('/'));
            if spec.c == spec.dest_c && format!("{}/", spec.dest_p.trim_end_matches('/')).starts_with(&src_prefix) {
                return Err(err("EINVAL", "Cannot copy a folder into itself"));
            }
            if spec.op == "move" && spec.c == spec.dest_c && src.can_rename(p, &target) {
                *job.current.lock().unwrap() = base_name(p);
                src.rename(p, &free_name(&dst, &target)?)?;
                job.files_done.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            copy_item(job, &src, p, &dst, &target)?;
            if spec.op == "move" && !job.cancel.load(Ordering::Relaxed) {
                src.remove(p)?;
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            *job.state.lock().unwrap() = if job.cancel.load(Ordering::Relaxed) { "cancelled".into() } else { "done".into() };
        }
        Err(e) => {
            *job.state.lock().unwrap() = "error".into();
            *job.error.lock().unwrap() = Some(json!({ "code": e.code, "message": e.msg }));
        }
    }
    job.current.lock().unwrap().clear();
    job.finished.store(now_ms(), Ordering::Relaxed);
}

impl Jobs {
    pub fn new(get: Getter) -> Jobs {
        let (tx, rx) = channel::<(Arc<Job>, Spec)>();
        thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || {
                while let Ok((job, spec)) = rx.recv() {
                    if job.cancel.load(Ordering::Relaxed) {
                        *job.state.lock().unwrap() = "cancelled".into();
                        continue;
                    }
                    let g = get.clone();
                    let j2 = job.clone();
                    // a panic in one job must not kill the queue
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || run(&j2, &spec, &g)));
                }
            })
            .ok();
        Jobs { list: Mutex::new(Vec::new()), next: AtomicU64::new(1), tx: Mutex::new(tx) }
    }

    pub fn start(&self, spec: Spec) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let job = Arc::new(Job {
            id,
            op: spec.op.clone(),
            items: spec.paths.len(),
            dest_c: spec.dest_c.clone(),
            dest_p: spec.dest_p.clone(),
            created: now_ms(),
            state: Mutex::new("queued".into()),
            files: AtomicU64::new(0),
            files_done: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            bytes_done: AtomicU64::new(0),
            current: Mutex::new(String::new()),
            error: Mutex::new(None),
            finished: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
        });
        self.list.lock().unwrap().push(job.clone());
        let _ = self.tx.lock().unwrap().send((job, spec));
        id
    }

    pub fn list(&self) -> Vec<Value> {
        self.list.lock().unwrap().iter().map(|j| j.to_json()).collect()
    }

    pub fn cancel(&self, id: u64) {
        for j in self.list.lock().unwrap().iter() {
            if j.id == id {
                j.cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    pub fn clear(&self) {
        self.list.lock().unwrap().retain(|j| {
            let s = j.state.lock().unwrap();
            *s == "running" || *s == "queued"
        });
    }
}
