//! Count Perceus heap objects in the runtime operations used by the string benchmarks.

use avocet_rt::core::avocet_str_chars;
use avocet_rt::{
    alloc_stats, avocet_list_drop_str, avocet_list_len, avocet_str_concat, avocet_str_drop,
    avocet_str_len, avocet_str_new,
};

fn count_appends(iterations: usize) {
    // The runtime returns fresh owned strings. The suffix is kept alive across the loop.
    unsafe {
        let suffix = avocet_str_new(b"ab".as_ptr(), 2);
        let mut string = avocet_str_new(b"".as_ptr(), 0);
        let before = alloc_stats();
        for _ in 0..iterations {
            let next = avocet_str_concat(string, suffix);
            avocet_str_drop(string);
            string = next;
        }
        let after = alloc_stats();
        assert_eq!(avocet_str_len(string) as usize, 2 * iterations);
        println!(
            "string_append {iterations}: {} allocations",
            after.alloc_count - before.alloc_count
        );
        avocet_str_drop(string);
        avocet_str_drop(suffix);
    }
}

fn count_chars(size: usize) {
    let input = "abcdefgh".repeat(size / 8);
    // Count only the materialization, with the input and result both live at the second sample.
    unsafe {
        let string = avocet_str_new(input.as_ptr(), input.len());
        let before = alloc_stats();
        let list = avocet_str_chars(string);
        let after = alloc_stats();
        assert_eq!(avocet_list_len(list) as usize, size);
        println!(
            "string_chars {size}: {} allocations",
            after.alloc_count - before.alloc_count
        );
        avocet_list_drop_str(list);
        avocet_str_drop(string);
    }
}

fn main() {
    for iterations in [50_000, 200_000] {
        count_appends(iterations);
    }
    for size in [1_000_000, 10_000_000] {
        count_chars(size);
    }
    assert_eq!(alloc_stats().live_objects, 0);
}
