//! A toy process whose memory layout keeps changing, for trying out memscope.
//!
//! ```sh
//! cargo run --example churn
//! ```
//!
//! Every second it grows a heap buffer, sometimes spawns a thread (each gets
//! its own anonymous stack mapping) and periodically frees everything again.

use std::thread;
use std::time::Duration;

fn main() {
    println!(
        "churn running as pid {}: open http://127.0.0.1:7878/#{}",
        std::process::id(),
        std::process::id()
    );

    let mut blocks: Vec<Vec<u8>> = Vec::new();
    let mut threads = Vec::new();
    for tick in 0..=u64::MAX {
        // glibc serves large allocations with their own mmap region (or, once its
        // adaptive threshold rises, from the brk heap); touching every page makes
        // the memory resident.
        let size = (1 + tick % 8) as usize * 1024 * 1024;
        blocks.push(vec![(tick % 255) as u8 + 1; size]);

        if tick % 3 == 0 {
            threads.push(thread::spawn(|| thread::sleep(Duration::from_secs(6))));
        }
        if tick % 15 == 14 {
            blocks.clear();
            blocks.shrink_to_fit();
        }
        threads.retain(|t| !t.is_finished());
        println!(
            "tick {tick}: {} blocks, {} MiB, {} threads",
            blocks.len(),
            blocks.iter().map(Vec::len).sum::<usize>() >> 20,
            threads.len()
        );
        thread::sleep(Duration::from_secs(1));
    }
}
