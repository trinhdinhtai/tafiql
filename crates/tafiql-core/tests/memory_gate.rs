//! The Result Grid memory gate (ADR 0004): browsing the simulated
//! 10M-row table through the Windowed Fetch engine stays under 300MB and
//! flat — memory after scrolling millions of rows and jumping across the
//! whole table is what it was after the first screens.
//!
//! A counting allocator measures every live heap byte in this test binary,
//! so it holds exactly one test.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tafiql_core::{SimulatedSource, WindowedTable};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const MB: usize = 1024 * 1024;
const ROWS: u64 = 10_000_000;
const VIEWPORT: u64 = 50;

/// Scroll a viewport through `rows`, checking every screen's first row.
async fn scroll(table: &mut WindowedTable, rows: std::ops::Range<u64>) {
    let mut first = rows.start;
    while first < rows.end {
        table.load(first..first + VIEWPORT).await.unwrap();
        let id = table.row(first).expect("loaded").get(0).unwrap();
        assert_eq!(id, (first + 1).to_string());
        first += VIEWPORT;
    }
}

#[tokio::test]
async fn browsing_the_10m_row_simulation_stays_under_300mb_and_flat() {
    let source = Arc::new(SimulatedSource::with_row_count(ROWS));
    let mut table = WindowedTable::open(source, &SimulatedSource::table())
        .await
        .unwrap();

    // The first million rows, screen by screen.
    scroll(&mut table, 0..1_000_000).await;
    let after_first_screens = LIVE.load(Ordering::Relaxed);

    // Jumps spread over the whole table, as a dragged scrollbar would.
    for jump in 0..200u64 {
        let first = (jump * 7_919_993) % (ROWS - VIEWPORT);
        table.load(first..first + VIEWPORT).await.unwrap();
        let id = table.row(first).expect("loaded").get(0).unwrap();
        assert_eq!(id, (first + 1).to_string());
    }

    // The last million rows, to the very end.
    scroll(&mut table, ROWS - 1_000_000..ROWS).await;
    assert_eq!(table.known_len(), Some(ROWS));
    let after_everything = LIVE.load(Ordering::Relaxed);

    let peak = PEAK.load(Ordering::Relaxed);
    assert!(peak < 300 * MB, "peak {} MB", peak / MB);
    let growth = after_everything.saturating_sub(after_first_screens);
    assert!(
        growth < 8 * MB,
        "memory grew {} KB while browsing",
        growth / 1024
    );
}
