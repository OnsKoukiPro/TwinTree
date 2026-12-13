//! Reproducible wide-tree scan exercise. Use an external profiler for peak RSS.
use anyhow::{Result, ensure};
use std::{fs, time::Instant};
use twintree::Store;

fn main() -> Result<()> {
    let count: usize = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "10000".into())
        .parse()?;
    let temp = tempfile::tempdir()?;
    let local = temp.path().join("local");
    let remote = temp.path().join("remote");
    fs::create_dir(&local)?;
    fs::create_dir(&remote)?;
    for index in 0..count {
        fs::write(local.join(format!("file-{index:08}")), [])?;
    }
    let mut store = Store::initialize(&temp.path().join("state.db"), &local, &remote)?;
    let start = Instant::now();
    ensure!(store.record_scan()? == (count, 0), "Wrong initial count");
    let initial = start.elapsed();
    ensure!(
        store.for_each_change(|_| Ok(()))? == count,
        "Missing initial changes"
    );
    let start = Instant::now();
    ensure!(store.record_scan()? == (count, 0), "Wrong repeated count");
    let repeated = start.elapsed();
    ensure!(
        store.for_each_change(|_| Ok(()))? == 0,
        "Unexpected repeated changes"
    );
    println!("entries={count} initial_scan={initial:?} repeated_scan={repeated:?}");
    Ok(())
}
