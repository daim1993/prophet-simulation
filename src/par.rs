//! Parallel map over chunks with ordered results, progress and cancel.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

pub static DONE: AtomicU64 = AtomicU64::new(0);
pub static TOTAL: AtomicU64 = AtomicU64::new(0);
pub static CANCEL: AtomicBool = AtomicBool::new(false);

pub const CANCELLED: &str = "Run stopped";

pub fn begin(total: usize) {
    DONE.store(0, Relaxed);
    TOTAL.store(total as u64, Relaxed);
}
pub fn cancelled() -> bool {
    CANCEL.load(Relaxed)
}

#[cfg(all(target_arch = "wasm32", not(test)))]
extern "C" {
    fn js_progress(done: f64, total: f64);
}

fn tick() {
    let _d = DONE.fetch_add(1, Relaxed) + 1;
    #[cfg(all(target_arch = "wasm32", not(test)))]
    unsafe {
        js_progress(_d as f64, TOTAL.load(Relaxed) as f64)
    }
}

/// Run `f` for every chunk index. Output order is the index order, so any fold
/// over it is reproducible regardless of the number of threads.
pub fn map<T: Send, F: Fn(usize) -> T + Sync + Send>(n: usize, f: F) -> Result<Vec<T>, String> {
    let g = |i: usize| -> Option<T> {
        if cancelled() {
            return None;
        }
        let r = f(i);
        tick();
        Some(r)
    };
    #[cfg(feature = "native")]
    let v: Option<Vec<T>> = {
        use rayon::prelude::*;
        (0..n).into_par_iter().map(g).collect()
    };
    #[cfg(not(feature = "native"))]
    let v: Option<Vec<T>> = (0..n).map(g).collect();
    v.ok_or_else(|| CANCELLED.to_string())
}

pub fn threads() -> usize {
    #[cfg(feature = "native")]
    {
        rayon::current_num_threads()
    }
    #[cfg(not(feature = "native"))]
    {
        1
    }
}
