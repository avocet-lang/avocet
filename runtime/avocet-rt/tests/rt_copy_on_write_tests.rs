//! MVS copy-on-write in the runtime (`avocet_cow_record`, `avocet_cow_layout`, `avocet_cow_list`, `avocet_arena_cow_owned_v1`):
//! a unique object is returned as is; a shared one is copied, the copy takes its own reference
//! to each heap child, and the caller's reference to the original is released, which leaves the
//! original with its other owners.

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicPtr, Ordering};

use avocet_rt::{
    ARENA_OK, ValueDescriptorV1, avocet_alloc, avocet_arena_cow_owned_v1, avocet_arena_drop,
    avocet_arena_insert_owned_v1, avocet_arena_len, avocet_arena_new_v1, avocet_cow_layout,
    avocet_cow_list, avocet_cow_record, avocet_drop, avocet_drop_with_dtor, avocet_dup,
    avocet_header_raw, avocet_is_unique, avocet_list_drop, avocet_list_drop_boxed, avocet_list_get,
    avocet_list_len, avocet_list_new, avocet_list_push, avocet_promote_atomic,
};

#[test]
fn a_unique_record_is_updated_in_place() {
    unsafe {
        let rec = avocet_alloc(16, 8);
        assert_eq!(avocet_cow_record(rec, 2, 0), rec);
        assert!(avocet_drop(rec, 16, 8));
        assert!(avocet_cow_record(std::ptr::null_mut(), 2, 0).is_null());
    }
}

#[test]
fn a_shared_record_is_copied_with_its_own_references_to_heap_children() {
    unsafe {
        let child = avocet_alloc(8, 8);
        let rec = avocet_alloc(16, 8);
        *(rec as *mut i64) = 42;
        *(rec as *mut *mut u8).add(1) = child;
        // A second owner of the record.
        avocet_dup(rec);
        assert_eq!(avocet_header_raw(rec), 1);

        let copy = avocet_cow_record(rec, 2, 0b10);
        assert_ne!(copy, rec);
        assert_eq!(*(copy as *const i64), 42);
        assert_eq!(*(copy as *const *mut u8).add(1), child);
        // The original keeps its other owner only; the child has two owners now.
        assert!(avocet_is_unique(rec));
        assert!(avocet_is_unique(copy));
        assert_eq!(avocet_header_raw(child), 1);

        // Updating the copy leaves the original unchanged.
        *(copy as *mut i64) = 7;
        assert_eq!(*(rec as *const i64), 42);

        // Releasing both records releases the child twice: the second release frees it.
        assert!(avocet_drop(rec, 16, 8));
        assert!(!avocet_drop(child, 8, 8));
        assert!(avocet_drop(copy, 16, 8));
        assert!(avocet_drop(child, 8, 8));
    }
}

#[test]
fn a_shared_list_is_copied_before_it_grows() {
    unsafe {
        let list = avocet_list_new(0);
        avocet_list_push(list, 1);
        avocet_list_push(list, 2);
        assert_eq!(avocet_cow_list(list, 0), list, "unique: no copy");

        avocet_dup(list);
        let copy = avocet_cow_list(list, 0);
        assert_ne!(copy, list);
        avocet_list_push(copy, 3);
        assert_eq!(avocet_list_len(list), 2);
        assert_eq!(avocet_list_len(copy), 3);
        assert_eq!(avocet_list_get(copy, 0), 1);
        assert!(avocet_is_unique(list));
        assert!(avocet_list_drop(list));
        assert!(avocet_list_drop(copy));
    }
}

#[test]
fn a_shared_list_of_heap_values_takes_a_reference_to_each() {
    unsafe {
        let elem = avocet_alloc(8, 8);
        let list = avocet_list_new(0);
        avocet_list_push(list, elem as i64);
        avocet_dup(list);
        let copy = avocet_cow_list(list, 1);
        assert_ne!(copy, list);
        assert_eq!(avocet_header_raw(elem), 1, "both lists own the element");
        // The lists hold the element as a raw word: release it once per list.
        assert!(avocet_list_drop(list));
        assert!(!avocet_drop(elem, 8, 8));
        assert!(avocet_list_drop(copy));
        assert!(avocet_drop(elem, 8, 8));
    }
}

#[test]
fn a_shared_pool_is_cloned_before_an_update() {
    unsafe {
        let word = ValueDescriptorV1::trivial(8, 8);
        let insert = |pool: *mut u8, mut value: i64| {
            let mut id = [0; 2];
            assert_eq!(
                avocet_arena_insert_owned_v1(pool, (&raw mut value).cast(), &mut id),
                ARENA_OK
            );
        };
        let mut pool = std::ptr::null_mut();
        assert_eq!(avocet_arena_new_v1(4, &word, &mut pool), ARENA_OK);
        insert(pool, 5);
        let mut copy = std::ptr::null_mut();
        assert_eq!(avocet_arena_cow_owned_v1(pool, &mut copy), ARENA_OK);
        assert_eq!(copy, pool, "unique: no copy");

        avocet_dup(pool);
        assert_eq!(avocet_arena_cow_owned_v1(pool, &mut copy), ARENA_OK);
        assert_ne!(copy, pool);
        insert(copy, 6);
        assert_eq!(avocet_arena_len(pool), 1);
        assert_eq!(avocet_arena_len(copy), 2);
        assert!(avocet_is_unique(pool));
        assert!(avocet_arena_drop(pool));
        assert!(avocet_arena_drop(copy));
    }
}

const WIDE: usize = 65 * 8;
/// Heap fields in the first word, the last word of a mask, and the word after it.
const WIDE_CHILDREN: [u64; 3] = [0, 63 * 8, 64 * 8];

unsafe fn cow_wide(record: *mut u8) -> *mut u8 {
    unsafe { avocet_cow_layout(record, WIDE, 8, WIDE_CHILDREN.as_ptr(), WIDE_CHILDREN.len()) }
}

/// A 65-word record that holds `child` in its first and last word and null in word 63.
unsafe fn wide_record(child: *mut u8) -> *mut u8 {
    unsafe {
        let record = avocet_alloc(WIDE, 8);
        for word in 0..65 {
            record.cast::<usize>().add(word).write(word);
        }
        for (offset, value) in WIDE_CHILDREN
            .into_iter()
            .zip([child, std::ptr::null_mut(), child])
        {
            record.add(offset as usize).cast::<*mut u8>().write(value);
        }
        avocet_dup(child);
        record
    }
}

#[test]
fn a_shared_wide_record_takes_a_reference_to_each_listed_field() {
    unsafe {
        let child = avocet_alloc(8, 8);
        let record = wide_record(child);
        assert_eq!(cow_wide(record), record, "unique: no copy");
        assert!(cow_wide(std::ptr::null_mut()).is_null());

        avocet_dup(record);
        let copy = cow_wide(record);
        assert_ne!(copy, record);
        for word in 0..65 {
            assert_eq!(
                copy.cast::<usize>().add(word).read(),
                record.cast::<usize>().add(word).read()
            );
        }
        assert!(avocet_is_unique(record));
        assert!(avocet_is_unique(copy));
        assert_eq!(avocet_header_raw(child), 3, "two fields in each record");

        assert!(avocet_drop(record, WIDE, 8));
        assert!(avocet_drop(copy, WIDE, 8));
        for last in [false, false, false, true] {
            assert_eq!(avocet_drop(child, 8, 8), last);
        }
    }
}

unsafe extern "C" fn release_wide_children(record: *mut u8) {
    for offset in WIDE_CHILDREN {
        unsafe { avocet_drop(record.add(offset as usize).cast::<*mut u8>().read(), 8, 8) };
    }
}

/// The other owner releases its reference while the record is copied: whoever releases last
/// frees the original, and its children stay with the copy.
#[test]
fn a_record_released_by_another_thread_during_the_copy_is_not_leaked() {
    const ROUNDS: usize = 20_000;
    let mut failures = 0;
    let shared = AtomicPtr::new(std::ptr::null_mut::<u8>());
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for round in 0..ROUNDS {
                let record = loop {
                    let record = shared.load(Ordering::Acquire);
                    if !record.is_null() {
                        break record;
                    }
                    std::thread::yield_now();
                };
                // Reach a different point of the copy in each round.
                for _ in 0..round % 64 {
                    std::hint::spin_loop();
                }
                unsafe { avocet_drop_with_dtor(record, WIDE, 8, Some(release_wide_children)) };
                shared.store(std::ptr::null_mut(), Ordering::Release);
            }
        });
        for _ in 0..ROUNDS {
            unsafe {
                let child = avocet_alloc(8, 8);
                let record = wide_record(child);
                avocet_promote_atomic(child);
                avocet_promote_atomic(record);
                avocet_dup(record);
                shared.store(record, Ordering::Release);
                let copy = cow_wide(record);
                while !shared.load(Ordering::Acquire).is_null() {
                    std::thread::yield_now();
                }
                // The copy, or the record itself if the other owner was first. A failure here
                // would leave the other thread waiting, so it is reported after both end.
                let sole_owner = avocet_is_unique(copy) && !avocet_drop(child, 8, 8);
                failures += usize::from(!sole_owner || !avocet_drop(child, 8, 8));
                avocet_drop(copy, WIDE, 8);
            }
        }
    });
    assert_eq!(
        failures, 0,
        "a leaked original keeps references to its children"
    );
}

/// As above for a list: whoever releases last frees the original with its buffer, and its
/// elements stay with the copy.
#[test]
fn a_list_released_by_another_thread_during_the_copy_is_not_leaked() {
    const ROUNDS: usize = 20_000;
    let mut failures = 0;
    let shared = AtomicPtr::new(std::ptr::null_mut::<u8>());
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for round in 0..ROUNDS {
                let list = loop {
                    let list = shared.load(Ordering::Acquire);
                    if !list.is_null() {
                        break list;
                    }
                    std::thread::yield_now();
                };
                // Reach a different point of the copy in each round.
                for _ in 0..round % 64 {
                    std::hint::spin_loop();
                }
                unsafe { avocet_list_drop_boxed(list, 8, None) };
                shared.store(std::ptr::null_mut(), Ordering::Release);
            }
        });
        for _ in 0..ROUNDS {
            unsafe {
                let elem = avocet_alloc(8, 8);
                let list = avocet_list_new(0);
                avocet_list_push(list, elem as i64);
                avocet_dup(elem);
                avocet_promote_atomic(elem);
                avocet_promote_atomic(list);
                avocet_dup(list);
                shared.store(list, Ordering::Release);
                let copy = avocet_cow_list(list, 1);
                while !shared.load(Ordering::Acquire).is_null() {
                    std::thread::yield_now();
                }
                // Our own reference and that of the one list left. A failure is reported
                // after both threads end, as the other one waits for the next list.
                let sole_owner = avocet_is_unique(copy) && !avocet_drop(elem, 8, 8);
                failures += usize::from(!sole_owner || !avocet_drop(elem, 8, 8));
                avocet_list_drop(copy);
            }
        }
    });
    assert_eq!(
        failures, 0,
        "a leaked original keeps references to its elements"
    );
}
