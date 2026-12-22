// Tests src/buddy.rs on Windows with random work: nothing overlaps, nothing is lost, and it stays fast.
//   cargo run
#[path = "../../../src/buddy.rs"]
mod buddy;

use buddy::{Heap, PAGE};
use std::alloc::Layout;
use std::time::Instant;

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
}

fn mark(p: *mut u8, size: usize, tag: u8) {
    unsafe {
        // the ends and one byte in every 512: enough to see two blocks that overlap
        (0..size).step_by(512).chain([size - 1]).for_each(|i| p.add(i).write(tag));
    }
}
fn check(p: *mut u8, size: usize, tag: u8) {
    unsafe { (0..size).step_by(512).chain([size - 1]).for_each(|i| assert_eq!(p.add(i).read(), tag, "block {p:p} of {size} was changed by somebody else")) }
}

fn main() {
    let room = 256 << 20;
    for seed in 1..=6u64 {
        let memory: Vec<u8> = vec![0; room + PAGE];
        let start = memory.as_ptr() as usize;
        let mut h = Heap::new();
        unsafe {
            // two zones with a hole between them, like the hole below 4 GiB
            assert!(h.add(0, start + 5, start + room / 3));
            assert!(h.add(1, start + room / 2, start + room));
        }
        let (free, blocks, base) = (h.size - h.used, h.free_blocks, h.used);
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut live: Vec<(*mut u8, Layout, u8)> = Vec::new();
        let (mut full, mut in_place, mut moved) = (0, 0, 0);
        let clock = Instant::now();
        for i in 0..200_000 {
            let what = rng.below(100);
            if what < 52 {
                let size = match rng.below(20) { 0 => 1 + rng.below(3 << 20), 1..=3 => 1 + rng.below(40000), _ => 1 + rng.below(3000) };
                let align = if rng.below(10) == 0 { 1 << rng.below(17) } else { 8 };
                let layout = Layout::from_size_align(size, align).unwrap();
                let p = unsafe { h.alloc(layout) };
                if p.is_null() { full += 1; continue; }
                assert_eq!(p as usize % align, 0);
                assert!(p as usize >= start && p as usize + size <= start + room);
                mark(p, size, i as u8);
                live.push((p, layout, i as u8));
            } else if !live.is_empty() {
                let n = rng.below(live.len());
                let (p, layout, tag) = live[n];
                check(p, layout.size(), tag);
                if what < 60 {
                    let size = 1 + rng.below(layout.size() * 2);
                    if unsafe { h.resize(p, layout, size) } {
                        in_place += 1;
                        check(p, layout.size().min(size).div_ceil(512).saturating_sub(1) * 512 + 1, tag);
                        mark(p, size, tag);
                        live[n].1 = Layout::from_size_align(size, layout.align()).unwrap();
                    } else { moved += 1; }
                } else {
                    unsafe { h.dealloc(p, layout) };
                    live.swap_remove(n);
                }
            }
        }
        let time = clock.elapsed();
        assert_eq!(h.allocations, live.len());
        for (p, layout, tag) in live.drain(..) { check(p, layout.size(), tag); unsafe { h.dealloc(p, layout) } }
        assert_eq!(h.allocations, 0);
        assert!(h.used <= base + 14 * PAGE, "leaked {}", h.used - base);
        // everything joins again: one huge block fits
        let huge = Layout::from_size_align(room / 2 - (3 << 20), 4096).unwrap();
        let p = unsafe { h.alloc(huge) };
        assert!(!p.is_null(), "memory stayed in pieces: largest {} of {free}, {} pieces (was {blocks})", h.largest(), h.free_blocks);
        println!("seed {seed}: good, {:.0} ns each, full {full} times, resized {in_place} in place and {moved} not", time.as_nanos() as f64 / 200_000.0);
    }

    // speed with many blocks alive (the kernel with tens of thousands of files)
    let memory: Vec<u8> = vec![0; room];
    let mut h = Heap::new();
    let mut rng = Rng(5);
    unsafe {
        h.add(0, memory.as_ptr() as usize, memory.as_ptr() as usize + room);
        let mut live: Vec<(*mut u8, Layout)> = (0..200_000).map(|_| { let l = Layout::from_size_align(16 + rng.below(600), 8).unwrap(); (h.alloc(l), l) }).collect();
        let clock = Instant::now();
        for _ in 0..1_000_000 {
            let n = rng.below(live.len());
            h.dealloc(live[n].0, live[n].1);
            let l = Layout::from_size_align(16 + rng.below(600), 8).unwrap();
            live[n] = (h.alloc(l), l);
        }
        println!("200000 blocks alive: {} ns for one free + alloc", clock.elapsed().as_nanos() / 1_000_000);
    }
}
