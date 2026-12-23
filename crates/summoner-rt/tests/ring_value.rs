//! A group rung twice in one block carries two values: a chain thread that woke for the first and waits on the value it
//! read must be woken by the second (mutation `--cfg mutant_ring_same_value` fails it).
#![cfg(not(loom))]

use std::sync::atomic::Ordering;

use summoner_rt::rt::ring_group;
use summoner_rt::{AudioCounters, ChildPage};

#[test]
fn every_ring_of_a_block_is_a_new_value() {
    let (page, _object) = ChildPage::create().unwrap();
    let counters = AudioCounters::default();
    for group in 0..2 {
        let mut last = page.hub(group).load(Ordering::Acquire);
        for block in [0u64, 0, 0, 256, 256, 0] {
            ring_group(&page, group, block, &counters);
            let now = page.hub(group).load(Ordering::Acquire);
            assert_ne!(now, last, "group {group}, block {block}");
            last = now;
        }
    }
}
