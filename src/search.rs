//! Background folder search: parallel workers, incremental batches,
//! generation-based cancellation. The UI thread never reads files.
//! This is the fix for the Python version's folder-search freeze.

use crate::textlogic;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};

#[derive(Debug, Clone)]
pub struct Match {
    pub path: PathBuf,
    pub line: usize,
}

#[derive(Debug)]
pub enum SearchMsg {
    Batch { generation: u64, matches: Vec<Match>, files_done: usize, files_total: usize },
    Done { generation: u64, files_total: usize },
}

pub struct SearchHandle {
    pub generation: u64,
    pub rx: mpsc::Receiver<SearchMsg>,
    cancel: Arc<AtomicBool>,
}

impl SearchHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Scan `paths` (already in display order) for lines matching any term.
/// Matches are returned in path order within each batch as workers
/// finish files; the UI sorts the final list by file order.
pub fn start_folder_search(
    generation: u64,
    paths: Vec<PathBuf>,
    terms: Vec<String>,
    encoding: String,
    reflow: bool,
) -> SearchHandle {
    let (tx, rx) = mpsc::channel::<SearchMsg>();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_w = cancel.clone();
    std::thread::spawn(move || {
        let total = paths.len();
        let paths = Arc::new(paths);
        let next = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicUsize::new(0));
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 8)
            .min(total.max(1));
        let mut joins = Vec::new();
        for _ in 0..workers {
            let (paths, next, done, tx, cancel) = (
                paths.clone(),
                next.clone(),
                done.clone(),
                tx.clone(),
                cancel_w.clone(),
            );
            let (terms, encoding) = (terms.clone(), encoding.clone());
            joins.push(std::thread::spawn(move || {
                let mut batch: Vec<Match> = Vec::new();
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= paths.len() {
                        break;
                    }
                    let path = &paths[i];
                    if let Ok(raw) = std::fs::read(path) {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let (text, _) = textlogic::decode_bytes(&raw, &encoding);
                        let mut lines = textlogic::split_lines(&text);
                        if reflow {
                            lines = textlogic::smart_reflow(&lines);
                        }
                        for (line_no, line) in lines.iter().enumerate() {
                            if textlogic::line_matches(line, &terms) {
                                batch.push(Match { path: path.clone(), line: line_no });
                            }
                        }
                    }
                    let files_done = done.fetch_add(1, Ordering::Relaxed) + 1;
                    if batch.len() >= 256 || files_done % 64 == 0 {
                        let msg = SearchMsg::Batch {
                            generation,
                            matches: std::mem::take(&mut batch),
                            files_done,
                            files_total: paths.len(),
                        };
                        if tx.send(msg).is_err() {
                            return;
                        }
                    }
                }
                if !batch.is_empty() {
                    let _ = tx.send(SearchMsg::Batch {
                        generation,
                        matches: batch,
                        files_done: done.load(Ordering::Relaxed),
                        files_total: paths.len(),
                    });
                }
            }));
        }
        for j in joins {
            let _ = j.join();
        }
        if !cancel_w.load(Ordering::Relaxed) {
            let _ = tx.send(SearchMsg::Done { generation, files_total: total });
        }
    });
    SearchHandle { generation, rx, cancel }
}
