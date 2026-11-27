use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct TrackingAllocator;

pub static ALLOCATED: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 { unsafe {
        let size = layout.size();
        ALLOCATED.fetch_add(size, Ordering::SeqCst);
        System.alloc(layout)
    }}

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) { unsafe {
        let size = layout.size();
        ALLOCATED.fetch_sub(size, Ordering::SeqCst);
        System.dealloc(ptr, layout)
    }}

    unsafe fn realloc(
        &self,
        ptr: *mut u8,
        old_layout: Layout,
        new_size: usize,
    ) -> *mut u8 { unsafe {
        let old_size = old_layout.size();
        ALLOCATED.fetch_sub(old_size, Ordering::SeqCst);
        ALLOCATED.fetch_add(new_size, Ordering::SeqCst);
        System.realloc(ptr, old_layout, new_size)
    }}
}
/// Return the free pages of all jemalloc arenas to the OS now, instead of waiting for
/// the decay. Called once a large build is over: its transient memory (ASTs, pre-parse
/// payloads, build slack) was freed from several threads' arenas, and an idle server
/// does not allocate enough to drive the decay of all of them.
pub fn release_free_memory() {
    #[cfg(all(not(debug_assertions), any(target_os = "linux", target_os = "macos")))]
    {
        // "arena.<MALLCTL_ARENAS_ALL = 4096>.purge" is a void control: jemalloc rejects it
        // (EPERM) unless both the old and the new value pointers are null.
        // SAFETY: NUL-terminated name, no input or output buffers.
        unsafe {
            tikv_jemalloc_sys::mallctl(c"arena.4096.purge".as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), 0);
        }
    }
}
