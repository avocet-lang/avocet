//! `std.fs` / `std.path` / `std.time` native CFG code generation (Week 50), shared by JIT and AOT.
//!
//! File and path functions call `avocet_rt::sys` through `CORE_FNS`; the runtime returns ready
//! `Result<T, str>` / `str?` boxes. `std.time.Duration` and `Instant` are plain `i64`
//! nanosecond counts, so constructors, conversions and `Instant` arithmetic are inline
//! integer instructions; only the clock, `sleep` and `to_str` call the runtime.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{FuncRef, InstBuilder, Value, types};
use cranelift_frontend::FunctionBuilder;

use super::jit_ownership::SysOp;

const NANOS_PER_SEC: i64 = 1_000_000_000;

/// The native CFG lowering of `op` on `vals`. `runtime` is the imported function of
/// [`SysOp::symbol`].
pub(super) fn emit_sys_op(
    builder: &mut FunctionBuilder<'_>,
    op: SysOp,
    vals: &[Value],
    runtime: Option<FuncRef>,
) -> Result<Value, String> {
    let call = |builder: &mut FunctionBuilder<'_>, args: &[Value]| {
        let function = runtime.ok_or_else(|| format!("{op:?} has no runtime function"))?;
        let call = builder.ins().call(function, args);
        Ok::<Value, String>(builder.inst_results(call)[0])
    };
    Ok(match op {
        SysOp::Core(_) => call(builder, vals)?,
        SysOp::CoreUnit(_) => {
            let function = runtime.ok_or_else(|| format!("{op:?} has no runtime function"))?;
            builder.ins().call(function, vals);
            builder.ins().iconst(types::I64, 0)
        }
        SysOp::Sleep => {
            call(builder, vals)?;
            builder.ins().iconst(types::I64, 0)
        }
        SysOp::Scale(unit) => builder.ins().imul_imm(vals[0], unit),
        SysOp::SecsF64 => {
            let scale = builder.ins().f64const(NANOS_PER_SEC as f64);
            let ns = builder.ins().fmul(vals[0], scale);
            builder.ins().fcvt_to_sint_sat(types::I64, ns)
        }
        SysOp::Div(1) => vals[0],
        SysOp::Div(unit) => builder.ins().sdiv_imm(vals[0], unit),
        SysOp::AsSecsF64 => {
            let f = builder.ins().fcvt_from_sint(types::F64, vals[0]);
            let scale = builder.ins().f64const(NANOS_PER_SEC as f64);
            builder.ins().fdiv(f, scale)
        }
        SysOp::Mul => builder.ins().imul(vals[0], vals[1]),
        SysOp::DivBy => builder.ins().sdiv(vals[0], vals[1]),
        SysOp::Abs => {
            let neg = builder.ins().ineg(vals[0]);
            let is_neg = builder.ins().icmp_imm(IntCC::SignedLessThan, vals[0], 0);
            builder.ins().select(is_neg, neg, vals[0])
        }
        SysOp::Elapsed => {
            let now = call(builder, &[])?;
            builder.ins().isub(now, vals[0])
        }
        SysOp::Since => builder.ins().isub(vals[0], vals[1]),
        SysOp::Plus => builder.ins().iadd(vals[0], vals[1]),
    })
}
