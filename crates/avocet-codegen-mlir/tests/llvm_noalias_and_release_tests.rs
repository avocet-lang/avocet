//! Week 29 MLIR → LLVM Dialect / LLVM IR (`.ll`), MVS `noalias` Parameter Attributes,
//! and `-O3` Object Compiler Tests.

use std::fs;
use std::path::{Path, PathBuf};

use avocet_codegen_mlir::{
    LlvmToolStatus, MlirLowerOptions, ReleasePipelineReport, compile_llvm_ir_to_object,
    emit_llvm_release, native_release_ir, prepare_native_release, verify_llvm_ir,
};
use avocet_diag::SourceFile;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under <root>/crates/avocet-codegen-mlir")
        .to_path_buf()
}

fn compile_release(name: &str, code: &str) -> ReleasePipelineReport {
    let src = SourceFile::new(name, code);
    let parsed = avocet_parser::parse(&src);
    assert!(
        parsed.diagnostics.is_empty(),
        "parse errors in {name}: {:#?}",
        parsed.diagnostics
    );
    let hir = avocet_hir::lower_and_check(&src, &parsed.program);
    assert!(
        hir.diagnostics.is_empty(),
        "HIR errors in {name}: {:#?}",
        hir.diagnostics
    );
    let mir = avocet_mir::lower_and_check(&src, &hir.program);
    assert!(
        !mir.has_errors(),
        "MIR errors in {name}: {:#?}",
        mir.diagnostics
    );

    let opts = MlirLowerOptions {
        module_name: name.replace(['.', '/', '-'], "_"),
        include_tests: false,
    };
    let report = emit_llvm_release(&mir.program, &opts)
        .unwrap_or_else(|e| panic!("Release MLIR->LLVM pipeline failed for {name}: {e}"));
    verify_llvm_ir(&report.llvm.llvm_ir)
        .unwrap_or_else(|e| panic!("LLVM IR verify failed for {name}: {e}"));

    // If `clang` or `llc` is available on the host/CI, also compile to a real `-O3` object!
    let obj_status = compile_llvm_ir_to_object(&report.llvm.llvm_ir)
        .unwrap_or_else(|e| panic!("LLVM -O3 object compile failed for {name}: {e}"));
    if let LlvmToolStatus::Compiled { object_bytes, .. } = obj_status {
        assert!(
            !object_bytes.is_empty(),
            "LLVM -O3 produced empty object file for {name}"
        );
    }

    report
}

#[test]
fn assigns_mvs_noalias_attributes_on_mut_borrowed_and_owned_params() {
    let code = r#"
pub struct Node {
    pub val: i64
    pub next: Node?
}

pub fn swap_add(a: mut i64, b: mut i64) {
    a += b
}

pub fn increment_head(node: Node) -> Node {
    return Node { val: node.val + 1, next: node.next }
}

pub fn dot_product(a: [f64], b: [f64]) -> f64
    requires a.len == b.len
{
    let mut i = 0
    let mut acc = 0.0
    while i < a.len {
        acc += a[i] * b[i]
        i += 1
    }
    return acc
}
"#;

    let report = compile_release("mvs_noalias_suite.avo", code);
    let na = report.llvm.noalias_stats;
    assert_eq!(
        na.mut_noalias_params, 2,
        "a and b in swap_add must be mut noalias"
    );
    assert_eq!(
        na.owned_noalias_params, 1,
        "node in increment_head must be owned noalias"
    );
    assert_eq!(
        na.borrowed_readonly_noalias_params, 4,
        "a and b in dot_product and its contract function must be borrowed readonly noalias"
    );
    assert_eq!(na.total_noalias_params, 7);

    // Verify MLIR `llvm` dialect attributes
    let mlir_llvm = &report.llvm.llvm_dialect_mlir;
    assert!(mlir_llvm.contains(
        "llvm.func @swap_add(%arg0: !llvm.ptr {llvm.noalias}, %arg1: !llvm.ptr {llvm.noalias})"
    ));
    assert!(
        mlir_llvm
            .contains("llvm.func @increment_head(%arg0: !llvm.ptr {llvm.noalias}) -> !llvm.ptr")
    );
    assert!(mlir_llvm.contains("llvm.func @dot_product(%arg0: !llvm.ptr {llvm.noalias, llvm.readonly}, %arg1: !llvm.ptr {llvm.noalias, llvm.readonly}) -> f64"));

    // Verify textual LLVM IR (`.ll`) attributes, `@llvm.assume`, Perceus calls, and 0 bounds traps
    let ll = &report.llvm.llvm_ir;
    assert!(ll.contains("define void @swap_add(ptr noalias %arg0.ptr, ptr noalias %arg1.ptr)"));
    assert!(ll.contains("define ptr @increment_head(ptr noalias %arg0)"));
    assert!(ll.contains(
        "define double @dot_product(ptr noalias readonly %arg0, ptr noalias readonly %arg1)"
    ));
    assert!(ll.contains("call void @llvm.assume(i1 "));
    assert!(ll.contains("call ptr @avocet_drop_reuse_sized(ptr "));
    assert!(ll.contains("call ptr @avocet_alloc_at(ptr "));
    assert!(ll.contains("@avocet_list_get_bytes(ptr "));
    assert!(ll.contains("fmul double "));
    assert!(ll.contains("fadd double "));
    assert_eq!(report.llvm.bounds_traps, 0);
    assert!(!ll.contains("avocet_trap_list_bounds(i64"));
}

#[test]
fn lowers_bank_contract_and_scale_add_to_verified_llvm_ir_with_noalias_and_assume() {
    let code = r#"
pub fn withdraw(balance: mut i64, amount: i64) -> i64
    requires amount > 0
    requires balance >= amount
    ensures balance == old(balance) - amount
    ensures result == balance
{
    balance -= amount
    return balance
}

pub fn scale_add(a: [f32], b: [f32], alpha: f32) -> [f32]
    requires a.len == b.len
{
    return std.par.zip_map(a, b, |x, y| alpha * x + y)
}
"#;

    let report = compile_release("release_contracts.avo", code);
    assert!(report.llvm.assume_intrinsics >= 3);
    assert_eq!(report.llvm.bounds_traps, 0);

    let ll = &report.llvm.llvm_ir;
    assert!(ll.contains("define i64 @withdraw(ptr noalias %arg0.ptr, i64 %arg1)"));
    assert!(ll.contains(
        "define ptr @scale_add(ptr noalias readonly %arg0, ptr noalias readonly %arg1, float %arg2)"
    ));
    assert!(ll.contains("declare void @llvm.assume(i1)"));
    assert!(ll.contains("@avocet_par_alloc_list_layout(i64 "), "{ll}");
    assert!(ll.contains("@avocet_list_get_bytes(ptr "), "{ll}");
}

#[test]
fn lowers_two_word_id_abi_and_list_stride_from_shared_layout() {
    let code = r#"
pub struct Node {
    value: i64
    next: Id<Node>
}

fn relay_id(id: Id<Node>) -> Id<Node> {
    return id
}

fn call_relay(id: Id<Node>) -> Id<Node> {
    return relay_id(id)
}

pub fn make_ids(first: Id<Node>, second: Id<Node>) -> [Id<Node>] {
    return [first, second]
}

fn first_id(ids: [Id<Node>]) -> Id<Node> {
    return ids[0]
}

fn update_id(first: Id<Node>, second: Id<Node>) -> Id<Node> {
    let mut ids: [Id<Node>] = [first, second]
    ids[1] = first
    return ids[1]
}
"#;
    let report = compile_release("llvm_two_word_id_abi.avo", code);
    let ll = &report.llvm.llvm_ir;
    assert!(ll.contains("define { i64, i64 }"), "{ll}");
    assert!(ll.contains("call { i64, i64 }"), "{ll}");
    assert!(
        ll.contains("@avocet_list_new_layout(i64 2, i64 16)"),
        "{ll}"
    );
    assert!(ll.contains("@avocet_list_push_bytes(ptr "), "{ll}");
    assert!(ll.contains("@avocet_list_get_bytes(ptr "), "{ll}");
    assert!(ll.contains("@avocet_list_set_bytes(ptr "), "{ll}");
}

#[test]
fn lowers_bulk_ui_pass_suite_to_verified_llvm_ir() {
    let pass_dir = workspace_root().join("tests").join("ui").join("pass");
    let files = [
        "bank_ok.avo",
        "bank_contract.avo",
        "struct_temperature_invariant.avo",
        "perceus_liveness_and_borrowing.avo",
        "perceus_fbip_and_elision.avo",
        "escape_analysis_stack_promotion.avo",
        "defer_and_invariant_cfg.avo",
        "async_task_scope_fetch_pair.avo",
        "atomic_rc_promote_spawn.avo",
        "arena_cyclic_graph.avo",
        "jit_temperature_and_generics.avo",
        "jit_node_fbip_native.avo",
        "jit_load_config_native.avo",
        "mlir_contract_loop_bce.avo",
    ];

    for file_name in files {
        let path = pass_dir.join(file_name);
        let code = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let report = compile_release(file_name, &code);
        assert!(report.llvm.llvm_ir.contains("target triple = "));
        assert!(report.llvm.llvm_dialect_mlir.starts_with("module @"));
    }
}

#[test]
fn release_bounds_traps_are_marked_noreturn_for_llvm() {
    let report = compile_release(
        "bounds_trap_noreturn.avo",
        "pub fn get(xs: [i64], index: i64) -> i64 { return xs[index] }",
    );

    assert!(
        report
            .llvm
            .llvm_ir
            .contains("declare void @avocet_trap_list_bounds(i64, i64, i32, i32) noreturn")
    );
}

/// RFC-0012: list header fields and element buffers carry distinct TBAA tags, so LLVM knows an
/// element store leaves the length and data pointer unchanged. No access carries both.
#[test]
fn list_header_and_element_accesses_carry_distinct_tbaa_tags() {
    let report = compile_release(
        "list_tbaa.avo",
        "pub fn swap_first(xs: mut [i64], n: i64)
    requires n < xs.len
    requires n >= 0
{
    let tmp = xs[n]
    xs[n] = xs[0]
    xs[0] = tmp
}

pub fn fill(n: i64) -> [i64] {
    let mut xs: [i64] = []
    let mut i = 0
    while i < n {
        xs.push(i)
        i += 1
    }
    return xs
}
",
    );
    let ir = &report.llvm.llvm_ir;
    for node in [
        "!9000 = !{!\"avocet tbaa\"}",
        "!9003 = !{!\"list.header\", !9000, i64 0}",
        "!9004 = !{!\"list.elem\", !9000, i64 0}",
        "!9001 = !{!9003, !9003, i64 0}",
        "!9002 = !{!9004, !9004, i64 0}",
    ] {
        assert!(ir.contains(node), "missing {node}\n{ir}");
    }
    let header = ", !tbaa !9001";
    let elem = ", !tbaa !9002";
    let mut counts = (0, 0);
    for line in ir.lines().map(str::trim) {
        assert!(!(line.contains(header) && line.contains(elem)), "{line}");
        let through = |prefix: &str| line.contains(&format!("ptr %{prefix}"));
        if (line.contains("= load") || line.starts_with("store "))
            && (through("list_len_ptr") || through("list_data_ptr") || through("push_"))
            && !through("push_elem")
        {
            assert!(
                line.ends_with(header),
                "header access without its tag: {line}"
            );
            counts.0 += 1;
        }
        if (line.contains("= load") || line.starts_with("store "))
            && (through("list_elem") || through("push_elem"))
        {
            assert!(
                line.ends_with(elem),
                "element access without its tag: {line}"
            );
            counts.1 += 1;
        }
    }
    assert!(counts.0 >= 3 && counts.1 >= 3, "{counts:?}\n{ir}");
}

/// RFC-0020: `@inline` reaches LLVM as `inlinehint` on a function the size heuristics leave
/// untagged (it both calls and traps), and never as `alwaysinline`.
#[test]
fn inline_attribute_emits_llvm_inlinehint() {
    let program = |attr: &str| {
        format!(
            "fn twice(x: i64) -> i64 {{\n    return x * 2\n}}\n\n\
             {attr}pub fn pick(xs: [i64], i: i64) -> i64 {{\n    return twice(xs[i])\n}}\n\n\
             fn main() {{\n    print(\"{{pick([1, 2, 3], 1)}}\")\n}}\n"
        )
    };
    let define_line = |report: &ReleasePipelineReport| {
        report
            .llvm
            .llvm_ir
            .lines()
            .find(|l| l.starts_with("define") && l.contains("pick("))
            .unwrap_or_else(|| panic!("no pick in:\n{}", report.llvm.llvm_ir))
            .to_string()
    };
    let plain = define_line(&compile_release("plain.avo", &program("")));
    let hinted = define_line(&compile_release("hinted.avo", &program("@inline\n")));
    assert!(!plain.contains("inline"), "{plain}");
    assert!(hinted.contains(" inlinehint"), "{hinted}");
    assert!(!hinted.contains("alwaysinline"), "{hinted}");
}

#[test]
fn recursive_enums_lower_to_llvm_with_deferred_scanners_and_zero_fallback() {
    let code = r#"
pub enum DirectOp {
    Leaf
    Neg(DirectOp)
}

pub struct ViaNode {
    pub op: ViaOp
    pub id: i64
}

pub enum ViaOp {
    Leaf
    Neg(ViaNode)
}

pub struct ListNode {
    pub op: ListOp
    pub id: i64
}

pub enum ListOp {
    Leaf
    Add([ListNode])
}

pub enum Expr {
    Lit(i64)
    Neg(Term)
}

pub enum Term {
    One
    Wrap(Expr)
}

pub enum UiNode<M> {
    Empty
    Leaf(M)
    Column([UiNode<M>])
}

pub enum OptRec {
    Leaf
    Next(OptRec?)
}

pub enum TupRec {
    Leaf
    Pair((TupRec, i64))
}

pub enum MapRec {
    Leaf(i64)
    Branch({str: MapRec})
}

pub fn build_all() -> i64 {
    let a = DirectOp.Neg(DirectOp.Leaf)
    let b = ViaOp.Neg(ViaNode { op: ViaOp.Leaf, id: 1 })
    let c = ListOp.Add([ListNode { op: ListOp.Leaf, id: 2 }])
    let d = Expr.Neg(Term.Wrap(Expr.Lit(3)))
    let e_empty: UiNode<i64> = UiNode.Empty
    let e: UiNode<i64> = UiNode.Column([UiNode.Leaf(4), e_empty])
    let f = OptRec.Next(Some(OptRec.Leaf))
    let g = TupRec.Pair((TupRec.Leaf, 5))
    let m: {str: MapRec} = {"k": MapRec.Leaf(6)}
    let h = MapRec.Branch(m)
    let x = match a {
        DirectOp.Leaf => 0
        DirectOp.Neg(_) => 1
    }
    let y = match b {
        ViaOp.Leaf => 0
        ViaOp.Neg(n) => n.id
    }
    let z = match c {
        ListOp.Leaf => 0
        ListOp.Add(xs) => xs.len()
    }
    let w = match d {
        Expr.Lit(v) => v
        Expr.Neg(t) => match t {
            Term.One => 0
            Term.Wrap(_) => 3
        }
    }
    let u = match e {
        UiNode.Empty => 0
        UiNode.Leaf(v) => v
        UiNode.Column(xs) => xs.len()
    }
    let o = match f {
        OptRec.Leaf => 0
        OptRec.Next(inner) => match inner {
            Some(_) => 1
            none => 0
        }
    }
    let p = match g {
        TupRec.Leaf => 0
        TupRec.Pair(pair) => pair.1
    }
    let q = match h {
        MapRec.Leaf(n) => n
        MapRec.Branch(mp) => mp.len
    }
    return x + y + z + w + u + o + p + q
}
"#;
    let src = SourceFile::new("recursive_enums_ir.avo", code);
    let parsed = avocet_parser::parse(&src);
    assert!(parsed.diagnostics.is_empty(), "{:#?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&src, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:#?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&src, &hir.program);
    assert!(!mir.has_errors(), "{:#?}", mir.diagnostics);

    let opts = MlirLowerOptions {
        module_name: "recursive_enums_ir".into(),
        include_tests: false,
    };
    let release = prepare_native_release(&mir.program, &opts)
        .unwrap_or_else(|e| panic!("prepare_native_release failed: {e}"));
    assert!(
        release.cranelift_fns.is_empty(),
        "unexpected Cranelift fallback: {:?}",
        release.cranelift_fns
    );
    let ir =
        native_release_ir(&release).unwrap_or_else(|e| panic!("native_release_ir failed: {e}"));
    verify_llvm_ir(&ir).unwrap_or_else(|e| panic!("LLVM IR verify failed: {e}\n{ir}"));

    assert!(ir.contains("call i1 @avocet_drop_deferred("), "{ir}");
    assert!(
        ir.contains("call void @avocet_enqueue_deferred_child("),
        "{ir}"
    );
    assert!(ir.contains("call i1 @avocet_list_drop_boxed("), "{ir}");
    assert!(ir.contains("call void @avocet_list_drop_sized("), "{ir}");
    assert!(ir.contains("call void @avocet_map_drop_v1("), "{ir}");
    assert!(ir.contains("define internal void @avocet.scan."), "{ir}");
    assert!(ir.contains("define internal i64 @avocet.sizer."), "{ir}");

    // Every scanner must enqueue children onto the deferred worklist rather than calling any
    // scanner directly (O(1) stack reclamation).
    let mut in_scanner = false;
    for line in ir.lines() {
        if line.starts_with("define internal void @avocet.scan.") {
            in_scanner = true;
            continue;
        }
        if in_scanner && line == "}" {
            in_scanner = false;
            continue;
        }
        if in_scanner {
            assert!(
                !line.contains("call void @avocet.scan."),
                "scanner must not recurse directly:\n{line}\n{ir}"
            );
        }
    }
}

/// RFC-0013: an element move of `sort_by` has no bounds check when MIR proved its indices, and
/// both checks otherwise.
#[test]
fn sort_moves_are_checked_unless_proven_in_bounds() {
    let source = SourceFile::new(
        "sort_moves.avo",
        "struct Rec {
    key: i64
}

pub fn sort(xs: [Rec]) -> [Rec] {
    return xs.sort_by(|a, b| a.key < b.key)
}
",
    );
    let parsed = avocet_parser::parse(&source);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    let mut mir = avocet_mir::lower_and_check_for_codegen(&source, &hir.program).program;
    let opts = MlirLowerOptions {
        module_name: "sort_moves".to_string(),
        include_tests: false,
    };
    for (proven, checks) in [(true, 0), (false, 4)] {
        let blocks = mir.functions.iter_mut().flat_map(|f| &mut f.cfg.blocks);
        for inst in blocks.flat_map(|block| &mut block.insts) {
            if let avocet_mir::MirInst::ListMove { in_bounds, .. } = inst {
                assert!(*in_bounds, "MIR proves the moves");
                *in_bounds = proven;
            }
        }
        let release = prepare_native_release(&mir, &opts).unwrap();
        let ir = native_release_ir(&release).unwrap();
        verify_llvm_ir(&ir).unwrap();
        assert_eq!(count_lines(&ir, "%move_dst_data", "= load ptr"), 2, "{ir}");
        assert_eq!(
            count_lines(&ir, "%move_bounds", "= icmp ult i64"),
            checks,
            "{ir}"
        );
    }
}

/// The lines of `ir` that define a value whose name starts with `name` by `operation`.
fn count_lines(ir: &str, name: &str, operation: &str) -> usize {
    ir.lines()
        .filter(|line| line.trim_start().starts_with(name) && line.contains(operation))
        .count()
}

/// A record of more than 64 words has no word mask: both LLVM outputs pass the byte offsets of
/// its heap fields in a constant table, which records of the same layout share.
#[test]
fn wide_records_are_copied_by_their_heap_field_offsets() {
    let record = |name: &str, words: usize| {
        let fields: String = (1..words).map(|i| format!("    f{i}: i64\n")).collect();
        format!(
            "struct {name} {{\n    items: [i64]\n{fields}}}\n\
             fn change_{name}(state: mut {name}) {{\n    state.items.push(2)\n}}\n"
        )
    };
    let code = [record("A", 64), record("B", 65), record("C", 65)].concat();
    let report = compile_release("wide_record.avo", &code);

    let ir = &report.llvm.llvm_ir;
    assert!(ir.contains("i64 64, i64 1)"), "64 words use the mask: {ir}");
    let call = "i64 520, i64 8, ptr @avocet.cow.offsets.0, i64 1)";
    assert_eq!(ir.matches(call).count(), 2, "{ir}");
    let table = "@avocet.cow.offsets.0 = private unnamed_addr constant [1 x i64] [i64 0], align 8";
    assert_eq!(ir.matches(table).count(), 1, "{ir}");

    let dialect = &report.llvm.llvm_dialect_mlir;
    let calls = dialect.matches("= llvm.call @avocet_cow_layout(").count();
    assert_eq!(calls, 2, "{dialect}");
    let table = "llvm.mlir.global private constant @avocet.cow.offsets.0(dense<[0]> : \
                 tensor<1xi64>) : !llvm.array<1 x i64>";
    assert_eq!(dialect.matches(table).count(), 1, "{dialect}");
}

/// Issue #466: `avocet.make_unique` on lists and records inlines the unique-owner zero-header
/// fast path in LLVM IR so unique mutations skip `avocet_cow_list` / `avocet_cow_record` calls.
#[test]
fn direct_cow_inlines_zero_header_unique_fast_path() {
    let code = r#"
fn push_sum(n: i64) -> i64 {
    let mut xs: [i64] = []
    let mut i = 0
    while i < n {
        xs.push(i)
        i += 1
    }
    return xs.len
}
"#;
    let report = compile_release("direct_cow_fast_path.avo", code);
    let ir = &report.llvm.llvm_ir;
    assert!(
        ir.contains("load atomic i64, ptr %cow_header"),
        "expected inline Perceus header load before avocet_cow_list:\n{ir}"
    );
    assert!(
        ir.contains("monotonic, align 8"),
        "expected monotonic atomic header load:\n{ir}"
    );
    assert!(
        ir.contains("br i1 %cow_unique"),
        "expected unique-owner branch skipping avocet_cow_list:\n{ir}"
    );
    assert!(
        ir.contains("call ptr @avocet_cow_list("),
        "expected slow-path call to avocet_cow_list:\n{ir}"
    );
}

/// Issue #467: `for ch in s.chars()` routes skipped UTF-8 continuation bytes through a common
/// latch block rather than jumping directly back to the loop header, giving LLVM a canonical
/// single-latch loop.
#[test]
fn string_chars_loop_uses_a_single_latch_backedge() {
    let code = r#"
fn count_c(s: str) -> i64 {
    let mut c = 0
    for ch in s.chars() {
        if ch == "c" {
            c += 1
        }
    }
    return c
}
"#;
    let report = compile_release("string_chars_single_latch.avo", code);
    let ir = &report.llvm.llvm_ir;
    let backedges = ir.matches("label %bb1").count();
    // bb0 enters bb1 once, and only the single common latch jumps back to bb1.
    assert_eq!(
        backedges, 2,
        "expected exactly one entry and one latch edge to loop header bb1:\n{ir}"
    );
}

/// Issue #382: FBIP `alloc_at(tok)` does not rewrite the already-zeroed Perceus header on the
/// reuse fast path, `drop_reuse` uses a `monotonic` header check with `!prof !9010` branch
/// weights, and `switch_reuse` + trap checks carry `!prof !9010` so LLVM keeps the reuse fast
/// path in straight-line fallthrough order.
#[test]
fn fbip_reuse_omits_redundant_header_store_and_emits_branch_weights() {
    let code = r#"
pub struct TreeNode {
    pub val: i64
    pub left: TreeNode?
    pub right: TreeNode?
}

pub fn bump_node(node: TreeNode, delta: i64) -> TreeNode {
    return TreeNode { val: node.val + delta, left: node.left, right: node.right }
}
"#;
    let report = compile_release("fbip_tree_update_ir.avo", code);
    let ir = &report.llvm.llvm_ir;
    assert!(
        !ir.contains("alloc_at_header"),
        "alloc_at fast path must not rewrite the already-zeroed header:\n{ir}"
    );
    assert!(
        ir.contains("load atomic i64, ptr %reuse_header") && ir.contains("monotonic, align 8"),
        "drop_reuse inline fast path should use a monotonic header load:\n{ir}"
    );
    assert!(
        ir.contains("declare ptr @avocet_drop_reuse_sized(ptr, i64, i64) cold"),
        "slow drop_reuse runtime helper should be declared cold:\n{ir}"
    );
    assert!(
        ir.contains("!9010 = !{!\"branch_weights\", i32 2000, i32 1}"),
        "module should emit branch_weights metadata node !9010:\n{ir}"
    );
    assert!(
        ir.contains("br i1 %reuse_valid") && ir.contains(", !prof !9010"),
        "drop_reuse fast/slow branch should carry !prof !9010:\n{ir}"
    );
    let token_branch = ir
        .lines()
        .find(|line| line.contains("label %bb1, label %bb2"))
        .unwrap_or_default();
    assert!(
        token_branch.contains(", !prof !9010"),
        "switch_reuse token validity branch should carry !prof !9010:\n{ir}"
    );
}

/// Helper that compiles Avocet source through the real executable native LLVM Release path
/// (`prepare_native_release` + `native_release_ir`).
fn compile_native_release_ir(name: &str, code: &str) -> String {
    let sf = SourceFile::new(name, code.to_string());
    let ast = avocet_parser::parse(&sf);
    assert!(ast.diagnostics.is_empty(), "parse: {:?}", ast.diagnostics);
    let hir = avocet_hir::lower_and_check(&sf, &ast.program);
    assert!(hir.diagnostics.is_empty(), "hir: {:?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&sf, &hir.program);
    assert!(mir.diagnostics.is_empty(), "mir: {:?}", mir.diagnostics);
    let opts = MlirLowerOptions {
        module_name: name.trim_end_matches(".avo").to_string(),
        include_tests: false,
    };
    let release = prepare_native_release(&mir.program, &opts)
        .unwrap_or_else(|e| panic!("prepare_native_release failed: {e}"));
    let ir =
        native_release_ir(&release).unwrap_or_else(|e| panic!("native_release_ir failed: {e}"));
    verify_llvm_ir(&ir).unwrap_or_else(|e| panic!("verify_llvm_ir failed: {e}\n{ir}"));
    ir
}

/// `sort_bench` optimizations:
/// 1. Pure contract-clause calls (`$requires$*`) do not block guarded-leaf `alwaysinline` on `sift_down`.
/// 2. Sound CFG range facts eliminate all 8 bounds checks inside `sift_down`; remaining bounds
///    traps carry `cold`, `unreachable`, and `!prof !9011`.
/// 3. Fresh unaliased local lists elide redundant `make_unique` (`avocet_cow_list`) and
///    preallocate capacity for counted `while i < n` push loops.
#[test]
fn sort_bench_inlines_sift_down_elides_proven_bounds_and_preallocates_list() {
    let code = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/benchmarks/cpu/sort_bench.avo"),
    )
    .expect("read tests/benchmarks/cpu/sort_bench.avo");
    let ir = compile_native_release_ir("sort_bench.avo", &code);

    let sift_start = ir
        .find("define internal void @avocet_native_sift_down(")
        .expect("sift_down definition");
    let sift_end = ir[sift_start..]
        .find("\n}\n")
        .map(|off| sift_start + off + 3)
        .expect("sift_down end");
    let sift_ir = &ir[sift_start..sift_end];
    let sift_header = sift_ir.lines().next().unwrap_or_default();
    assert!(
        sift_header.contains(" alwaysinline"),
        "sift_down should retain alwaysinline despite $requires$ clause calls:\n{sift_header}"
    );
    assert!(
        !sift_ir.contains("avocet_trap_list_bounds"),
        "all 8 bounds checks in sift_down should be proven in bounds:\n{sift_ir}"
    );
    assert!(
        ir.contains("declare void @avocet_trap_list_bounds(i64, i64, i32, i32) noreturn cold"),
        "avocet_trap_list_bounds should be declared noreturn cold:\n{ir}"
    );
    assert!(
        ir.contains("!9011 = !{!\"branch_weights\", i32 1, i32 2000}"),
        "module should emit unlikely branch_weights !9011 for remaining bounds traps:\n{ir}"
    );

    let main_start = ir
        .find("define internal void @avocet_native_main(")
        .expect("main definition");
    let main_end = ir[main_start..]
        .find("\n}\n")
        .map(|off| main_start + off + 3)
        .expect("main end");
    let main_ir = &ir[main_start..main_end];
    assert!(
        main_ir.contains("call ptr @avocet_list_new(i64 400000)"),
        "counted push loop should preallocate capacity 400000:\n{main_ir}"
    );
    assert!(
        !main_ir.contains("avocet_cow_list"),
        "fresh unaliased list in main should elide redundant make_unique COW checks:\n{main_ir}"
    );
}

/// Soundness checks for `bounds_flow`:
/// - Reassigning an index slot or mutating list length must invalidate prior range facts and
///   retain `avocet_trap_list_bounds`.
/// - Sharing a list via another binding must retain `avocet_cow_list` before `push`.
#[test]
fn bounds_flow_preserves_checks_after_reassignment_list_resize_and_aliasing() {
    let code = r#"
pub fn reassigned_index(xs: [i64], start: i64) -> i64
    requires start >= 0
    requires start < xs.len
{
    let mut i = start
    i = i + 1
    return xs[i]
}

pub fn resized_list(xs: mut [i64], i: i64) -> i64
    requires i >= 0
    requires i < xs.len
{
    let _ = xs.pop()
    return xs[i]
}

pub fn shared_push() -> i64 {
    let mut a: [i64] = []
    a.push(1)
    let b = a
    a.push(2)
    return a.len + b.len
}
"#;
    let ir = compile_native_release_ir("bounds_flow_soundness.avo", code);

    let extract_fn = |name: &str| {
        let start = ir
            .find(&format!("@avocet_native_{name}("))
            .unwrap_or_else(|| panic!("missing {name} in:\n{ir}"));
        let end = ir[start..]
            .find("\n}\n")
            .map(|off| start + off + 3)
            .expect("fn end");
        &ir[start..end]
    };

    assert!(
        extract_fn("reassigned_index").contains("avocet_trap_list_bounds"),
        "reassigned index must keep bounds check:\n{}",
        extract_fn("reassigned_index")
    );
    assert!(
        extract_fn("resized_list").contains("avocet_trap_list_bounds"),
        "resized list must keep bounds check:\n{}",
        extract_fn("resized_list")
    );
    assert!(
        extract_fn("shared_push").contains("avocet_cow_list"),
        "aliased list must keep make_unique COW check before push:\n{}",
        extract_fn("shared_push")
    );
}
