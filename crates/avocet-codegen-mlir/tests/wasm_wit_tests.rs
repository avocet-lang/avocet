//! Week 38 WebAssembly (`wasm32-wasip2`) Single-Threaded RC & WASI Component Model WIT Tests
//! (RFC-0003 §4.2).

use avocet_codegen_mlir::{
    MlirLowerOptions, WitOptions, emit_wasm_component, generate_wit, to_wit_ident,
};
use avocet_diag::SourceFile;
use std::{fs, process::Command};

fn compile_mir(name: &str, code: &str) -> avocet_mir::MirProgram {
    let sf = SourceFile::new(name, code);
    let parsed = avocet_parser::parse(&sf);
    assert!(
        parsed.diagnostics.is_empty(),
        "parse errors in {name}: {:?}",
        parsed.diagnostics
    );
    let hir = avocet_hir::lower_and_check(&sf, &parsed.program);
    assert!(
        hir.diagnostics.is_empty(),
        "HIR errors in {name}: {:?}",
        hir.diagnostics
    );
    let mir = avocet_mir::lower_and_check(&sf, &hir.program);
    assert!(
        mir.diagnostics.is_empty(),
        "MIR errors in {name}: {:?}",
        mir.diagnostics
    );
    mir.program
}

#[test]
fn wasm_export_checks_record_invariant_on_entry() {
    let source = "pub struct A { pub v: i64\n invariant v >= 0\n}\npub fn accept(a: A) -> i64 { return a.v }\n";
    let mir = compile_mir("invariant_entry.avo", source);
    let report = emit_wasm_component(
        &mir,
        &MlirLowerOptions {
            module_name: "invariant_entry".into(),
            include_tests: false,
        },
    )
    .unwrap();
    let path = std::env::temp_dir().join(format!(
        "avocet_invariant_entry_{}.wasm",
        std::process::id()
    ));
    fs::write(&path, &report.binary.core_wasm).unwrap();
    let run = Command::new("node").args(["-e", r#"
const assert = require('node:assert/strict');
const mod = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
const f = new WebAssembly.Instance(mod).exports;
const wrapper = Object.keys(f).find(name => name.endsWith('#accept'));
assert.ok(wrapper, Object.keys(f).join(', '));
assert.equal(f[wrapper](1n), 1n);
assert.throws(() => f[wrapper](-1n), e => e instanceof WebAssembly.RuntimeError && e.stack.includes('E3014'));
assert.equal(f['avocet.trap.code'].value, 3014);
"#]).arg(&path).output().unwrap();
    fs::remove_file(path).unwrap();
    assert!(run.status.success(), "{run:?}");
}

#[test]
fn wasm_core_checks_requires_and_narrow_integer_results() {
    let src = r#"
pub fn require_positive(x: i64) -> i64
    requires x > 0
{
    return x
}
pub fn add_i8(a: i8, b: i8) -> i8 { return a + b }
pub fn sub_u8(a: u8, b: u8) -> u8 { return a - b }
pub fn neg_i16(a: i16) -> i16 { return -a }
pub fn add_u16(a: u16, b: u16) -> u16 { return a + b }
pub fn div_i32(a: i32, b: i32) -> i32 { return a / b }
pub fn mul_u32(a: u32, b: u32) -> u32 { return a * b }
pub fn cast_i8(a: i64) -> i8 { return i8(a) }
pub fn cast_unsigned(a: u64) -> i8 { return i8(a) }
pub fn cast_float(a: f64) -> i8 { return i8(a) }
pub fn compound_u16(a: u16, b: u16) -> u16 {
    let mut value = a
    value += b
    return value
}
struct NarrowBox { value: u16 }
pub fn field_u16(a: u16, b: u16) -> u16 {
    let mut row = NarrowBox { value: a }
    row.value += b
    return row.value
}
pub fn nested_read(i: i64, j: i64) -> i64 {
    let mut rows: [[i64]] = []
    let empty: [i64] = []
    rows.push(empty)
    rows.push([0, 7])
    return rows[i][j]
}
pub fn overwritten_index(i: i64) -> i64 {
    let values = [0, 7]
    let mut k = i
    if k >= 0 and k < values.len {
        k = 2
        return values[k]
    }
    return 0
}
pub fn safe_read(i: i64) -> i64 {
    let values = [0, 7]
    return values.get(i) ?? -1
}
pub fn list_read(i: i64) -> i64 {
    let values = [0, 7]
    return values[i]
}
pub fn list_write(i: i64) -> i64 {
    let mut values = [0, 7]
    values[i] = 9
    return values[1]
}
pub fn list_i8(a: i8, b: i8) -> i8 {
    let mut values: [i8] = [a]
    values[0] += b
    return values[0]
}
"#;
    let mir = compile_mir("checked_narrow.avo", src);
    let report = emit_wasm_component(
        &mir,
        &MlirLowerOptions {
            module_name: "checked_narrow".into(),
            include_tests: false,
        },
    )
    .expect("WASM checks lower and validate");
    let path =
        std::env::temp_dir().join(format!("avocet_checked_narrow_{}.wasm", std::process::id()));
    fs::write(&path, &report.binary.core_wasm).unwrap();
    let run = Command::new("node")
        .args([
            "-e",
            r#"
const assert = require('node:assert/strict');
const mod = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
assert.deepEqual(WebAssembly.Module.imports(mod), []);
const f = new WebAssembly.Instance(mod).exports;
assert.equal(f.require_positive(1n), 1n);
const traps = (call, code) => assert.throws(call, e => e instanceof WebAssembly.RuntimeError && e.stack.includes(code));
assert.equal(f.nested_read(1n, 1n), 7n);
for (const [i, j, index, len, col] of [
  [-1n, 0n, -1n, 2n, 16],
  [0n, 0n, 0n, 0n, 19],
  [1n, 2n, 2n, 2n, 19],
]) {
  traps(() => f.nested_read(i, j), 'E3023');
  const field = key => f['E3023.index_out_of_bounds.' + key].value;
  assert.deepEqual([field('index'), field('len'), field('col')], [index, len, col]);
}
assert.equal(f.list_read(1n), 7n);
assert.equal(f.list_write(1n), 9n);
traps(() => f.list_write(2n), 'E3023');
assert.equal(f['avocet.trap.code'].value, 3023);
assert.equal(f['E3023.index_out_of_bounds.index'].value, 2n);
assert.equal(f['E3023.index_out_of_bounds.len'].value, 2n);
traps(() => f.list_write(-1n), 'E3023');
assert.equal(f['E3023.index_out_of_bounds.index'].value, -1n);
traps(() => f.overwritten_index(0n), 'E3023');
assert.equal(f.safe_read(0n), 0n);
assert.equal(f.safe_read(2n), -1n);
assert.equal(f.safe_read(-1n), -1n);
for (const i of [-1n, 2n, 4294967296n, -(1n<<63n), (1n<<63n)-1n]) {
  traps(() => f.list_read(i), 'E3023');
  const field = key => f['E3023.index_out_of_bounds.' + key].value;
  assert.equal(f['avocet.trap.code'].value, 3023);
  assert.equal(field('index'), i);
  assert.equal(field('len'), 2n);
  assert.equal(field('col'), 18);
}
traps(() => f.require_positive(0n), 'E3012');
const boundsLine = f['E3023.index_out_of_bounds.line'].value;
const boundsCol = f['E3023.index_out_of_bounds.col'].value;
traps(() => f.div_i32(1, 0), 'E3020');
assert.equal(f['E3023.index_out_of_bounds.line'].value, boundsLine);
assert.equal(f['E3023.index_out_of_bounds.col'].value, boundsCol);
for (const [name, valid, expected, invalid] of [
  ['add_i8', [126, 1], 127, [127, 1]],
  ['sub_u8', [1, 1], 0, [0, 1]],
  ['neg_i16', [-32767], 32767, [-32768]],
  ['add_u16', [65534, 1], 65535, [65535, 1]],
  ['div_i32', [-2147483648, 1], -2147483648, [-2147483648, -1]],
  ['mul_u32', [-1, 1], -1, [-1, -1]],
  ['cast_i8', [-128n], -128, [128n]],
  ['cast_unsigned', [127n], 127, [-1n]],
  ['cast_float', [127.9], 127, [128.0]],
  ['compound_u16', [65000, 535], 65535, [65000, 536]],
  ['field_u16', [65000, 535], 65535, [65000, 536]],
  ['list_i8', [-127, -1], -128, [-128, -1]],
]) {
  assert.equal(f[name](...valid), expected, name);
  traps(() => f[name](...invalid), 'E3021');
}
"#,
        ])
        .arg(&path)
        .output();
    fs::remove_file(path).unwrap();
    match run {
        Ok(output) => assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound && std::env::var_os("CI").is_none() => {
        }
        Err(error) => panic!("Node.js is required: {error}"),
    }
}

#[test]
fn wit_generator_projects_pub_structs_enums_variants_and_functions_losslessly() {
    let src = r#"
pub struct BankAccount {
    pub id: i64
    pub owner: str
    pub balance: i64
    invariant balance >= 0
}

pub enum Currency {
    Usd
    Eur
    Krw
}

pub enum TxOutcome {
    Approved(i64)
    Rejected { code: i32, reason: str }
    Pending
}

struct InternalSecret {
    token: i64
}

pub fn transfer_fee(amount: i64, rate: f64) -> f64
    requires amount > 0
{
    return f64(amount) * rate
}

pub fn apply_delta(balance: mut i64, delta: i64) -> i64
    requires delta >= 0
{
    balance += delta
    return balance
}

pub fn find_label(flag: bool) -> str? {
    if flag {
        return Some("ok")
    }
    return none
}

fn private_helper(x: i64) -> i64 {
    return x + 1
}
"#;
    let mir = compile_mir("ledger_core.avo", src);
    let report =
        generate_wit(&mir, &WitOptions::for_module("ledger_core")).expect("WIT generation");

    assert_eq!(report.package_id, "avocet:ledger-core@0.1.0");
    assert_eq!(report.world_name, "ledger-core");
    assert!(report.records.contains(&"bank-account".to_string()));
    assert!(
        report
            .records
            .contains(&"tx-outcome-rejected-payload".to_string())
    );
    assert!(report.enums.contains(&"currency".to_string()));
    assert!(report.variants.contains(&"tx-outcome".to_string()));
    assert!(report.functions.contains(&"transfer-fee".to_string()));
    assert!(report.functions.contains(&"apply-delta".to_string()));
    assert!(report.functions.contains(&"find-label".to_string()));

    // Private struct and private fn must NOT leak into WIT!
    assert!(!report.wit_text.contains("internal-secret"));
    assert!(!report.wit_text.contains("private-helper"));

    // Verify exact WIT syntax constructs.
    assert!(
        report
            .wit_text
            .contains("package avocet:ledger-core@0.1.0;")
    );
    assert!(report.wit_text.contains("record bank-account {"));
    assert!(report.wit_text.contains("/// invariant balance >= 0"));
    assert!(report.wit_text.contains("enum currency {"));
    assert!(report.wit_text.contains("variant tx-outcome {"));
    assert!(report.wit_text.contains("approved(s64),"));
    assert!(
        report
            .wit_text
            .contains("rejected(tx-outcome-rejected-payload),")
    );
    assert!(
        report
            .wit_text
            .contains("transfer-fee: func(amount: s64, rate: f64) -> f64;")
    );
    // MVS `mut` param lifts into pure value tuple return `(result, updated_balance)`!
    assert!(
        report
            .wit_text
            .contains("apply-delta: func(balance: s64, delta: s64) -> tuple<s64, s64>;")
    );
    assert!(
        report
            .wit_text
            .contains("find-label: func(flag: bool) -> option<string>;")
    );
    assert!(report.wit_text.contains("world ledger-core {"));
    assert_eq!(to_wit_ident("result"), "%result");
}

#[test]
fn wasm_lowering_elides_atomic_promotions_and_locks_nonatomic_rc_with_valid_binaries() {
    let src = r#"
pub struct Node {
    pub val: i64
    pub weight: i64
}

pub fn bump_node(val: i64, weight: i64, delta: i64) -> Node {
    return Node { val: val + delta, weight: weight }
}

pub fn sum_range(limit: i64) -> i64
    requires limit >= 0
{
    let mut acc: i64 = 0
    let mut i: i64 = 0
    while i < limit {
        acc += i
        i += 1
    }
    return acc
}
"#;
    let mir = compile_mir("wasm_rc_demo.avo", src);
    let opts = MlirLowerOptions {
        module_name: "wasm_rc_demo".to_string(),
        include_tests: false,
    };

    let report = emit_wasm_component(&mir, &opts).expect("wasm32-wasip2 lowering");

    // Zero atomic operations in single-threaded WASM!
    assert_eq!(report.wasm_rc.remaining_atomic_ops, 0);
    assert!(
        !report.llvm_ir.contains("atomicrmw") && !report.llvm_ir.contains("cmpxchg"),
        "single-threaded WASM IR must contain 0 atomic ops:\n{}",
        report.llvm_ir
    );
    assert!(report.llvm_ir.contains("target triple = \"wasm32-wasip2\""));
    assert!(report.llvm_ir.contains("@cabi_realloc"));
    assert!(report.llvm_ir.contains("@avocet_wasm_rc_inc"));
    assert!(report.llvm_ir.contains("@avocet_wasm_rc_dec"));

    // Verify Core WASM 1.0 magic/version header and Component Model header.
    assert_eq!(
        &report.binary.core_wasm[0..8],
        &[0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00]
    );
    assert_eq!(
        &report.binary.component_wasm[0..8],
        &[0x00, 0x61, 0x73, 0x6D, 0x0D, 0x00, 0x01, 0x00]
    );
    assert!(
        report
            .binary
            .exported_functions
            .contains(&"bump_node".to_string())
    );
    assert!(
        report
            .binary
            .exported_functions
            .contains(&"bump-node".to_string())
    );
    assert!(
        report
            .binary
            .exported_functions
            .contains(&"sum_range".to_string())
    );
    assert!(
        report
            .binary
            .exported_functions
            .contains(&"sum-range".to_string())
    );

    // Embedded WIT custom section bytes must appear inside both core and component binaries.
    let needle = b"avocet.wit";
    assert!(
        report
            .binary
            .core_wasm
            .windows(needle.len())
            .any(|w| w == needle),
        "expected embedded avocet.wit custom section in core .wasm"
    );
}

#[test]
fn wasm_lowering_elides_task_spawn_atomic_promotion_and_helper_functions() {
    let src = r#"
pub struct Payload {
    pub value: i64
}

pub async fn run_scoped(p: Payload) -> i64 {
    let res = await task.scope(|s| async {
        let h = s.spawn(|| p.value + 1)
        return await h
    })
    return res
}
"#;
    let mir = compile_mir("wasm_no_atomic.avo", src);
    let opts = MlirLowerOptions {
        module_name: "wasm_no_atomic".to_string(),
        include_tests: false,
    };

    // Before WASM lowering, standard MLIR emits `avocet.promote_atomic` and `avocet_promote_*`.
    let mut raw_mlir = avocet_codegen_mlir::lower_mir_to_mlir(&mir, &opts);
    assert!(
        raw_mlir.dialect_op_counts().promote_atomic >= 1
            || raw_mlir
                .functions
                .iter()
                .any(|f| f.name.starts_with("avocet_promote_")),
        "expected MIR->MLIR to emit atomic promotion before WASM pass"
    );

    // After WASM lowering, ALL atomic promotions and promote helpers are completely eliminated!
    let rc = avocet_codegen_mlir::lower_wasm_single_thread_rc(&mut raw_mlir);
    assert_eq!(rc.remaining_atomic_ops, 0);
    assert!(
        rc.elided_atomic_promotions >= 1 || rc.stripped_promote_fns >= 1,
        "expected elided atomic promotions or stripped helpers: {rc:?}",
    );
    assert!(
        !raw_mlir
            .functions
            .iter()
            .any(|f| f.name.starts_with("avocet_promote_")),
        "no avocet_promote_* function should survive in single-threaded WASM"
    );
    let error = emit_wasm_component(&mir, &opts).expect_err("task execution has no WASM lowering");
    assert!(
        error.contains("AvocetTaskScope") && error.contains("avocet.await"),
        "{error}"
    );
}

#[test]
fn wit_generator_rejects_types_without_a_component_representation() {
    for ty in ["{str: i64}", "()?", "fn(i64) -> i64"] {
        let source = format!("pub fn echo(value: {ty}) -> {ty} {{\n    return value\n}}\n");
        let mir = compile_mir("component_types.avo", &source);
        let err = generate_wit(&mir, &WitOptions::for_module("component_types")).unwrap_err();
        assert!(err.contains("WIT export 'echo'"), "{err}");
        assert!(
            err.contains("unsupported by the WebAssembly component ABI"),
            "{err}"
        );
    }
}

#[test]
fn wasm_equality_lowering_carries_the_typed_plan() {
    let mir = compile_mir(
        "wasm_value_eq_plan.avo",
        r#"
pub fn main() {
    let left: [i64] = []
    let right: [i64] = []
    assert left == right
}
"#,
    );
    let opts = MlirLowerOptions {
        module_name: "wasm_value_eq_plan".to_string(),
        include_tests: false,
    };
    let report =
        emit_wasm_component(&mir, &opts).expect("plan-carrying WASM equality should lower");
    let text = report
        .module
        .print(avocet_codegen_mlir::MlirPrintMode::Pretty);
    // The comparison calls the generated equality function of `[i64]`, which the module
    // defines and the WASM emitter compiles like any other function (DESIGN-FE-003).
    let list_eq = avocet_mir::value_eq_glue::eq_function_name(&avocet_hir::Ty::List(Box::new(
        avocet_hir::Ty::I64,
    )));
    assert!(text.contains(&format!("func.call @{list_eq}(")), "{text}");
    assert!(text.contains(&format!("func.func @{list_eq}(")), "{text}");
    assert!(!report.binary.core_wasm.is_empty());
}

#[test]
fn wasm_nested_aggregate_equality_consumes_record_and_tuple_plans() {
    let mir = compile_mir(
        "wasm_value_eq_aggregate.avo",
        r#"
pub struct Pair { pub left: i64, pub right: f64 }
pub struct Inner { pub value: i64, pub label: str }
pub struct Nested { pub inner: Inner, pub ready: bool }
pub fn record_eq(a: Pair, b: Pair) -> bool { return a == b }
pub fn tuple_eq(a: (i64, str), b: (i64, str)) -> bool { return a == b }
pub fn tuple_ne(a: (i64, str), b: (i64, str)) -> bool { return a != b }
pub fn nested_eq(a: Nested, b: Nested) -> bool { return a == b }
"#,
    );
    let opts = MlirLowerOptions {
        module_name: "wasm_value_eq_aggregate".to_string(),
        include_tests: false,
    };
    let report = emit_wasm_component(&mir, &opts)
        .expect("flat Record/Tuple ValueEqPlans should lower to WASM");
    let text = report
        .module
        .print(avocet_codegen_mlir::MlirPrintMode::Pretty);
    // Each compared type has one generated function in the module. A nested Record of
    // primitive fields alone (`Inner`) is compared inline in its parent's function.
    let named = |name: &str| avocet_hir::Ty::Named {
        name: name.into(),
        args: Vec::new(),
    };
    for ty in [
        named("Pair"),
        named("Nested"),
        avocet_hir::Ty::Tuple(vec![avocet_hir::Ty::I64, avocet_hir::Ty::Str]),
    ] {
        let name = avocet_mir::value_eq_glue::eq_function_name(&ty);
        assert!(
            text.contains(&format!("func.func @{name}(")),
            "{ty}: {text}"
        );
    }
    let inner = avocet_mir::value_eq_glue::eq_function_name(&named("Inner"));
    assert!(!text.contains(&format!("@{inner}")), "{text}");
    assert!(!report.binary.core_wasm.is_empty());
}

#[test]
fn wasm_lowers_map_equality() {
    let mir = compile_mir(
        "wasm_map_eq.avo",
        r#"
pub fn main() {
    let left = {1: 2}
    let right = {1: 2}
    assert left == right
}
"#,
    );
    let opts = MlirLowerOptions {
        module_name: "wasm_map_eq".to_string(),
        include_tests: false,
    };
    let report = emit_wasm_component(&mir, &opts).unwrap();
    let text = report
        .module
        .print(avocet_codegen_mlir::MlirPrintMode::Pretty);
    assert!(text.contains("avocet.map_eq"), "{text}");
    assert!(!report.binary.core_wasm.is_empty());
}

#[test]
fn wasm_lowers_id_values_as_two_i64_function_lanes() {
    let src = r#"
struct Node {
    value: i64
    next: Id<Node>
}

struct MaybeNode {
    parent: Id<Node>?
}

struct Leaf {
    value: i64
}

fn relay_id(id: Id<Node>) -> Id<Node> {
    return id
}

fn relay_pair(first: Id<Node>, second: Id<Node>) -> Id<Node> {
    if first == second {
        return first
    }
    return second
}

fn relay_leaf(id: Id<Leaf>) -> Id<Leaf> {
    return id
}

fn relay_pair_leaf(first: Id<Leaf>, second: Id<Leaf>) -> Id<Leaf> {
    if first == second {
        return first
    }
    return second
}

fn relay_leaf_in_loop(id: Id<Leaf>) -> Id<Leaf> {
    let mut current = id
    for i in [0, 1] {
        current = relay_pair_leaf(current, id)
    }
    return current
}

fn record_roundtrip(id: Id<Node>) -> Id<Node> {
    let node = Node { value: 0, next: id }
    return node.next
}

fn record_cow(id: Id<Node>) -> Id<Node> {
    let mut node = Node { value: 0, next: id }
    node.next = id
    return node.next
}

fn optional_roundtrip(id: Id<Node>?) -> Id<Node>? {
    return id
}

fn optional_is_present(id: Id<Node>?) -> bool {
    return id != none
}

pub fn option_none_is_none() -> bool {
    let id: Id<Node>? = none
    return id == none
}

pub fn record_optional_none_is_none() -> bool {
    let mut node = MaybeNode { parent: none }
    node.parent = none
    return node.parent == none
}

pub fn optional_id_list_roundtrip() -> bool {
    let mut ids: [Id<Node>?] = [none]
    ids[0] = none
    return ids[0] == none
}

pub fn pool_id_runtime_roundtrip() -> bool {
    let mut pool = Pool.new<Leaf>()
    let other_pool = Pool.new<Leaf>()
    let id = pool.insert(Leaf { value: 9 })
    return pool.contains(id) and other_pool.contains(id) == false
}

pub fn user_function_id_abi_roundtrip() -> bool {
    let mut pool = Pool.new<Leaf>()
    let id = pool.insert(Leaf { value: 17 })
    let relayed = relay_leaf_in_loop(relay_pair_leaf(id, relay_leaf(id)))
    return pool.contains(relayed) and relay_pair_leaf(relayed, id) == id
}

pub fn id_list_runtime_roundtrip() -> bool {
    let mut pool = Pool.new<Leaf>()
    let id = pool.insert(Leaf { value: 23 })
    let mut ids: [Id<Leaf>] = [id, id]
    ids[1] = ids[0]
    return pool.contains(ids[1])
}

pub fn narrow_list_runtime_roundtrip() -> bool {
    let mut bytes: [u8] = [17, 34]
    bytes[0] = 51
    return bytes[0] == 51 and bytes[1] == 34
}

pub fn keep_wit_world_valid(value: i64) -> i64 {
    return value
}
"#;
    let mir = compile_mir("wasm_id_pair.avo", src);
    let opts = MlirLowerOptions {
        module_name: "wasm_id_pair".to_string(),
        include_tests: false,
    };
    let report = emit_wasm_component(&mir, &opts).expect("two-word Id WASM lowering");
    assert_eq!(
        &report.binary.core_wasm[..8],
        &[0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00]
    );
    wasmparser::Validator::new()
        .validate_all(&report.binary.core_wasm)
        .expect("two-word Id core module must validate");

    if Command::new("node").arg("--version").output().is_ok() {
        let path =
            std::env::temp_dir().join(format!("avocet_wasm_id_pair_{}.wasm", std::process::id()));
        fs::write(&path, &report.binary.core_wasm).expect("write the test WASM module");
        let script = r#"const fs = require('fs'); WebAssembly.instantiate(fs.readFileSync(process.argv[1]), {}).then(({instance}) => { if (instance.exports.option_none_is_none() !== 1 || instance.exports.record_optional_none_is_none() !== 1 || instance.exports.optional_id_list_roundtrip() !== 1 || instance.exports.pool_id_runtime_roundtrip() !== 1 || instance.exports.user_function_id_abi_roundtrip() !== 1 || instance.exports.id_list_runtime_roundtrip() !== 1 || instance.exports.narrow_list_runtime_roundtrip() !== 1) process.exit(2); }).catch((error) => { console.error(error); process.exit(3); });"#;
        let output = Command::new("node")
            .args(["-e", script])
            .arg(&path)
            .output()
            .expect("run Node.js WASM validation");
        let _ = fs::remove_file(&path);
        assert!(
            output.status.success(),
            "WASM optional Id execution failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// The trap message must not depend on a well-behaved host: one that takes a byte at a time gets
/// all of it, and one that fails, writes nothing or claims too much still sees the trap. A pool
/// whose identities have run out is reached by changing the initial value of their counter.
#[test]
fn wasm_trap_messages_do_not_depend_on_the_host() {
    let src = r#"
fn shift(n: u64) -> i32 { return i32(1) << n }
fn main() {
    let a = Pool.with_capacity<i64>(4)
    let b = Pool.new<i64>()
    println(a.len + b.len)
    println(shift(18446744073709551615))
}
"#;
    let mir = compile_mir("trap_messages.avo", src);
    let options = MlirLowerOptions {
        module_name: "trap_messages".into(),
        include_tests: false,
    };
    let report = emit_wasm_component(&mir, &options).expect("WASM lowering");
    let path =
        std::env::temp_dir().join(format!("avocet_trap_messages_{}.wasm", std::process::id()));
    fs::write(&path, &report.binary.core_wasm).unwrap();
    let run = Command::new("node")
        .args([
            "-e",
            r#"
const assert = require('node:assert/strict');
const wasm = require('node:fs').readFileSync(process.argv[1]);
const run = (binary, take, errno) => {
  let memory, calls = 0;
  const text = { 1: '', 2: '' };
  const fd_write = (fd, iov, count, written) => {
    const view = new DataView(memory.buffer);
    assert.equal(count, 1);
    const [at, len] = [view.getUint32(iov, true), view.getUint32(iov + 4, true)];
    assert.ok(len > 0 && ++calls < 1000);
    const n = fd === 1 ? len : take(len);
    text[fd] += Buffer.from(memory.buffer, at, Math.min(n, len)).toString();
    view.setUint32(written, n, true);
    return fd === 1 ? 0 : errno;
  };
  const instance = new WebAssembly.Instance(new WebAssembly.Module(binary),
    { wasi_snapshot_preview1: { fd_write } });
  memory = instance.exports.memory;
  let stack = '';
  try { instance.exports._start(); } catch (error) {
    assert.ok(error instanceof WebAssembly.RuntimeError, error);
    stack = error.stack;
  }
  return { text, stack, code: instance.exports['avocet.trap.code'].value };
};
const shift = 'avocet runtime error: ' +
  'E3024 invalid_shift_count at 2:41: 18446744073709551615 (u64) for i32 (32-bit operand)\n';
for (const [take, errno, expected] of [
  [len => len, 0, shift],
  [() => 1, 0, shift],
  [() => 0, 0, ''],
  [() => 0, 8, ''],
  [len => len + 1, 0, null],
]) {
  const { text, stack, code } = run(wasm, take, errno);
  if (expected !== null) assert.equal(text[2], expected);
  assert.equal(text[1], '0\n');
  assert.ok(stack.includes('E3024: invalid_shift_count'), stack);
  assert.equal(code, 0);
}
// global i64 mut, i64.const 1: the identity of the next pool. 0 means that none is left.
const counter = Buffer.from([0x7e, 0x01, 0x42, 0x01, 0x0b]);
const at = wasm.indexOf(counter);
assert.ok(at > 0 && wasm.indexOf(counter, at + 1) < 0);
for (const [first, operation] of [[0, 'Pool.with_capacity'], [0x7f, 'Pool.new']]) {
  const changed = Buffer.from(wasm);
  changed[at + 3] = first; // 0x7f is -1, the last identity
  const { text, stack, code } = run(changed, len => len, 0);
  assert.equal(text[2],
    `avocet runtime error: E3026 pool_identity_exhausted: ${operation}\n`);
  assert.ok(stack.includes('E3026: pool_identity_exhausted'), stack);
  assert.equal(code, 3026);
}
"#,
        ])
        .arg(&path)
        .output();
    fs::remove_file(path).unwrap();
    match run {
        Ok(output) => assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound && std::env::var_os("CI").is_none() => {
        }
        Err(error) => panic!("Node.js is required: {error}"),
    }
}

/// An enum constructor borrows its arguments, so the box takes its own reference to a heap
/// payload; a generated equality function (DESIGN-FE-003) only reads its operands.
#[test]
fn wasm_enum_constructors_dup_payloads_and_equality_functions_only_borrow() {
    let mir = compile_mir(
        "wasm_enum_payloads.avo",
        "struct Item { id: i64, tags: [str] }\n\
         enum Event {\n    Empty\n    Moved(Item, Item?)\n    Count(i64)\n}\n\
         fn moved(item: Item) -> Event { return Event.Moved(item, none) }\n\
         fn count(n: i64) -> Event { return Event.Count(n) }\n\
         fn same(a: Event, b: Event) -> bool { return a == b }\n\
         fn results(a: Result<Event?, str>, b: Result<Event?, str>) -> bool { return a != b }\n",
    );
    let report = emit_wasm_component(&mir, &MlirLowerOptions::default()).unwrap();
    let ops = |name: &str| -> Vec<String> {
        let function = report.module.functions.iter().find(|f| f.name == name);
        function
            .unwrap_or_else(|| panic!("missing {name}"))
            .blocks
            .iter()
            .flat_map(|block| &block.ops)
            .map(|op| format!("{op:?}"))
            .collect()
    };
    let increments = |name: &str| {
        ops(name)
            .iter()
            .filter(|op| op.contains("avocet.wasm_rc_inc"))
            .count()
    };
    assert_eq!(increments("moved"), 2, "{:#?}", ops("moved"));
    assert_eq!(increments("count"), 0, "{:#?}", ops("count"));
    let equality: Vec<_> = report
        .module
        .functions
        .iter()
        .map(|f| f.name.as_str())
        .filter(|name| avocet_mir::value_eq_glue::is_eq_function(name))
        .collect();
    assert!(equality.len() >= 4, "{equality:?}");
    for name in equality.into_iter().chain(["same", "results"]) {
        for op in ops(name) {
            assert!(
                [
                    "wasm_rc_",
                    "alloc_struct",
                    "AllocAt",
                    "make_unique",
                    "list_push"
                ]
                .iter()
                .all(|owned| !op.contains(owned)),
                "{name}: {op}"
            );
        }
    }
}

#[test]
fn wit_private_collisions_do_not_change_export_bytes() {
    let public =
        "pub struct Row { pub value: i64 }\npub fn read_row(x: Row) -> i64 { return x.value }\n";
    let private = "struct Hidden { ab_c: i64, abC: i64 }\nfn readRow() {}\n";
    let a = compile_mir("same.avo", public);
    let b = compile_mir("same.avo", &format!("{public}{private}"));
    let opts = WitOptions::for_module("same");
    let a = generate_wit(&a, &opts).unwrap().wit_text;
    let b = generate_wit(&b, &opts).unwrap().wit_text;
    assert_eq!(a, b);
    assert_eq!(
        a,
        "// Auto-generated by Avocet WASM Component Model backend (RFC-0003 §4.2)\npackage avocet:same@0.1.0;\n\ninterface exports {\n    record row {\n        value: s64,\n    }\n\n    read-row: func(x: row) -> s64;\n}\n\nworld same {\n    export exports;\n}\n"
    );
}

#[test]
fn a_public_trait_method_is_exported_under_its_source_name() {
    let source = "trait Named { fn label(self) -> str }\n\
                  pub struct Own { pub id: i64 }\n\
                  impl Named for Own { pub fn label(self) -> str { return \"own\" } }\n";
    let mir = compile_mir("trait_method.avo", source);
    let report = generate_wit(&mir, &WitOptions::for_module("trait_method")).unwrap();
    assert!(
        report
            .wit_text
            .contains("own-label: func(self-val: %own) -> string;"),
        "{}",
        report.wit_text
    );
}

#[test]
fn a_public_function_of_a_type_is_exported_with_its_type() {
    let source = "pub struct Own_er { pub id: i64 }\n\
                  struct Hidden { id: i64 }\n\
                  impl Own_er {\n\
                      pub fn make(id: i64) -> Own_er { return Own_er { id: id } }\n\
                      fn quiet() -> i64 { return 1 }\n\
                  }\n\
                  impl Hidden { pub fn count() -> i64 { return 1 } }\n";
    let mir = compile_mir("type_function.avo", source);
    let report = generate_wit(&mir, &WitOptions::for_module("type_function")).unwrap();
    let functions: Vec<&str> = report
        .wit_text
        .lines()
        .filter(|l| l.contains("func("))
        .collect();
    assert_eq!(functions, ["    own-er-make: func(id: s64) -> own-er;"]);
}

/// RFC-0028: a WIT record has no private fields.
#[test]
fn a_struct_with_a_private_field_is_not_exported() {
    let errors = |source: &str| -> Vec<(String, bool, String)> {
        let mir = compile_mir("private_field.avo", source);
        let found = avocet_codegen_mlir::wit_export_errors(&mir);
        let generated = generate_wit(&mir, &WitOptions::for_module("private_field"));
        assert_eq!(generated.is_err(), !found.is_empty(), "{source}");
        found
            .into_iter()
            .map(|e| (e.declaration, e.private_field, e.message))
            .collect()
    };
    // One error for the struct, and none for the functions and structs that use it.
    let found = errors(
        "pub struct Row { pub id: i64, key: str }\n\
         pub struct Page { pub rows: [Row] }\n\
         pub fn first(p: Page) -> Row? { return none }\n",
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((found[0].0.as_str(), found[0].1), ("Row", true));
    assert!(
        found[0].2.contains("private field 'key' of 'Row'"),
        "{found:?}"
    );

    // The interface holds neither struct, and variant fields are public.
    let open = "struct Row { id: i64, key: str }\n\
                pub enum Shape { Rect { w: i64, h: i64 } }\n\
                pub fn count(n: i64) -> i64 { return [Row { id: n, key: \"\" }].len }\n";
    assert_eq!(errors(open), []);
}
