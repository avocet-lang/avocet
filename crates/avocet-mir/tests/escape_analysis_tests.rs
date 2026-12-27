//! Week 20 Escape Analysis & Stack Promotion verification suite.
//!
//! Exit Criteria: Non-escaping local structs, nested structs, and small fixed arrays
//! are promoted to the stack with **0 RC operations** (`dup == 0`, `drop == 0`), while
//! escaping structs and large arrays (> `MAX_STACK_LIST_ELEMS`) remain heap-allocated.

use std::fs;
use std::path::{Path, PathBuf};

use avocet_diag::SourceFile;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under <root>/crates/avocet-mir")
        .to_path_buf()
}

#[test]
fn escape_analysis_promotes_non_escaping_structs_and_small_arrays_with_zero_rc() {
    let path = workspace_root()
        .join("tests")
        .join("ui")
        .join("pass")
        .join("escape_analysis_stack_promotion.avo");
    let src = SourceFile::new(
        "tests/ui/pass/escape_analysis_stack_promotion.avo",
        fs::read_to_string(&path).unwrap(),
    );

    let parsed = avocet_parser::parse(&src);
    assert!(parsed.diagnostics.is_empty());
    let hir = avocet_hir::lower_and_check(&src, &parsed.program);
    assert!(hir.diagnostics.is_empty());
    let mir = avocet_mir::lower_and_check(&src, &hir.program);
    assert!(mir.diagnostics.is_empty());
    assert_eq!(mir.program.verify_cfgs(), Ok(()));

    let fn_by_name = |name: &str| {
        &mir.program
            .functions
            .iter()
            .find(|f| f.sig.name == name)
            .unwrap_or_else(|| panic!("missing fn {name}"))
            .cfg
    };

    // 1. Non-escaping local struct: stack-promoted, 0 RC ops!
    let local_s = fn_by_name("stack_local_struct");
    let s1 = local_s.rc_stats();
    assert_eq!(
        s1.stack_promotions,
        1,
        "expected Point promoted to stack:\n{}",
        local_s.dump()
    );
    assert_eq!(
        s1.total_rc_ops(),
        0,
        "stack-promoted struct must have 0 RC ops:\n{}",
        local_s.dump()
    );
    assert!(
        local_s
            .locals
            .iter()
            .any(|l| l.name == "p" && l.stack_promoted)
    );

    // 2. Non-escaping nested structs (2 Points + 1 Rect = 3 stack promotions), 0 RC ops!
    let nested = fn_by_name("stack_nested_structs");
    let s2 = nested.rc_stats();
    assert_eq!(
        s2.stack_promotions,
        3,
        "expected tl, br, r promoted to stack:\n{}",
        nested.dump()
    );
    assert_eq!(
        s2.total_rc_ops(),
        0,
        "nested stack-promoted structs must have 0 RC ops:\n{}",
        nested.dump()
    );

    // 3. Non-escaping small array (len=4 <= 16): stack-promoted, 0 RC ops!
    let small_arr = fn_by_name("stack_small_array");
    let s3 = small_arr.rc_stats();
    assert_eq!(
        s3.stack_promotions,
        1,
        "expected small list promoted to stack:\n{}",
        small_arr.dump()
    );
    assert_eq!(
        s3.total_rc_ops(),
        0,
        "stack-promoted small array must have 0 RC ops:\n{}",
        small_arr.dump()
    );
    assert!(
        small_arr
            .locals
            .iter()
            .any(|l| l.name == "xs" && l.stack_promoted)
    );

    // 4. Escaping returned struct: MUST stay on heap!
    let esc_s = fn_by_name("heap_escaping_struct");
    assert_eq!(esc_s.rc_stats().stack_promotions, 0);
    assert!(esc_s.locals.iter().all(|l| !l.stack_promoted));

    // 5. Large array (len=20 > MAX_STACK_LIST_ELEMS=16): MUST stay on heap & be dropped!
    let large_arr = fn_by_name("heap_large_array");
    let s5 = large_arr.rc_stats();
    assert_eq!(
        s5.stack_promotions, 0,
        "large array > 16 must not be stack-promoted"
    );
    assert_eq!(
        s5.drop_count, 1,
        "heap large array must be dropped via Exact Liveness"
    );

    // 6. Struct escaping inside Ok(p): MUST stay on heap!
    let esc_res = fn_by_name("heap_escaping_in_result");
    assert_eq!(esc_res.rc_stats().stack_promotions, 0);

    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_path(workspace_root().join("tests").join("ui").join("snapshots"));
    settings.set_prepend_module_to_snapshot(false);
    let dump = mir.program.dump_cfg();
    settings.bind(|| {
        insta::assert_snapshot!("mir_escape_analysis_stack_promotion", dump);
    });
}

fn compile_mir(name: &str, code: &str) -> avocet_mir::MirProgram {
    let src = SourceFile::new(name, code);
    let parsed = avocet_parser::parse(&src);
    assert!(
        parsed.diagnostics.is_empty(),
        "unexpected parse errors in {name}: {:#?}",
        parsed.diagnostics
    );
    let hir = avocet_hir::lower_and_check(&src, &parsed.program);
    assert!(
        hir.diagnostics.is_empty(),
        "unexpected HIR errors in {name}: {:#?}",
        hir.diagnostics
    );
    let mir = avocet_mir::lower_and_check(&src, &hir.program);
    assert!(
        mir.diagnostics.is_empty(),
        "unexpected MIR errors in {name}: {:#?}",
        mir.diagnostics
    );
    assert_eq!(mir.program.verify_cfgs(), Ok(()));
    mir.program
}

fn fn_cfg<'a>(program: &'a avocet_mir::MirProgram, name: &str) -> &'a avocet_mir::MirCfgBody {
    &program
        .functions
        .iter()
        .find(|f| f.sig.name == name)
        .unwrap_or_else(|| panic!("missing fn {name}"))
        .cfg
}

#[test]
fn borrowed_arg_stored_in_mut_param_stays_on_heap() {
    let code = r#"
struct Rect {
    x: i64
    y: i64
}

struct Wrapper {
    rect: Rect
}

struct Scene {
    rects: [Rect]
    lists: [[i64]]
}

fn push_rect(scene: mut Scene, r: Rect) {
    scene.rects.push(r)
}

fn push_rect_count(scene: mut Scene, r: Rect) -> i64 {
    scene.rects.push(r)
    return scene.rects.len
}

fn push_list(scene: mut Scene, xs: [i64]) {
    scene.lists.push(xs)
}

fn push_wrapper_field(scene: mut Scene, w: Wrapper) {
    scene.rects.push(w.rect)
}

fn multi_hop(scene: mut Scene, r: Rect) {
    push_rect(scene, r)
}

fn eval_struct_escape(scene: mut Scene) {
    let r = Rect { x: 1, y: 2 }
    push_rect(scene, r)
}

fn scalar_return_side_effect_escape(scene: mut Scene) -> i64 {
    let r = Rect { x: 3, y: 4 }
    return push_rect_count(scene, r)
}

fn list_literal_escape(scene: mut Scene) {
    let xs = [1, 2, 3]
    push_list(scene, xs)
}

fn nested_struct_field_escape(scene: mut Scene) {
    let r = Rect { x: 5, y: 6 }
    let w = Wrapper { rect: r }
    push_wrapper_field(scene, w)
}

fn copied_and_multi_hop_escape(scene: mut Scene) {
    let r = Rect { x: 7, y: 8 }
    let r2 = r
    multi_hop(scene, r2)
}
"#;

    let program = compile_mir("mut_param_escape.avo", code);
    for name in [
        "eval_struct_escape",
        "scalar_return_side_effect_escape",
        "list_literal_escape",
        "nested_struct_field_escape",
        "copied_and_multi_hop_escape",
    ] {
        let cfg = fn_cfg(&program, name);
        assert_eq!(
            cfg.rc_stats().stack_promotions,
            0,
            "{name} must not stack-promote escaping values:\n{}",
            cfg.dump()
        );
    }
}

#[test]
fn recursive_and_mutually_recursive_escape_summary() {
    let code = r#"
struct Rect {
    x: i64
    y: i64
}

struct Scene {
    rects: [Rect]
}

fn rec_store(scene: mut Scene, r: Rect, n: i64) {
    if n <= 0 {
        scene.rects.push(r)
        return
    }
    rec_store(scene, r, n - 1)
}

fn even_store(scene: mut Scene, r: Rect, n: i64) {
    if n <= 0 {
        scene.rects.push(r)
        return
    }
    odd_store(scene, r, n - 1)
}

fn odd_store(scene: mut Scene, r: Rect, n: i64) {
    if n <= 0 {
        return
    }
    even_store(scene, r, n - 1)
}

fn rec_read(r: Rect, n: i64) -> i64 {
    if n <= 0 {
        return r.x + r.y
    }
    return rec_read(r, n - 1)
}

fn even_read(r: Rect, n: i64) -> i64 {
    if n <= 0 {
        return r.x
    }
    return odd_read(r, n - 1)
}

fn odd_read(r: Rect, n: i64) -> i64 {
    if n <= 0 {
        return r.y
    }
    return even_read(r, n - 1)
}

fn call_rec_store(scene: mut Scene) {
    let r = Rect { x: 1, y: 2 }
    rec_store(scene, r, 3)
}

fn call_mutual_store(scene: mut Scene) {
    let r = Rect { x: 3, y: 4 }
    even_store(scene, r, 4)
}

fn call_rec_read() -> i64 {
    let r = Rect { x: 5, y: 6 }
    return rec_read(r, 3)
}

fn call_mutual_read() -> i64 {
    let r = Rect { x: 7, y: 8 }
    return even_read(r, 4)
}
"#;

    let program = compile_mir("recursive_escape.avo", code);
    for name in ["call_rec_store", "call_mutual_store"] {
        let cfg = fn_cfg(&program, name);
        assert_eq!(
            cfg.rc_stats().stack_promotions,
            0,
            "{name} must not stack-promote argument escaping through recursion:\n{}",
            cfg.dump()
        );
    }
    for name in ["call_rec_read", "call_mutual_read"] {
        let cfg = fn_cfg(&program, name);
        assert_eq!(
            cfg.rc_stats().stack_promotions,
            1,
            "{name} should keep stack-promoting pure read-only recursion:\n{}",
            cfg.dump()
        );
        assert_eq!(
            cfg.rc_stats().total_rc_ops(),
            0,
            "{name} should stay 0 RC:\n{}",
            cfg.dump()
        );
    }
}

#[test]
fn returned_reference_escape_is_conservative() {
    let code = r#"
struct Rect {
    x: i64
    y: i64
}

struct Wrapper {
    rect: Rect
}

fn id_rect(r: Rect) -> Rect {
    return r
}

fn wrap_rect(r: Rect) -> Wrapper {
    return Wrapper { rect: r }
}

fn call_direct_return() -> i64 {
    let r = Rect { x: 10, y: 20 }
    let out = id_rect(r)
    return out.x
}

fn call_indirect_return() -> i64 {
    let r = Rect { x: 30, y: 40 }
    let w = wrap_rect(r)
    return w.rect.y
}
"#;

    let program = compile_mir("returned_ref_escape.avo", code);
    for name in ["call_direct_return", "call_indirect_return"] {
        let cfg = fn_cfg(&program, name);
        assert_eq!(
            cfg.rc_stats().stack_promotions,
            0,
            "{name} must conservatively keep returned-reference arguments on heap:\n{}",
            cfg.dump()
        );
    }
}

#[test]
fn closure_and_async_task_parameter_escape() {
    let code = r#"
struct Rect {
    x: i64
    y: i64
}

fn make_reader(r: Rect) -> fn() -> i64 {
    return || r.x + r.y
}

async fn spawn_reader(r: Rect) -> i64 {
    return await task.scope(|s| async {
        let t = s.spawn(|| r.x + r.y)
        return await t
    })
}

fn call_closure_escape() -> i64 {
    let r = Rect { x: 1, y: 2 }
    let f = make_reader(r)
    return f()
}

async fn call_async_escape() -> i64 {
    let r = Rect { x: 3, y: 4 }
    return await spawn_reader(r)
}
"#;

    let program = compile_mir("closure_async_escape.avo", code);
    for name in ["call_closure_escape", "call_async_escape"] {
        let cfg = fn_cfg(&program, name);
        assert_eq!(
            cfg.rc_stats().stack_promotions,
            0,
            "{name} must not stack-promote argument captured by closure/task:\n{}",
            cfg.dump()
        );
    }
}

#[test]
fn loop_slot_reuse_prevents_stack_promotion() {
    let code = r#"
struct Rect {
    x: i64
    y: i64
}

fn loop_carry_overwrites_slot() -> i64 {
    let mut prev = Rect { x: 0, y: 0 }
    let mut sum: i64 = 0
    let mut i: i64 = 0
    while i < 4 {
        let cur = Rect { x: i, y: i * 10 }
        sum = sum + prev.x + cur.x
        prev = cur
        i = i + 1
    }
    return sum + prev.x
}

fn loop_ephemeral_stays_on_stack() -> i64 {
    let mut sum: i64 = 0
    let mut i: i64 = 0
    while i < 4 {
        let tmp = Rect { x: i, y: i * 10 }
        sum = sum + tmp.x + tmp.y
        i = i + 1
    }
    return sum
}
"#;

    let program = compile_mir("loop_slot_reuse.avo", code);
    let carried = fn_cfg(&program, "loop_carry_overwrites_slot");
    assert!(
        carried
            .locals
            .iter()
            .find(|l| l.name == "cur")
            .is_some_and(|l| !l.stack_promoted),
        "loop-carried `cur` must not be stack-promoted across slot reuse:\n{}",
        carried.dump()
    );

    let ephemeral = fn_cfg(&program, "loop_ephemeral_stays_on_stack");
    assert!(
        ephemeral
            .locals
            .iter()
            .find(|l| l.name == "tmp")
            .is_some_and(|l| l.stack_promoted),
        "ephemeral loop local `tmp` should remain stack-promoted:\n{}",
        ephemeral.dump()
    );
}

#[test]
fn same_named_methods_are_order_independent() {
    let alpha_first = r#"
struct Rect {
    x: i64
    y: i64
}

struct Alpha {
    bias: i64
}

struct Beta {
    rects: [Rect]
}

impl Alpha {
    fn touch(self, r: Rect) -> i64 {
        return self.bias + r.x
    }
}

impl Beta {
    fn touch(mut self, r: Rect) -> i64 {
        self.rects.push(r)
        return self.rects.len
    }
}

fn call_alpha(a: Alpha) -> i64 {
    let r = Rect { x: 1, y: 2 }
    return a.touch(r)
}

fn call_beta(b: mut Beta) -> i64 {
    let r = Rect { x: 3, y: 4 }
    return b.touch(r)
}
"#;

    let beta_first = r#"
struct Rect {
    x: i64
    y: i64
}

struct Alpha {
    bias: i64
}

struct Beta {
    rects: [Rect]
}

impl Beta {
    fn touch(mut self, r: Rect) -> i64 {
        self.rects.push(r)
        return self.rects.len
    }
}

impl Alpha {
    fn touch(self, r: Rect) -> i64 {
        return self.bias + r.x
    }
}

fn call_alpha(a: Alpha) -> i64 {
    let r = Rect { x: 1, y: 2 }
    return a.touch(r)
}

fn call_beta(b: mut Beta) -> i64 {
    let r = Rect { x: 3, y: 4 }
    return b.touch(r)
}
"#;

    for (label, src) in [("alpha_first", alpha_first), ("beta_first", beta_first)] {
        let program = compile_mir(label, src);
        let beta_cfg = fn_cfg(&program, "call_beta");
        assert_eq!(
            beta_cfg.rc_stats().stack_promotions,
            0,
            "{label}: call_beta must not stack-promote `r`:\n{}",
            beta_cfg.dump()
        );
        let alpha_cfg = fn_cfg(&program, "call_alpha");
        assert_eq!(
            alpha_cfg.rc_stats().stack_promotions,
            1,
            "{label}: call_alpha should stack-promote `r` regardless of impl order:\n{}",
            alpha_cfg.dump()
        );
    }
}

#[test]
fn loop_values_read_in_other_blocks_stay_on_stack() {
    let code = r#"
struct Rect {
    x: i64
    y: i64
}

fn read_across_branches() -> i64 {
    let mut sum: i64 = 0
    for i in 0..4 {
        let r = Rect { x: i, y: i * 10 }
        let xs = [i, i + 1]
        if i > 1 {
            sum = sum + r.x + xs[0]
        }
        if i < 3 {
            sum = sum + r.y + xs[1]
        }
    }
    return sum
}

fn carried_across_branches() -> i64 {
    let mut kept = Rect { x: 0, y: 0 }
    let mut list = [100, 200]
    let mut sum: i64 = 0
    for i in 0..4 {
        let r = Rect { x: i, y: i * 10 }
        let xs = [i, i + 1]
        if list.contains(i) {
            sum = sum + kept.x
        }
        if i == 1 {
            kept = r
        }
        list = xs
    }
    return sum
}
"#;
    let program = compile_mir("loop_branch_reads.avo", code);
    for (name, stack) in [
        ("read_across_branches", true),
        ("carried_across_branches", false),
    ] {
        let cfg = fn_cfg(&program, name);
        for local in ["r", "xs"] {
            assert!(
                cfg.locals
                    .iter()
                    .find(|l| l.name == local)
                    .is_some_and(|l| l.stack_promoted == stack),
                "`{local}` in {name}: expected stack_promoted == {stack}:\n{}",
                cfg.dump()
            );
        }
    }
}

#[test]
fn only_values_used_after_a_suspension_leave_the_stack() {
    let code = r#"
struct P { x: i64, y: i64 }
struct O { p: P }

async fn after(k: i64) -> i64 {
    let a = P { x: k, y: 1 }
    let b = [k, 2]
    let c = O { p: P { x: k, y: 3 } }
    let d = c.p
    task.sleep_ms(1)
    return a.x + b[1] + d.y
}

async fn before(k: i64) -> i64 {
    let a = P { x: k, y: 1 }
    let b = [k, 2]
    let n = a.x + b[1]
    task.sleep_ms(1)
    let d = [n, 4]
    return d[0] + d[1]
}

async fn in_loop(k: i64) -> i64 {
    let mut n = k
    for i in 0..3 {
        let a = P { x: i, y: 1 }
        let b = [i, 2]
        n += a.x + b[1]
        task.sleep_ms(1)
        let d = [i, 4]
        n += d[0] + d[1]
    }
    return n
}
"#;
    let program = compile_mir("suspension.avo", code);
    for (name, locals, stack) in [
        ("after", &["a", "b", "c"][..], false),
        ("before", &["a", "b", "d"][..], true),
        ("in_loop", &["a", "b", "d"][..], true),
    ] {
        let cfg = fn_cfg(&program, name);
        for local in locals {
            assert!(
                cfg.locals
                    .iter()
                    .find(|l| l.name == *local)
                    .is_some_and(|l| l.stack_promoted == stack),
                "`{local}` in {name}: expected stack_promoted == {stack}:\n{}",
                cfg.dump()
            );
        }
    }
}
