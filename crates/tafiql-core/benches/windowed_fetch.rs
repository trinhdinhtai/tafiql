//! Windowed Fetch benchmarks on the simulated 10M-row table (ADR 0004).
//!
//! What the Result Grid will do over and over: open a Large Table and show
//! its first screen, scroll on into the next window, and jump deep into the
//! table. `budget.toml` holds the ceilings `bench_gate` enforces in CI.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{criterion_group, criterion_main, Criterion};
use tafiql_core::{Connection, SimulatedSource, WindowedTable, DEFAULT_WINDOW_ROWS};
use tokio::runtime::Runtime;

const ROWS: u64 = 10_000_000;
const SCREEN: u64 = 50;

fn bench_windowed_fetch(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let source: Arc<dyn Connection> = Arc::new(SimulatedSource::with_row_count(ROWS));
    let open = || open(&rt, source.clone());

    let mut group = c.benchmark_group("windowed_fetch");

    group.bench_function("open_and_first_screen", |b| {
        b.iter(|| {
            let mut table = open();
            rt.block_on(table.load(0..SCREEN)).unwrap();
            black_box(table.row(0).is_some())
        })
    });

    // Every iteration scrolls into a window not loaded yet.
    let mut table = open();
    let mut first = 0;
    group.bench_function("scroll_into_next_window", |b| {
        b.iter(|| {
            first = (first + DEFAULT_WINDOW_ROWS as u64) % (ROWS - SCREEN);
            rt.block_on(table.load(first..first + SCREEN)).unwrap();
            black_box(table.row(first).is_some())
        })
    });

    // Every iteration jumps somewhere new across the whole table.
    let mut table = open();
    let mut jump = 0u64;
    group.bench_function("jump_across_the_table", |b| {
        b.iter(|| {
            jump += 1;
            let first = (jump * 7_919_993) % (ROWS - SCREEN);
            rt.block_on(table.load(first..first + SCREEN)).unwrap();
            black_box(table.row(first).is_some())
        })
    });

    group.finish();
}

fn open(rt: &Runtime, source: Arc<dyn Connection>) -> WindowedTable {
    rt.block_on(WindowedTable::open(source, &SimulatedSource::table()))
        .unwrap()
}

criterion_group!(benches, bench_windowed_fetch);
criterion_main!(benches);
