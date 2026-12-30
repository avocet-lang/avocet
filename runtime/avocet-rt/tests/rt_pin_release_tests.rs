//! RFC-0004 rule 2 on every release path: a pinned object whose last owner drops is parked,
//! reused or copied objects leave the pinned bytes untouched, and the final unpin releases the
//! parked object with its children (hotfix 2026-12-25, pinned object release).

#![allow(unsafe_code)]

use std::mem::{align_of, size_of};

use avocet_rt::alloc::{avocet_cow_bytes, avocet_cow_layout};
use avocet_rt::{
    AuditReport, AuditScope, avocet_alloc, avocet_alloc_at, avocet_cow_list, avocet_cow_record,
    avocet_deferred_pending, avocet_drop_deferred, avocet_drop_deferred_budget,
    avocet_drop_reuse_sized, avocet_dup, avocet_enqueue_deferred_child, avocet_list_data,
    avocet_list_drop, avocet_list_drop_boxed, avocet_list_get, avocet_list_len, avocet_list_new,
    avocet_list_push, avocet_pin_enter, avocet_pin_exit, header_ptr_const, pin_stats,
    reset_pin_stats,
};

/// A record `{ child, n }` whose `child` is null or another `Pair`.
#[repr(C)]
struct Pair {
    child: *mut u8,
    n: i64,
}

const SIZE: usize = size_of::<Pair>();
const ALIGN: usize = align_of::<Pair>();

/// The deferred child scanner LLVM generates: it queues the child instead of recursing.
unsafe extern "C" fn scan_pair(payload: *mut u8) {
    let pair = unsafe { &*payload.cast::<Pair>() };
    unsafe { avocet_enqueue_deferred_child(pair.child, SIZE, ALIGN, Some(scan_pair)) };
}

fn pair(child: *mut u8, n: i64) -> *mut u8 {
    let p = avocet_alloc(SIZE, ALIGN);
    unsafe { p.cast::<Pair>().write(Pair { child, n }) };
    p
}

fn read(p: *mut u8) -> (*mut u8, i64) {
    let pair = unsafe { &*p.cast::<Pair>() };
    (pair.child, pair.n)
}

fn owners(p: *mut u8) -> Option<u64> {
    unsafe { &*header_ptr_const(p) }.strong_count()
}

fn assert_clean(report: AuditReport) {
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(report.allocs, report.frees, "{report:?}");
}

#[test]
fn last_owner_through_drop_deferred_parks_until_the_final_unpin() {
    reset_pin_stats();
    let audit = AuditScope::enter();
    let child = pair(std::ptr::null_mut(), 1);
    let parent = pair(child, 7);
    unsafe {
        avocet_pin_enter(parent);
        assert!(
            !avocet_drop_deferred(parent, SIZE, ALIGN, Some(scan_pair)),
            "a pinned object is parked, not freed"
        );
        assert_eq!(read(parent), (child, 7), "foreign code still reads it");
        assert_eq!(read(child).1, 1, "its children stay alive");
        assert!(avocet_pin_exit(parent));
    }
    assert_eq!(
        avocet_deferred_pending(),
        0,
        "the unpin drains what the scan queued"
    );
    assert_eq!(pin_stats().parked_frees, 1);
    assert_clean(audit.finish());
}

#[test]
fn budgeted_drop_parks_a_pinned_object() {
    let audit = AuditScope::enter();
    let parent = pair(std::ptr::null_mut(), 3);
    unsafe {
        avocet_pin_enter(parent);
        assert!(!avocet_drop_deferred_budget(
            parent,
            SIZE,
            ALIGN,
            Some(scan_pair),
            0
        ));
        assert_eq!(
            avocet_deferred_pending(),
            0,
            "nothing queued for a pinned object"
        );
        assert_eq!(read(parent).1, 3);
        avocet_pin_exit(parent);
    }
    assert_clean(audit.finish());
}

#[test]
fn pinned_child_released_by_its_parent_is_parked() {
    let audit = AuditScope::enter();
    let grandchild = pair(std::ptr::null_mut(), 1);
    let inner = pair(grandchild, 2);
    let outer = pair(inner, 3);
    unsafe {
        avocet_pin_enter(inner);
        assert!(avocet_drop_deferred(outer, SIZE, ALIGN, Some(scan_pair)));
        assert_eq!(
            read(inner),
            (grandchild, 2),
            "the pinned child survives its parent"
        );
        assert_eq!(read(grandchild).1, 1);
        avocet_pin_exit(inner);
    }
    assert_eq!(avocet_deferred_pending(), 0);
    assert_clean(audit.finish());
}

#[test]
fn nested_pins_release_the_parked_object_at_the_outermost_exit() {
    let audit = AuditScope::enter();
    let parent = pair(pair(std::ptr::null_mut(), 1), 5);
    unsafe {
        avocet_pin_enter(parent);
        avocet_pin_enter(parent);
        avocet_drop_deferred(parent, SIZE, ALIGN, Some(scan_pair));
        assert!(!avocet_pin_exit(parent));
        assert_eq!(read(parent).1, 5, "an inner exit keeps it parked");
        assert!(avocet_pin_exit(parent));
    }
    assert_clean(audit.finish());
}

#[test]
fn fbip_reuse_moves_a_pinned_object_to_a_fresh_token() {
    let audit = AuditScope::enter();
    let child = pair(std::ptr::null_mut(), 1);
    let parent = pair(child, 7);
    unsafe {
        avocet_pin_enter(parent);
        let token = avocet_drop_reuse_sized(parent, SIZE, ALIGN);
        assert!(!token.is_null() && token != parent, "a fresh token");
        assert_eq!(read(token), (child, 7), "the token holds the fields");
        assert_eq!(
            owners(child),
            Some(1),
            "the child moved: no reference was added"
        );
        // The reuse path releases the field it replaces and overwrites the token.
        let reused = avocet_alloc_at(token, SIZE, ALIGN);
        assert!(avocet_drop_deferred(
            read(reused).0,
            SIZE,
            ALIGN,
            Some(scan_pair)
        ));
        reused.cast::<Pair>().write(Pair {
            child: std::ptr::null_mut(),
            n: 9,
        });
        assert_eq!(read(parent), (child, 7), "the pinned bytes are unchanged");
        avocet_pin_exit(parent);
        avocet_drop_deferred(reused, SIZE, ALIGN, Some(scan_pair));
    }
    assert_clean(audit.finish());
}

#[test]
fn fbip_reuse_of_a_shared_pinned_object_drops_one_reference() {
    let audit = AuditScope::enter();
    let parent = pair(std::ptr::null_mut(), 7);
    unsafe {
        avocet_rt::avocet_dup(parent);
        avocet_pin_enter(parent);
        assert!(avocet_drop_reuse_sized(parent, SIZE, ALIGN).is_null());
        assert_eq!(owners(parent), Some(1));
        avocet_pin_exit(parent);
        avocet_drop_deferred(parent, SIZE, ALIGN, Some(scan_pair));
    }
    assert_clean(audit.finish());
}

#[test]
fn fbip_reuse_of_an_unpinned_unique_object_returns_it() {
    let audit = AuditScope::enter();
    let parent = pair(std::ptr::null_mut(), 7);
    unsafe {
        assert_eq!(avocet_drop_reuse_sized(parent, SIZE, ALIGN), parent);
        avocet_drop_deferred(parent, SIZE, ALIGN, Some(scan_pair));
    }
    assert_clean(audit.finish());
}

#[test]
fn record_copy_on_write_does_not_change_a_pinned_record() {
    let audit = AuditScope::enter();
    let child = pair(std::ptr::null_mut(), 1);
    let parent = pair(child, 7);
    unsafe {
        avocet_pin_enter(parent);
        let copy = avocet_cow_record(parent, 2, 0b01);
        assert!(copy != parent, "a pinned record is copied");
        assert_eq!(owners(child), Some(1), "the child moved to the copy");
        (*copy.cast::<Pair>()).n = 9;
        assert_eq!(read(parent), (child, 7), "the pinned bytes are unchanged");
        avocet_pin_exit(parent);
        assert_eq!(
            read(child).1,
            1,
            "the unpin leaves the moved child to the copy"
        );
        avocet_drop_deferred(copy, SIZE, ALIGN, Some(scan_pair));
    }
    assert_clean(audit.finish());
}

#[test]
fn byte_copy_on_write_does_not_change_a_pinned_record() {
    let audit = AuditScope::enter();
    let record = avocet_alloc(12, 4);
    unsafe {
        record.cast::<[u32; 3]>().write([1, 2, 3]);
        avocet_pin_enter(record);
        let copy = avocet_cow_bytes(record, 12, 4);
        assert!(copy != record);
        (*copy.cast::<[u32; 3]>())[0] = 9;
        assert_eq!(*record.cast::<[u32; 3]>(), [1, 2, 3]);
        avocet_pin_exit(record);
        avocet_rt::avocet_drop(copy, 12, 4);
    }
    assert_clean(audit.finish());
}

#[test]
fn wide_record_copy_on_write_does_not_change_a_pinned_record() {
    const WIDE: usize = 65 * 8;
    const LAST: usize = WIDE - 8;
    let audit = AuditScope::enter();
    let child = pair(std::ptr::null_mut(), 1);
    let record = avocet_alloc(WIDE, 8);
    unsafe {
        record.write_bytes(0, WIDE);
        record.add(LAST).cast::<*mut u8>().write(child);
        avocet_pin_enter(record);
        let copy = avocet_cow_layout(record, WIDE, 8, &(LAST as u64), 1);
        assert!(copy != record, "a pinned record is copied");
        assert_eq!(owners(child), Some(1), "the child moved to the copy");
        copy.cast::<i64>().write(9);
        assert_eq!(record.cast::<i64>().read(), 0);
        assert_eq!(record.add(LAST).cast::<*mut u8>().read(), child);
        avocet_pin_exit(record);
        assert_eq!(read(copy.add(LAST).cast::<*mut u8>().read()).1, 1);
        avocet_rt::avocet_drop(copy, WIDE, 8);
        avocet_rt::avocet_drop(child, SIZE, ALIGN);
    }
    assert_clean(audit.finish());
}

#[test]
fn unpinned_unique_record_is_changed_in_place() {
    let audit = AuditScope::enter();
    let parent = pair(std::ptr::null_mut(), 7);
    unsafe {
        assert_eq!(avocet_cow_record(parent, 2, 0b01), parent);
        avocet_drop_deferred(parent, SIZE, ALIGN, Some(scan_pair));
    }
    assert_clean(audit.finish());
}

#[test]
fn pinned_list_of_boxes_releases_its_elements_at_the_final_unpin() {
    let audit = AuditScope::enter();
    let list = avocet_list_new(2);
    let element = pair(pair(std::ptr::null_mut(), 1), 2);
    unsafe {
        avocet_list_push(list, element as i64);
        avocet_pin_enter(list);
        assert!(!avocet_list_drop_boxed(list, SIZE, Some(scan_pair)));
        assert_eq!(read(element).1, 2, "elements stay alive while pinned");
        avocet_pin_exit(list);
    }
    assert_eq!(avocet_deferred_pending(), 0);
    assert_clean(audit.finish());
}

static SCANNED_ON_OTHER_THREAD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

unsafe extern "C" fn count_scan(payload: *mut u8) {
    SCANNED_ON_OTHER_THREAD.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    unsafe { scan_pair(payload) };
}

/// Asynchronous C I/O may finish on another thread: its `release()` releases the parked object
/// and its children there, through that thread's deferred free-list.
#[test]
fn release_on_another_thread_frees_the_parked_object_there() {
    let child = pair(std::ptr::null_mut(), 1);
    let parent = pair(child, 7);
    unsafe {
        avocet_pin_enter(parent);
        assert!(!avocet_drop_deferred(parent, SIZE, ALIGN, Some(count_scan)));
    }
    let address = parent as usize;
    std::thread::spawn(move || {
        let parent = address as *mut u8;
        assert_eq!(read(parent).1, 7, "still readable on the completing thread");
        unsafe { assert!(avocet_pin_exit(parent)) };
        assert_eq!(
            avocet_deferred_pending(),
            0,
            "that thread drained the queued child"
        );
    })
    .join()
    .unwrap();
    assert_eq!(
        SCANNED_ON_OTHER_THREAD.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the parked object was released exactly once"
    );
}

/// LLVM Release stores elements directly into the list `avocet_cow_list` returns.
#[test]
fn copy_on_write_moves_a_pinned_list_to_a_fresh_one() {
    let audit = AuditScope::enter();
    let list = avocet_list_new(4);
    unsafe {
        avocet_list_push(list, 1);
        avocet_list_push(list, 2);
        let foreign = avocet_list_data(list).cast::<i64>();
        avocet_pin_enter(list);
        let fresh = avocet_cow_list(list, 0);
        assert_ne!(fresh, list);
        assert_eq!(
            avocet_cow_list(fresh, 0),
            fresh,
            "the fresh list is not pinned: later updates are in place"
        );
        *avocet_list_data(fresh).cast::<i64>() = 100;
        assert_eq!((*foreign, *foreign.add(1)), (1, 2));
        assert_eq!((avocet_list_len(fresh), avocet_list_get(fresh, 1)), (2, 2));
        avocet_list_drop(fresh);
        assert_eq!(*foreign, 1, "C still reads the parked list");
        assert!(avocet_pin_exit(list));
    }
    assert_clean(audit.finish());
}

#[test]
fn copy_on_write_of_a_pinned_list_moves_its_heap_elements() {
    let audit = AuditScope::enter();
    let list = avocet_list_new(1);
    let element = pair(std::ptr::null_mut(), 1);
    unsafe {
        avocet_list_push(list, element as i64);
        avocet_pin_enter(list);
        let fresh = avocet_cow_list(list, 1);
        assert_eq!(owners(element), Some(1), "moved, not shared");
        assert!(avocet_pin_exit(list));
        assert_eq!(read(element).1, 1, "the unpin leaves the element alone");
        avocet_list_drop_boxed(fresh, SIZE, Some(scan_pair));
    }
    assert_clean(audit.finish());
}

#[test]
fn copy_on_write_of_a_pinned_shared_list_keeps_the_other_owner() {
    let audit = AuditScope::enter();
    let list = avocet_list_new(1);
    unsafe {
        avocet_list_push(list, 7);
        avocet_dup(list);
        avocet_pin_enter(list);
        let fresh = avocet_cow_list(list, 0);
        assert_ne!(fresh, list);
        assert_eq!(owners(list), Some(1));
        assert!(avocet_pin_exit(list));
        assert!(avocet_list_drop(list));
        assert!(avocet_list_drop(fresh));
    }
    assert_clean(audit.finish());
}
