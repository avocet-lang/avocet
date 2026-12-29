//! Checks of struct `invariant`s.
//!
//! HIR turns each condition into a function that takes the fields it reads
//! ([`avocet_hir::invariant_fn`]). A check calls the function and traps on its result, so no
//! backend evaluates conditions itself.

use std::collections::{BTreeMap, HashMap, HashSet};

use avocet_diag::ByteSpan;
use avocet_hir::{HirStruct, Ty, invariant_fn};

use crate::cfg::{
    ContractCheckKind, InvariantPhase, MirCfgArg, MirInst, MirOperand, MirPlace, MirRvalue,
    MirTempInfo, TempId,
};
use crate::mir::MirProgram;

/// The functions for the invariants of generic records, by the record's type (`Box<i64>`). The
/// invariants of other records keep the names HIR gives them.
pub type InvariantFns = BTreeMap<String, Vec<String>>;

/// One check: what the backends need besides the record it is for.
pub(crate) struct InvariantCheck<'a> {
    pub def: &'a HirStruct,
    pub ty: &'a Ty,
    pub index: usize,
    pub phase: InvariantPhase,
    pub site: ByteSpan,
}

impl InvariantCheck<'_> {
    /// Calls the function on the fields of `record` and checks its result, which `temp` holds.
    pub(crate) fn insts(
        &self,
        functions: &InvariantFns,
        record: &MirPlace,
        temp: TempId,
    ) -> [MirInst; 2] {
        let invariant = &self.def.invariants[self.index];
        let args = invariant.reads.iter().map(|&at| MirCfgArg {
            operand: MirOperand::Place(MirPlace::Field {
                base: Box::new(record.clone()),
                field: self.def.fields[at].name.clone(),
            }),
            pass_by_mut: false,
        });
        let struct_name = self.ty.to_string();
        let callee = functions.get(&struct_name).map_or_else(
            || invariant_fn(&self.def.name, self.index),
            |names| names[self.index].clone(),
        );
        [
            MirInst::Assign {
                place: MirPlace::Temp(temp),
                rvalue: MirRvalue::Call {
                    callee,
                    args: args.collect(),
                },
                span: self.site,
            },
            MirInst::ContractCheck {
                kind: ContractCheckKind::Invariant {
                    struct_name,
                    phase: self.phase,
                },
                condition: crate::cfg_builder::strip_contract_keyword(
                    &invariant.raw_text,
                    "invariant",
                ),
                target: None,
                operand: Some(MirOperand::Place(MirPlace::Temp(temp))),
                message: None,
                site: Some(self.site),
                span: invariant.span,
            },
        ]
    }
}

/// The record of type `ty` in `place` and the records in its fields that have invariants, the
/// innermost first.
pub(crate) fn nested_records<'a>(
    place: MirPlace,
    ty: &Ty,
    def_of: &impl Fn(&Ty) -> Option<&'a HirStruct>,
) -> Vec<(MirPlace, Ty, &'a HirStruct)> {
    let mut out = Vec::new();
    let Some(def) = def_of(ty) else {
        return out;
    };
    for field in &def.fields {
        let field_place = MirPlace::Field {
            base: Box::new(place.clone()),
            field: field.name.clone(),
        };
        out.extend(nested_records(
            field_place,
            &field_ty(def, ty, &field.ty),
            def_of,
        ));
    }
    if !def.invariants.is_empty() {
        out.push((place, ty.clone(), def));
    }
    out
}

/// The declared type `field` of a field of `def` in the instance `record`.
fn field_ty(def: &HirStruct, record: &Ty, field: &Ty) -> Ty {
    match record {
        Ty::Named { args, .. } if !args.is_empty() => {
            let params = def.generic_params.iter().cloned();
            field.substitute(&params.zip(args.iter().cloned()).collect())
        }
        _ => field.clone(),
    }
}

/// Finds the generic records with invariants among the types a program uses.
pub(crate) struct GenericRecords<'a> {
    structs: HashMap<&'a str, &'a HirStruct>,
    seen: HashSet<Ty>,
}

impl<'a> GenericRecords<'a> {
    pub(crate) fn new(structs: impl Iterator<Item = &'a HirStruct>) -> Self {
        let structs: HashMap<&str, &HirStruct> = structs.map(|s| (s.name.as_str(), s)).collect();
        let checked = |s: &&HirStruct| !s.generic_params.is_empty() && !s.invariants.is_empty();
        let structs = if structs.values().any(checked) {
            structs
        } else {
            HashMap::new()
        };
        Self {
            structs,
            seen: HashSet::new(),
        }
    }

    /// The generic records with invariants that `ty` mentions, or that their fields mention,
    /// without those found before.
    pub(crate) fn find(&mut self, ty: &Ty) -> Vec<(Ty, &'a HirStruct)> {
        let mut found = Vec::new();
        if self.structs.is_empty() || self.seen.contains(ty) {
            return found;
        }
        let mut pending = vec![ty.clone()];
        while let Some(ty) = pending.pop() {
            if self.seen.contains(&ty)
                || ty.contains_error()
                || crate::monomorph::exceeds_limits(std::slice::from_ref(&ty))
            {
                continue;
            }
            self.seen.insert(ty.clone());
            match &ty {
                Ty::Named { name, args } => {
                    pending.extend(args.iter().cloned());
                    if let Some(def) = self.structs.get(name.as_str()) {
                        pending.extend(def.fields.iter().map(|f| field_ty(def, &ty, &f.ty)));
                        if !args.is_empty() && !def.invariants.is_empty() {
                            found.push((ty, *def));
                        }
                    }
                }
                Ty::List(inner) | Ty::Optional(inner) | Ty::Mut(inner) => {
                    pending.push((**inner).clone());
                }
                Ty::Tuple(items) => pending.extend(items.iter().cloned()),
                Ty::Result { ok: a, err: b } | Ty::Map { key: a, value: b } => {
                    pending.extend([(**a).clone(), (**b).clone()]);
                }
                _ => {}
            }
        }
        found
    }
}

/// The type arguments of the function that has the type parameters `params`, some of those of
/// `def`, for the record type `record`.
pub(crate) fn type_args(def: &HirStruct, record: &Ty, params: &[String]) -> Vec<Ty> {
    let Ty::Named { args, .. } = record else {
        return Vec::new();
    };
    params
        .iter()
        .filter_map(|param| {
            let at = def.generic_params.iter().position(|g| g == param)?;
            args.get(at).cloned()
        })
        .collect()
}

/// Checks the records that the host passes to the public functions of a WASM component: only
/// they can come from outside the program. Functions with such checks stay as they are.
pub fn check_exported_parameters(program: &mut MirProgram) {
    let MirProgram {
        structs,
        imported_structs,
        functions,
        impls,
        invariant_fns,
        ..
    } = program;
    let defs: HashMap<&str, &HirStruct> = imported_structs
        .iter()
        .chain(structs.iter())
        .map(|s| (s.name.as_str(), s))
        .collect();
    let def_of = |ty: &Ty| defs.get(ty.named_type_name()?).copied();
    let entry = |inst: &MirInst| {
        matches!(
            inst,
            MirInst::ContractCheck {
                kind: ContractCheckKind::Invariant {
                    phase: InvariantPhase::Entry,
                    ..
                },
                ..
            }
        )
    };
    let methods = impls
        .iter_mut()
        .filter(|imp| imp.generic_params.is_empty())
        .flat_map(|imp| &mut imp.methods);
    for f in functions.iter_mut().chain(methods) {
        if !f.sig.is_pub || !f.sig.generic_params.is_empty() || f.sig.is_synthesized() {
            continue;
        }
        let site = f.sig.span;
        let cfg = &mut f.cfg;
        if cfg
            .blocks
            .first()
            .is_none_or(|bb| bb.insts.iter().any(entry))
        {
            continue;
        }
        let mut checks = Vec::new();
        for param in &cfg.params {
            let place = MirPlace::Local {
                id: param.local,
                name: param.name.clone(),
            };
            for (record, ty, def) in nested_records(place, &param.ty, &def_of) {
                for index in 0..def.invariants.len() {
                    let temp = TempId(cfg.temps.len());
                    cfg.temps.push(MirTempInfo {
                        id: temp,
                        ty: Ty::Bool,
                        stack_promoted: false,
                    });
                    let check = InvariantCheck {
                        def,
                        ty: &ty,
                        index,
                        phase: InvariantPhase::Entry,
                        site,
                    };
                    checks.extend(check.insts(invariant_fns, &record, temp));
                }
            }
        }
        cfg.blocks[0].insts.splice(0..0, checks);
    }
}
