//! Fail when a criterion benchmark breaks its Performance Budget ceiling
//! (ADR 0004).
//!
//! Run after `cargo bench`, from the workspace root:
//! `cargo run -p tafiql-core --example bench_gate [budget.toml] [criterion dir]`.
//! Defaults: `crates/tafiql-core/benches/budget.toml` and `target/criterion`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(serde::Deserialize)]
struct Budget {
    /// Benchmark id (`group/function`) to mean-time ceiling in microseconds.
    ceilings_us: BTreeMap<String, f64>,
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let budget_path = args
        .next()
        .unwrap_or_else(|| "crates/tafiql-core/benches/budget.toml".into());
    let criterion_dir = PathBuf::from(args.next().unwrap_or_else(|| "target/criterion".into()));

    let budget: Budget = match std::fs::read_to_string(&budget_path)
        .map_err(|e| e.to_string())
        .and_then(|text| toml::from_str(&text).map_err(|e| e.to_string()))
    {
        Ok(budget) => budget,
        Err(e) => {
            eprintln!("cannot read {budget_path}: {e}");
            return ExitCode::FAILURE;
        }
    };

    let mut failed = false;
    for (id, ceiling_us) in &budget.ceilings_us {
        match mean_us(&criterion_dir, id) {
            Ok(mean) if mean <= *ceiling_us => {
                println!("ok    {id}: {mean:.1} µs (ceiling {ceiling_us} µs)");
            }
            Ok(mean) => {
                println!("OVER  {id}: {mean:.1} µs exceeds the {ceiling_us} µs ceiling");
                failed = true;
            }
            Err(e) => {
                println!("MISS  {id}: {e}");
                failed = true;
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// The latest run's mean time of benchmark `id`, in microseconds.
fn mean_us(criterion_dir: &Path, id: &str) -> Result<f64, String> {
    let path = criterion_dir.join(id).join("new").join("estimates.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("no result at {}: {e}", path.display()))?;
    let estimates: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    estimates["mean"]["point_estimate"]
        .as_f64()
        .map(|ns| ns / 1000.0)
        .ok_or_else(|| format!("{}: no mean.point_estimate", path.display()))
}
