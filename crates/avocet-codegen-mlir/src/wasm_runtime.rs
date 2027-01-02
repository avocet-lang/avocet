//! The assembled runtime (`wasm_runtime.wat`) and the release descriptors it interprets
//! (DESIGN-CG-005).

use std::collections::HashMap;

use avocet_hir::{Ty, ValueLayouts};
use avocet_mir::{
    MirProgram, ParamOwnership, ReleaseClass, ReleasePlan, ReleasePlanner, RuntimeRelease,
};

use super::wasm_emit::{DATA_START, WasmValType, write_u32_leb};

/// A function of the runtime. Its index in [`RUNTIME`] is its `FN_*` constant.
pub(super) struct RuntimeFn {
    pub(super) params: &'static [WasmValType],
    pub(super) results: &'static [WasmValType],
    /// Local declarations and instructions.
    body: &'static [u8],
    /// The byte range of each callee index in `body`, and the callee: 0 is `fd_write`, the
    /// others are a runtime function + 1.
    calls: &'static [(usize, usize, u32)],
}

#[allow(dead_code)] // the emitter calls only some functions by name
mod assembled {
    use super::{RuntimeFn, WasmValType};
    include!(concat!(env!("OUT_DIR"), "/wasm_runtime.rs"));
}
pub(super) use assembled::*;

impl RuntimeFn {
    /// The body for a module with `imports` imported functions, of which `fd_write` is the first.
    pub(super) fn encode(&self, imports: u32) -> Vec<u8> {
        let mut code = Vec::with_capacity(self.body.len() + self.calls.len());
        let mut copied = 0;
        for &(start, end, callee) in self.calls {
            code.extend_from_slice(&self.body[copied..start]);
            write_u32_leb(&mut code, callee.checked_sub(1).map_or(0, |f| f + imports));
            copied = end;
        }
        code.extend_from_slice(&self.body[copied..]);
        code
    }

    pub(super) fn callees(&self) -> impl Iterator<Item = u32> {
        self.calls.iter().filter_map(|call| call.2.checked_sub(1))
    }
}

/// What a release does with an object of a type, before the types become addresses.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Shape {
    Plain,
    Closure,
    List(Option<String>),
    Fields(Vec<(usize, String)>),
    Variants(Vec<Vec<(usize, String)>>),
    Map(Option<String>),
}

/// The release descriptors of the concrete heap types of a program, by type name. A descriptor
/// becomes static data when a release first uses it.
#[derive(Default)]
pub(super) struct ReleaseTable {
    shapes: HashMap<String, Shape>,
    addresses: HashMap<String, u32>,
    exports: HashMap<String, (Vec<Option<String>>, Option<String>)>,
}

/// The descriptors of the heap values that cross an export: each parameter, and the result with
/// the values of the `mut` parameters.
pub(super) struct ExportReleases {
    pub(super) params: Vec<Option<u32>>,
    pub(super) result: Option<u32>,
}

impl ReleaseTable {
    /// Plans every type that the bodies of `program` hold.
    pub(super) fn new(program: &MirProgram) -> Self {
        let structs = program.structs.iter().chain(&program.imported_structs);
        let structs: Vec<_> = structs.cloned().collect();
        let layouts = ValueLayouts::new(&structs);
        let enums = program.enums.iter().chain(&program.imported_enums);
        let planner = ReleasePlanner::new(&layouts, enums);
        let mut table = Self::default();
        for function in program.concrete_functions() {
            let cfg = &function.cfg;
            let params = cfg.params.iter().map(|p| &p.ty);
            let locals = cfg.locals.iter().map(|l| &l.ty);
            let temps = cfg.temps.iter().map(|t| &t.ty);
            for ty in params.chain(locals).chain(temps).chain([&cfg.return_type]) {
                table.add(&planner, ty);
            }
            let mut results: Vec<Ty> = (cfg.return_type != Ty::Unit)
                .then(|| cfg.return_type.clone())
                .into_iter()
                .collect();
            let muts = cfg.params.iter();
            let muts = muts.filter(|p| p.ownership == ParamOwnership::MutRef);
            results.extend(muts.map(|p| p.ty.clone()));
            let result = match <[Ty; 1]>::try_from(results) {
                Ok([result]) => result,
                Err(results) => Ty::Tuple(results),
            };
            table.add(&planner, &result);
            let heap = |ty: &Ty| avocet_mir::needs_rc(ty).then(|| ty.to_string());
            table.exports.insert(
                cfg.name.clone(),
                (
                    cfg.params.iter().map(|p| heap(&p.ty)).collect(),
                    heap(&result),
                ),
            );
        }
        table
    }

    pub(super) fn export(&mut self, name: &str, data: &mut Vec<u8>) -> Option<ExportReleases> {
        let (params, result) = self.exports.get(name)?.clone();
        let mut descriptor = |ty: Option<String>| match ty {
            Some(ty) => self.descriptor(&ty, data).map(Some),
            None => Some(None),
        };
        Some(ExportReleases {
            params: params
                .into_iter()
                .map(&mut descriptor)
                .collect::<Option<_>>()?,
            result: descriptor(result)?,
        })
    }

    fn add(&mut self, planner: &ReleasePlanner<'_>, ty: &Ty) {
        if self.shapes.contains_key(&ty.to_string()) {
            return;
        }
        // A type without a plan, such as a template's type parameter, has no descriptor. The
        // emitter rejects a release of it.
        let Ok(plan) = planner.plan(ty) else {
            return;
        };
        for node in &plan.nodes {
            let name = node.ty.to_string();
            if self.shapes.contains_key(&name) {
                continue;
            }
            let shape = match &node.release {
                ReleaseClass::Trivial | ReleaseClass::Runtime(RuntimeRelease::String) => {
                    Shape::Plain
                }
                ReleaseClass::Runtime(RuntimeRelease::Closure) => Shape::Closure,
                ReleaseClass::List(child) => Shape::List(managed(&plan, *child)),
                ReleaseClass::Product { fields } => Shape::Fields(managed_fields(&plan, fields)),
                ReleaseClass::Variant { variants } => Shape::Variants(
                    variants
                        .iter()
                        .map(|variant| managed_fields(&plan, &variant.fields))
                        .collect(),
                ),
                ReleaseClass::Runtime(RuntimeRelease::Map) => {
                    let Ty::Map { value, .. } = &node.ty else {
                        continue;
                    };
                    let value = plan
                        .nodes
                        .iter()
                        .position(|node| &node.ty == value.as_ref());
                    Shape::Map(value.and_then(|value| managed(&plan, value)))
                }
                ReleaseClass::Runtime(RuntimeRelease::Pool) => {
                    // A pool is a record with a list of slots, and a slot a record with the box.
                    let Ty::Named { args, .. } = &node.ty else {
                        continue;
                    };
                    let [elem] = args.as_slice() else {
                        continue;
                    };
                    // The common plan already includes the pool's element, even
                    // when it is reached through a recursive callable signature.
                    let payload = avocet_mir::needs_rc(elem)
                        .then(|| (avocet_hir::BOX_PAYLOAD_OFFSET, elem.to_string()));
                    let some = pool_box(&name);
                    let slot = format!("{name}#slot");
                    let slots = format!("{name}#slots");
                    self.shapes
                        .insert(some.clone(), Shape::Fields(payload.into_iter().collect()));
                    self.shapes
                        .insert(slot.clone(), Shape::Fields(vec![(8, some)]));
                    self.shapes.insert(slots.clone(), Shape::List(Some(slot)));
                    Shape::Fields(vec![(8, slots)])
                }
                ReleaseClass::Runtime(kind) => {
                    debug_assert!(!kind.available_on_wasm());
                    continue;
                }
            };
            self.shapes.insert(name, shape);
        }
    }

    /// The address of the descriptor of type `ty`, or `None` for a type the target cannot
    /// release. `data` is the static data.
    pub(super) fn descriptor(&mut self, ty: &str, data: &mut Vec<u8>) -> Option<u32> {
        if ty == PLAIN {
            return Some(PLAIN_DESCRIPTOR);
        }
        if let Some(address) = self.addresses.get(ty) {
            return Some(*address);
        }
        let shape = self.shapes.get(ty)?.clone();
        // Types without managed contents share a descriptor, and so do lists of them.
        let shared = match &shape {
            Shape::Plain => Some(PLAIN),
            Shape::Fields(fields) if fields.is_empty() => Some(PLAIN),
            Shape::Variants(variants) if variants.iter().all(Vec::is_empty) => Some(PLAIN),
            Shape::List(None) if ty != PLAIN_LIST => Some(PLAIN_LIST),
            _ => None,
        };
        if let Some(shared) = shared {
            if shared == PLAIN_LIST {
                self.shapes.insert(PLAIN_LIST.into(), shape);
            }
            let address = self.descriptor(shared, data)?;
            self.addresses.insert(ty.to_string(), address);
            return Some(address);
        }
        let words = match &shape {
            Shape::Plain => return None,
            Shape::Closure => 1,
            Shape::List(_) | Shape::Map(_) => 2,
            Shape::Fields(fields) => 2 + 2 * fields.len(),
            Shape::Variants(variants) => {
                let fields = variants.iter().filter(|fields| !fields.is_empty());
                2 + variants.len() + fields.map(|fields| 2 + 2 * fields.len()).sum::<usize>()
            }
        };
        data.resize(data.len().next_multiple_of(4), 0); // `DATA_START` is aligned
        let start = data.len();
        let address = DATA_START as u32 + u32::try_from(start).ok()?;
        data.resize(start + words * 4, 0);
        // Register the address first: a recursive type refers to it.
        self.addresses.insert(ty.to_string(), address);
        let mut encoded = Vec::with_capacity(words);
        match shape {
            Shape::Plain => {}
            Shape::Closure => encoded.push(5),
            Shape::List(child) => encoded.extend([1, self.child(child, data)?]),
            Shape::Map(child) => encoded.extend([4, self.child(child, data)?]),
            Shape::Fields(fields) => {
                self.encode_fields(&fields, &mut encoded, data)?;
            }
            Shape::Variants(variants) => {
                encoded.extend([3, variants.len() as u32]);
                let mut next = address + 4 * (2 + variants.len() as u32);
                for fields in &variants {
                    encoded.push(if fields.is_empty() { 0 } else { next });
                    if !fields.is_empty() {
                        next += 4 * (2 + 2 * fields.len() as u32);
                    }
                }
                for fields in variants.iter().filter(|fields| !fields.is_empty()) {
                    self.encode_fields(fields, &mut encoded, data)?;
                }
            }
        }
        debug_assert_eq!(encoded.len(), words);
        for (index, word) in encoded.into_iter().enumerate() {
            let at = start + index * 4;
            data[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        Some(address)
    }

    fn child(&mut self, child: Option<String>, data: &mut Vec<u8>) -> Option<u32> {
        child.map_or(Some(0), |child| self.descriptor(&child, data))
    }

    fn encode_fields(
        &mut self,
        fields: &[(usize, String)],
        encoded: &mut Vec<u32>,
        data: &mut Vec<u8>,
    ) -> Option<()> {
        encoded.extend([2, fields.len() as u32]);
        for (offset, child) in fields {
            encoded.push(*offset as u32);
            encoded.push(self.descriptor(child, data)?);
        }
        Some(())
    }

    /// Describes managed captures at their offsets within a closure payload.
    pub(super) fn closure_fields(
        &mut self,
        fields: &[(usize, String)],
        data: &mut Vec<u8>,
    ) -> Option<u32> {
        if fields.is_empty() {
            return Some(PLAIN_DESCRIPTOR);
        }
        let mut words = Vec::new();
        self.encode_fields(fields, &mut words, data)?;
        data.resize(data.len().next_multiple_of(4), 0);
        let address = (DATA_START as u32).checked_add(u32::try_from(data.len()).ok()?)?;
        data.extend(words.into_iter().flat_map(u32::to_le_bytes));
        Some(address)
    }

    /// The descriptor of the values of the Map type `map`: 0 if they hold no reference.
    pub(super) fn map_value(&mut self, map: &str, data: &mut Vec<u8>) -> Option<u32> {
        match self.shapes.get(map)?.clone() {
            Shape::Map(value) => self.child(value, data),
            _ => None,
        }
    }
}

/// The name of an object without managed contents, such as a string or a buffer.
pub(super) const PLAIN: &str = "str";
/// The address of a zero word in the runtime's fixed memory.
const PLAIN_DESCRIPTOR: u32 = 4;
const PLAIN_LIST: &str = "[i64]";

/// The name of the `Some` boxes that a pool of type `pool` stores.
pub(super) fn pool_box(pool: &str) -> String {
    format!("{pool}#box")
}

fn managed(plan: &ReleasePlan, child: usize) -> Option<String> {
    let node = &plan.nodes[child];
    (!matches!(node.release, ReleaseClass::Trivial)).then(|| node.ty.to_string())
}

fn managed_fields(plan: &ReleasePlan, fields: &[(usize, usize)]) -> Vec<(usize, String)> {
    fields
        .iter()
        .filter_map(|&(offset, child)| Some((offset, managed(plan, child)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::RUNTIME_TEXTS;
    use crate::llvm_lower::numeric_type_code;

    #[test]
    fn trap_texts_follow_the_type_codes() {
        let texts: Vec<_> = RUNTIME_TEXTS.split(|byte| *byte == 0).collect();
        assert_eq!(texts.len(), 41 + 1, "every text ends with a zero byte");
        assert!(texts[..41].iter().all(|text| !text.is_empty()));
        assert_eq!(texts[36], b"\n");
        assert_eq!(texts[37], b": ");
        assert_eq!(texts[38], b": lo=");
        assert_eq!(texts[39], b" (called from ");
        assert_eq!(texts[40], b" (precondition defined at ");
        for ty in [
            "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64",
        ] {
            assert_eq!(texts[numeric_type_code(ty) as usize], ty.as_bytes());
        }
        // The slot of a pool runs out after 2^32 insertions, too many for a test to run.
        assert_eq!(
            texts[22],
            b"E3026 pool_slot_identity_exhausted: Pool.insert"
        );
    }
}
