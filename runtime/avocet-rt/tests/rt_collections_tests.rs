#![allow(unsafe_code)]

use avocet_rt::{
    AuditScope, alloc_stats, avocet_dup, avocet_list_drop, avocet_list_get, avocet_list_len,
    avocet_list_new, avocet_list_push, avocet_list_set, avocet_pin_enter, avocet_pin_exit,
    avocet_promote_atomic, avocet_str_append_owned, avocet_str_as_c_str, avocet_str_bytes,
    avocet_str_concat, avocet_str_contains, avocet_str_drop, avocet_str_eq, avocet_str_from_bool,
    avocet_str_from_f64, avocet_str_from_i64, avocet_str_len, avocet_str_new,
    avocet_str_starts_with, avocet_tagged_alloc, avocet_tagged_drop, avocet_tagged_field,
    avocet_tagged_new1, avocet_tagged_tag,
};

#[test]
fn owned_string_append_reuses_spare_capacity_and_grows_geometrically() {
    let scope = AuditScope::enter();
    unsafe {
        let prefix = avocet_str_new("한".as_ptr(), "한".len());
        let suffix = avocet_str_new(b"!".as_ptr(), 1);
        let address = avocet_str_as_c_str(prefix);
        let result = avocet_str_append_owned(prefix, suffix);
        assert_eq!(avocet_str_as_c_str(result), address);
        assert_eq!(avocet_str_bytes(result), "한!".as_bytes());
        assert_eq!(
            std::ffi::CStr::from_ptr(address.cast()).to_bytes(),
            "한!".as_bytes()
        );
        assert_eq!(avocet_str_append_owned(result, std::ptr::null()), result);
        assert!(avocet_str_drop(result));
        assert!(avocet_str_drop(suffix));

        let suffix = avocet_str_new(b"ab".as_ptr(), 2);
        for (iterations, expected_allocations) in [(50_000, 17), (200_000, 19)] {
            let before = alloc_stats();
            let mut result = std::ptr::null_mut();
            for _ in 0..iterations {
                result = avocet_str_append_owned(result, suffix);
            }
            assert_eq!(avocet_str_len(result), 2 * iterations);
            assert_eq!(
                alloc_stats().alloc_count - before.alloc_count,
                expected_allocations
            );
            assert!(avocet_str_drop(result));
        }
        assert!(avocet_str_drop(suffix));
    }
    let report = scope.finish();
    assert!(report.is_clean(), "{report:?}");
}

#[test]
fn owned_string_append_handles_small_and_large_suffixes_across_capacity_boundaries() {
    let scope = AuditScope::enter();
    unsafe {
        for base_len in 0usize..=20 {
            for suffix_len in 0usize..=16 {
                let base_bytes: Vec<u8> = (0..base_len).map(|i| b'a' + (i % 26) as u8).collect();
                let suf_bytes: Vec<u8> = (0..suffix_len).map(|i| b'A' + (i % 26) as u8).collect();
                let mut expected = base_bytes.clone();
                expected.extend_from_slice(&suf_bytes);

                let a = avocet_str_new(base_bytes.as_ptr(), base_bytes.len());
                let b = avocet_str_new(suf_bytes.as_ptr(), suf_bytes.len());
                let orig_addr = avocet_str_as_c_str(a);
                let out = avocet_str_append_owned(a, b);
                let expected_cap = base_len.next_power_of_two();
                if base_len + suffix_len <= expected_cap {
                    assert_eq!(
                        avocet_str_as_c_str(out),
                        orig_addr,
                        "expected in-place append for base_len={base_len}, suffix_len={suffix_len}"
                    );
                } else {
                    assert_ne!(
                        avocet_str_as_c_str(out),
                        orig_addr,
                        "expected reallocation for base_len={base_len}, suffix_len={suffix_len}"
                    );
                }
                assert_eq!(avocet_str_bytes(out), expected.as_slice());
                assert_eq!(
                    std::ffi::CStr::from_ptr(avocet_str_as_c_str(out).cast()).to_bytes(),
                    expected.as_slice()
                );
                assert!(avocet_str_drop(out));
                assert!(avocet_str_drop(b));
            }
        }
    }
    let report = scope.finish();
    assert!(report.is_clean(), "{report:?}");
}

#[test]
fn owned_string_append_preserves_aliases_and_foreign_addresses() {
    let scope = AuditScope::enter();
    unsafe {
        let suffix = avocet_str_new(b"!".as_ptr(), 1);
        let shared = avocet_str_new(b"abc".as_ptr(), 3);
        avocet_dup(shared);
        let result = avocet_str_append_owned(shared, suffix);
        assert_ne!(result, shared);
        assert_eq!(avocet_str_bytes(shared), b"abc");
        assert_eq!(avocet_str_bytes(result), b"abc!");
        let doubled = avocet_str_append_owned(result, result);
        assert_eq!(avocet_str_bytes(doubled), b"abc!abc!");
        assert!(avocet_str_drop(shared));
        assert!(avocet_str_drop(doubled));

        let pinned = avocet_str_new(b"xyz".as_ptr(), 3);
        avocet_pin_enter(pinned);
        let pinned_c = avocet_str_as_c_str(pinned);
        let result = avocet_str_append_owned(pinned, suffix);
        assert_ne!(result, pinned);
        assert_eq!(pinned_c, avocet_str_as_c_str(pinned));
        assert_eq!(std::ffi::CStr::from_ptr(pinned_c.cast()).to_bytes(), b"xyz");
        assert!(avocet_pin_exit(pinned));
        assert_eq!(avocet_str_bytes(result), b"xyz!");
        assert!(avocet_str_drop(result));

        let atomic = avocet_str_new(b"123".as_ptr(), 3);
        avocet_promote_atomic(atomic);
        let result = avocet_str_append_owned(atomic, suffix);
        assert_ne!(result, atomic);
        assert_eq!(avocet_str_bytes(result), b"123!");
        assert!(avocet_str_drop(result));
        assert!(avocet_str_drop(suffix));
    }
    let report = scope.finish();
    assert!(report.is_clean(), "{report:?}");
}

#[test]
fn perceus_heap_strings_lifecycle_concat_and_queries() {
    let scope = AuditScope::enter();
    unsafe {
        let a = avocet_str_new(b"Avocet".as_ptr(), 6);
        let b = avocet_str_new(b" Lang".as_ptr(), 5);
        let ab = avocet_str_concat(a, b);
        let expected = avocet_str_new(b"Avocet Lang".as_ptr(), 11);

        assert_eq!(avocet_str_len(a), 6);
        assert_eq!(avocet_str_len(ab), 11);
        assert_eq!(avocet_str_eq(ab, expected), 1);
        assert_eq!(avocet_str_eq(a, b), 0);
        assert_eq!(avocet_str_starts_with(ab, a), 1);
        assert_eq!(avocet_str_contains(ab, b), 1);

        let n = avocet_str_from_i64(-42);
        let f = avocet_str_from_f64(25.5);
        let t = avocet_str_from_bool(1);
        let expected_n = avocet_str_new(b"-42".as_ptr(), 3);
        let expected_f = avocet_str_new(b"25.5".as_ptr(), 4);
        let expected_t = avocet_str_new(b"true".as_ptr(), 4);

        assert_eq!(avocet_str_eq(n, expected_n), 1);
        assert_eq!(avocet_str_eq(f, expected_f), 1);
        assert_eq!(avocet_str_eq(t, expected_t), 1);

        for s in [
            a, b, ab, expected, n, f, t, expected_n, expected_f, expected_t,
        ] {
            assert!(avocet_str_drop(s));
        }
    }
    let report = scope.finish();
    assert!(report.is_clean(), "string lifecycle leaked: {report:?}");
    assert_eq!(report.allocs, 10);
    assert_eq!(report.frees, 10);
}

#[test]
fn str_from_i64_handles_boundaries_without_leaks() {
    let scope = AuditScope::enter();
    unsafe {
        for edge in [0i64, 1, -1, 9, -9, 10, -10, 42, i64::MAX, i64::MIN] {
            let formatted = avocet_str_from_i64(edge);
            let expected = edge.to_string();
            assert_eq!(avocet_str_bytes(formatted), expected.as_bytes());
            assert_eq!(
                std::ffi::CStr::from_ptr(avocet_str_as_c_str(formatted).cast()).to_bytes(),
                expected.as_bytes()
            );
            assert!(avocet_str_drop(formatted));
        }
    }
    let report = scope.finish();
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(report.allocs, 10);
    assert_eq!(report.frees, 10);
}

#[test]
fn perceus_dynamic_list_grow_index_and_drop() {
    let scope = AuditScope::enter();
    unsafe {
        let list = avocet_list_new(2);
        assert_eq!(avocet_list_len(list), 0);

        for i in 0..10_i64 {
            avocet_list_push(list, i * 10);
        }
        assert_eq!(avocet_list_len(list), 10);
        assert_eq!(avocet_list_get(list, 0), 0);
        assert_eq!(avocet_list_get(list, 7), 70);

        avocet_list_set(list, 7, 777);
        assert_eq!(avocet_list_get(list, 7), 777);

        assert!(avocet_list_drop(list));
    }
    let report = scope.finish();
    assert!(report.is_clean(), "list lifecycle leaked: {report:?}");
}

#[test]
fn tagged_union_box_layout_and_field_access() {
    let scope = AuditScope::enter();
    unsafe {
        let ok_box = avocet_tagged_new1(0, 1234);
        assert_eq!(avocet_tagged_tag(ok_box), 0);
        assert_eq!(avocet_tagged_field(ok_box, 0), 1234);

        let multi = avocet_tagged_alloc(3, 2);
        *(multi.add(8) as *mut i64) = 11;
        *(multi.add(16) as *mut i64) = 22;
        assert_eq!(avocet_tagged_tag(multi), 3);
        assert_eq!(avocet_tagged_field(multi, 0), 11);
        assert_eq!(avocet_tagged_field(multi, 1), 22);

        assert!(avocet_tagged_drop(ok_box, 1));
        assert!(avocet_tagged_drop(multi, 2));
    }
    let report = scope.finish();
    assert!(report.is_clean(), "tagged box lifecycle leaked: {report:?}");
    assert_eq!(report.allocs, 2);
    assert_eq!(report.frees, 2);
}
