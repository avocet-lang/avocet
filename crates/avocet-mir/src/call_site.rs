//! Propagation of source call sites through standard-library CFGs.
//!
//! The analysis is independent of backend code generation: it computes a fixed point over
//! function calls, starting with checks and operations that can fail at runtime.

use std::collections::BTreeSet;

use avocet_diag::ByteSpan;
use avocet_hir::{BindingOrigin, HirParam, LocalId, LocalInfo, Ty};
use avocet_parser::{AssignOp, BinaryOp, UnaryOp};
use serde::{Deserialize, Serialize};

use crate::{
    MirCfgArg, MirCfgBody, MirCfgLocal, MirCfgParam, MirFn, MirInst, MirOperand, MirPlace,
    MirProgram, MirRvalue, ParamOwnership,
};

/// A module-local site. Module bits are assigned when the program is linked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSite {
    pub id: u32,
    pub module: String,
    pub span: ByteSpan,
}

/// The key in imported ownership information that records the extra parameter.
pub const IMPORT_PREFIX: &str = "$call_site$";

fn outlined_target(callee: &str) -> Option<&str> {
    if let Some(target) = callee.strip_prefix("value.__closure$") {
        return Some(target);
    }
    let (kind, target) = callee.strip_prefix("task.__")?.split_once('$')?;
    matches!(kind, "scope" | "spawn" | "timeout").then_some(target)
}

fn takes_site(callee: &str, local: &BTreeSet<String>, imported: &BTreeSet<String>) -> bool {
    local.contains(callee)
        || imported.contains(callee)
        || outlined_target(callee).is_some_and(|target| local.contains(target))
}

/// Assigns a project module number to its module-local site constants. Zero is reserved for
/// an unknown site. An unrepresentable module or site becomes unknown rather than colliding.
pub fn assign_module_number(program: &mut MirProgram, module_number: usize) {
    const LOCAL_BITS: u32 = 20;
    let prefix = u32::try_from(module_number)
        .ok()
        .filter(|number| (1..(1 << (32 - LOCAL_BITS))).contains(number))
        .map(|number| number << LOCAL_BITS);
    let mut ids = std::collections::BTreeMap::new();
    for site in &mut program.call_sites {
        let old = site.id;
        let local = old & ((1 << LOCAL_BITS) - 1);
        let combined = prefix
            .filter(|_| local > 0 && local < (1 << LOCAL_BITS))
            .map_or(0, |prefix| prefix | local);
        ids.insert(old, combined);
        site.id = combined;
    }
    for body in program
        .functions
        .iter_mut()
        .chain(program.impls.iter_mut().flat_map(|imp| &mut imp.methods))
        .map(|f| &mut f.cfg)
        .chain(program.tests.iter_mut().map(|test| &mut test.cfg))
    {
        for inst in body.blocks.iter_mut().flat_map(|block| &mut block.insts) {
            let (callee, args) = match inst {
                MirInst::Assign {
                    rvalue: MirRvalue::Call { callee, args },
                    ..
                }
                | MirInst::Eval {
                    rvalue: MirRvalue::Call { callee, args },
                    ..
                } => (callee, args),
                _ => continue,
            };
            if !takes_site(
                callee,
                &program.call_site_required,
                &program.call_site_imports,
            ) {
                continue;
            }
            if let Some(MirCfgArg {
                operand: MirOperand::ConstInt(raw),
                ..
            }) = args.last_mut()
                && let Ok(local) = raw.parse::<u32>()
                && let Some(id) = ids.get(&local)
            {
                *raw = id.to_string();
            }
        }
    }
}

/// Adds the hidden parameter and propagates it to direct calls.
pub fn propagate(program: &mut MirProgram, module: &str, imported: &BTreeSet<String>) {
    let std_body = module.starts_with("std.");
    let required = if std_body {
        required_functions(program, imported)
    } else {
        BTreeSet::new()
    };
    program.call_site_required = required.clone();
    program.call_site_imports = imported.clone();

    for function in program
        .functions
        .iter_mut()
        .chain(program.impls.iter_mut().flat_map(|imp| &mut imp.methods))
    {
        if !required.contains(&function.cfg.name) {
            continue;
        }
        let id = LocalId(
            function
                .cfg
                .locals
                .iter()
                .map(|local| local.id.0)
                .max()
                .map_or(0, |id| id + 1),
        );
        let name = "$call_site".to_string();
        let span = function.sig.span;
        function.sig.params.push(HirParam {
            local_id: id,
            name: name.clone(),
            is_mut: false,
            is_self: false,
            ty: Ty::U32,
            has_default: false,
            span,
            insert_mut_at: span.start,
        });
        function.locals.push(LocalInfo {
            id,
            name: name.clone(),
            is_mut: false,
            ty: Ty::U32,
            decl_span: span,
            origin: BindingOrigin::Param {
                insert_mut_at: span.start,
            },
            borrowed: false,
            inline_arg: false,
        });
        function.cfg.params.push(MirCfgParam {
            local: id,
            name: name.clone(),
            ty: Ty::U32,
            is_mut: false,
            ownership: ParamOwnership::Borrowed,
        });
        let mut locals = function.cfg.locals.to_vec();
        locals.push(MirCfgLocal {
            id,
            name,
            ty: Ty::U32,
            is_mut: false,
            is_param: true,
            stack_promoted: false,
            borrowed: false,
            inline_arg: false,
        });
        function.cfg.locals = locals.into();
        if let Some(machine) = &mut function.async_sm {
            machine.frame_fields.push(crate::AsyncFrameField {
                local_id: id,
                name: "$call_site".to_string(),
                ty: Ty::U32,
            });
            for suspension in &mut machine.suspend_points {
                suspension.live_locals.push("$call_site".to_string());
            }
        }
    }

    let mut sites = Vec::new();
    for body in program
        .functions
        .iter_mut()
        .chain(program.impls.iter_mut().flat_map(|imp| &mut imp.methods))
        .map(|f| &mut f.cfg)
        .chain(program.tests.iter_mut().map(|test| &mut test.cfg))
    {
        let forward = body.locals.by_name("$call_site").map(|local| {
            MirOperand::Place(MirPlace::Local {
                id: local.id,
                name: local.name.clone(),
            })
        });
        for inst in body.blocks.iter_mut().flat_map(|block| &mut block.insts) {
            let (callee, args, span) = match inst {
                MirInst::Assign {
                    rvalue: MirRvalue::Call { callee, args },
                    span,
                    ..
                }
                | MirInst::Eval {
                    rvalue: MirRvalue::Call { callee, args },
                    span,
                } => (callee, args, *span),
                _ => continue,
            };
            if !takes_site(callee, &required, imported) {
                continue;
            }
            let operand = forward.clone().unwrap_or_else(|| {
                let id = u32::try_from(sites.len() + 1)
                    .ok()
                    .filter(|id| *id < (1 << 20))
                    .unwrap_or(0);
                if id != 0 {
                    sites.push(CallSite {
                        id,
                        module: module.to_string(),
                        span,
                    });
                }
                MirOperand::ConstInt(id.to_string())
            });
            args.push(MirCfgArg {
                operand,
                pass_by_mut: false,
            });
        }
    }
    program.call_sites = sites;
}

/// Checks the arity of direct calls whose ABI was changed by this pass.
pub fn verify_calls(program: &MirProgram, imports: &crate::ImportedModes) -> Result<(), String> {
    let definitions: std::collections::BTreeMap<_, _> = program
        .concrete_functions()
        .map(|f| (f.cfg.name.as_str(), f.cfg.params.len()))
        .collect();
    for body in program
        .concrete_functions()
        .map(|f| &f.cfg)
        .chain(program.tests.iter().map(|t| &t.cfg))
    {
        for inst in body.blocks.iter().flat_map(|block| &block.insts) {
            let (callee, args, place) = match inst {
                MirInst::Assign {
                    place,
                    rvalue: MirRvalue::Call { callee, args },
                    ..
                } => (callee, args, Some(place)),
                MirInst::Eval {
                    rvalue: MirRvalue::Call { callee, args },
                    ..
                } => (callee, args, None),
                _ => continue,
            };
            let expected = if program.call_site_required.contains(callee) {
                definitions.get(callee.as_str()).copied()
            } else if program.call_site_imports.contains(callee) {
                Some(
                    imports
                        .get(callee)
                        .ok_or_else(|| {
                            format!(
                                "call-site ABI mismatch in '{}': missing definition for '{callee}'",
                                body.name
                            )
                        })?
                        .len(),
                )
            } else if let Some(target) = outlined_target(callee)
                && program.call_site_required.contains(target)
                && let Some(&arity) = definitions.get(target)
            {
                if callee.starts_with("task.__scope$") {
                    arity.checked_sub(1)
                } else if callee.starts_with("task.__spawn$")
                    || callee.starts_with("task.__timeout$")
                {
                    arity.checked_add(1)
                } else if let Some(Ty::Fn { params, .. }) =
                    place.and_then(|place| place_type(body, place))
                {
                    arity.checked_sub(params.len())
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(expected) = expected
                && args.len() != expected
            {
                return Err(format!(
                    "call-site ABI mismatch in '{}': '{}' has {} arguments, expected {expected}",
                    body.name,
                    callee,
                    args.len()
                ));
            }
        }
    }
    Ok(())
}

/// Validates the changed cross-module ABI against the definitions before code generation.
pub fn verify_project(modules: &[(&str, &MirProgram)]) -> Result<(), String> {
    let mut definitions = std::collections::BTreeMap::new();
    let mut modes = crate::ImportedModes::new();
    for (module, program) in modules {
        modes.extend(crate::export_param_modes(module, program));
        for function in program.concrete_functions() {
            if program.call_site_required.contains(&function.cfg.name) {
                definitions.insert(
                    format!("{module}.{}", function.cfg.name),
                    function.cfg.params.len(),
                );
            }
        }
    }
    for (module, program) in modules {
        verify_calls(program, &modes)?;
        for body in program
            .concrete_functions()
            .map(|f| &f.cfg)
            .chain(program.tests.iter().map(|t| &t.cfg))
        {
            for inst in body.blocks.iter().flat_map(|block| &block.insts) {
                let (callee, args) = match inst {
                    MirInst::Assign {
                        rvalue: MirRvalue::Call { callee, args },
                        ..
                    }
                    | MirInst::Eval {
                        rvalue: MirRvalue::Call { callee, args },
                        ..
                    } => (callee, args),
                    _ => continue,
                };
                if let Some(expected) = definitions.get(callee)
                    && args.len() != *expected
                {
                    return Err(format!(
                        "call-site ABI mismatch in '{module}.{}': '{}' has {} arguments, expected {expected}",
                        body.name,
                        callee,
                        args.len()
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Names of functions whose execution can report a location.
pub fn required_functions(program: &MirProgram, imported: &BTreeSet<String>) -> BTreeSet<String> {
    let functions: Vec<&MirFn> = program.concrete_functions().collect();
    let local_names: BTreeSet<_> = functions
        .iter()
        .map(|function| function.cfg.name.clone())
        .collect();
    let mut required = BTreeSet::new();
    loop {
        let mut changed = false;
        for function in &functions {
            if required.contains(&function.cfg.name) {
                continue;
            }
            if !function.contracts.is_empty()
                || function.cfg.name.starts_with("$requires$")
                || function.cfg.name.starts_with("$ensures$")
                || tree_requires_location(&function.body)
                || body_requires_location(&function.cfg, &required, imported, &local_names)
            {
                changed |= required.insert(function.cfg.name.clone());
            }
        }
        if !changed {
            return required;
        }
    }
}

fn tree_requires_location(body: &crate::MirBlock) -> bool {
    let mut found = false;
    crate::visit_block_exprs(body, &mut |expr| {
        found |= match &expr.kind {
            crate::MirExprKind::Index { .. } => true,
            crate::MirExprKind::Unary {
                op: UnaryOp::Neg, ..
            } => expr.ty.is_int(),
            crate::MirExprKind::Binary { op, left, .. } => {
                left.ty.is_int()
                    && matches!(
                        op,
                        BinaryOp::Add
                            | BinaryOp::Sub
                            | BinaryOp::Mul
                            | BinaryOp::Div
                            | BinaryOp::Mod
                            | BinaryOp::Shl
                            | BinaryOp::Shr
                    )
            }
            _ => false,
        };
    });
    found
}

fn indexed(place: &MirPlace) -> bool {
    match place {
        MirPlace::Index { .. } => true,
        MirPlace::Field { base, .. } => indexed(base),
        _ => false,
    }
}

fn operand_indexed(operand: &MirOperand) -> bool {
    matches!(operand, MirOperand::Place(place) if indexed(place))
}

fn place_type<'a>(body: &'a MirCfgBody, place: &MirPlace) -> Option<&'a Ty> {
    match place {
        MirPlace::Local { id, .. } => body.locals.by_id(*id).map(|local| &local.ty),
        MirPlace::Temp(id) => body.temps.get(id.0).map(|temp| &temp.ty),
        MirPlace::ReturnSlot => Some(&body.return_type),
        _ => None,
    }
}

fn body_requires_location(
    body: &MirCfgBody,
    required: &BTreeSet<String>,
    imported: &BTreeSet<String>,
    local_names: &BTreeSet<String>,
) -> bool {
    // Places nested in call arguments, aggregate initializers, and terminators can also index.
    let mut copy = body.clone();
    let mut indexed_operand = false;
    crate::for_each_operand_mut(&mut copy, &mut |operand| {
        indexed_operand |= operand_indexed(operand);
    });
    if indexed_operand {
        return true;
    }
    body.blocks
        .iter()
        .flat_map(|block| &block.insts)
        .any(|inst| {
            let (place, rvalue) = match inst {
                MirInst::ContractCheck {
                    operand: Some(_), ..
                } => return true,
                MirInst::ListMove {
                    in_bounds: false, ..
                } => return true,
                MirInst::CompoundAssign {
                    place,
                    op,
                    place_ty,
                    operand,
                    ..
                } => {
                    return indexed(place)
                        || operand_indexed(operand)
                        || (place_ty.is_int()
                            && matches!(
                                op,
                                AssignOp::AddAssign
                                    | AssignOp::SubAssign
                                    | AssignOp::MulAssign
                                    | AssignOp::DivAssign
                                    | AssignOp::ModAssign
                                    | AssignOp::ShlAssign
                                    | AssignOp::ShrAssign
                            ));
                }
                MirInst::Assign { place, rvalue, .. } => (Some(place), rvalue),
                MirInst::Eval { rvalue, .. } => (None, rvalue),
                _ => return false,
            };
            if place.is_some_and(indexed) {
                return true;
            }
            match rvalue {
                MirRvalue::Call { callee, args } => {
                    takes_site(callee, required, imported)
                    // Calls without a local body have no proven non-trapping summary.
                    || (!local_names.contains(callee) && outlined_target(callee).is_none())
                        || callee.starts_with("$requires$")
                        || callee.starts_with("$ensures$")
                        || callee.starts_with("$numeric_clamp:")
                        || args.iter().any(|arg| operand_indexed(&arg.operand))
                }
                MirRvalue::Shift { .. } => true,
                MirRvalue::NumericConvert { target, operand } => {
                    target.is_int() || operand_indexed(operand)
                }
                MirRvalue::Binary { op, left, right } => {
                    operand_indexed(left)
                        || operand_indexed(right)
                        || (matches!(
                            op,
                            BinaryOp::Add
                                | BinaryOp::Sub
                                | BinaryOp::Mul
                                | BinaryOp::Div
                                | BinaryOp::Mod
                        ) && place
                            .and_then(|place| place_type(body, place))
                            .is_some_and(Ty::is_int))
                }
                MirRvalue::Unary {
                    op: UnaryOp::Neg,
                    operand,
                } => {
                    operand_indexed(operand)
                        || place
                            .and_then(|place| place_type(body, place))
                            .is_some_and(Ty::is_int)
                }
                MirRvalue::Use(operand) => operand_indexed(operand),
                _ => false,
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use avocet_diag::SourceFile;

    fn lower(text: &str) -> MirProgram {
        let source = SourceFile::new("example.avo", text);
        let parsed = avocet_parser::parse(&source);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let hir = avocet_hir::lower_and_check(&source, &parsed.program);
        assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
        let mir = crate::lower_and_check_for_codegen(&source, &hir.program);
        assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
        mir.program
    }

    fn lower_std(text: &str) -> MirProgram {
        let source = SourceFile::new("std/example.avo", text);
        let parsed = avocet_parser::parse(&source);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let hir = avocet_hir::lower_and_check(&source, &parsed.program);
        assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
        let generics = crate::CrossModuleGenerics::for_module("std.example");
        let (mir, _) = crate::lower_module_with_generics_and_kernels(
            &source,
            &hir.program,
            &crate::ImportedModes::new(),
            &generics,
            &crate::ImportedKernelFns::new(),
        );
        assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
        mir.program
    }

    #[test]
    fn finds_direct_transitive_and_safe_bodies() {
        let program = lower(
            "fn safe() -> i64 { return 1 }\nfn safe_outer() -> i64 { return safe() }\nfn risky(x: i64) -> i64 { return x + 1 }\nfn outer(x: i64) -> i64 { return risky(x) }\n",
        );
        let required = required_functions(&program, &BTreeSet::new());
        assert!(required.contains("risky"), "{required:?}");
        assert!(required.contains("outer"), "{required:?}");
        assert!(!required.contains("safe"), "{required:?}");
        assert!(!required.contains("safe_outer"), "{required:?}");
    }

    #[test]
    fn user_only_program_is_unchanged() {
        let mut program = lower("pub fn main() { println(1) }\n");
        let original = program.clone();
        propagate(&mut program, "main", &BTreeSet::new());
        assert_eq!(program, original);
    }

    #[test]
    fn adds_a_parameter_and_forwards_it_to_nested_calls() {
        let mut program = lower(
            "fn risky(x: i64) -> i64 { return x + 1 }\nfn outer(x: i64) -> i64 { return risky(x) }\n",
        );
        propagate(&mut program, "std.example", &BTreeSet::new());
        let outer = program
            .functions
            .iter()
            .find(|f| f.sig.name == "outer")
            .unwrap();
        assert_eq!(outer.cfg.params.last().unwrap().name, "$call_site");
        assert!(outer.cfg.blocks.iter().flat_map(|b| &b.insts).any(|inst| matches!(inst,
            MirInst::Assign { rvalue: MirRvalue::Call { callee, args }, .. }
            if callee == "risky" && matches!(args.last().map(|a| &a.operand), Some(MirOperand::Place(MirPlace::Local { name, .. })) if name == "$call_site")
        )));
    }

    #[test]
    fn user_calls_receive_distinct_sites() {
        let mut program = lower(
            "use std.par\npub fn main() {\n let _ = par.dot_f64([1.0], [2.0])\n let _ = par.dot_f64([3.0], [4.0])\n}\n",
        );
        let imported = BTreeSet::from(["std.par.dot_f64".to_string()]);
        propagate(&mut program, "main", &imported);
        assert_eq!(program.call_sites.len(), 2);
        assert_ne!(program.call_sites[0].id, program.call_sites[1].id);
        let calls: Vec<_> = program
            .functions
            .iter()
            .flat_map(|f| &f.cfg.blocks)
            .flat_map(|b| &b.insts)
            .filter_map(|inst| match inst {
                MirInst::Assign {
                    rvalue: MirRvalue::Call { callee, args },
                    ..
                } if callee == "std.par.dot_f64" => args.last().map(|arg| arg.operand.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            calls,
            [
                MirOperand::ConstInt("1".into()),
                MirOperand::ConstInt("2".into())
            ]
        );
        let mut overflow = program.clone();
        assign_module_number(&mut overflow, 4096);
        assert!(overflow.call_sites.iter().all(|site| site.id == 0));
        assign_module_number(&mut program, 2);
        assert_eq!(program.call_sites[0].id, (2 << 20) | 1);
        assert_eq!(program.call_sites[1].id, (2 << 20) | 2);
        let calls: Vec<_> = program
            .functions
            .iter()
            .flat_map(|f| &f.cfg.blocks)
            .flat_map(|b| &b.insts)
            .filter_map(|inst| match inst {
                MirInst::Assign {
                    rvalue: MirRvalue::Call { callee, args },
                    ..
                } if callee == "std.par.dot_f64" => args.last().map(|arg| arg.operand.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            calls,
            [
                MirOperand::ConstInt(((2 << 20) | 1).to_string()),
                MirOperand::ConstInt(((2 << 20) | 2).to_string())
            ]
        );
        let modes = crate::ImportedModes::from([(
            "std.par.dot_f64".into(),
            vec![ParamOwnership::Borrowed; 3],
        )]);
        assert!(verify_calls(&program, &modes).is_ok());
        let bad_modes = crate::ImportedModes::from([(
            "std.par.dot_f64".into(),
            vec![ParamOwnership::Borrowed; 2],
        )]);
        assert!(
            verify_calls(&program, &bad_modes)
                .unwrap_err()
                .contains("ABI mismatch")
        );
    }

    #[test]
    fn imported_function_value_forwarder_receives_a_site() {
        let mut program = lower(
            "use std.par\nfn apply(f: fn([f64], [f64]) -> f64) -> f64 { return f([1.0], [2.0]) }\npub fn main() { let _ = apply(par.dot_f64) }\n",
        );
        let imported = BTreeSet::from(["std.par.dot_f64".to_string()]);
        propagate(&mut program, "main", &imported);
        let wrapper = program.functions.iter().find(|f| f.cfg.name.starts_with("$closure$") && f.cfg.blocks.iter().flat_map(|b| &b.insts).any(|inst| matches!(inst, MirInst::Assign { rvalue: MirRvalue::Call { callee, .. }, .. } if callee == "std.par.dot_f64"))).expect("function value forwarder");
        assert_eq!(wrapper.cfg.params.len(), 2);
        assert_eq!(program.call_sites.len(), 1);
    }

    #[test]
    fn distinct_function_value_expressions_have_distinct_forwarders() {
        let mut program = lower(
            "use std.par\nfn apply(f: fn([f64], [f64]) -> f64) -> f64 { return f([1.0], [2.0]) }\npub fn main() { let _ = apply(par.dot_f64)\n let _ = apply(par.dot_f64) }\n",
        );
        propagate(
            &mut program,
            "main",
            &BTreeSet::from(["std.par.dot_f64".to_string()]),
        );
        assert_eq!(program.call_sites.len(), 2);
        assert_ne!(program.call_sites[0].span, program.call_sites[1].span);
        assert_ne!(program.call_sites[0].id, program.call_sites[1].id);
        let wrappers = program.functions.iter().filter(|f| f.cfg.name.starts_with("$closure$") && f.cfg.blocks.iter().flat_map(|b| &b.insts).any(|inst| matches!(inst, MirInst::Assign { rvalue: MirRvalue::Call { callee, .. }, .. } if callee == "std.par.dot_f64"))).count();
        assert_eq!(wrappers, 2);
    }

    #[test]
    fn async_body_keeps_site_in_its_frame() {
        let mut program =
            lower("pub async fn work(x: i64) -> i64 {\n task.sleep_ms(1)\n return x + 1\n}\n");
        propagate(&mut program, "std.example", &BTreeSet::new());
        let function = program
            .functions
            .iter()
            .find(|f| f.sig.name == "work")
            .unwrap();
        let machine = function.async_sm.as_ref().expect("async state machine");
        assert!(
            machine
                .frame_fields
                .iter()
                .any(|field| field.name == "$call_site" && field.ty == Ty::U32)
        );
        assert!(
            machine
                .suspend_points
                .iter()
                .all(|point| point.live_locals.iter().any(|name| name == "$call_site"))
        );
    }

    #[test]
    fn outlined_task_captures_the_originating_site() {
        let mut program = lower(
            "pub async fn work(x: i64) -> i64 {\n return await task.scope(|s| async {\n  let h = s.spawn(|| async { return x + 1 })\n  return await h\n })\n}\n",
        );
        propagate(&mut program, "std.example", &BTreeSet::new());
        assert!(program.call_site_required.contains("work"));
        assert!(verify_calls(&program, &crate::ImportedModes::new()).is_ok());
        let task_calls = program
            .functions
            .iter()
            .flat_map(|f| &f.cfg.blocks)
            .flat_map(|b| &b.insts)
            .filter_map(|inst| match inst {
                MirInst::Assign {
                    rvalue: MirRvalue::Call { callee, args },
                    ..
                }
                | MirInst::Eval {
                    rvalue: MirRvalue::Call { callee, args },
                    ..
                } if callee.starts_with("task.__scope$") || callee.starts_with("task.__spawn$") => {
                    Some(args)
                }
                _ => None,
            });
        assert!(task_calls.into_iter().any(|args| matches!(args.last().map(|arg| &arg.operand), Some(MirOperand::Place(MirPlace::Local { name, .. })) if name == "$call_site")));
    }

    #[test]
    fn local_function_values_capture_the_call_site() {
        let program = lower_std(
            "fn risky(x: i64) -> i64 { return x + 1 }\npub fn run() -> i64 { let f = risky\n return f(1) }\n",
        );
        let function = program
            .functions
            .iter()
            .find(|f| f.sig.name == "run")
            .unwrap();
        assert!(program.call_site_required.contains("run"));
        assert!(function.cfg.blocks.iter().flat_map(|b| &b.insts).any(|inst| matches!(inst,
            MirInst::Assign { rvalue: MirRvalue::Call { callee, args }, .. }
            if callee.starts_with("value.__closure$$closure$") && matches!(args.last().map(|a| &a.operand), Some(MirOperand::Place(MirPlace::Local { name, .. })) if name == "$call_site")
        )));
        assert!(program.functions.iter().any(|f| f.cfg.name.starts_with("$closure$") && f.cfg.blocks.iter().flat_map(|b| &b.insts).any(|inst| matches!(inst, MirInst::Assign { rvalue: MirRvalue::Call { callee, .. }, .. } if callee == "risky"))));
        assert!(verify_calls(&program, &crate::ImportedModes::new()).is_ok());
    }
}
