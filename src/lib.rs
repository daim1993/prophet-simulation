pub mod api;
pub mod book;
pub mod capital;
pub mod esg;
pub mod forecast;
pub mod par;
pub mod pricing;
pub mod project;
pub mod reports;
pub mod rng;
pub mod stats;
pub mod value;
pub mod verify;

/// Minimal browser interface: allocate, call, read back a length-prefixed reply.
#[cfg(target_arch = "wasm32")]
mod web {
    use std::cell::RefCell;
    thread_local!(static ENGINE: RefCell<crate::api::Engine> = RefCell::new(Default::default()));
    #[no_mangle]
    pub extern "C" fn alloc(n: usize) -> *mut u8 {
        Box::into_raw(vec![0u8; n].into_boxed_slice()) as *mut u8
    }
    #[no_mangle]
    pub unsafe extern "C" fn release(p: *mut u8, n: usize) {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, n)));
    }
    #[no_mangle]
    pub unsafe extern "C" fn call(cp: *mut u8, cn: usize, bp: *mut u8, bn: usize) -> *mut u8 {
        let c = String::from_utf8_lossy(std::slice::from_raw_parts(cp, cn)).into_owned();
        let b = String::from_utf8_lossy(std::slice::from_raw_parts(bp, bn)).into_owned();
        let r = ENGINE.with(|e| e.borrow_mut().call(&c, &b));
        let s = match r {
            Ok(v) => serde_json::json!({"ok": v}),
            Err(e) => serde_json::json!({"error": e}),
        }
        .to_string();
        let mut out = (s.len() as u32).to_le_bytes().to_vec();
        out.extend_from_slice(s.as_bytes());
        Box::into_raw(out.into_boxed_slice()) as *mut u8
    }
}
