//! Lookups and cycle detection on a [`MirCfgBody`], and the time that very long functions and
//! programs with very many functions take.

use std::sync::Arc;
use std::time::{Duration, Instant};

use avocet_diag::SourceFile;
use avocet_hir::{LocalId, Ty};
use avocet_mir::{
    BasicBlock, BlockId, MirCfgBody, MirCfgLocal, MirCfgLocals, MirInst, MirOperand, MirPlace,
    MirTempInfo, MirTerminator, TempId,
};

fn local(id: usize, name: &str) -> MirCfgLocal {
    MirCfgLocal {
        id: LocalId(id),
        name: name.to_string(),
        ty: Ty::I64,
        is_mut: false,
        is_param: false,
        stack_promoted: false,
        borrowed: false,
        inline_arg: false,
    }
}

/// A body whose block `i` jumps to `succs[i]`.
fn body(succs: &[Vec<usize>]) -> MirCfgBody {
    let blocks = succs
        .iter()
        .enumerate()
        .map(|(id, succs)| BasicBlock {
            id: BlockId(id),
            label: format!("b{id}"),
            insts: Vec::new(),
            terminator: MirTerminator::SwitchMatch {
                scrutinee: MirOperand::ConstUnit,
                arms: succs
                    .iter()
                    .map(|&to| (String::new(), BlockId(to)))
                    .collect(),
                otherwise: None,
            },
        })
        .collect();
    MirCfgBody {
        name: "f".to_string(),
        params: Vec::new(),
        locals: MirCfgLocals::default(),
        return_type: Ty::Unit,
        temps: Vec::new(),
        blocks,
        elided_rc_pairs: 0,
        control_flow: Default::default(),
        source: Default::default(),
    }
}

#[test]
fn locals_are_found_by_id_and_name_in_any_order() {
    let locals: MirCfgLocals = [local(7, "b"), local(2, "c"), local(5, "a")]
        .into_iter()
        .collect();
    assert_eq!(locals.position(LocalId(7)), Some(0));
    assert_eq!(locals.position(LocalId(2)), Some(1));
    assert_eq!(locals.by_id(LocalId(5)).unwrap().name, "a");
    assert_eq!(locals.by_name("c").unwrap().id, LocalId(2));
    for missing in [0, 3, 6, 8] {
        assert_eq!(locals.position(LocalId(missing)), None);
    }
    for missing in ["", "aa", "d"] {
        assert_eq!(locals.by_name(missing), None);
    }
    assert_eq!(MirCfgLocals::default().by_name("a"), None);
}

#[test]
fn a_lookup_sees_every_later_change() {
    let mut locals = MirCfgLocals::from(vec![local(0, "x"), local(1, "y")]);
    assert!(locals.by_name("x").is_some() && locals.by_id(LocalId(1)).is_some());

    locals[0].name = "z".to_string();
    assert_eq!(locals.by_name("x"), None);
    assert_eq!(locals.by_name("z").unwrap().id, LocalId(0));

    for local in &mut locals {
        local.id.0 += 10;
    }
    assert_eq!(locals.by_id(LocalId(1)), None);
    assert_eq!(locals.by_id(LocalId(11)).unwrap().name, "y");

    let copy = locals.clone();
    locals.swap(0, 1);
    assert_eq!(locals.position(LocalId(10)), Some(1));
    assert_eq!(copy.position(LocalId(10)), Some(0));

    locals.clear();
    assert_eq!(locals.by_name("y"), None);
}

#[test]
fn lookups_change_neither_equality_nor_the_stored_form() {
    let list = vec![local(1, "b"), local(0, "a")];
    let locals = MirCfgLocals::from(list.clone());
    let untouched = locals.clone();
    assert!(locals.by_name("a").is_some() && locals.by_id(LocalId(1)).is_some());
    assert_eq!(locals, untouched);

    let json = serde_json::to_string(&locals).unwrap();
    assert_eq!(json, serde_json::to_string(&list).unwrap());
    let read: MirCfgLocals = serde_json::from_str(&json).unwrap();
    assert_eq!(read, locals);
    assert_eq!(read.by_name("b").unwrap().id, LocalId(1));
}

#[test]
fn a_spelled_name_is_a_local_or_a_temporary() {
    let mut body = body(&[vec![]]);
    body.locals = vec![local(3, "x"), local(4, "x#4")].into();
    body.temps = (0..2)
        .map(|id| MirTempInfo {
            id: TempId(id),
            ty: Ty::I64,
            stack_promoted: false,
        })
        .collect();
    let named = |name: &str| body.named_place(name);
    assert!(matches!(named("x"), Some(MirPlace::Local { id, .. }) if id == LocalId(3)));
    assert!(matches!(named("x#4"), Some(MirPlace::Local { id, .. }) if id == LocalId(4)));
    assert_eq!(named("_t1"), Some(MirPlace::Temp(TempId(1))));
    for missing in ["", "y", "_t", "_t2", "_t01", "_t+1"] {
        assert_eq!(named(missing), None, "{missing}");
    }
}

/// The definition: some path of at least one edge leads from the block back to itself.
fn reaches_itself(succs: &[Vec<usize>], start: usize) -> bool {
    let mut seen = vec![false; succs.len()];
    let mut stack = succs[start].clone();
    while let Some(block) = stack.pop() {
        if block == start {
            return true;
        }
        if !std::mem::replace(&mut seen[block], true) {
            stack.extend(&succs[block]);
        }
    }
    false
}

fn check_cycles(succs: &[Vec<usize>]) {
    let expected: Vec<bool> = (0..succs.len()).map(|b| reaches_itself(succs, b)).collect();
    assert_eq!(
        body(succs).control_flow().blocks_on_cycles().to_vec(),
        expected,
        "{succs:?}"
    );
}

#[test]
fn blocks_on_cycles_match_the_definition() {
    check_cycles(&[]);
    // No cycle, a self loop, nested loops, and a cycle the entry does not reach.
    check_cycles(&[vec![1, 2], vec![2], vec![]]);
    check_cycles(&[vec![1], vec![1, 2], vec![]]);
    check_cycles(&[vec![1], vec![2, 5], vec![3], vec![2, 4], vec![1], vec![]]);
    check_cycles(&[vec![1], vec![], vec![3], vec![2, 1]]);

    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below as u64) as usize
    };
    for _ in 0..500 {
        let n = 1 + random(12);
        let mut succs = vec![Vec::new(); n];
        for _ in 0..random(2 * n + 1) {
            succs[random(n)].push(random(n));
        }
        check_cycles(&succs);
    }
}

#[test]
fn control_flow_is_computed_again_only_when_the_edges_change() {
    let mut body = body(&[vec![1, 2], vec![2], vec![1, 9]]);
    let flow = body.control_flow();
    assert_eq!(flow.successors(0), [1, 2]);
    assert_eq!(flow.predecessors(1), [0, 2]);
    // Block 9 does not exist.
    assert_eq!(flow.successors(2), [1]);
    assert_eq!(flow.blocks_on_cycles(), [false, true, true]);
    assert_eq!(flow.dominators().immediate(2), Some(0));

    // Instructions, labels and a renumbered equal edge list keep the result, also in a copy.
    body.blocks[1].insts.push(MirInst::StorageLive {
        local: LocalId(0),
        name: "x".to_string(),
    });
    body.blocks[1].label = "renamed".to_string();
    body.blocks[1].terminator = MirTerminator::Goto { target: BlockId(2) };
    assert!(Arc::ptr_eq(&flow, &body.control_flow()));
    let mut copy = body.clone();
    assert!(Arc::ptr_eq(&flow, &copy.control_flow()));

    // A new target, a new block and the order of two targets each give a new result, and only
    // to the body that changed.
    copy.blocks[2].terminator = MirTerminator::Return { value: None };
    assert_eq!(copy.control_flow().blocks_on_cycles(), [false; 3]);
    assert!(Arc::ptr_eq(&flow, &body.control_flow()));
    copy.blocks.push(BasicBlock {
        id: BlockId(3),
        label: "b3".to_string(),
        insts: Vec::new(),
        terminator: MirTerminator::Unreachable,
    });
    assert!(!copy.control_flow().dominators().is_reachable(3));
    body.blocks[0].terminator = MirTerminator::SwitchBool {
        cond: MirOperand::ConstUnit,
        then_bb: BlockId(2),
        else_bb: BlockId(1),
    };
    assert_eq!(body.control_flow().successors(0), [2, 1]);
}

#[test]
fn a_requested_control_flow_changes_neither_equality_nor_the_stored_form() {
    let requested = body(&[vec![1], vec![]]);
    let untouched = requested.clone();
    requested.control_flow();
    assert_eq!(requested, untouched);
    let json = serde_json::to_string(&requested).unwrap();
    assert_eq!(json, serde_json::to_string(&untouched).unwrap());
    assert!(!json.contains("control_flow"));
    let read: MirCfgBody = serde_json::from_str(&json).unwrap();
    assert_eq!(read.control_flow().successors(0), [1]);
}

#[test]
fn a_long_chain_of_blocks_needs_no_deep_recursion() {
    let n = 200_000;
    let mut succs: Vec<_> = (1..n).map(|next| vec![next]).collect();
    succs.push(vec![n / 2]);
    let on_cycle = body(&succs).control_flow().blocks_on_cycles().to_vec();
    assert_eq!(on_cycle.iter().position(|&c| c), Some(n / 2));
    assert!(on_cycle[n / 2..].iter().all(|&c| c));
}

/// `count` copies of `text` (`@` is the copy's number).
fn copies(text: &str, count: usize) -> String {
    (0..count)
        .map(|at| text.replace('@', &at.to_string()))
        .collect()
}

/// One function made of `count` copies of `statements`.
fn long_function(statements: &str, count: usize) -> String {
    let copies = copies(statements, count);
    format!("fn big(n: i64) -> i64 {{\n    let mut t = n\n{copies}    return t\n}}\n")
}

fn time_to_lower(text: String) -> Duration {
    let source = SourceFile::new("long.avo", text);
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let start = Instant::now();
    let mir = avocet_mir::lower_and_check(&source, &hir.program);
    assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
    start.elapsed()
}

/// A pass that scans the whole body once per block or per instruction, or the whole program
/// once per function or per call, multiplies its time by 64
/// here, a linear one by 8. The bound leaves room for a busy machine; the best of three runs
/// counts.
fn assert_scales(name: &str, text: impl Fn(usize) -> String) {
    let best = |count| (0..3).map(|_| time_to_lower(text(count))).min().unwrap();
    let (short, long) = (best(500), best(4000));
    let ratio = long.as_secs_f64() / short.as_secs_f64();
    println!("{name}: {short:?} -> {long:?} (x{ratio:.1})");
    assert!(ratio < 24.0, "{name}: {short:?} -> {long:?} (x{ratio:.1})");
}

#[test]
fn time_follows_the_number_of_loops_in_a_function() {
    let statements = "    let x@ = [t, @, 3]\n    for k@ in 0..3 {\n        t += x@[k@]\n    }\n";
    assert_scales("loops over list literals", |n| long_function(statements, n));
}

#[test]
fn time_follows_the_number_of_method_calls_in_a_function() {
    let statements = "    let s@ = \"k{t}\"\n    t += s@.len()\n";
    assert_scales("method calls on strings", |n| long_function(statements, n));
}

#[test]
fn time_follows_the_number_of_functions_in_a_program() {
    let item = "struct S@ {
    name: str
    items: [i64]
}
impl S@ {
    fn score(self) -> i64 {
        return self.items.len() + self.name.len()
    }
}
fn f@(n: i64) -> i64 {
    let s = S@ { name: \"x{n}\", items: [n, @] }
    return s.score() + s.name.len() + s.items.len()
}
";
    assert_scales("records with methods", |n| copies(item, n));
}
