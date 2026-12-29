//! rustc -O tools/bench-layout.rs -o /tmp/layout && /tmp/layout
//! Measure lookup including index construction, independently of client I/O.
use std::{collections::HashMap, hint::black_box, time::Instant};

fn measure(mut lookup: impl FnMut() -> u64) -> (u128, u128) {
    let mut samples = [0; 201];
    for sample in &mut samples {
        let start = Instant::now();
        for _ in 0..20 {
            black_box(lookup());
        }
        *sample = start.elapsed().as_nanos() / 20;
    }
    samples.sort_unstable();
    (samples[100], samples[190])
}
fn main() {
    for count in [20, 100, 500] {
        let ids: Vec<u64> = (1..=count).collect();
        let wanted: Vec<_> = ids.iter().rev().copied().chain([count + 1]).collect();
        let linear = || {
            wanted
                .iter()
                .filter_map(|id| black_box(&ids).iter().position(|k| k == id))
                .fold(0u64, |sum, i| sum.wrapping_mul(31).wrapping_add(i as u64))
        };
        let indexed = || {
            let indices: HashMap<_, _> = black_box(&ids)
                .iter()
                .enumerate()
                .map(|(i, k)| (*k, i))
                .collect();
            wanted
                .iter()
                .filter_map(|id| indices.get(id))
                .fold(0u64, |sum, &i| sum.wrapping_mul(31).wrapping_add(i as u64))
        };
        let binary = || {
            wanted
                .iter()
                .filter_map(|id| black_box(&ids).binary_search(id).ok())
                .fold(0u64, |sum, i| sum.wrapping_mul(31).wrapping_add(i as u64))
        };
        assert_eq!(linear(), indexed());
        assert_eq!(binary(), indexed());
        println!(
            "{count}: linear {:?} indexed {:?} binary {:?} (median,p95 ns)",
            measure(linear),
            measure(indexed),
            measure(binary)
        );
    }
}
