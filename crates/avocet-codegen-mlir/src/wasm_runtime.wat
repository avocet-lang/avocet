;; Runtime of the wasm32-wasip2 backend (DESIGN-CG-005): the allocator, reference counts and
;; typed release, lists, `std.arena.Pool` and Map. `build.rs` assembles this file; the emitter
;; copies the function bodies a module reaches and calls `$name` as `FN_NAME`. `$cabi_realloc`
;; stays first. A line that ends in `;;stats` is assembled only for a
;; build that counts allocations (`AVOCET_WASM_HEAP_STATS=1`).
;;
;; Fixed memory below the static data:
;;   8..24     scratch for host calls
;;   32..64    allocator bitmap, one bit for each bin
;;   64..1056  allocator bins, the first free block of each size class
;;
;; Block: size|used i32 @0, size of the preceding block i32 @4, contents @8. A free block links
;; its bin through next @8 and prev @12. Sizes are multiples of 8, at least 16, and a size of
;; 512 or more is a multiple of an eighth of its power of two, so a freed block fits the next
;; request of the same size.
;;
;; Object: count i64 @-8, then the payload. A count of 0 is one owner, a positive count that many
;; more, and a negative one an object no reference count releases. Addresses below `$base` (static
;; strings and the frame stack) are never released.
;;
;; The frame stack, for objects and slots that no value outlives, lies between the bins and the
;; static data and grows down.
;;
;; Release descriptor, i32 words: kind @0, then
;;   0 no managed contents (addresses 0 and 4 hold 0, so both are such a descriptor)
;;   1 list      child @4
;;   2 fields    count @4, then (offset, child) pairs @8
;;   3 variants  count @4, then a `fields` descriptor or 0 for each tag @8
;;   4 Map       value child @4 or 0
;;   5 closure   the payload holds its fields descriptor at offset 4
;;
;; Map payload: len i64 @0, capacity @8, table @12, deleted @16, key kind @20 (1 = str),
;; value stride @24, value child @28. The table holds `capacity` keys of 8 bytes, the values,
;; then an i32 per slot: 0 empty, 1 deleted, otherwise the key's hash (at least 2).
(module
  (import "wasi_snapshot_preview1" "fd_write"
    (func $fd_write (param i32 i32 i32 i32) (result i32)))
  (memory 1)
  (global $top (mut i32) (i32.const 0))      ;; 0: end of the last block
  (global $base i32 (i32.const 0))           ;; 1: start of the heap
  (global $trap_index (mut i64) (i64.const 0))
  (global $trap_len (mut i64) (i64.const 0))
  (global $trap_line (mut i32) (i32.const 0))
  (global $trap_col (mut i32) (i32.const 0))
  (global $trap_code (mut i32) (i32.const 0))
  (global $next_pool_id (mut i64) (i64.const 1))
  (global $sp (mut i32) (i32.const 0))       ;; 8: frame stack pointer, grows down
  (global $last (mut i32) (i32.const 0))     ;; 9: size of the block that ends at $top
  (global $allocs (mut i64) (i64.const 0))   ;;stats
  (global $frees (mut i64) (i64.const 0))    ;;stats
  (global $reused (mut i64) (i64.const 0))   ;;stats
  (global $live (mut i64) (i64.const 0))     ;;stats
  (global $peak (mut i64) (i64.const 0))     ;;stats

  ;; The canonical ABI's allocator. A size of 0 returns 0.
  (func $cabi_realloc (param $old i32) (param $old_size i32) (param $align i32) (param $size i32)
    (result i32) (local $new i32)
    (if (i32.eqz (local.get $size))
      (then (call $free (local.get $old)) (return (i32.const 0))))
    (local.set $new (call $malloc (local.get $size) (local.get $align)))
    (if (local.get $old)
      (then
        (memory.copy (local.get $new) (local.get $old)
          (select (local.get $old_size) (local.get $size)
            (i32.lt_u (local.get $old_size) (local.get $size))))
        (call $free (local.get $old))))
    (local.get $new))

  ;; An object with one owner and an uninitialized payload.
  (func $alloc (param $size i32) (result i32) (local $header i32)
    (if (i32.gt_u (local.get $size) (i32.const 0xffffff00)) (then (unreachable)))
    (local.set $header
      (call $malloc (i32.add (local.get $size) (i32.const 8)) (i32.const 8)))
    (i64.store (local.get $header) (i64.const 0))
    (i32.add (local.get $header) (i32.const 8)))

  ;; Adds an owner.
  (func $rc_inc (param $p i32)
    (if (i32.ge_u (local.get $p) (global.get $base))
      (then
        (i64.store (i32.sub (local.get $p) (i32.const 8))
          (i64.add (i64.load (i32.sub (local.get $p) (i32.const 8))) (i64.const 1))))))

  ;; Removes an owner. The last one releases the managed contents and the object itself.
  ;; Dead objects wait in a list linked through their headers (next, descriptor), so the depth
  ;; of a value does not use the call stack.
  (func $release (param $p i32) (param $desc i32)
    (local $work i32) (local $kind i32) (local $n i32) (local $at i32) (local $stride i32)
    (local.set $work (call $drop (local.get $p) (local.get $desc) (i32.const 0)))
    (block $done (loop $next
      (br_if $done (i32.eqz (local.get $work)))
      (local.set $p (local.get $work))
      (local.set $work (i32.load (i32.sub (local.get $p) (i32.const 8))))
      (local.set $desc (i32.load (i32.sub (local.get $p) (i32.const 4))))
      (local.set $kind (i32.load (local.get $desc)))
      (block $contents
        (br_if $contents (i32.eqz (local.get $kind)))
        (if (i32.eq (local.get $kind) (i32.const 1))
          (then
            (local.set $at (i32.load offset=12 (local.get $p)))
            (local.set $desc (i32.load offset=4 (local.get $desc)))
            (if (local.get $desc)
              (then
                (local.set $n (i32.load (local.get $p)))
                (local.set $stride (i32.load offset=16 (local.get $p)))
                (block $end (loop $elem
                  (br_if $end (i32.eqz (local.get $n)))
                  (local.set $work
                    (call $drop (i32.load (local.get $at)) (local.get $desc) (local.get $work)))
                  (local.set $at (i32.add (local.get $at) (local.get $stride)))
                  (local.set $n (i32.sub (local.get $n) (i32.const 1)))
                  (br $elem)))))
            (call $free_object (i32.load offset=12 (local.get $p)))
            (br $contents)))
        (if (i32.eq (local.get $kind) (i32.const 4))
          (then
            (local.set $work (call $map_drop_entries (local.get $p) (local.get $work)))
            (br $contents)))
        (if (i32.eq (local.get $kind) (i32.const 3))
          (then
            (local.set $desc
              (i32.load offset=8
                (i32.add (local.get $desc) (i32.shl (i32.load (local.get $p)) (i32.const 2)))))
            (br_if $contents (i32.eqz (local.get $desc)))))
        (if (i32.eq (local.get $kind) (i32.const 5))
          (then
            (local.set $desc (i32.load offset=4 (local.get $p)))
            (br_if $contents (i32.eqz (i32.load (local.get $desc))))))
        (local.set $n (i32.load offset=4 (local.get $desc)))
        (loop $field
          (if (local.get $n)
            (then
              (local.set $work
                (call $drop
                  (i32.load (i32.add (local.get $p) (i32.load offset=8 (local.get $desc))))
                  (i32.load offset=12 (local.get $desc))
                  (local.get $work)))
              (local.set $desc (i32.add (local.get $desc) (i32.const 8)))
              (local.set $n (i32.sub (local.get $n) (i32.const 1)))
              (br $field)))))
      (call $free_object (local.get $p))
      (br $next))))

  ;; A list of `len` uninitialized elements: len i64 @0, capacity @8, buffer @12, stride @16.
  (func $list_new (param $len i64) (param $stride i32) (result i32) (local $list i32)
    (if (i64.gt_u (local.get $len) (i64.const 134217727)) (then (unreachable)))
    (local.set $list (call $alloc (i32.const 20)))
    (i64.store (local.get $list) (local.get $len))
    (i32.store offset=8 (local.get $list) (i32.wrap_i64 (local.get $len)))
    (i32.store offset=12 (local.get $list)
      (call $alloc (i32.mul (i32.wrap_i64 (local.get $len)) (local.get $stride))))
    (i32.store offset=16 (local.get $list) (local.get $stride))
    (local.get $list))

  ;; Appends a word, or the two words of a 16-byte element.
  (func $list_push (param $list i32) (param $word i64) (param $high i64)
    (local $len i32) (local $capacity i32) (local $stride i32) (local $buffer i32) (local $at i32)
    (local.set $len (i32.load (local.get $list)))
    (local.set $capacity (i32.load offset=8 (local.get $list)))
    (local.set $stride (i32.load offset=16 (local.get $list)))
    (local.set $buffer (i32.load offset=12 (local.get $list)))
    (if (i32.eq (local.get $len) (local.get $capacity))
      (then
        (if (i32.gt_u (local.get $capacity) (i32.const 134217727)) (then (unreachable)))
        (local.set $capacity
          (i32.or (i32.shl (local.get $capacity) (i32.const 1)) (i32.const 1)))
        (i32.store offset=8 (local.get $list) (local.get $capacity))
        (local.set $at (call $alloc_array (local.get $capacity) (local.get $stride)))
        (memory.copy (local.get $at) (local.get $buffer)
          (i32.mul (local.get $len) (local.get $stride)))
        (call $free_object (local.get $buffer))
        (i32.store offset=12 (local.get $list) (local.get $at))
        (local.set $buffer (local.get $at))))
    (local.set $at
      (i32.add (local.get $buffer) (i32.mul (local.get $len) (local.get $stride))))
    (block $stored
      (if (i32.ge_u (local.get $stride) (i32.const 8))
        (then
          (i64.store (local.get $at) (local.get $word))
          (if (i32.gt_u (local.get $stride) (i32.const 8))
            (then (i64.store offset=8 (local.get $at) (local.get $high))))
          (br $stored)))
      (if (i32.eq (local.get $stride) (i32.const 1))
        (then (i64.store8 (local.get $at) (local.get $word)) (br $stored)))
      (if (i32.eq (local.get $stride) (i32.const 2))
        (then (i64.store16 (local.get $at) (local.get $word)) (br $stored)))
      (i64.store32 (local.get $at) (local.get $word)))
    (i64.store (local.get $list) (i64.extend_i32_u (i32.add (local.get $len) (i32.const 1)))))

  ;; Copy-on-write of a list, whose elements are references if `managed`.
  (func $list_unique (param $list i32) (param $managed i32) (result i32)
    (local $copy i32) (local $at i32) (local $n i32) (local $stride i32)
    (if (i64.eqz (i64.load (i32.sub (local.get $list) (i32.const 8))))
      (then (return (local.get $list))))
    (local.set $stride (i32.load offset=16 (local.get $list)))
    (local.set $copy (call $list_new (i64.load (local.get $list)) (local.get $stride)))
    (local.set $at (i32.load offset=12 (local.get $copy)))
    (local.set $n (i32.load (local.get $list)))
    (memory.copy (local.get $at) (i32.load offset=12 (local.get $list))
      (i32.mul (local.get $n) (local.get $stride)))
    (if (local.get $managed)
      (then
        (loop $elem
          (if (local.get $n)
            (then
              (call $rc_inc (i32.load (local.get $at)))
              (local.set $at (i32.add (local.get $at) (local.get $stride)))
              (local.set $n (i32.sub (local.get $n) (i32.const 1)))
              (br $elem))))))
    (call $unshare (local.get $list))
    (local.get $copy))

  ;; The caller has appended a slot; shift the preceding elements to make a gap.
  (func $list_insert_gap (param $list i32) (param $index i32)
    (local $at i32) (local $stride i32)
    (local.set $stride (i32.load offset=16 (local.get $list)))
    (local.set $at (i32.add (i32.load offset=12 (local.get $list))
      (i32.mul (local.get $index) (local.get $stride))))
    (memory.copy (i32.add (local.get $at) (local.get $stride)) (local.get $at)
      (i32.mul (i32.sub (i32.sub (i32.load (local.get $list)) (i32.const 1)) (local.get $index)) (local.get $stride))))

  ;; The caller has moved the selected element out before shifting the tail.
  (func $list_remove_gap (param $list i32) (param $index i32)
    (local $at i32) (local $stride i32) (local $len i32)
    (local.set $stride (i32.load offset=16 (local.get $list)))
    (local.set $len (i32.sub (i32.load (local.get $list)) (i32.const 1)))
    (local.set $at (i32.add (i32.load offset=12 (local.get $list))
      (i32.mul (local.get $index) (local.get $stride))))
    (memory.copy (local.get $at) (i32.add (local.get $at) (local.get $stride))
      (i32.mul (i32.sub (local.get $len) (local.get $index)) (local.get $stride)))
    (i64.store (local.get $list) (i64.extend_i32_u (local.get $len))))

  (func $list_clear (param $list i32) (param $desc i32)
    (local $at i32) (local $n i32) (local $stride i32)
    (local.set $at (i32.load offset=12 (local.get $list)))
    (local.set $n (i32.load (local.get $list)))
    (local.set $stride (i32.load offset=16 (local.get $list)))
    (if (local.get $desc) (then
      (block $done (loop $next
        (br_if $done (i32.eqz (local.get $n)))
        (call $release (i32.load (local.get $at)) (local.get $desc))
        (local.set $at (i32.add (local.get $at) (local.get $stride)))
        (local.set $n (i32.sub (local.get $n) (i32.const 1)))
        (br $next)))))
    (i64.store (local.get $list) (i64.const 0)))

  ;; The decimal digits of an integer as a new string.
  (func $format_int (param $value i64) (result i32)
    (local $rest i64) (local $len i32) (local $string i32) (local $at i32)
    (local.set $rest
      (select (i64.sub (i64.const 0) (local.get $value)) (local.get $value)
        (i64.lt_s (local.get $value) (i64.const 0))))
    (local.set $len (i64.lt_s (local.get $value) (i64.const 0)))
    (loop $digit
      (local.set $len (i32.add (local.get $len) (i32.const 1)))
      (local.set $rest (i64.div_u (local.get $rest) (i64.const 10)))
      (br_if $digit (i64.ne (local.get $rest) (i64.const 0))))
    (local.set $string (call $alloc (i32.add (local.get $len) (i32.const 8))))
    (i64.store (local.get $string) (i64.extend_i32_u (local.get $len)))
    (local.set $at (i32.add (local.get $string) (local.get $len)))
    (local.set $rest
      (select (i64.sub (i64.const 0) (local.get $value)) (local.get $value)
        (i64.lt_s (local.get $value) (i64.const 0))))
    (loop $digit
      (i64.store8 offset=7 (local.get $at)
        (i64.add (i64.rem_u (local.get $rest) (i64.const 10)) (i64.const 48)))
      (local.set $at (i32.sub (local.get $at) (i32.const 1)))
      (local.set $rest (i64.div_u (local.get $rest) (i64.const 10)))
      (br_if $digit (i64.ne (local.get $rest) (i64.const 0))))
    (if (i64.lt_s (local.get $value) (i64.const 0))
      (then (i32.store8 offset=8 (local.get $string) (i32.const 45))))
    (local.get $string))

  ;; A pool: live count i64 @0, list of slots @8, free slot index + 1 @12, identity i64 @16.
  ;; A slot is an object of its own: generation @0, next free index + 1 @4, `Some` box @8 (0 when
  ;; the slot is free).
  (func $pool_new (param $capacity i64) (result i32)
    (local $id i64) (local $pool i32) (local $slots i32)
    (local.set $id (global.get $next_pool_id))
    (if (i64.eqz (local.get $id)) (then (call $trap_pool_id) (unreachable)))
    ;; The identity after the last one is 0, which means exhausted (RFC-0023).
    (global.set $next_pool_id (i64.add (local.get $id) (i64.const 1)))
    (local.set $pool (call $alloc (i32.const 24)))
    (local.set $slots
      (call $list_new
        (select (i64.const 0) (local.get $capacity) (i64.lt_s (local.get $capacity) (i64.const 0)))
        (i32.const 8)))
    (i64.store (local.get $slots) (i64.const 0))
    (i64.store (local.get $pool) (i64.const 0))
    (i32.store offset=8 (local.get $pool) (local.get $slots))
    (i32.store offset=12 (local.get $pool) (i32.const 0))
    (i64.store offset=16 (local.get $pool) (local.get $id))
    (local.get $pool))

  ;; Copy-on-write of a pool. The copy has its own slots and shares the boxes.
  (func $pool_unique (param $pool i32) (result i32)
    (local $copy i32) (local $slots i32) (local $at i32) (local $n i32) (local $slot i32)
    (if (i64.eqz (i64.load (i32.sub (local.get $pool) (i32.const 8))))
      (then (return (local.get $pool))))
    (local.set $copy (call $alloc (i32.const 24)))
    (memory.copy (local.get $copy) (local.get $pool) (i32.const 24))
    ;; A temporary reference makes list_unique copy the slot list.
    (local.set $slots (i32.load offset=8 (local.get $pool)))
    (call $rc_inc (local.get $slots))
    (local.set $slots (call $list_unique (local.get $slots) (i32.const 0)))
    (i32.store offset=8 (local.get $copy) (local.get $slots))
    (local.set $at (i32.load offset=12 (local.get $slots)))
    (local.set $n (i32.load (local.get $slots)))
    (loop $each
      (if (local.get $n)
        (then
          (local.set $slot (call $alloc (i32.const 16)))
          (memory.copy (local.get $slot) (i32.load (local.get $at)) (i32.const 16))
          (call $rc_inc (i32.load offset=8 (local.get $slot)))
          (i32.store (local.get $at) (local.get $slot))
          (local.set $at (i32.add (local.get $at) (i32.const 8)))
          (local.set $n (i32.sub (local.get $n) (i32.const 1)))
          (br $each))))
    (call $unshare (local.get $pool))
    (local.get $copy))

  ;; Stores a `Some` box and returns the two words of its handle.
  (func $pool_insert (param $pool i32) (param $some i32) (result i64 i64)
    (local $slots i32) (local $index i32) (local $slot i32)
    (local.set $slots (i32.load offset=8 (local.get $pool)))
    (local.set $index (i32.load offset=12 (local.get $pool)))
    (if (local.get $index)
      (then
        (local.set $index (i32.sub (local.get $index) (i32.const 1)))
        (local.set $slot (call $pool_slot (local.get $slots) (local.get $index)))
        (i32.store offset=12 (local.get $pool) (i32.load offset=4 (local.get $slot))))
      (else
        (local.set $index (i32.load (local.get $slots)))
        ;; The free list stores index + 1, so the largest index is reserved.
        (if (i32.eq (local.get $index) (i32.const -1))
          (then (call $trap_pool_slot) (unreachable)))
        (local.set $slot (call $alloc (i32.const 16)))
        (i32.store (local.get $slot) (i32.const 1))
        (i32.store offset=4 (local.get $slot) (i32.const 0))
        (call $list_push (local.get $slots) (i64.extend_i32_u (local.get $slot)) (i64.const 0))))
    (i32.store offset=8 (local.get $slot) (local.get $some))
    (i64.store (local.get $pool) (i64.add (i64.load (local.get $pool)) (i64.const 1)))
    (i64.or
      (i64.shl (i64.load32_u (local.get $slot)) (i64.const 32))
      (i64.extend_i32_u (local.get $index)))
    (i64.load offset=16 (local.get $pool)))

  ;; The live slot of a handle, or 0.
  (func $pool_find (param $pool i32) (param $handle i64) (param $id i64) (result i32)
    (local $slots i32) (local $slot i32)
    (if (i64.ne (i64.load offset=16 (local.get $pool)) (local.get $id))
      (then (return (i32.const 0))))
    (local.set $slots (i32.load offset=8 (local.get $pool)))
    (if (i32.ge_u (i32.wrap_i64 (local.get $handle)) (i32.load (local.get $slots)))
      (then (return (i32.const 0))))
    (local.set $slot (call $pool_slot (local.get $slots) (i32.wrap_i64 (local.get $handle))))
    (if (i32.or
          (i32.ne (i32.load (local.get $slot))
            (i32.wrap_i64 (i64.shr_u (local.get $handle) (i64.const 32))))
          (i32.eqz (i32.load offset=8 (local.get $slot))))
      (then (return (i32.const 0))))
    (local.get $slot))

  ;; Moves the box of a handle out of the pool, or returns 0.
  (func $pool_remove (param $pool i32) (param $handle i64) (param $id i64) (result i32)
    (local $slot i32) (local $some i32)
    (local.set $slot (call $pool_find (local.get $pool) (local.get $handle) (local.get $id)))
    (if (i32.eqz (local.get $slot)) (then (return (i32.const 0))))
    (local.set $some (i32.load offset=8 (local.get $slot)))
    (i32.store offset=8 (local.get $slot) (i32.const 0))
    ;; RFC-0023: a slot whose generation is exhausted retires, others return to the free list.
    (if (i32.eq (i32.load (local.get $slot)) (i32.const -1))
      (then (i32.store (local.get $slot) (i32.const 0)))
      (else
        (i32.store (local.get $slot) (i32.add (i32.load (local.get $slot)) (i32.const 1)))
        (i32.store offset=4 (local.get $slot) (i32.load offset=12 (local.get $pool)))
        (i32.store offset=12 (local.get $pool)
          (i32.add (i32.wrap_i64 (local.get $handle)) (i32.const 1)))))
    (i64.store (local.get $pool) (i64.sub (i64.load (local.get $pool)) (i64.const 1)))
    (local.get $some))

  ;; Removes every value; `desc` releases a `Some` box.
  (func $pool_clear (param $pool i32) (param $desc i32)
    (local $slots i32) (local $index i32) (local $slot i32)
    (local.set $slots (i32.load offset=8 (local.get $pool)))
    (block $done (loop $each
      (br_if $done (i32.ge_u (local.get $index) (i32.load (local.get $slots))))
      (local.set $slot (call $pool_slot (local.get $slots) (local.get $index)))
      (if (i32.load offset=8 (local.get $slot))
        (then
          (call $release
            (call $pool_remove (local.get $pool)
              (i64.or
                (i64.shl (i64.load32_u (local.get $slot)) (i64.const 32))
                (i64.extend_i32_u (local.get $index)))
              (i64.load offset=16 (local.get $pool)))
            (local.get $desc))))
      (local.set $index (i32.add (local.get $index) (i32.const 1)))
      (br $each))))

  ;; Whether two strings have the same bytes.
  (func $str_eq (param $a i32) (param $b i32) (result i32) (local $n i32)
    (if (i32.eq (local.get $a) (local.get $b)) (then (return (i32.const 1))))
    (local.set $n (i32.load (local.get $a)))
    (if (i32.ne (local.get $n) (i32.load (local.get $b))) (then (return (i32.const 0))))
    (block $tail (loop $word
      (br_if $tail (i32.lt_u (local.get $n) (i32.const 8)))
      (if (i64.ne (i64.load offset=8 align=1 (local.get $a))
            (i64.load offset=8 align=1 (local.get $b)))
        (then (return (i32.const 0))))
      (local.set $a (i32.add (local.get $a) (i32.const 8)))
      (local.set $b (i32.add (local.get $b) (i32.const 8)))
      (local.set $n (i32.sub (local.get $n) (i32.const 8)))
      (br $word)))
    (loop $byte
      (if (local.get $n)
        (then
          (if (i32.ne (i32.load8_u offset=8 (local.get $a)) (i32.load8_u offset=8 (local.get $b)))
            (then (return (i32.const 0))))
          (local.set $a (i32.add (local.get $a) (i32.const 1)))
          (local.set $b (i32.add (local.get $b) (i32.const 1)))
          (local.set $n (i32.sub (local.get $n) (i32.const 1)))
          (br $byte))))
    (i32.const 1))

  ;; Named trap frames keep the Avocet diagnostic in a backtrace without a host import.
  ;; A host may reuse an instance after a trap, so the ones without operands clear the code.
  (func $trap_contract (global.set $trap_code (i32.const 0)) (unreachable))
  (func $trap_ensures (global.set $trap_code (i32.const 0)) (unreachable))
  (func $trap_invariant (global.set $trap_code (i32.const 3014)) (unreachable))
  (func $trap_overflow (global.set $trap_code (i32.const 0)) (unreachable))
  (func $trap_div_zero (global.set $trap_code (i32.const 0)) (unreachable))
  (func $trap_shift (global.set $trap_code (i32.const 0)) (unreachable))
  (func $trap_clamp (global.set $trap_code (i32.const 0)) (unreachable))
  (func $trap_bounds (param $index i64) (param $len i64) (param $line i32) (param $col i32)
    (global.set $trap_index (local.get $index))
    (global.set $trap_len (local.get $len))
    (global.set $trap_line (local.get $line))
    (global.set $trap_col (local.get $col))
    (global.set $trap_code (i32.const 3023))
    (unreachable))
  (func $trap_pool_id (global.set $trap_code (i32.const 3026)) (unreachable))
  (func $trap_pool_slot (global.set $trap_code (i32.const 3026)) (unreachable))
  (func $trap_stack (global.set $trap_code (i32.const 0)) (unreachable))

  ;; Returns memory from $cabi_realloc or $malloc. Addresses below the heap are ignored.
  (func $free (param $p i32)
    (local $block i32) (local $size i32) (local $prev i32) (local $other i32) (local $bin i32)
    (if (i32.lt_u (local.get $p) (global.get $base)) (then (return)))
    (local.set $block (i32.sub (local.get $p) (i32.const 8)))
    (local.set $size (i32.load (local.get $block)))
    ;; A block that is already free means a wrong reference count: stop before it corrupts memory.
    (if (i32.eqz (i32.and (local.get $size) (i32.const 1))) (then (unreachable)))
    (local.set $size (i32.sub (local.get $size) (i32.const 1)))
    (global.set $frees (i64.add (global.get $frees) (i64.const 1))) ;;stats
    (global.set $live (i64.sub (global.get $live) (i64.extend_i32_u (local.get $size)))) ;;stats
    (memory.fill (local.get $p) (i32.const 0xdd) (i32.sub (local.get $size) (i32.const 8))) ;;stats
    (local.set $prev (i32.load offset=4 (local.get $block)))
    (if (local.get $prev)
      (then
        (local.set $other (i32.sub (local.get $block) (local.get $prev)))
        (if (i32.eqz (i32.and (i32.load (local.get $other)) (i32.const 1)))
          (then
            (call $unlink (local.get $other) (local.get $prev))
            (local.set $block (local.get $other))
            (local.set $size (i32.add (local.get $size) (local.get $prev)))
            (local.set $prev (i32.load offset=4 (local.get $block)))))))
    (local.set $other (i32.add (local.get $block) (local.get $size)))
    (if (i32.ne (local.get $other) (global.get $top))
      (then
        (local.set $bin (i32.load (local.get $other)))
        (if (i32.eqz (i32.and (local.get $bin) (i32.const 1)))
          (then
            (call $unlink (local.get $other) (local.get $bin))
            (local.set $size (i32.add (local.get $size) (local.get $bin)))
            (local.set $other (i32.add (local.get $block) (local.get $size)))))))
    (if (i32.eq (local.get $other) (global.get $top))
      (then
        (global.set $top (local.get $block))
        (global.set $last (local.get $prev))
        (return)))
    (i32.store offset=4 (local.get $other) (local.get $size))
    (call $link (local.get $block) (local.get $size)))

  ;; A Map without entries whose table holds at least `reserve` of them.
  (func $map_new (param $key_kind i32) (param $stride i32) (param $child i32) (param $reserve i32)
    (result i32) (local $map i32) (local $capacity i32)
    (local.set $map (call $alloc (i32.const 32)))
    (memory.fill (local.get $map) (i32.const 0) (i32.const 32))
    (i32.store offset=20 (local.get $map) (local.get $key_kind))
    (i32.store offset=24 (local.get $map) (local.get $stride))
    (i32.store offset=28 (local.get $map) (local.get $child))
    (if (local.get $reserve)
      (then
        (local.set $capacity (i32.const 8))
        (loop $double
          (if (i64.gt_u (i64.mul (i64.extend_i32_u (local.get $reserve)) (i64.const 4))
                (i64.mul (i64.extend_i32_u (local.get $capacity)) (i64.const 3)))
            (then
              (local.set $capacity (i32.shl (local.get $capacity) (i32.const 1)))
              (br $double))))
        (call $map_table (local.get $map) (local.get $capacity))))
    (local.get $map))

  ;; The address of the value of a borrowed key, or 0. A value of size 0 has an address too.
  (func $map_find (param $map i32) (param $key i64) (result i32) (local $index i32)
    (local.set $index
      (call $map_probe (local.get $map) (local.get $key)
        (call $map_hash (local.get $map) (local.get $key))))
    (if (i32.lt_s (local.get $index) (i32.const 0)) (then (return (i32.const 0))))
    (call $map_value (local.get $map) (local.get $index)))

  ;; The address where the caller stores the value of an owned key. An entry the map already
  ;; has keeps its key, and its value is released here.
  (func $map_insert (param $map i32) (param $key i64) (result i32)
    (local $hash i32) (local $index i32) (local $capacity i32) (local $used i64) (local $value i32)
    (local.set $hash (call $map_hash (local.get $map) (local.get $key)))
    (local.set $index (call $map_probe (local.get $map) (local.get $key) (local.get $hash)))
    (if (i32.ge_s (local.get $index) (i32.const 0))
      (then
        (local.set $value (call $map_value (local.get $map) (local.get $index)))
        (if (i32.load offset=20 (local.get $map))
          (then (call $drop_plain (i32.wrap_i64 (local.get $key)))))
        (if (i32.load offset=28 (local.get $map))
          (then
            (call $release (i32.load (local.get $value)) (i32.load offset=28 (local.get $map)))))
        (return (local.get $value))))
    (local.set $capacity (i32.load offset=8 (local.get $map)))
    (local.set $used (i64.add (i64.load (local.get $map)) (i64.const 1)))
    (if (i64.gt_u
          (i64.shl (i64.add (local.get $used) (i64.load32_u offset=16 (local.get $map)))
            (i64.const 2))
          (i64.mul (i64.extend_i32_u (local.get $capacity)) (i64.const 3)))
      (then
        (if (i64.gt_u (i64.shl (local.get $used) (i64.const 2))
              (i64.mul (i64.extend_i32_u (local.get $capacity)) (i64.const 3)))
          (then
            (local.set $capacity
              (select (i32.shl (local.get $capacity) (i32.const 1)) (i32.const 8)
                (local.get $capacity)))))
        (call $map_rehash (local.get $map) (local.get $capacity))))
    (local.set $index (call $map_vacant (local.get $map) (local.get $hash)))
    (local.set $value (call $map_hash_at (local.get $map) (local.get $index)))
    (if (i32.load (local.get $value)) ;; a deleted slot is used again
      (then
        (i32.store offset=16 (local.get $map)
          (i32.sub (i32.load offset=16 (local.get $map)) (i32.const 1)))))
    (i32.store (local.get $value) (local.get $hash))
    (i64.store
      (i32.add (i32.load offset=12 (local.get $map)) (i32.shl (local.get $index) (i32.const 3)))
      (local.get $key))
    (i64.store (local.get $map) (local.get $used))
    (call $map_value (local.get $map) (local.get $index)))

  ;; Removes a borrowed key and returns the address the caller moves the value from, valid
  ;; until the next change of the map, or 0.
  (func $map_remove (param $map i32) (param $key i64) (result i32)
    (local $index i32) (local $slot i32) (local $next i32)
    (local.set $index
      (call $map_probe (local.get $map) (local.get $key)
        (call $map_hash (local.get $map) (local.get $key))))
    (if (i32.lt_s (local.get $index) (i32.const 0)) (then (return (i32.const 0))))
    (local.set $slot (call $map_hash_at (local.get $map) (local.get $index)))
    (local.set $next
      (call $map_hash_at (local.get $map)
        (i32.and (i32.add (local.get $index) (i32.const 1))
          (i32.sub (i32.load offset=8 (local.get $map)) (i32.const 1)))))
    ;; A probe that reaches this slot goes on only if the next one is in use.
    (if (i32.load (local.get $next))
      (then
        (i32.store (local.get $slot) (i32.const 1))
        (i32.store offset=16 (local.get $map)
          (i32.add (i32.load offset=16 (local.get $map)) (i32.const 1))))
      (else (i32.store (local.get $slot) (i32.const 0))))
    (i64.store (local.get $map) (i64.sub (i64.load (local.get $map)) (i64.const 1)))
    (if (i32.load offset=20 (local.get $map))
      (then
        (call $drop_plain
          (i32.load
            (i32.add (i32.load offset=12 (local.get $map))
              (i32.shl (local.get $index) (i32.const 3)))))))
    (call $map_value (local.get $map) (local.get $index)))

  ;; Copy-on-write of a Map: the copy owns its own reference to every key and value.
  (func $map_unique (param $map i32) (result i32)
    (local $copy i32) (local $table i32) (local $index i32) (local $capacity i32)
    (local $bytes i32) (local $key_kind i32) (local $value_desc i32)
    (if (i64.eqz (i64.load (i32.sub (local.get $map) (i32.const 8))))
      (then (return (local.get $map))))
    (local.set $copy (call $alloc (i32.const 32)))
    (memory.copy (local.get $copy) (local.get $map) (i32.const 32))
    (local.set $capacity (i32.load offset=8 (local.get $map)))
    (if (local.get $capacity)
      (then
        (local.set $bytes (call $map_table_size (local.get $map) (local.get $capacity)))
        (local.set $table (call $malloc (local.get $bytes) (i32.const 8)))
        (memory.copy (local.get $table) (i32.load offset=12 (local.get $map)) (local.get $bytes))
        (i32.store offset=12 (local.get $copy) (local.get $table))
        (local.set $key_kind (i32.load offset=20 (local.get $map)))
        (local.set $value_desc (i32.load offset=28 (local.get $map)))
        (if (i32.or (local.get $key_kind) (local.get $value_desc))
          (then
            (loop $entry
              (local.set $index (call $map_next (local.get $copy) (local.get $index)))
              (if (local.get $index)
                (then
                  (if (local.get $key_kind)
                    (then
                      (call $rc_inc
                        (i32.load
                          (i32.add (local.get $table)
                            (i32.shl (i32.sub (local.get $index) (i32.const 1)) (i32.const 3)))))))
                  (if (local.get $value_desc)
                    (then
                      (call $rc_inc
                        (i32.load
                          (call $map_value (local.get $copy)
                            (i32.sub (local.get $index) (i32.const 1)))))))
                  (br $entry))))))))
    (call $unshare (local.get $map))
    (local.get $copy))

  ;; A new list of the keys, which owns a reference to each string.
  (func $map_keys (param $map i32) (param $stride i32) (result i32)
    (local $list i32) (local $at i32) (local $index i32) (local $key i64)
    (local.set $list (call $list_new (i64.load (local.get $map)) (local.get $stride)))
    (local.set $at (i32.load offset=12 (local.get $list)))
    (loop $entry
      (local.set $index (call $map_next (local.get $map) (local.get $index)))
      (if (local.get $index)
        (then
          (local.set $key
            (i64.load
              (i32.add (i32.load offset=12 (local.get $map))
                (i32.shl (i32.sub (local.get $index) (i32.const 1)) (i32.const 3)))))
          (if (i32.load offset=20 (local.get $map))
            (then (call $rc_inc (i32.wrap_i64 (local.get $key)))))
          (if (i32.eq (local.get $stride) (i32.const 1))
            (then (i64.store8 (local.get $at) (local.get $key)))
            (else (i64.store (local.get $at) (local.get $key))))
          (local.set $at (i32.add (local.get $at) (local.get $stride)))
          (br $entry))))
    (local.get $list))

  ;; The index + 1 of the first entry at `index` or later, or 0. The result is the `index`
  ;; that continues the walk.
  (func $map_next (param $map i32) (param $index i32) (result i32) (local $at i32) (local $n i32)
    (local.set $n (i32.sub (i32.load offset=8 (local.get $map)) (local.get $index)))
    (if (i32.eqz (local.get $n)) (then (return (i32.const 0))))
    (local.set $at (call $map_hash_at (local.get $map) (local.get $index)))
    (loop $slot
      (local.set $index (i32.add (local.get $index) (i32.const 1)))
      (if (i32.gt_u (i32.load (local.get $at)) (i32.const 1)) (then (return (local.get $index))))
      (local.set $at (i32.add (local.get $at) (i32.const 4)))
      (local.set $n (i32.sub (local.get $n) (i32.const 1)))
      (br_if $slot (local.get $n)))
    (i32.const 0))

  ;; `map[key]` of a missing key.
  (func $trap_map_key (global.set $trap_code (i32.const 0)) (unreachable))

  ;; Writes bytes to standard output, also through a host that writes fewer than it is given.
  (func $write_stdout (param $at i32) (param $len i32) (local $written i32)
    (loop $more
      (if (local.get $len)
        (then
          (i32.store (i32.const 8) (local.get $at))
          (i32.store (i32.const 12) (local.get $len))
          (if (call $fd_write (i32.const 1) (i32.const 8) (i32.const 1) (i32.const 16))
            (then (unreachable)))
          (local.set $written (i32.load (i32.const 16)))
          ;; No progress, or more than was asked for, is a broken host.
          (if (i32.gt_u (i32.sub (local.get $written) (i32.const 1))
                (i32.sub (local.get $len) (i32.const 1)))
            (then (unreachable)))
          (local.set $at (i32.add (local.get $at) (local.get $written)))
          (local.set $len (i32.sub (local.get $len) (local.get $written)))
          (br $more)))))

  ;; Functions that mostly this file calls.

  ;; Removes an owner. An object without one joins the work list, whose head is returned.
  (func $drop (param $p i32) (param $desc i32) (param $work i32) (result i32) (local $count i64)
    (if (i32.lt_u (local.get $p) (global.get $base)) (then (return (local.get $work))))
    (local.set $count (i64.load (i32.sub (local.get $p) (i32.const 8))))
    (if (i64.eqz (local.get $count))
      (then
        (i32.store (i32.sub (local.get $p) (i32.const 8)) (local.get $work))
        (i32.store (i32.sub (local.get $p) (i32.const 4)) (local.get $desc))
        (return (local.get $p))))
    (if (i64.gt_s (local.get $count) (i64.const 0))
      (then
        (i64.store (i32.sub (local.get $p) (i32.const 8))
          (i64.sub (local.get $count) (i64.const 1)))))
    (local.get $work))

  ;; Removes an owner of an object without managed contents.
  (func $drop_plain (param $p i32)
    (if (call $drop (local.get $p) (i32.const 0) (i32.const 0))
      (then (call $free_object (local.get $p)))))

  ;; Removes one of several owners. Objects outside the heap count none.
  (func $unshare (param $p i32) (local $count i64)
    (local.set $count (i64.load (i32.sub (local.get $p) (i32.const 8))))
    (if (i64.gt_s (local.get $count) (i64.const 0))
      (then
        (i64.store (i32.sub (local.get $p) (i32.const 8))
          (i64.sub (local.get $count) (i64.const 1))))))

  (func $free_object (param $p i32) (call $free (i32.sub (local.get $p) (i32.const 8))))

  (func $alloc_array (param $n i32) (param $stride i32) (result i32) (local $size i64)
    (local.set $size
      (i64.mul (i64.extend_i32_u (local.get $n)) (i64.extend_i32_u (local.get $stride))))
    (if (i64.gt_u (local.get $size) (i64.const 0xffffff00)) (then (unreachable)))
    (call $alloc (i32.wrap_i64 (local.get $size))))

  (func $pool_slot (param $slots i32) (param $index i32) (result i32)
    (i32.load
      (i32.add (i32.load offset=12 (local.get $slots)) (i32.shl (local.get $index) (i32.const 3)))))

  ;; The size of the block for `n` bytes of contents.
  (func $block_size (param $n i32) (result i32) (local $step i32)
    (if (i32.gt_u (local.get $n) (i32.const 0xf0000000)) (then (unreachable)))
    (local.set $n (i32.and (i32.add (local.get $n) (i32.const 15)) (i32.const -8)))
    (if (i32.lt_u (local.get $n) (i32.const 16)) (then (return (i32.const 16))))
    (if (i32.lt_u (local.get $n) (i32.const 512)) (then (return (local.get $n))))
    (local.set $step
      (i32.shl (i32.const 1) (i32.sub (i32.const 28) (i32.clz (local.get $n)))))
    (i32.and (i32.add (local.get $n) (i32.sub (local.get $step) (i32.const 1)))
      (i32.sub (i32.const 0) (local.get $step))))

  ;; Bins 2-63 hold one size each, the others an eighth of a power of two from 512 up.
  (func $bin (param $size i32) (result i32) (local $log i32)
    (if (i32.lt_u (local.get $size) (i32.const 512))
      (then (return (i32.shr_u (local.get $size) (i32.const 3)))))
    (local.set $log (i32.sub (i32.const 31) (i32.clz (local.get $size))))
    (i32.add
      (i32.add (i32.const 64) (i32.shl (i32.sub (local.get $log) (i32.const 9)) (i32.const 3)))
      (i32.and (i32.shr_u (local.get $size) (i32.sub (local.get $log) (i32.const 3)))
        (i32.const 7))))

  (func $link (param $block i32) (param $size i32) (local $bin i32) (local $head i32) (local $word i32)
    (local.set $bin (call $bin (local.get $size)))
    (local.set $head (i32.load offset=64 (i32.shl (local.get $bin) (i32.const 2))))
    (i32.store (local.get $block) (local.get $size))
    (i32.store offset=8 (local.get $block) (local.get $head))
    (i32.store offset=12 (local.get $block) (i32.const 0))
    (if (local.get $head) (then (i32.store offset=12 (local.get $head) (local.get $block))))
    (i32.store offset=64 (i32.shl (local.get $bin) (i32.const 2)) (local.get $block))
    (local.set $word (i32.shl (i32.shr_u (local.get $bin) (i32.const 6)) (i32.const 3)))
    (i64.store offset=32 (local.get $word)
      (i64.or (i64.load offset=32 (local.get $word))
        (i64.shl (i64.const 1) (i64.extend_i32_u (local.get $bin))))))

  (func $unlink (param $block i32) (param $size i32)
    (local $next i32) (local $prev i32) (local $bin i32) (local $word i32)
    (local.set $next (i32.load offset=8 (local.get $block)))
    (local.set $prev (i32.load offset=12 (local.get $block)))
    (if (local.get $next) (then (i32.store offset=12 (local.get $next) (local.get $prev))))
    (if (local.get $prev)
      (then (i32.store offset=8 (local.get $prev) (local.get $next)))
      (else
        (local.set $bin (call $bin (local.get $size)))
        (i32.store offset=64 (i32.shl (local.get $bin) (i32.const 2)) (local.get $next))
        (if (i32.eqz (local.get $next))
          (then
            (local.set $word (i32.shl (i32.shr_u (local.get $bin) (i32.const 6)) (i32.const 3)))
            (i64.store offset=32 (local.get $word)
              (i64.and (i64.load offset=32 (local.get $word))
                (i64.xor (i64.shl (i64.const 1) (i64.extend_i32_u (local.get $bin)))
                  (i64.const -1)))))))))

  ;; The first block of the first bin that is not empty at `bin` or later, or 0.
  (func $first_fit (param $bin i32) (result i32) (local $word i32) (local $bits i64)
    (local.set $word (i32.shr_u (local.get $bin) (i32.const 6)))
    (local.set $bits
      (i64.and (i64.load offset=32 (i32.shl (local.get $word) (i32.const 3)))
        (i64.shl (i64.const -1) (i64.extend_i32_u (local.get $bin)))))
    (loop $scan
      (if (i64.ne (local.get $bits) (i64.const 0))
        (then
          (return
            (i32.load offset=64
              (i32.shl
                (i32.add (i32.shl (local.get $word) (i32.const 6))
                  (i32.wrap_i64 (i64.ctz (local.get $bits))))
                (i32.const 2))))))
      (local.set $word (i32.add (local.get $word) (i32.const 1)))
      (if (i32.lt_u (local.get $word) (i32.const 4))
        (then
          (local.set $bits (i64.load offset=32 (i32.shl (local.get $word) (i32.const 3))))
          (br $scan))))
    (i32.const 0))

  ;; Memory for `n` bytes. `align` is a power of two; every block is 8-byte aligned.
  (func $malloc (param $n i32) (param $align i32) (result i32)
    (local $size i32) (local $block i32) (local $found i32) (local $gap i32)
    (local.set $size (call $block_size (local.get $n)))
    (global.set $allocs (i64.add (global.get $allocs) (i64.const 1))) ;;stats
    (if (i32.gt_u (local.get $align) (i32.const 8))
      (then
        ;; Room to move the contents to an aligned address and leave a free block before them.
        (if (i32.gt_u (local.get $align) (i32.const 0x1000000)) (then (unreachable)))
        (local.set $found
          (call $block_size
            (i32.add (local.get $size) (i32.add (local.get $align) (i32.const 16))))))
      (else (local.set $found (local.get $size))))
    (local.set $block (call $first_fit (call $bin (local.get $found))))
    (if (local.get $block)
      (then
        (global.set $reused (i64.add (global.get $reused) (i64.const 1))) ;;stats
        (local.set $found (i32.load (local.get $block)))
        (call $unlink (local.get $block) (local.get $found)))
      (else
        (local.set $block (call $extend (local.get $found)))))
    (if (i32.gt_u (local.get $align) (i32.const 8))
      (then
        (local.set $gap
          (i32.and (i32.sub (i32.const 0) (i32.add (local.get $block) (i32.const 8)))
            (i32.sub (local.get $align) (i32.const 1))))
        (if (i32.eq (local.get $gap) (i32.const 8))
          (then (local.set $gap (i32.add (local.get $gap) (local.get $align)))))
        (if (local.get $gap)
          (then
            (call $split (local.get $block) (local.get $gap) (local.get $found))
            (call $link (local.get $block) (local.get $gap))
            (local.set $block (i32.add (local.get $block) (local.get $gap)))
            (local.set $found (i32.sub (local.get $found) (local.get $gap)))))))
    ;; Give back the rest of a larger block. A free block never precedes the end of the heap.
    (local.set $gap (i32.sub (local.get $found) (local.get $size)))
    (if (i32.ge_u (local.get $gap) (i32.const 16))
      (then
        (call $split (local.get $block) (local.get $size) (local.get $found))
        (if (i32.eq (i32.add (local.get $block) (local.get $found)) (global.get $top))
          (then
            (global.set $top (i32.add (local.get $block) (local.get $size)))
            (global.set $last (local.get $size)))
          (else (call $link (i32.add (local.get $block) (local.get $size)) (local.get $gap))))
        (local.set $found (local.get $size))))
    (i32.store (local.get $block) (i32.or (local.get $found) (i32.const 1)))
    (global.set $live (i64.add (global.get $live) (i64.extend_i32_u (local.get $found)))) ;;stats
    (if (i64.gt_u (global.get $live) (global.get $peak)) ;;stats
      (then (global.set $peak (global.get $live)))) ;;stats
    (i32.add (local.get $block) (i32.const 8)))

  ;; Divides a block of `size` bytes at `first`: writes both sizes and the back references.
  (func $split (param $block i32) (param $first i32) (param $size i32) (local $second i32)
    (local.set $second (i32.add (local.get $block) (local.get $first)))
    (i32.store (local.get $block) (local.get $first))
    (local.set $first (i32.sub (local.get $size) (local.get $first)))
    (i32.store (local.get $second) (local.get $first))
    (i32.store offset=4 (local.get $second) (i32.load (local.get $block)))
    (if (i32.eq (i32.add (local.get $block) (local.get $size)) (global.get $top))
      (then (global.set $last (local.get $first)))
      (else (i32.store offset=4 (i32.add (local.get $block) (local.get $size)) (local.get $first)))))

  ;; A block at the end of the heap.
  (func $extend (param $size i32) (result i32) (local $block i32) (local $end i32) (local $pages i32)
    (local.set $block (global.get $top))
    (local.set $end (i32.add (local.get $block) (local.get $size)))
    (if (i32.lt_u (local.get $end) (local.get $block)) (then (unreachable)))
    (local.set $pages
      (i32.sub
        (i32.add (i32.shr_u (i32.sub (local.get $end) (i32.const 1)) (i32.const 16)) (i32.const 1))
        (memory.size)))
    (if (i32.gt_s (local.get $pages) (i32.const 0))
      (then
        (if (i32.eq (memory.grow (local.get $pages)) (i32.const -1)) (then (unreachable)))))
    (i32.store (local.get $block) (local.get $size))
    (i32.store offset=4 (local.get $block) (global.get $last))
    (global.set $last (local.get $size))
    (global.set $top (local.get $end))
    (local.get $block))

  ;; The hash of a key, at least 2. Probing starts at its upper 30 bits.
  (func $map_hash (param $map i32) (param $key i64) (result i32)
    (local $hash i64) (local $at i32) (local $n i32)
    (if (i32.load offset=20 (local.get $map))
      (then
        (local.set $at (i32.wrap_i64 (local.get $key)))
        (local.set $n (i32.load (local.get $at)))
        (local.set $hash (i64.extend_i32_u (local.get $n)))
        (block $tail (loop $word
          (br_if $tail (i32.lt_u (local.get $n) (i32.const 8)))
          (local.set $hash
            (call $mix (i64.xor (local.get $hash) (i64.load offset=8 align=1 (local.get $at)))))
          (local.set $at (i32.add (local.get $at) (i32.const 8)))
          (local.set $n (i32.sub (local.get $n) (i32.const 8)))
          (br $word)))
        (local.set $key (i64.const 0))
        (loop $byte
          (if (local.get $n)
            (then
              (local.set $key
                (i64.or (i64.shl (local.get $key) (i64.const 8))
                  (i64.load8_u offset=8 (local.get $at))))
              (local.set $at (i32.add (local.get $at) (i32.const 1)))
              (local.set $n (i32.sub (local.get $n) (i32.const 1)))
              (br $byte))))))
    (i32.or (i32.wrap_i64 (call $mix (i64.xor (local.get $hash) (local.get $key))))
      (i32.const 2)))

  (func $mix (param $x i64) (result i64)
    (local.set $x
      (i64.mul (i64.xor (local.get $x) (i64.shr_u (local.get $x) (i64.const 32)))
        (i64.const 0xd6e8feb86659fd93)))
    (local.set $x
      (i64.mul (i64.xor (local.get $x) (i64.shr_u (local.get $x) (i64.const 32)))
        (i64.const 0xd6e8feb86659fd93)))
    (i64.xor (local.get $x) (i64.shr_u (local.get $x) (i64.const 32))))

  (func $map_value (param $map i32) (param $index i32) (result i32)
    (i32.add
      (i32.add (i32.load offset=12 (local.get $map))
        (i32.shl (i32.load offset=8 (local.get $map)) (i32.const 3)))
      (i32.mul (local.get $index) (i32.load offset=24 (local.get $map)))))

  (func $map_hash_at (param $map i32) (param $index i32) (result i32)
    (i32.add (call $map_value (local.get $map) (i32.load offset=8 (local.get $map)))
      (i32.shl (local.get $index) (i32.const 2))))

  ;; The index of a key, or -1. A table always has an empty slot, which ends the search.
  (func $map_probe (param $map i32) (param $key i64) (param $hash i32) (result i32)
    (local $mask i32) (local $index i32) (local $hashes i32) (local $found i32) (local $stored i64)
    (if (i64.eqz (i64.load (local.get $map))) (then (return (i32.const -1))))
    (local.set $mask (i32.sub (i32.load offset=8 (local.get $map)) (i32.const 1)))
    (local.set $hashes (call $map_hash_at (local.get $map) (i32.const 0)))
    (local.set $index (i32.and (i32.shr_u (local.get $hash) (i32.const 2)) (local.get $mask)))
    (loop $probe
      (local.set $found
        (i32.load (i32.add (local.get $hashes) (i32.shl (local.get $index) (i32.const 2)))))
      (if (i32.eqz (local.get $found)) (then (return (i32.const -1))))
      (if (i32.eq (local.get $found) (local.get $hash))
        (then
          (local.set $stored
            (i64.load
              (i32.add (i32.load offset=12 (local.get $map))
                (i32.shl (local.get $index) (i32.const 3)))))
          (if (i64.eq (local.get $stored) (local.get $key)) (then (return (local.get $index))))
          (if (i32.load offset=20 (local.get $map))
            (then
              (if (call $str_eq (i32.wrap_i64 (local.get $stored)) (i32.wrap_i64 (local.get $key)))
                (then (return (local.get $index))))))))
      (local.set $index (i32.and (i32.add (local.get $index) (i32.const 1)) (local.get $mask)))
      (br $probe))
    (unreachable))

  ;; The index of the first empty or deleted slot for a hash.
  (func $map_vacant (param $map i32) (param $hash i32) (result i32)
    (local $mask i32) (local $index i32) (local $hashes i32)
    (local.set $mask (i32.sub (i32.load offset=8 (local.get $map)) (i32.const 1)))
    (local.set $hashes (call $map_hash_at (local.get $map) (i32.const 0)))
    (local.set $index (i32.and (i32.shr_u (local.get $hash) (i32.const 2)) (local.get $mask)))
    (loop $probe
      (if (i32.gt_u
            (i32.load (i32.add (local.get $hashes) (i32.shl (local.get $index) (i32.const 2))))
            (i32.const 1))
        (then
          (local.set $index (i32.and (i32.add (local.get $index) (i32.const 1)) (local.get $mask)))
          (br $probe))))
    (local.get $index))

  ;; Byte length of the keys, values and hashes. Widen before adding the per-slot overhead.
  (func $map_table_size (param $map i32) (param $capacity i32) (result i32) (local $size i64)
    (local.set $size
      (i64.mul (i64.extend_i32_u (local.get $capacity))
        (i64.add (i64.extend_i32_u (i32.load offset=24 (local.get $map))) (i64.const 12))))
    (if (i64.gt_u (local.get $size) (i64.const 0xf0000000)) (then (unreachable)))
    (i32.wrap_i64 (local.get $size)))

  ;; Gives the map a table of `capacity` empty slots. The previous table is the caller's.
  (func $map_table (param $map i32) (param $capacity i32) (local $table i32)
    (local.set $table
      (call $malloc (call $map_table_size (local.get $map) (local.get $capacity)) (i32.const 8)))
    (i32.store offset=8 (local.get $map) (local.get $capacity))
    (i32.store offset=12 (local.get $map) (local.get $table))
    (memory.fill (call $map_hash_at (local.get $map) (i32.const 0)) (i32.const 0)
      (i32.shl (local.get $capacity) (i32.const 2))))

  ;; Moves every entry to a new table without deleted slots.
  (func $map_rehash (param $map i32) (param $capacity i32)
    (local $keys i32) (local $value i32) (local $hash i32) (local $stride i32) (local $n i32)
    (local $index i32) (local $to i32) (local $old i32)
    (local.set $n (i32.load offset=8 (local.get $map)))
    (local.set $old (i32.load offset=12 (local.get $map)))
    (local.set $stride (i32.load offset=24 (local.get $map)))
    (local.set $keys (local.get $old))
    (local.set $value (i32.add (local.get $old) (i32.shl (local.get $n) (i32.const 3))))
    (local.set $hash
      (i32.add (local.get $value) (i32.mul (local.get $n) (local.get $stride))))
    (call $map_table (local.get $map) (local.get $capacity))
    (i32.store offset=16 (local.get $map) (i32.const 0))
    (loop $slot
      (if (local.get $n)
        (then
          (if (i32.gt_u (i32.load (local.get $hash)) (i32.const 1))
            (then
              (local.set $index
                (call $map_vacant (local.get $map) (i32.load (local.get $hash))))
              (i32.store (call $map_hash_at (local.get $map) (local.get $index))
                (i32.load (local.get $hash)))
              (i64.store
                (i32.add (i32.load offset=12 (local.get $map))
                  (i32.shl (local.get $index) (i32.const 3)))
                (i64.load (local.get $keys)))
              (local.set $to (call $map_value (local.get $map) (local.get $index)))
              (if (i32.eq (local.get $stride) (i32.const 8))
                (then (i64.store (local.get $to) (i64.load (local.get $value))))
                (else (memory.copy (local.get $to) (local.get $value) (local.get $stride))))))
          (local.set $keys (i32.add (local.get $keys) (i32.const 8)))
          (local.set $value (i32.add (local.get $value) (local.get $stride)))
          (local.set $hash (i32.add (local.get $hash) (i32.const 4)))
          (local.set $n (i32.sub (local.get $n) (i32.const 1)))
          (br $slot))))
    (call $free (local.get $old)))

  ;; Releases the keys, values and table of a dead Map. Values join the work list.
  (func $map_drop_entries (param $map i32) (param $work i32) (result i32) (local $index i32)
    (if (i32.or (i32.load offset=20 (local.get $map)) (i32.load offset=28 (local.get $map)))
      (then
        (loop $entry
          (local.set $index (call $map_next (local.get $map) (local.get $index)))
          (if (local.get $index)
            (then
              (if (i32.load offset=20 (local.get $map))
                (then
                  (call $drop_plain
                    (i32.load
                      (i32.add (i32.load offset=12 (local.get $map))
                        (i32.shl (i32.sub (local.get $index) (i32.const 1)) (i32.const 3)))))))
              (if (i32.load offset=28 (local.get $map))
                (then
                  (local.set $work
                    (call $drop
                      (i32.load
                        (call $map_value (local.get $map)
                          (i32.sub (local.get $index) (i32.const 1))))
                      (i32.load offset=28 (local.get $map))
                      (local.get $work)))))
              (br $entry))))))
    (call $free (i32.load offset=12 (local.get $map)))
    (local.get $work))

  ;; Writes allocations, frees, reused blocks, live and peak bytes and pages to standard error,
  ;; a line each.
  (func $heap_report ;;stats
    (local $live i64) (local $peak i64) (local $allocs i64) (local $frees i64) (local $reused i64) ;;stats
    (local.set $live (global.get $live)) ;;stats
    (local.set $peak (global.get $peak)) ;;stats
    (local.set $allocs (global.get $allocs)) ;;stats
    (local.set $frees (global.get $frees)) ;;stats
    (local.set $reused (global.get $reused)) ;;stats
    (call $heap_value (local.get $allocs)) ;;stats
    (call $heap_value (local.get $frees)) ;;stats
    (call $heap_value (local.get $reused)) ;;stats
    (call $heap_value (local.get $live)) ;;stats
    (call $heap_value (local.get $peak)) ;;stats
    (call $heap_value (i64.extend_i32_u (memory.size)))) ;;stats
  (func $heap_value (param $value i64) (local $text i32) ;;stats
    (local.set $text (call $format_int (local.get $value))) ;;stats
    (i32.store8 (i32.const 24) (i32.const 10)) ;;stats
    (call $stderr (i32.add (local.get $text) (i32.const 8)) (i32.load (local.get $text))) ;;stats
    (call $stderr (i32.const 24) (i32.const 1)) ;;stats
    (call $free_object (local.get $text))) ;;stats
  (func $stderr (param $at i32) (param $len i32) ;;stats
    (i32.store (i32.const 8) (local.get $at)) ;;stats
    (i32.store (i32.const 12) (local.get $len)) ;;stats
    (drop (call $fd_write (i32.const 2) (i32.const 8) (i32.const 1) (i32.const 16)))) ;;stats
)
