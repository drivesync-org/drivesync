//! Returns free heap pages to the operating system after scope-wide work.
//!
//! glibc keeps memory freed by a thread in that thread's arena and returns it only
//! when the free space sits at the top of the arena and exceeds the trim threshold
//! (<https://www.gnu.org/software/libc/manual/html_node/Memory-Allocation-Tunables.html>).
//! A round that briefly holds every item of a large scope leaves such free space in
//! several arenas, which the process then keeps resident although nothing uses it.
//! `malloc_trim` releases free pages from every arena, including ones in the middle.

/// Releases free heap pages held by the allocator. Live allocations are untouched.
pub(crate) fn release_free_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only returns pages that the allocator already holds as free.
    unsafe {
        libc::malloc_trim(0);
    }
}
