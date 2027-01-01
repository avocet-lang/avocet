//! Compares the declarations with the implementations: the runtime ABI, the layout of structs,
//! the release of built-in values and the WASI operations.

use avocet_codegen_mlir::wasm_system::{self, Operation, Return, Value};
use avocet_hir::stdlib::bindings::{
    self as table, Api, Binding, BuiltinKind, HiddenArgument, Implementation, Property,
};
use avocet_hir::stdlib::{Catalog, Param};
use avocet_hir::{HirStruct, Ty, ValueLayouts};
use avocet_mir::release_plan::ReleasePlanner;
use avocet_rt::std_abi::{RecordLayout, STD_FNS, STD_RECORDS, StdFn, StdValue};
use avocet_rt::{CORE_FNS, CoreAbi, CoreFnDesc};

/// What the runtime and the code generators provide. Tests change one part.
pub struct Implementations {
    pub bindings: Vec<Binding>,
    pub std_fns: Vec<&'static StdFn>,
    pub core_fns: Vec<&'static CoreFnDesc>,
    pub records: Vec<&'static RecordLayout>,
    pub wasi: fn(&str) -> Option<Operation>,
}

impl Implementations {
    pub fn current() -> Self {
        Self {
            bindings: table::BINDINGS.to_vec(),
            std_fns: STD_FNS.iter().collect(),
            core_fns: CORE_FNS.iter().collect(),
            records: STD_RECORDS.to_vec(),
            wasi: wasm_system::operation,
        }
    }
}

/// Every difference between `catalog` and `implementations`.
pub fn problems(catalog: &Catalog, implementations: &Implementations) -> Vec<String> {
    let mut found = table::mismatches(catalog);
    let structs: Vec<HirStruct> = catalog
        .modules()
        .iter()
        .flat_map(|m| &m.types)
        .filter(|ty| !ty.is_extern)
        .map(|ty| ty.def.clone())
        .collect();
    for binding in &implementations.bindings {
        let Some((params, ret)) = declared_signature(catalog, binding) else {
            // `mismatches` reports a binding without a declaration.
            continue;
        };
        check_native(binding, &params, &ret, implementations, &mut found);
        check_wasi(binding, &params, &ret, implementations, &mut found);
        check_release(binding, &params, &ret, &structs, &mut found);
    }
    for f in &implementations.std_fns {
        let used = implementations
            .bindings
            .iter()
            .any(|b| b.native == Implementation::Runtime(f.symbol));
        if !used {
            found.push(format!(
                "no declaration uses runtime function '{}'",
                f.symbol
            ));
        }
    }
    check_records(catalog, &structs, implementations, &mut found);
    check_types(catalog, &mut found);
    found
}

/// The types of the arguments that the implementation receives, and of its result.
fn declared_signature(catalog: &Catalog, binding: &Binding) -> Option<(Vec<Ty>, Ty)> {
    let types = |params: &[Param]| params.iter().map(|p| p.ty.clone()).collect::<Vec<_>>();
    match binding.api {
        Api::Function => {
            let (module, name) = binding.name.rsplit_once('.')?;
            let f = catalog.function(module, name)?;
            Some((types(&f.params), f.ret.clone()))
        }
        Api::Method { receiver, method } => {
            let owner = catalog.receivers().iter().find(|r| r.name == receiver)?;
            let m = owner.methods.iter().find(|m| m.name == method)?;
            let this = Ty::Named {
                name: receiver.to_string(),
                args: owner.generic_params.iter().map(|p| parameter(p)).collect(),
            };
            let mut params = vec![this];
            for ty in types(&m.params) {
                match ty {
                    // The compiler splits a row into its columns and values.
                    Ty::Map { key, value } => {
                        params.extend([Ty::List(key), Ty::List(value)]);
                    }
                    ty => params.push(ty),
                }
            }
            Some((params, m.ret.clone()))
        }
    }
}

fn parameter(name: &str) -> Ty {
    Ty::Named {
        name: name.to_string(),
        args: Vec::new(),
    }
}

fn check_native(
    binding: &Binding,
    params: &[Ty],
    ret: &Ty,
    implementations: &Implementations,
    found: &mut Vec<String>,
) {
    let name = binding.name;
    let Implementation::Runtime(symbol) = binding.native else {
        return;
    };
    let Some(core) = implementations.core_fns.iter().find(|f| f.name == symbol) else {
        found.push(format!("'{name}': the runtime has no function '{symbol}'"));
        return;
    };
    let Some(abi) = implementations.std_fns.iter().find(|f| f.symbol == symbol) else {
        found.push(format!("'{name}': '{symbol}' does not state its values"));
        return;
    };
    let hidden = binding
        .hidden
        .iter()
        .map(|argument| match argument {
            HiddenArgument::TensorElement => 1,
        })
        .sum::<usize>();
    if abi.params.len() != params.len() || abi.hidden != hidden {
        found.push(format!(
            "'{name}' passes {} + {hidden} arguments, but '{symbol}' takes {} + {}",
            params.len(),
            abi.params.len(),
            abi.hidden
        ));
    } else {
        for (i, (declared, actual)) in params.iter().zip(abi.params).enumerate() {
            if !same_value(declared, actual) {
                found.push(format!(
                    "'{name}' passes '{declared}' as argument {}, but '{symbol}' reads {actual:?}",
                    i + 1
                ));
            }
        }
    }
    if !same_value(ret, &abi.ret) {
        found.push(format!(
            "'{name}' returns '{ret}', but '{symbol}' returns {:?}",
            abi.ret
        ));
    }
    // The machine signature that both native backends call.
    let words: Vec<CoreAbi> = abi
        .params
        .iter()
        .map(class)
        .chain(std::iter::repeat_n(CoreAbi::I64, abi.hidden))
        .collect();
    let returns_word = core.ret.is_some();
    if words != core.params
        || (abi.ret != StdValue::Unit && core.ret != Some(class(&abi.ret)))
        || (!returns_word && abi.ret != StdValue::Unit)
    {
        found.push(format!(
            "'{symbol}' is called with {words:?} -> {:?}, but has {:?} -> {:?}",
            abi.ret, core.params, core.ret
        ));
    }
}

fn class(value: &StdValue) -> CoreAbi {
    if *value == StdValue::F64 {
        CoreAbi::F64
    } else {
        CoreAbi::I64
    }
}

/// Whether the runtime value `actual` is a value of the declared type.
fn same_value(declared: &Ty, actual: &StdValue) -> bool {
    match (declared, actual) {
        (Ty::Unit, StdValue::Unit)
        | (Ty::Bool, StdValue::Bool)
        | (Ty::U8, StdValue::U8)
        | (Ty::I64, StdValue::I64)
        | (Ty::F64, StdValue::F64)
        | (Ty::Str, StdValue::Str) => true,
        (Ty::List(declared), StdValue::List(actual))
        | (Ty::Optional(declared), StdValue::Optional(actual)) => same_value(declared, actual),
        (Ty::Result { ok, err }, StdValue::Result(actual_ok, actual_err)) => {
            same_value(ok, actual_ok) && same_value(err, actual_err)
        }
        (Ty::Tuple(declared), StdValue::Tuple(actual)) => {
            declared.len() == actual.len()
                && declared.iter().zip(*actual).all(|(d, a)| same_value(d, a))
        }
        (Ty::Named { name, args }, StdValue::Element) => args.is_empty() && name == "T",
        (Ty::Named { name, .. }, StdValue::Record(layout)) => name == layout.name,
        (Ty::Named { name, .. }, StdValue::Handle(actual, _) | StdValue::Nanos(actual)) => {
            name == actual
        }
        _ => false,
    }
}

fn check_wasi(
    binding: &Binding,
    params: &[Ty],
    ret: &Ty,
    implementations: &Implementations,
    found: &mut Vec<String>,
) {
    let name = binding.name;
    let operation = (implementations.wasi)(name);
    if let (Implementation::Runtime(_), true, None) = (binding.native, binding.wasi, operation) {
        found.push(format!("'{name}' has no WASI operation"));
    }
    let Some(operation) = operation else {
        return;
    };
    if !binding.wasi {
        found.push(format!(
            "'{name}' has a WASI operation but is marked native only"
        ));
    }
    let strings = params.iter().take_while(|ty| **ty == Ty::Str).count();
    let mut rest = &params[strings..];
    let bytes = matches!(rest, [Ty::List(item), ..] if **item == Ty::U8);
    if bytes {
        rest = &rest[1..];
    }
    let word = |ty: &Ty| {
        matches!(ty, Ty::I64 | Ty::Bool)
            || ty.named_type_name().and_then(table::builtin_kind) == Some(BuiltinKind::Word)
    };
    if operation.strings != strings
        || operation.byte_argument != bytes
        || rest.len() > 1
        || !rest.iter().all(word)
    {
        found.push(format!(
            "the WASI operation of '{name}' takes other arguments than {params:?}"
        ));
    }
    let same = |ty: &Ty, value: Value| match value {
        Value::Word => *ty == Ty::Unit || word(ty),
        Value::String => *ty == Ty::Str,
        Value::Strings => matches!(ty, Ty::List(item) if **item == Ty::Str),
        Value::Bytes => matches!(ty, Ty::List(item) if **item == Ty::U8),
        Value::OptionalWord => matches!(ty, Ty::Optional(item) if word(item)),
        Value::OptionalString => matches!(ty, Ty::Optional(item) if **item == Ty::Str),
        Value::Url => ty.named_type_name() == Some("std.url.Url"),
        Value::IoError => ty.named_type_name() == Some("std.io.IoError"),
    };
    let matches = match (operation.ret, ret) {
        (Return::Plain(value), ty) => same(ty, value),
        (Return::Result(value), Ty::Result { ok, err }) => same(ok, value) && **err == Ty::Str,
        (Return::IoResult, Ty::Result { ok, err }) => {
            same(ok, Value::OptionalString) && same(err, Value::IoError)
        }
        _ => false,
    };
    if !matches {
        found.push(format!(
            "'{name}' returns '{ret}', but its WASI operation returns {:?}",
            operation.ret
        ));
    }
}

/// A program can release every value that an implementation returns.
fn check_release(
    binding: &Binding,
    params: &[Ty],
    ret: &Ty,
    structs: &[HirStruct],
    found: &mut Vec<String>,
) {
    let planner = ReleasePlanner::from_defs(structs, &[]);
    let concrete = ["T", "U", "A", "B"]
        .iter()
        .map(|name| ((*name).to_string(), Ty::F64))
        .collect();
    for ty in params.iter().chain([ret]) {
        let ty = ty.substitute(&concrete);
        // A closure of `std.par` is part of the kernel and is not a value there.
        if matches!(ty, Ty::Fn { .. } | Ty::Unit) {
            continue;
        }
        if let Err(problem) = planner.plan(&ty) {
            found.push(format!(
                "'{}' uses '{ty}', which has no release plan: {}",
                binding.name, problem.reason
            ));
        }
    }
}

fn check_records(
    catalog: &Catalog,
    structs: &[HirStruct],
    implementations: &Implementations,
    found: &mut Vec<String>,
) {
    let mut names: Vec<&str> = implementations.records.iter().map(|r| r.name).collect();
    let mut expected = table::RUNTIME_RECORDS.to_vec();
    names.sort_unstable();
    expected.sort_unstable();
    if names != expected {
        found.push(format!(
            "the runtime builds {names:?}, but the compiler expects {expected:?}"
        ));
    }
    let layouts = ValueLayouts::new(structs);
    for record in &implementations.records {
        let Some(declared) = catalog.std_type(record.name) else {
            continue;
        };
        let ty = Ty::Named {
            name: record.name.to_string(),
            args: Vec::new(),
        };
        let layout = match layouts.record_layout(&ty) {
            Ok(layout) => layout,
            Err(error) => {
                found.push(format!("'{}' has no layout: {error}", record.name));
                continue;
            }
        };
        let fields = &declared.def.fields;
        let same_fields = fields.len() == record.fields.len()
            && fields
                .iter()
                .zip(record.fields)
                .zip(&layout.field_offsets)
                .all(|((field, (name, value, offset)), declared_offset)| {
                    field.name == *name && same_value(&field.ty, value) && offset == declared_offset
                });
        if !same_fields || (layout.size, layout.align) != (record.size, record.align) {
            let fields: Vec<String> = fields
                .iter()
                .zip(&layout.field_offsets)
                .map(|(field, offset)| format!("{offset}: {}: {}", field.name, field.ty))
                .collect();
            found.push(format!(
                "'{}' is declared as {fields:?} (size {}, align {}), but the runtime builds {:?} (size {}, align {})",
                record.name, layout.size, layout.align, record.fields, record.size, record.align
            ));
        }
    }
    if let Some(url) = catalog.std_type("std.url.Url") {
        let same = |ty: &Ty, value: Value| match (ty, value) {
            (Ty::Str, Value::String) => true,
            (Ty::Optional(item), Value::OptionalString) => **item == Ty::Str,
            (Ty::Optional(item), Value::OptionalWord) => **item == Ty::I64,
            _ => false,
        };
        let fields = &url.def.fields;
        if fields.len() != wasm_system::URL_FIELDS.len()
            || !fields
                .iter()
                .zip(wasm_system::URL_FIELDS)
                .all(|(field, value)| same(&field.ty, *value))
        {
            found.push(format!(
                "a WASI component builds 'std.url.Url' from {:?}, which are not its fields",
                wasm_system::URL_FIELDS
            ));
        }
    }
}

/// Each built-in type has a representation, rules for copies and releases, and properties that
/// its implementation can read.
fn check_types(catalog: &Catalog, found: &mut Vec<String>) {
    let layouts = ValueLayouts::new(&[]);
    let planner = ReleasePlanner::from_defs(&[], &[]);
    for binding in table::TYPE_BINDINGS {
        let Some(declared) = catalog.std_type(binding.name) else {
            continue;
        };
        let params = &declared.def.generic_params;
        let ty = Ty::Named {
            name: binding.name.to_string(),
            args: params.iter().map(|_| Ty::F32).collect(),
        };
        let plan = match planner.plan(&ty) {
            Ok(plan) => plan,
            Err(problem) => {
                found.push(format!("'{}' has no release plan: {}", ty, problem.reason));
                continue;
            }
        };
        let inline = matches!(binding.kind, BuiltinKind::Word | BuiltinKind::PoolId);
        if plan.is_trivial() != inline || avocet_hir::needs_rc(&ty) == inline {
            found.push(format!(
                "'{ty}' is copied and released by other rules than {:?}",
                binding.kind
            ));
        }
        let size = match binding.kind {
            BuiltinKind::PoolId => 16,
            _ => 8,
        };
        match layouts.memory_layout(&ty) {
            Ok(layout) if layout.size == size => {}
            Ok(layout) => found.push(format!("'{ty}' takes {} bytes, not {size}", layout.size)),
            Err(error) => found.push(format!("'{ty}' has no layout: {error}")),
        }
        for (field, property) in binding.fields {
            let has_method = catalog
                .receivers()
                .iter()
                .filter(|r| r.name == binding.name)
                .flat_map(|r| &r.methods)
                .any(|m| m.name == *field && m.has_self && m.params.is_empty());
            if *property == Property::Method && !has_method {
                found.push(format!("'{ty}.{field}' reads a method that does not exist"));
            }
        }
    }
}

#[cfg(test)]
mod tests;
