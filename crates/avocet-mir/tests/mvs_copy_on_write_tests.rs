//! Mutable value semantics under Perceus: the MIR passes that keep a shared value independent.
//!
//! - `uniqueness`: every in-place update is preceded by `make_unique` of each object on its path,
//!   root first, except for a stack-promoted root (which no other binding holds).
//! - `escape`: a value that is both updated in place and shared stays on the heap (copy-on-write
//!   needs its reference count), and so does a record that takes a heap value in place (a stack
//!   record releases none of its fields).
//! - `fbip`: a `dup`/`drop` pair is not elided across a builtin method that updates the receiver
//!   in place (`ys.push(x)` on an alias of the pair's binding).

use avocet_diag::SourceFile;
use avocet_hir::HirProgram;
use avocet_mir::{MirCfgBody, MirInst, MirProgram, MirResult};

fn lower(src: &str) -> MirProgram {
    lower_by(src, avocet_mir::lower_and_check)
}

fn lower_by(src: &str, lower: fn(&SourceFile, &HirProgram) -> MirResult) -> MirProgram {
    let src = SourceFile::new("mvs.avo", src.to_string());
    let parsed = avocet_parser::parse(&src);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&src, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mir = lower(&src, &hir.program);
    assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
    assert_eq!(mir.program.verify_cfgs(), Ok(()));
    mir.program
}

fn cfg<'a>(program: &'a MirProgram, name: &str) -> &'a MirCfgBody {
    &program
        .functions
        .iter()
        .find(|f| f.sig.name == name)
        .unwrap_or_else(|| panic!("missing fn {name}"))
        .cfg
}

/// The `make_unique` places of a body, in order.
fn make_unique_places(body: &MirCfgBody) -> Vec<String> {
    body.blocks
        .iter()
        .flat_map(|bb| &bb.insts)
        .filter_map(|inst| match inst {
            MirInst::MakeUnique { place, .. } => Some(place.to_string()),
            _ => None,
        })
        .collect()
}

const RECORDS: &str = "struct In {
    x: i64
    items: [i64]
}

struct Out {
    inner: In
    tag: str
}
";

#[test]
fn nested_updates_make_each_object_on_the_path_unique_root_first() {
    let program = lower(&format!(
        "{RECORDS}
fn nested(o: Out) -> Out {{
    let mut c = o
    c.inner.items[0] = 9
    c.inner.x += 1
    return c
}}
"
    ));
    let body = cfg(&program, "nested");
    assert_eq!(
        make_unique_places(body),
        ["c", "c.inner", "c.inner.items", "c", "c.inner"],
        "{}",
        body.dump()
    );
}

#[test]
fn a_record_that_stores_itself_is_made_unique_first() {
    let program = lower(
        "struct Node {
    val: i64
    next: Node?
}

fn cycle() -> i64 {
    let mut a = Node { val: 1, next: none }
    a.next = Some(a)
    return a.val
}
",
    );
    let body = cfg(&program, "cycle");
    let dump = body.dump();
    // `Some(a)` takes a reference first; the update then copies `a` instead of writing the
    // record the option holds.
    let dup = dump.find("dup(a)").expect(&dump);
    let unique = dump.find("make_unique(a)").expect(&dump);
    let store = dump.find("a.next = ").expect(&dump);
    assert!(dup < unique && unique < store, "{dump}");
}

#[test]
fn an_unshared_stack_record_needs_no_copy_on_write() {
    let program = lower(
        "struct P {
    x: i64
    y: i64
}

fn local() -> i64 {
    let mut p = P { x: 1, y: 2 }
    p.x = 5
    return p.x + p.y
}
",
    );
    let body = cfg(&program, "local");
    assert_eq!(body.rc_stats().stack_promotions, 1, "{}", body.dump());
    assert!(make_unique_places(body).is_empty(), "{}", body.dump());
}

#[test]
fn a_shared_and_updated_value_stays_on_the_heap() {
    let program = lower(
        "struct P {
    x: i64
    y: i64
}

fn shared() -> i64 {
    let a = P { x: 1, y: 2 }
    let mut b = a
    b.x = 5
    return a.x * 10 + b.x
}

fn shared_list() -> i64 {
    let xs = [1, 2, 3]
    let mut ys = xs
    ys[0] = 9
    return xs[0] * 10 + ys[0]
}
",
    );
    for name in ["shared", "shared_list"] {
        let body = cfg(&program, name);
        assert_eq!(body.rc_stats().stack_promotions, 0, "{}", body.dump());
        assert!(!make_unique_places(body).is_empty(), "{}", body.dump());
    }
}

#[test]
fn a_loop_that_only_reads_a_list_keeps_it_on_the_stack() {
    let program = lower(
        "fn histogram(data: [i64]) -> i64 {
    let mut bins = [0, 0, 0, 0, 0]
    for d in data {
        bins[d % 5] += 1
    }
    let mut best = 0
    for b in bins {
        if b > best {
            best = b
        }
    }
    return best
}
",
    );
    let body = cfg(&program, "histogram");
    assert_eq!(body.rc_stats().stack_promotions, 1, "{}", body.dump());
}

#[test]
fn list_uniqueness_survives_a_back_edge_only_without_a_new_alias() {
    let program = lower(
        "fn unique(n: i64) -> [i64] {
    let mut xs = [0]
    let mut i = 0
    while i < n {
        xs[0] += 1
        i += 1
    }
    return xs
}

fn shared(input: [i64], n: i64) -> [i64] {
    let mut xs = input
    let mut i = 0
    while i < n {
        let previous = xs
        xs[0] += 1
        i += previous[0]
    }
    return xs
}

fn checked(input: [i64], n: i64) -> [i64] {
    let mut xs = input
    xs[0] += 1
    let mut i = 0
    while i < n {
        xs[0] += 1
        i += 1
    }
    return xs
}
",
    );
    let unique = cfg(&program, "unique");
    assert!(!unique.dump().contains("stack ["), "{}", unique.dump());
    assert!(make_unique_places(unique).is_empty(), "{}", unique.dump());
    let shared = cfg(&program, "shared");
    assert_eq!(make_unique_places(shared), ["xs"], "{}", shared.dump());
    let checked = cfg(&program, "checked");
    assert_eq!(make_unique_places(checked), ["xs"], "{}", checked.dump());
    assert!(
        checked.blocks[0]
            .insts
            .iter()
            .any(|inst| { matches!(inst, MirInst::MakeUnique { .. }) })
    );
}

/// A caller makes a list unique before it passes it to a `mut` parameter, so a function whose
/// callers are all known does not check that parameter again. One without a caller does.
#[test]
fn list_uniqueness_reaches_callees_through_several_calls() {
    let chain = "fn inner(xs: mut [i64]) {
    xs[0] = 1
}

fn middle(xs: mut [i64]) {
    xs[0] = 2
    inner(xs)
}

fn outer(xs: mut [i64]) {
    xs[0] = 3
    middle(xs)
}

fn fresh(n: i64) -> [i64] {
    let mut xs = [n, n]
    xs.push(n)
    outer(xs)
    return xs
}
";
    let checks = |program: &MirProgram| {
        ["inner", "middle", "outer"].map(|name| make_unique_places(cfg(program, name)).len())
    };
    assert_eq!(checks(&lower(chain)), [0, 0, 0]);

    let uncalled = "\nfn uncalled(xs: mut [i64]) {\n    xs[0] = 4\n    middle(xs)\n}\n";
    let program = lower(&format!("{chain}{uncalled}"));
    assert_eq!(checks(&program), [0, 0, 0]);
    assert_eq!(make_unique_places(cfg(&program, "uncalled")), ["xs"]);
}

#[test]
fn sort_by_work_buffers_remain_unique_across_merge_loops() {
    let program =
        lower("fn sort(input: [i64]) -> [i64] {\n    return input.sort_by(|a, b| a < b)\n}\n");
    let body = cfg(&program, "sort");
    assert!(make_unique_places(body).is_empty(), "{}", body.dump());
    assert!(
        !body.dump().contains("list_move"),
        "scalar elements need no RC move"
    );
}

#[test]
fn sort_by_with_a_suspending_comparator_keeps_owned_element_writes() {
    let program = lower(
        "struct Rec {\n    key: i64\n}\nasync fn wait_sort(input: [Rec]) -> [Rec] {\n    return input.sort_by(|a, b| {\n        task.sleep_ms(1)\n        a.key < b.key\n    })\n}\n",
    );
    let dump = cfg(&program, "wait_sort").dump();
    assert!(!dump.contains("list_move"), "{dump}");
    assert!(dump.contains("$b") && dump.contains("__slice"), "{dump}");
}

/// RFC-0011: immutable `sort_by` comparator parameters borrow their elements like default
/// parameters. Reading fields takes no reference; an owning use duplicates the borrow; a `mut`
/// parameter keeps its own copy.
#[test]
fn sort_by_comparator_parameters_borrow_their_elements() {
    let program = lower(
        "struct Rec {
    key: i64
    name: str
}

fn by_key(input: [Rec]) -> [Rec] {
    return input.sort_by(|a, b| a.key < b.key)
}

fn keeps(input: [Rec]) -> i64 {
    let mut kept: [Rec] = []
    let sorted = input.sort_by(|a, b| {
        let saved = a
        kept.push(b)
        saved.key < b.key
    })
    return sorted.len() + kept.len()
}

fn by_scaled_key(input: [Rec]) -> [Rec] {
    return input.sort_by(|a: mut Rec, b| {
        a.key = a.key * 2
        a.key < b.key
    })
}
",
    );
    let rc_of = |body: &MirCfgBody, local: &str| {
        let dump = body.dump();
        let dups = dump.matches(&format!("dup({local})")).count();
        let drops = dump.matches(&format!("drop({local})")).count();
        (dups, drops, dump)
    };
    let by_key = cfg(&program, "by_key");
    assert!(
        by_key.locals.iter().any(|l| l.name == "a" && l.borrowed)
            && by_key.locals.iter().any(|l| l.name == "b" && l.borrowed),
        "{}",
        by_key.dump()
    );
    // The comparison borrows its inputs, and merge writes transfer element words without RC.
    let dump = by_key.dump();
    assert_eq!(dump.matches("list_move(").count(), 2, "{dump}");
    assert_eq!(dump.matches("dup($a").count(), 0, "{dump}");
    assert!(dump.contains("a = $a") && dump.contains("b = $a"), "{dump}");
    for local in ["a", "b"] {
        assert_eq!(rc_of(by_key, local).0 + rc_of(by_key, local).1, 0, "{dump}");
    }

    let keeps = cfg(&program, "keeps");
    let (dups, drops, dump) = rc_of(keeps, "a");
    assert_eq!((dups, drops), (1, 0), "{dump}");
    let (_, saved_drops, dump) = rc_of(keeps, "saved");
    assert_eq!(saved_drops, 1, "{dump}");

    let scaled = cfg(&program, "by_scaled_key");
    assert!(
        scaled.locals.iter().any(|l| l.name == "a" && !l.borrowed)
            && scaled.locals.iter().any(|l| l.name == "b" && l.borrowed),
        "{}",
        scaled.dump()
    );
    let (_, drops, dump) = rc_of(scaled, "a");
    assert_eq!(drops, 1, "{dump}");
}

/// RFC-0013: the indices of the element moves are proven on the CFG whatever the comparator
/// does, so code generation leaves out their bounds checks.
#[test]
fn sort_by_moves_are_proven_in_bounds() {
    let program = lower_by(
        "struct Rec {
    key: i64
    name: str
    tags: [str]
}

fn less(a: Rec, b: Rec) -> bool {
    return a.key < b.key
}

fn by_function(xs: [Rec]) -> [Rec] {
    return xs.sort_by(less)
}

fn by_two_keys(xs: [Rec]) -> [Rec] {
    return xs.sort_by(|a, b| a.key < b.key or (a.key == b.key and a.name < b.name))
}

fn with_loop(xs: [Rec]) -> [Rec] {
    return xs.sort_by(|a, b| {
        let mut i = 0
        let mut found = false
        while i < a.tags.len() and i < b.tags.len() and not found {
            if a.tags[i] < b.tags[i] {
                found = true
            }
            i += 1
        }
        found
    })
}

fn with_returns(xs: [Rec]) -> [Rec] {
    return xs.sort_by(|a, b| {
        if a.key != b.key {
            return a.key < b.key
        }
        for tag in a.tags {
            if tag == b.name {
                return true
            }
        }
        return false
    })
}

fn nested(xs: [Rec]) -> [Rec] {
    return xs.sort_by(|a, b| {
        let p = a.tags.sort_by(|x, y| x < y)
        let q = b.tags.sort_by(|x, y| y < x)
        p[0] < q[0]
    })
}

fn with_effects(xs: [Rec]) -> [Rec] {
    let mut ys = xs
    let mut seen: [Rec] = []
    let zs = ys.sort_by(|a, b| {
        seen.push(a)
        ys.push(b)
        a.key < b.key
    })
    return zs
}

fn repeated(xs: [Rec], n: i64) -> [Rec] {
    let mut ys = xs
    let mut i = 0
    while i < n {
        ys = ys.sort_by(|a, b| a.key < b.key).sort_by(|a, b| a.name < b.name)
        i += 1
    }
    return ys
}

fn never(xs: [str]) -> [str] {
    return xs.sort_by(|a, b| false)
}
",
        avocet_mir::lower_and_check_for_codegen,
    );
    for (name, sorts) in [
        ("by_function", 1),
        ("by_two_keys", 1),
        ("with_loop", 1),
        ("with_returns", 1),
        ("nested", 3),
        ("with_effects", 1),
        ("repeated", 2),
        ("never", 1),
    ] {
        let dump = cfg(&program, name).dump();
        let moves: Vec<&str> = dump.lines().filter(|l| l.contains("list_move(")).collect();
        // The left and the right branch of each merge.
        assert_eq!(moves.len(), 2 * sorts, "{name}: {dump}");
        for line in moves {
            assert!(line.ends_with(" in bounds"), "{name}: {line}\n{dump}");
        }
    }
}

#[test]
fn a_record_that_takes_a_heap_value_in_place_stays_on_the_heap() {
    let program = lower(&format!(
        "{RECORDS}
fn replace() -> i64 {{
    let mut a = In {{ x: 1, items: [1] }}
    let fresh = [4, 5]
    a.items = fresh
    return a.items.len()
}}
"
    ));
    let body = cfg(&program, "replace");
    let dump = body.dump();
    assert!(!dump.contains("stack In"), "{dump}");
}

#[test]
fn rc_pairs_are_not_elided_across_an_in_place_receiver_update() {
    let program = lower(
        "fn shared_push(n: i64) -> i64 {
    let xs = [n]
    let mut ys = xs
    ys.push(5)
    return xs.len() * 10 + ys.len()
}

fn read_only(n: i64) -> i64 {
    let xs = [n]
    let ys = xs
    return xs.len() + ys.len()
}
",
    );
    let pushed = cfg(&program, "shared_push");
    let dump = pushed.dump();
    // `xs` keeps the reference `ys` takes, so `ys.push` sees the list shared and copies it.
    assert!(dump.contains("dup(xs)"), "{dump}");
    assert!(dump.contains("drop(xs)"), "{dump}");
    let read = cfg(&program, "read_only");
    assert!(!read.dump().contains("make_unique"), "{}", read.dump());
}

#[test]
fn rc_pairs_are_not_elided_once_the_value_a_binding_borrows_from_is_dropped() {
    let program = lower(&format!(
        "{RECORDS}
enum Holder {{
    Full(In)
    Many([i64])
    Empty
}}

fn both() -> i64 {{
    let h = Holder.Many([1, 2])
    let m = Holder.Full(In {{ x: 1, items: [5, 6, 7] }})
    let x = match h {{
        Holder.Full(v) => v.items[0] * 10 + v.items.len()
        Holder.Many(xs) => xs.len()
        Holder.Empty => 0
    }}
    let y = match m {{
        Holder.Full(v) => v.items.len()
        Holder.Many(xs) => xs[1]
        Holder.Empty => 0
    }}
    return x * 10 + y
}}
"
    ));
    let body = cfg(&program, "both");
    let dump = body.dump();
    // Each pattern binding borrows its payload from the box that `drop(h)` / `drop(m)` may free
    // before `xs.len()` / `v.items.len()` reads it: the pair's reference keeps it alive.
    // The second binding of each name is spelled `name#id`.
    for name in ["xs", "v"] {
        let first = dump.matches(&format!("dup({name})")).count();
        let second = dump.matches(&format!("dup({name}#")).count();
        assert_eq!((first, second), (1, 1), "{name}: {dump}");
    }
}

#[test]
fn rc_pairs_are_not_elided_across_transitive_nested_pattern_source_drop() {
    let program = lower(
        "struct Item {
    id: i64
    name: str
}

fn nested_pair_match() -> i64 {
    let mut m: {str: Option<Item>} = {\"a\": Some(Item { id: 1, name: \"a\" })}
    let found = m.get(\"a\")
    m[\"a\"] = Some(Item { id: 2, name: \"b\" })
    let removed = m.remove(\"a\")
    return match (found, removed) {
        (Some(Some(before)), Some(Some(after))) => before.id + after.id,
        _ => 0,
    }
}
",
    );
    let body = cfg(&program, "nested_pair_match");
    let dump = body.dump();
    // Both `before` and `after` are extracted through two nested `VariantField` hops out of
    // the scrutinee tuple `(found, removed)`. Even if an intermediate temp's RC pair is elided,
    // dropping the outer tuple before reading `before.id` must not drop `before` prematurely.
    assert!(dump.contains("dup(before)"), "{dump}");
    assert!(dump.contains("drop(before)"), "{dump}");
    assert!(dump.contains("dup(after)"), "{dump}");
    assert!(dump.contains("drop(after)"), "{dump}");
}
