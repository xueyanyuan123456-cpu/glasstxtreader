//! Background folder search. Results are keyed by file index, so the UI
//! never sorts anything. The UI is woken only when results are waiting.

use crate::textlogic;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub const MAX_HITS: usize = 500_000;

/// Matching lines per file index; iteration order is file order.
#[derive(Default, Clone)]
pub struct Hits {
    pub map: BTreeMap<u32, Vec<u32>>,
    pub total: usize,
}

impl Hits {
    pub fn clear(&mut self) {
        self.map.clear();
        self.total = 0;
    }
    pub fn insert(&mut self, file: u32, lines: Vec<u32>) {
        if lines.is_empty() {
            return;
        }
        self.total += lines.len();
        if let Some(old) = self.map.insert(file, lines) {
            self.total -= old.len();
        }
    }
    /// Hits in this file, and 1-based position of `line` among them (0 = none).
    pub fn in_file(&self, file: u32, line: Option<usize>) -> (usize, usize) {
        let Some(v) = self.map.get(&file) else { return (0, 0) };
        let pos = line.and_then(|l| v.binary_search(&(l as u32)).ok()).map_or(0, |i| i + 1);
        (v.len(), pos)
    }
    /// Hits before (file, line) in global order.
    pub fn ordinal(&self, file: u32, line: usize) -> usize {
        let before: usize = self.map.range(..file).map(|(_, v)| v.len()).sum();
        before + self.in_file(file, Some(line)).1
    }
    /// Next/previous hit from a cursor. `line` None = before the first
    /// line (forward) or before this file (backward). Wraps around.
    pub fn step(&self, file: u32, line: Option<usize>, forward: bool) -> Option<(u32, usize)> {
        let here = self.map.get(&file);
        if forward {
            let start = line.map_or(0, |l| l as i64 + 1);
            if let Some(&l) = here.and_then(|v| v.iter().find(|&&l| l as i64 >= start)) {
                return Some((file, l as usize));
            }
            let (&f, v) = self.map.range(file + 1..).next().or_else(|| self.map.iter().next())?;
            Some((f, v[0] as usize))
        } else {
            if let Some(l) = line {
                if let Some(&p) = here.and_then(|v| v.iter().rev().find(|&&h| (h as usize) < l)) {
                    return Some((file, p as usize));
                }
            }
            let (&f, v) = self.map.range(..file).next_back().or_else(|| self.map.iter().next_back())?;
            Some((f, *v.last()? as usize))
        }
    }
}

pub struct Job {
    pub done: AtomicUsize,
    pub total: usize,
    pub workers: usize,
    cancel: AtomicBool,
    finished: AtomicBool,
    truncated: AtomicBool,
    inbox: Mutex<Vec<(u32, Vec<u32>)>>,
    pending: AtomicBool,
}

impl Job {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }
    pub fn truncated(&self) -> bool {
        self.truncated.load(Ordering::Relaxed)
    }
    pub fn take(&self) -> Vec<(u32, Vec<u32>)> {
        self.pending.store(false, Ordering::Release);
        std::mem::take(&mut *self.inbox.lock().unwrap())
    }
}

/// `first` is scanned first so hits near the open file show up early.
/// `wake` is called (at most once until `take`) when there is news.
pub fn start(
    paths: Arc<Vec<PathBuf>>,
    first: usize,
    terms: Vec<String>,
    encoding: String,
    reflow: bool,
    workers: usize,
    wake: impl Fn() + Send + Sync + 'static,
) -> Arc<Job> {
    let total = paths.len();
    let workers = workers.clamp(1, 16).min(total.max(1));
    let job = Arc::new(Job {
        done: AtomicUsize::new(0),
        total,
        workers,
        cancel: AtomicBool::new(false),
        finished: AtomicBool::new(total == 0),
        truncated: AtomicBool::new(false),
        inbox: Mutex::new(Vec::new()),
        pending: AtomicBool::new(false),
    });
    let next = Arc::new(AtomicUsize::new(0));
    let found = Arc::new(AtomicUsize::new(0));
    let alive = Arc::new(AtomicUsize::new(workers));
    let wake = Arc::new(wake);
    let terms = Arc::new(terms);
    for _ in 0..if total == 0 { 0 } else { workers } {
        let (job, next, found, alive, wake, terms, paths, encoding) = (
            job.clone(),
            next.clone(),
            found.clone(),
            alive.clone(),
            wake.clone(),
            terms.clone(),
            paths.clone(),
            encoding.clone(),
        );
        std::thread::spawn(move || {
            let notify = || {
                if !job.pending.swap(true, Ordering::AcqRel) {
                    wake();
                }
            };
            while !job.cancel.load(Ordering::Relaxed) {
                let n = next.fetch_add(1, Ordering::Relaxed);
                if n >= paths.len() {
                    break;
                }
                let i = (first + n) % paths.len();
                let doc = crate::loader::read_document(&paths[i], &encoding, reflow);
                if doc.encoding != "错误" {
                    let lines: Vec<u32> = doc
                        .lines
                        .iter()
                        .enumerate()
                        .filter(|(_, l)| textlogic::line_matches(l, &terms))
                        .map(|(n, _)| n as u32)
                        .collect();
                    if !lines.is_empty() {
                        if found.fetch_add(lines.len(), Ordering::Relaxed) >= MAX_HITS {
                            job.truncated.store(true, Ordering::Relaxed);
                            break;
                        }
                        job.inbox.lock().unwrap().push((i as u32, lines));
                        notify();
                    }
                }
                if job.done.fetch_add(1, Ordering::Relaxed) % 64 == 63 {
                    notify();
                }
            }
            if alive.fetch_sub(1, Ordering::AcqRel) == 1 {
                job.finished.store(true, Ordering::Release);
                if !job.cancel.load(Ordering::Relaxed) {
                    wake();
                }
            }
        });
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_walks_and_wraps() {
        let mut h = Hits::default();
        h.insert(5, vec![3, 9]);
        h.insert(2, vec![1]);
        assert_eq!(h.total, 3);
        assert_eq!(h.step(0, None, true), Some((2, 1)));
        assert_eq!(h.step(2, Some(1), true), Some((5, 3)));
        assert_eq!(h.step(5, Some(9), true), Some((2, 1)));
        assert_eq!(h.step(5, Some(3), false), Some((2, 1)));
        assert_eq!(h.step(3, None, false), Some((2, 1)));
        assert_eq!(h.ordinal(5, 9), 3);
    }

    #[test]
    fn searches_many_files() {
        let dir = std::env::temp_dir().join(format!("gtr-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths: Vec<PathBuf> = (0..3000)
            .map(|i| {
                let p = dir.join(format!("{i}.txt"));
                std::fs::write(&p, if i % 10 == 0 { "无关\n灯火\n" } else { "无关\n" }).unwrap();
                p
            })
            .collect();
        let job = start(Arc::new(paths), 1500, vec!["灯火".into()], "auto".into(), false, 4, || {});
        while !job.finished() {
            std::thread::yield_now();
        }
        let mut hits = Hits::default();
        for (f, l) in job.take() {
            hits.insert(f, l);
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(hits.total, 300);
        assert_eq!(job.done.load(Ordering::Relaxed), 3000);
    }
}
