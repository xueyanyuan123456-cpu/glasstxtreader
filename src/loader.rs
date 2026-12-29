//! Folder listing and file loading, both off the UI thread.

use crate::textlogic::{self, NaturalKey};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering as Atomic};
use std::time::SystemTime;

#[derive(Clone)]
pub struct Entry {
    pub is_dir: bool,
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub mtime: Option<SystemTime>,
    pub ctime: Option<SystemTime>,
    pub key: NaturalKey,
}

/// List sub-folders and .txt files (not recursive). `count` is updated
/// as entries arrive so the UI can show progress.
pub fn read_folder(folder: &Path, count: &AtomicUsize) -> std::io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(folder)?.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        let is_dir = ft.is_dir();
        if !is_dir && !(ft.is_file() && name.to_lowercase().ends_with(".txt")) {
            continue;
        }
        // On Windows this comes from the directory record: no extra disk seek.
        let md = if is_dir { None } else { e.metadata().ok() };
        out.push(Entry {
            is_dir,
            key: textlogic::natural_key(&name),
            path: e.path(),
            name,
            size: md.as_ref().map(|m| m.len()).unwrap_or(0),
            mtime: md.as_ref().and_then(|m| m.modified().ok()),
            ctime: md.as_ref().and_then(|m| m.created().ok()),
        });
        count.fetch_add(1, Atomic::Relaxed);
    }
    Ok(out)
}

/// Folders first, then files by the chosen key.
pub fn sort_entries(entries: &mut [Entry], key: &str, desc: bool) {
    entries.sort_by(|a, b| {
        match (a.is_dir, b.is_dir) {
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            _ => {}
        }
        let ord = match key {
            "modified" => a.mtime.cmp(&b.mtime),
            "created" => a.ctime.cmp(&b.ctime),
            "size" => a.size.cmp(&b.size),
            _ => Ordering::Equal,
        }
        .then_with(|| a.key.cmp(&b.key));
        if desc {
            ord.reverse()
        } else {
            ord
        }
    });
}

pub struct Document {
    pub lines: Vec<String>,
    pub encoding: String,
    /// Non-blank characters before each line.
    pub prefix: Vec<usize>,
}

impl Document {
    pub fn from_lines(lines: Vec<String>, encoding: String) -> Self {
        let mut prefix = Vec::with_capacity(lines.len() + 1);
        let mut total = 0;
        prefix.push(0);
        for l in &lines {
            total += l.chars().filter(|c| !c.is_whitespace()).count();
            prefix.push(total);
        }
        Self { lines, encoding, prefix }
    }
    pub fn total(&self) -> usize {
        self.prefix.last().copied().unwrap_or(0)
    }
}

pub const MAX_FILE: u64 = 256 * 1024 * 1024;

pub fn read_document(path: &Path, encoding: &str, reflow: bool) -> Document {
    let fail = |m: String| Document::from_lines(vec![m], "错误".into());
    match std::fs::metadata(path) {
        Ok(m) if m.len() > MAX_FILE => return fail("文件超过 256 MB，未打开。".into()),
        _ => {}
    }
    match std::fs::read(path) {
        Ok(raw) => {
            let (text, enc) = textlogic::decode_bytes(&raw, encoding);
            let mut lines = textlogic::split_lines(&text);
            if reflow {
                lines = textlogic::smart_reflow(&lines);
            }
            Document::from_lines(lines, enc)
        }
        Err(e) => fail(format!("无法读取文件：{e}")),
    }
}
