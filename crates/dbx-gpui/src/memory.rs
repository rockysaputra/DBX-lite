//! Giving freed heap pages back to the OS (owner feedback FB8).
//!
//! After a big result is fetched, converted to compact bytes and its `Vec<Vec<Value>>` dropped, the
//! allocator on macOS keeps most of the freed pages in the process footprint (small blocks sit in
//! the nano zone and large runs stay mapped until the zone is asked to give them up). The owner then
//! still sees a high number in Activity Monitor. `malloc_zone_pressure_relief` makes the zones
//! release what they do not use. It is not free (it walks the zones), so it runs only after a large
//! free, once per result, and never on the UI thread.

use std::sync::atomic::{AtomicBool, Ordering};

/// A free smaller than this is not worth a relief call (8 MiB).
pub const RELEASE_THRESHOLD_BYTES: usize = 8 * 1024 * 1024;

#[cfg(target_os = "macos")]
mod ffi {
    use std::ffi::c_void;

    // libSystem (always linked on macOS), like the declarations in `footprint`.
    extern "C" {
        /// Returns the bytes released. A null zone means every zone; a goal of 0 means as much as possible.
        pub fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
    }
}

/// Asks the allocator to return freed pages to the OS; the bytes released (0 off macOS).
///
/// macOS only: `malloc_zone_pressure_relief(NULL, 0)` on every zone. Elsewhere it does nothing.
/// Calling it again right away is harmless, there is just nothing left to release. It takes
/// milliseconds on a large heap, so call it from a worker thread, never from the GPUI foreground.
pub fn release_freed_pages() -> usize {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: a null zone and a goal of 0 are the documented "all zones, as much as possible"
        // arguments; the function takes no pointers it would dereference.
        unsafe { ffi::malloc_zone_pressure_relief(std::ptr::null_mut(), 0) }
    }
    #[cfg(not(target_os = "macos"))]
    {
        0
    }
}

/// Whether freeing `freed_bytes` is large enough to be worth a relief call.
pub fn worth_releasing(freed_bytes: usize) -> bool {
    freed_bytes > RELEASE_THRESHOLD_BYTES
}

/// [`release_freed_pages`] when `freed_bytes` is large; the caller must be off the UI thread.
/// Returns whether it ran.
pub fn release_after_free(freed_bytes: usize) -> bool {
    if !worth_releasing(freed_bytes) {
        return false;
    }
    release_freed_pages();
    true
}

/// Set while a background relief is queued, so a burst of frees (closing many results) costs one call.
static PENDING: AtomicBool = AtomicBool::new(false);

/// [`release_after_free`] for a caller that may be on the UI thread (a result being dropped): the
/// relief runs on the dbx-core runtime's blocking pool, after the caller has freed the memory.
/// Several requests while one is queued collapse into one. Does nothing off macOS.
pub fn release_after_free_in_background(freed_bytes: usize) {
    if !cfg!(target_os = "macos") || !worth_releasing(freed_bytes) {
        return;
    }
    if PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    match crate::services::runtime() {
        Ok(runtime) => {
            drop(runtime.spawn_blocking(|| {
                // Cleared first: a free that lands during the call queues the next one.
                PENDING.store(false, Ordering::Release);
                release_freed_pages();
            }));
        }
        Err(_) => PENDING.store(false, Ordering::Release),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releasing_twice_is_harmless() {
        let first = release_freed_pages();
        let second = release_freed_pages();
        if !cfg!(target_os = "macos") {
            assert_eq!((first, second), (0, 0));
        }
    }

    #[test]
    fn small_frees_do_not_call_it() {
        assert!(!worth_releasing(0));
        assert!(!worth_releasing(RELEASE_THRESHOLD_BYTES));
        assert!(worth_releasing(RELEASE_THRESHOLD_BYTES + 1));
        assert!(!release_after_free(1024));
        assert!(release_after_free(RELEASE_THRESHOLD_BYTES + 1));
    }

    #[test]
    fn background_release_collapses_and_never_panics() {
        for _ in 0..4 {
            release_after_free_in_background(RELEASE_THRESHOLD_BYTES * 2);
        }
        release_after_free_in_background(10);
    }
}
