//! Test-only interval counters for isolated manual cost fixtures.
//!
//! Rust allocation requests exclude allocations internal to C libraries. SQLite
//! statement counters start after opening/schema initialization and never retain
//! SQL or bound values. Background account work within the interval is included.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static REQUESTED_BYTES: AtomicU64 = AtomicU64::new(0);
static STATEMENTS: AtomicU64 = AtomicU64::new(0);
static QUERIES: AtomicU64 = AtomicU64::new(0);
static LIVE_BYTES: AtomicU64 = AtomicU64::new(0);
static BASE_BYTES: AtomicU64 = AtomicU64::new(0);
static PEAK_BYTES: AtomicU64 = AtomicU64::new(0);
static CONTEXT_ASSEMBLIES: AtomicU64 = AtomicU64::new(0);
static CONTEXT_FILES: AtomicU64 = AtomicU64::new(0);
static INVENTORY_ENUMERATIONS: AtomicU64 = AtomicU64::new(0);
static INVENTORY_ROWS: AtomicU64 = AtomicU64::new(0);

/// Scope-wide work counted by cost fixtures.
#[derive(Clone, Copy)]
pub(crate) enum Work {
    /// One complete Context assembly and the number of Files it built.
    ContextAssembly(usize),
    /// One complete Inventory scope enumeration and the number of rows it returned.
    InventoryEnumeration(usize),
}

/// Records scope-wide work while an interval is being measured.
pub(crate) fn work(work: Work) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let (calls, items, count) = match work {
        Work::ContextAssembly(files) => (&CONTEXT_ASSEMBLIES, &CONTEXT_FILES, files),
        Work::InventoryEnumeration(rows) => (&INVENTORY_ENUMERATIONS, &INVENTORY_ROWS, rows),
    };
    calls.fetch_add(1, Ordering::Relaxed);
    items.fetch_add(count as u64, Ordering::Relaxed);
}

struct CountingAllocator;
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;
fn allocation(bytes: usize) {
    let live = LIVE_BYTES.fetch_add(bytes as u64, Ordering::Relaxed) + bytes as u64;
    if ENABLED.load(Ordering::Relaxed) {
        PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        REQUESTED_BYTES.fetch_add(bytes as u64, Ordering::Relaxed);
    }
}
// SAFETY: Every operation forwards the original pointer/layout to System. The
// counters allocate no memory and do not change ownership or allocation results.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        allocation(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        allocation(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE_BYTES.fetch_sub(layout.size() as u64, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let moved = unsafe { System.realloc(ptr, layout, size) };
        if !moved.is_null() {
            LIVE_BYTES.fetch_sub(layout.size() as u64, Ordering::Relaxed);
            allocation(size);
        }
        moved
    }
}

pub(crate) fn begin() {
    assert!(
        !ENABLED.swap(false, Ordering::SeqCst),
        "run cost fixtures in isolation"
    );
    for counter in [
        &ALLOCATIONS,
        &REQUESTED_BYTES,
        &STATEMENTS,
        &QUERIES,
        &CONTEXT_ASSEMBLIES,
        &CONTEXT_FILES,
        &INVENTORY_ENUMERATIONS,
        &INVENTORY_ROWS,
    ] {
        counter.store(0, Ordering::Relaxed);
    }
    let live = LIVE_BYTES.load(Ordering::SeqCst);
    BASE_BYTES.store(live, Ordering::SeqCst);
    PEAK_BYTES.store(live, Ordering::SeqCst);
    ENABLED.store(true, Ordering::SeqCst);
}

/// Rust heap bytes live now, including everything retained since the process started.
pub(crate) fn live_bytes() -> u64 {
    LIVE_BYTES.load(Ordering::SeqCst)
}

/// Interval counters; see [`Counts`].
pub(crate) fn end() -> Counts {
    ENABLED.store(false, Ordering::SeqCst);
    Counts {
        allocations: ALLOCATIONS.load(Ordering::SeqCst),
        requested_bytes: REQUESTED_BYTES.load(Ordering::SeqCst),
        statements: STATEMENTS.load(Ordering::SeqCst),
        queries: QUERIES.load(Ordering::SeqCst),
        peak_heap_growth_bytes: PEAK_BYTES
            .load(Ordering::SeqCst)
            .saturating_sub(BASE_BYTES.load(Ordering::SeqCst)),
        context_assemblies: CONTEXT_ASSEMBLIES.load(Ordering::SeqCst),
        context_files: CONTEXT_FILES.load(Ordering::SeqCst),
        inventory_enumerations: INVENTORY_ENUMERATIONS.load(Ordering::SeqCst),
        inventory_rows: INVENTORY_ROWS.load(Ordering::SeqCst),
    }
}

/// Process-wide interval counters, including background account work.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Counts {
    pub(crate) allocations: u64,
    pub(crate) requested_bytes: u64,
    pub(crate) statements: u64,
    pub(crate) queries: u64,
    /// Highest live Rust heap during the interval above its value at `begin`.
    pub(crate) peak_heap_growth_bytes: u64,
    pub(crate) context_assemblies: u64,
    pub(crate) context_files: u64,
    pub(crate) inventory_enumerations: u64,
    pub(crate) inventory_rows: u64,
}

/// Uses SQLite's statement trace callback, https://sqlite.org/c3ref/trace_v2.html.
/// The callback only counts; it neither records SQL nor calls back into SQLite.
pub(crate) fn trace(connection: &rusqlite::Connection) {
    // SAFETY: The borrowed connection is open; the static callback has no user
    // pointer and remains valid for the connection's lifetime.
    let status = unsafe {
        rusqlite::ffi::sqlite3_trace_v2(
            connection.handle(),
            rusqlite::ffi::SQLITE_TRACE_STMT,
            Some(statement),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(status, rusqlite::ffi::SQLITE_OK);
}
unsafe extern "C" fn statement(
    _: u32,
    _: *mut std::ffi::c_void,
    _: *mut std::ffi::c_void,
    sql: *mut std::ffi::c_void,
) -> i32 {
    if ENABLED.load(Ordering::Relaxed) {
        STATEMENTS.fetch_add(1, Ordering::Relaxed);
        if !sql.is_null() {
            // SAFETY: SQLITE_TRACE_STMT supplies a valid NUL-terminated SQL
            // string for the duration of this callback. It is not retained.
            let sql = unsafe { std::ffi::CStr::from_ptr(sql.cast()) }.to_bytes();
            if sql.starts_with(b"SELECT") || sql.starts_with(b"WITH") {
                QUERIES.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    0
}
