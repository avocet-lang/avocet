//! Where the emitted code keeps each local and temporary of a CFG body.
//!
//! Cranelift tracks a [`Variable`] per block: its table grows with the number of variables times
//! the number of blocks, so one variable per intermediate result makes a long function quadratic
//! in time and memory. A value that is written once, before every read, needs no such tracking,
//! because it already is an SSA value. [`direct_values`] finds those.

use std::cell::Cell;

use avocet_hir::Ty;
use avocet_mir::{MirCfgBody, MirInst, MirOperand, MirPlace, MirRvalue};
use cranelift_codegen::ir::{Type, Value};
use cranelift_frontend::{FunctionBuilder, Variable};

use super::insts::detect_fused_reuse;
use super::state::BodyConfig;
use crate::support::{cow as jit_cow, ownership as jit_ownership};
use crate::value_ops::clif_val_ty;

enum Storage {
    /// Written several times, or read where the write does not dominate: Cranelift builds SSA.
    Variable(Variable),
    /// Written once. The value is known from the write on.
    Direct(Cell<Option<Value>>),
}

/// The place of one local or temporary in the emitted code.
pub(super) struct ValueSlot {
    storage: Storage,
    pub(super) clif_ty: Type,
    pub(super) ty: Ty,
}

impl ValueSlot {
    /// A slot for a value of type `ty`, `direct` when [`direct_values`] says so. `next_var`
    /// numbers the variables of the function.
    pub(super) fn new(
        builder: &mut FunctionBuilder<'_>,
        ty: &Ty,
        direct: bool,
        next_var: &mut u32,
    ) -> Self {
        let clif_ty = clif_val_ty(ty);
        let storage = if direct {
            Storage::Direct(Cell::new(None))
        } else {
            let var = Variable::from_u32(*next_var);
            *next_var += 1;
            builder.declare_var(var, clif_ty);
            Storage::Variable(var)
        };
        Self {
            storage,
            clif_ty,
            ty: ty.clone(),
        }
    }

    /// The Cranelift variable of a value that is not direct.
    pub(super) fn variable(&self) -> Option<Variable> {
        match &self.storage {
            Storage::Variable(var) => Some(*var),
            Storage::Direct(_) => None,
        }
    }

    pub(super) fn read(&self, builder: &mut FunctionBuilder<'_>) -> Value {
        match &self.storage {
            Storage::Variable(var) => builder.use_var(*var),
            Storage::Direct(value) => value
                .get()
                .expect("a direct value is written before it is read"),
        }
    }

    pub(super) fn write(&self, builder: &mut FunctionBuilder<'_>, value: Value) {
        match &self.storage {
            Storage::Variable(var) => builder.def_var(*var, value),
            Storage::Direct(slot) => {
                debug_assert_eq!(builder.func.dfg.value_type(value), self.clif_ty);
                let earlier = slot.replace(Some(value));
                assert!(earlier.is_none(), "a direct value is written once");
            }
        }
    }
}

/// The locals and temporaries of a body that need no Cranelift variable.
pub(super) struct DirectValues {
    /// By position in `cfg.locals`.
    pub(super) locals: Vec<bool>,
    /// By [`TempId`](avocet_mir::TempId).
    pub(super) temps: Vec<bool>,
}

/// A program point: the block, then 0 for the block's start, `i + 1` for its instruction `i`,
/// and one more than the last instruction for its terminator.
type Point = (usize, usize);

/// How often the emitted code writes a local or temporary as a whole.
#[derive(Clone, Copy, PartialEq)]
enum Writes {
    None,
    One(Point),
    Many,
}

impl Writes {
    fn add(&mut self, at: Point) {
        *self = match self {
            Self::None => Self::One(at),
            _ => Self::Many,
        };
    }
}

/// Finds the locals and temporaries whose only write dominates every read.
///
/// Blocks are emitted in index order, so the write must also come first in that order. The
/// writes are those of the emitter: an assignment, a parameter's incoming value, and the updates
/// that replace the value of a variable in place (compound assignment, copy-on-write, a `mut`
/// argument read back after its call, and a fused reuse token, which each path writes).
pub(super) fn direct_values(config: &BodyConfig<'_>) -> DirectValues {
    let cfg = config.cfg;
    let locals = cfg.locals.len();
    let slot_of = |place: &MirPlace| match place {
        MirPlace::Local { id, .. } => cfg.locals.position(*id),
        MirPlace::Temp(id) => Some(locals + id.0),
        _ => None,
    };
    let mut writes = vec![Writes::None; locals + cfg.temps.len()];
    // An async body saves every variable at a suspension and reloads it when it resumes.
    if !config.polling {
        for param in &cfg.params {
            if let Some(slot) = cfg.locals.position(param.local) {
                writes[slot].add((0, 0));
            }
        }
        for (block, bb) in cfg.blocks.iter().enumerate() {
            for (index, inst) in bb.insts.iter().enumerate() {
                if let MirInst::Assign { place, .. } = inst
                    && let Some(slot) = slot_of(place)
                {
                    writes[slot].add((block, index + 1));
                }
                for_each_update(config, inst, &mut |place| {
                    if let Some(slot) = slot_of(place) {
                        writes[slot] = Writes::Many;
                    }
                });
            }
            if let Some(slot) = detect_fused_reuse(config, bb).and_then(|r| slot_of(r.tok_place)) {
                writes[slot] = Writes::Many;
            }
        }

        let flow = cfg.control_flow();
        let dominators = flow.dominators();
        let mut read = |place: &MirPlace, at: Point| {
            if let Some(slot) = slot_of(place)
                && let Writes::One(write) = writes[slot]
                && !(write < at
                    && dominators.is_reachable(at.0)
                    && dominators.dominates(write.0, at.0))
            {
                writes[slot] = Writes::Many;
            }
        };
        for (block, bb) in cfg.blocks.iter().enumerate() {
            for (index, inst) in bb.insts.iter().enumerate() {
                let at = (block, index + 1);
                inst.for_each_read_place(&mut |place| read(place, at));
                for_each_named_place(cfg, inst, &mut |place| read(place, at));
            }
            let at = (block, bb.insts.len() + 1);
            bb.terminator
                .for_each_read_place(&mut |place| read(place, at));
        }
    }
    let mut locals_direct: Vec<bool> = writes
        .iter()
        .map(|writes| matches!(writes, Writes::One(_)))
        .collect();
    let temps = locals_direct.split_off(locals);
    DirectValues {
        locals: locals_direct,
        temps,
    }
}

/// Calls `f` on every place whose value the emitter may replace while it emits `inst`, other
/// than the target of an `Assign`.
fn for_each_update(config: &BodyConfig<'_>, inst: &MirInst, f: &mut dyn FnMut(&MirPlace)) {
    match inst {
        MirInst::CompoundAssign { place, .. } | MirInst::MakeUnique { place, .. } => f(place),
        MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } => {
            let MirRvalue::Call { callee, args } = rvalue else {
                return;
            };
            // Without a method there is no receiver, and the arguments are emitted as written.
            let native;
            let (callee, args) = if callee.contains('.') {
                native = jit_ownership::native_call_parts(config.cfg, config.meta, callee, args);
                (native.0.as_str(), native.1.as_slice())
            } else {
                (callee.as_str(), args.as_slice())
            };
            let place_ty = |p: &MirPlace| jit_ownership::cfg_place_ty(config.cfg, config.meta, p);
            if let Some(receiver) = jit_cow::updated_receiver(callee, place_ty, args) {
                jit_cow::place_path(receiver).into_iter().for_each(&mut *f);
            }
            for arg in args.iter().filter(|arg| arg.pass_by_mut) {
                if let MirOperand::Place(place) = &arg.operand {
                    f(place);
                }
            }
        }
        _ => {}
    }
}

/// Calls `f` on every place that `inst` names in a string: in a callee such as `xs[_t0].len`,
/// or as the temporary an `invariant` checks.
fn for_each_named_place(cfg: &MirCfgBody, inst: &MirInst, f: &mut dyn FnMut(&MirPlace)) {
    let text = match inst {
        MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } => match rvalue {
            MirRvalue::Call { callee, .. } => callee,
            _ => return,
        },
        MirInst::ContractCheck {
            target: Some(target),
            ..
        } => target,
        _ => return,
    };
    text.split(['.', '[', ']'])
        .filter_map(|name| cfg.named_place(name))
        .for_each(|place| f(&place));
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use avocet_diag::SourceFile;
    use cranelift_codegen::ir::types;

    use super::*;
    use crate::meta::ProgramMeta;

    /// The names of the locals of `f`, and the number of its temporaries, that need a variable.
    fn variables(text: &str, polling: bool) -> (Vec<String>, usize) {
        let source = SourceFile::new("slots.avo", text);
        let parsed = avocet_parser::parse(&source);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let hir = avocet_hir::lower_and_check(&source, &parsed.program);
        assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
        let mir = avocet_mir::lower_and_check_for_codegen(&source, &hir.program);
        assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
        let program = &mir.program;
        let meta = ProgramMeta {
            gpu_sites: HashMap::new(),
            structs: &program.structs,
            struct_by_name: program
                .structs
                .iter()
                .enumerate()
                .map(|(i, s)| (s.name.clone(), i))
                .collect(),
            enums: &program.enums,
            enum_by_name: HashMap::new(),
            methods: HashMap::new(),
            imported_fns: HashMap::new(),
            fn_ids: Vec::new(),
            foreign_fns: Default::default(),
            owned_cfg_fns: HashSet::new(),
            cfg_callees: HashMap::new(),
            owned_params: Vec::new(),
            owned_method_params: HashMap::new(),
            imported_native: HashMap::new(),
            owned_imports: &program.owned_imports,
            release_planner: avocet_mir::ReleasePlanner::from_defs(
                &program.structs,
                &program.enums,
            ),
        };
        let cfg = &program
            .functions
            .iter()
            .find(|f| f.sig.name == "f")
            .expect("the source defines f")
            .cfg;
        let direct = direct_values(&BodyConfig {
            cfg,
            meta: &meta,
            ptr_ty: types::I64,
            ret_val_ty: types::I64,
            ret_clif_ty: types::I64,
            is_aot: true,
            polling,
            assert_owner: "f",
            bounds_id: None,
        });
        let locals = cfg.locals.iter().zip(&direct.locals);
        (
            locals
                .filter(|&(_, &direct)| !direct)
                .map(|(local, _)| local.name.clone())
                .collect(),
            direct.temps.iter().filter(|&&direct| !direct).count(),
        )
    }

    #[test]
    fn values_written_once_need_no_variable() {
        let straight = "fn f(a: i64, s: str) -> i64 {\n    let b = a * 2 + 1\n    \
                        let c = \"{s}{b}\"\n    return c.len() + b\n}\n";
        assert_eq!(variables(straight, false), (vec![], 0));
        // A suspended body restores its values from the frame, so each one is a variable.
        let (locals, temps) = variables(straight, true);
        assert_eq!(locals, ["a", "s", "b", "c"]);
        assert!(temps > 0);
    }

    #[test]
    fn a_dominating_write_reaches_reads_in_other_blocks() {
        let source = "fn f(a: i64) -> i64 {\n    let b = a + 1\n    let mut t = 0\n    \
                      if b > 3 {\n        let d = b * 2\n        t += d\n    }\n    \
                      while t < b {\n        let e = t + b\n        t = e\n    }\n    \
                      return t + b\n}\n";
        assert_eq!(variables(source, false), (vec!["t".to_string()], 0));
    }

    #[test]
    fn a_value_replaced_in_place_is_a_variable() {
        // `push` makes its receiver unique, which may replace the list.
        let push = "fn f(n: i64) -> i64 {\n    let mut xs = [n]\n    let ys = xs\n    \
                    xs.push(n)\n    return xs.len() + ys.len()\n}\n";
        assert_eq!(variables(push, false).0, ["xs"]);
        // The callee's writes to a `mut` argument are read back into the binding.
        let inout = "fn bump(n: mut i64) {\n    n += 1\n}\n\nfn f(a: i64) -> i64 {\n    \
                     let mut b = a\n    bump(b)\n    return b\n}\n";
        assert_eq!(variables(inout, false).0, ["b"]);
    }

    /// The number of variables must not grow with the length of straight code or with the
    /// number of `if`s; Cranelift's table has a row per variable and a column per block.
    #[test]
    fn long_functions_need_few_variables() {
        let body: String = (0..200)
            .map(|i| {
                format!(
                    "    let a{i} = t % 1000 + {i}\n    if a{i} > {i} {{\n        t += 1\n    }}\n    \
                     let s{i} = \"k{{t}}\"\n    t += s{i}.len()\n"
                )
            })
            .collect();
        let source = format!("fn f(n: i64) -> i64 {{\n    let mut t = n\n{body}    return t\n}}\n");
        assert_eq!(variables(&source, false), (vec!["t".to_string()], 0));
    }
}
