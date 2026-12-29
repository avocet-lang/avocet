use std::cell::Cell;

use avocet_diag::{
    ByteSpan, ContextSymbol, Diagnostic, SourceFile, build_assertion_violation,
    build_builtin_precondition_violation, build_callback_released, build_division_by_zero,
    build_integer_overflow, build_invalid_clamp_bounds, build_invalid_shift_count,
    build_invariant_violation, build_pool_identity_exhausted, build_postcondition_violation,
    build_precondition_violation,
};
use avocet_mir::MirContract;

thread_local! {
    /// Records `(trap_id, call_site_id)` for the first contract/assertion failure in a test run.
    static ACTIVE_TRAP: Cell<Option<(u32, i32)>> = const { Cell::new(None) };
    static BOUNDS: Cell<Option<(i64,i64,u32,u32)>> = const { Cell::new(None) };
    /// Tracks the active call-site ID immediately prior to a user function call.
    static CURRENT_CALL_SITE: Cell<i32> = const { Cell::new(-1) };
}

// The JIT unwinds to its caller via avocet_rt_trap instead of exiting the host.
pub(crate) extern "C" fn jit_list_bounds(index: i64, len: i64, line: u32, col: u32) {
    if avocet_rt_has_trap() == 0 {
        BOUNDS.set(Some((index, len, line, col)));
    }
}

pub(crate) fn clear_trap_state() {
    BOUNDS.set(None);
    ACTIVE_TRAP.with(|cell| cell.set(None));
    CURRENT_CALL_SITE.with(|cell| cell.set(-1));
}

pub(crate) fn take_trap() -> Option<(u32, Option<u32>)> {
    ACTIVE_TRAP.with(|cell| {
        cell.take().map(|(trap_id, call_site)| {
            let cs = if call_site >= 0 {
                Some(call_site as u32)
            } else {
                None
            };
            (trap_id, cs)
        })
    })
}

/// Called from JIT-compiled code just before invoking a user function. Returns the previous
/// call site.
pub(crate) extern "C" fn avocet_rt_set_call_site(call_site_id: i64) -> i64 {
    i64::from(CURRENT_CALL_SITE.replace(call_site_id as i32))
}

/// Called from JIT-compiled code when a `requires`, `ensures`, or `assert` fails.
pub(crate) extern "C" fn avocet_rt_trap(trap_id: i64) {
    ACTIVE_TRAP.with(|cell| {
        if cell.get().is_none() {
            let cs = CURRENT_CALL_SITE.with(Cell::get);
            cell.set(Some((trap_id as u32, cs)));
        }
    });
}

/// Called from JIT-compiled code after a user function call to unwind cleanly on trap.
pub(crate) extern "C" fn avocet_rt_has_trap() -> i64 {
    ACTIVE_TRAP.with(|cell| i64::from(cell.get().is_some()))
}

pub(crate) extern "C" fn take_task_trap() -> u64 {
    ACTIVE_TRAP.with(|cell| {
        cell.take().map_or(0, |(trap, site)| {
            ((u64::from(trap) + 1) << 32) | u64::from(site as u32)
        })
    })
}

pub(crate) extern "C" fn restore_task_trap(word: u64) {
    if word != 0 {
        ACTIVE_TRAP.with(|cell| {
            if cell.get().is_none() {
                cell.set(Some((((word >> 32) - 1) as u32, word as i32)));
            }
        });
    }
}

#[derive(Clone, Debug)]
pub(crate) enum TrapEntry {
    Precondition {
        fn_name: String,
        contract_text: String,
        contract_span: ClauseSpan,
        callee_symbol: ContextSymbol,
    },
    /// A `requires` of a built-in function, checked at the call; `span` covers the call.
    BuiltinPrecondition {
        fn_name: String,
        condition: String,
        span: ByteSpan,
    },
    Postcondition {
        fn_name: String,
        contract_text: String,
        contract_span: ClauseSpan,
        fn_span: ByteSpan,
        fn_symbol: ContextSymbol,
    },
    Assertion {
        test_name: String,
        assert_span: ByteSpan,
        message: Option<String>,
    },
    /// Integer `/` or `%` (or `/=`) with a zero divisor; `span` covers the divisor.
    DivisionByZero {
        span: ByteSpan,
    },
    /// C called an `ffi.callback(...)` registered at `span` after its release (FFI-8).
    CallbackReleased {
        span: ByteSpan,
    },
    /// Arithmetic on a sized integer type (`u8`, `i32`, …) whose result left its range;
    /// `span` covers the operation.
    IntegerOverflow {
        span: ByteSpan,
        ty: String,
    },
    InvalidShiftCount {
        span: ByteSpan,
        value_ty: String,
        count_ty: String,
        width: u32,
    },
    InvalidClampBounds {
        span: ByteSpan,
        ty: String,
    },
    PoolIdentityExhausted {
        span: ByteSpan,
        kind: &'static str,
        operation: &'static str,
    },
    ListBounds,
    /// A struct `invariant` that was false at a construct, field-assign or method-exit site.
    Invariant {
        type_name: String,
        invariant_text: String,
        invariant_span: ByteSpan,
        /// The module whose source `invariant_span` indexes; `None` when it is not known.
        invariant_module: Option<usize>,
        site_span: ByteSpan,
        phase: String,
    },
}

/// The location of a contract clause. Its module is `None` when its source is not compiled.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClauseSpan {
    module: Option<usize>,
    span: ByteSpan,
}

impl ClauseSpan {
    fn source_in<'a>(self, sources: &[&'a SourceFile]) -> Option<(&'a SourceFile, ByteSpan)> {
        Some((*sources.get(self.module?)?, self.span))
    }
}

#[derive(Default)]
pub(crate) struct TrapTable {
    traps: Vec<TrapEntry>,
    trap_modules: Vec<usize>,
    call_sites: Vec<ByteSpan>,
    call_site_modules: Vec<usize>,
    current_module: usize,
    /// Project module names by index; empty when a single module is compiled.
    module_names: Vec<String>,
}

fn format_clamp_values(lo: i64, hi: i64, type_code: i64) -> (String, String) {
    match type_code {
        1..=4 => (lo.to_string(), hi.to_string()),
        5 => ((lo as u8).to_string(), (hi as u8).to_string()),
        6 => ((lo as u16).to_string(), (hi as u16).to_string()),
        7 => ((lo as u32).to_string(), (hi as u32).to_string()),
        8 => ((lo as u64).to_string(), (hi as u64).to_string()),
        9 => (
            (f32::from_bits(lo as u32)).to_string(),
            (f32::from_bits(hi as u32)).to_string(),
        ),
        10 => (
            f64::from_bits(lo as u64).to_string(),
            f64::from_bits(hi as u64).to_string(),
        ),
        _ => (lo.to_string(), hi.to_string()),
    }
}

impl TrapTable {
    pub(crate) fn aot_operand(&self, id: u32) -> i64 {
        use avocet_rt::aot::AotTrapKind;
        match &self.traps[id as usize] {
            TrapEntry::DivisionByZero { .. } => AotTrapKind::DivisionByZero.with_id(id),
            TrapEntry::IntegerOverflow { .. } => AotTrapKind::IntegerOverflow.with_id(id),
            TrapEntry::InvalidShiftCount { .. } => AotTrapKind::InvalidShiftCount.with_id(id),
            TrapEntry::InvalidClampBounds { .. } => AotTrapKind::InvalidClampBounds.with_id(id),
            TrapEntry::PoolIdentityExhausted { .. } => {
                AotTrapKind::PoolIdentityExhausted.with_id(id)
            }
            TrapEntry::Invariant { .. } => AotTrapKind::Invariant.with_id(id),
            TrapEntry::Precondition { .. } | TrapEntry::BuiltinPrecondition { .. } => {
                AotTrapKind::Precondition.with_id(id)
            }
            TrapEntry::Postcondition { .. } => AotTrapKind::Postcondition.with_id(id),
            TrapEntry::CallbackReleased { .. } => AotTrapKind::CallbackReleased.with_id(id),
            _ => i64::from(id),
        }
    }

    pub(crate) fn for_project(module_names: Vec<String>) -> Self {
        Self {
            module_names,
            ..Self::default()
        }
    }

    /// The module that declares `type_name`: the current one, or the one that qualifies the
    /// name (`lib.Plain`, `lib.Boxed<str>`).
    fn defining_module(&self, type_name: &str) -> Option<usize> {
        let base = type_name.split('<').next().unwrap_or(type_name);
        match base.rsplit_once('.') {
            None => Some(self.current_module),
            Some((module, _)) => self.module_names.iter().position(|name| name == module),
        }
    }

    /// Where `clause` is written. An inherited one can be in the module of its trait.
    fn clause_span(&self, clause: &MirContract) -> ClauseSpan {
        let (module, span) = match &clause.inherited {
            Some(inherited) => (inherited.module.as_deref(), inherited.span),
            None => (None, clause.span),
        };
        ClauseSpan {
            module: match module {
                Some(module) => self.module_names.iter().position(|name| name == module),
                None => Some(self.current_module),
            },
            span,
        }
    }

    pub(crate) fn set_current_module(&mut self, module_idx: usize) {
        self.current_module = module_idx;
    }

    pub(crate) fn register_call_site(&mut self, span: ByteSpan) -> u32 {
        let id = self.call_sites.len() as u32;
        self.call_sites.push(span);
        self.call_site_modules.push(self.current_module);
        id
    }

    pub(crate) fn register_precondition(
        &mut self,
        fn_name: String,
        contract_text: String,
        clause: &MirContract,
        callee_symbol: ContextSymbol,
    ) -> u32 {
        let id = self.traps.len() as u32;
        self.traps.push(TrapEntry::Precondition {
            fn_name,
            contract_text,
            contract_span: self.clause_span(clause),
            callee_symbol,
        });
        self.trap_modules.push(self.current_module);
        id
    }

    pub(crate) fn register_builtin_precondition(
        &mut self,
        fn_name: String,
        condition: String,
        span: ByteSpan,
    ) -> u32 {
        let id = self.traps.len() as u32;
        self.traps.push(TrapEntry::BuiltinPrecondition {
            fn_name,
            condition,
            span,
        });
        self.trap_modules.push(self.current_module);
        id
    }

    pub(crate) fn register_postcondition(
        &mut self,
        fn_name: String,
        contract_text: String,
        clause: &MirContract,
        fn_span: ByteSpan,
        fn_symbol: ContextSymbol,
    ) -> u32 {
        let id = self.traps.len() as u32;
        self.traps.push(TrapEntry::Postcondition {
            fn_name,
            contract_text,
            contract_span: self.clause_span(clause),
            fn_span,
            fn_symbol,
        });
        self.trap_modules.push(self.current_module);
        id
    }

    pub(crate) fn register_assertion(
        &mut self,
        test_name: String,
        assert_span: ByteSpan,
        message: Option<String>,
    ) -> u32 {
        let id = self.traps.len() as u32;
        self.traps.push(TrapEntry::Assertion {
            test_name,
            assert_span,
            message,
        });
        self.trap_modules.push(self.current_module);
        id
    }

    pub(crate) fn register_division_by_zero(&mut self, span: ByteSpan) -> u32 {
        let id = self.traps.len() as u32;
        self.traps.push(TrapEntry::DivisionByZero { span });
        self.trap_modules.push(self.current_module);
        id
    }

    pub(crate) fn register_callback_released(&mut self, span: ByteSpan) -> u32 {
        let id = self.traps.len() as u32;
        self.traps.push(TrapEntry::CallbackReleased { span });
        self.trap_modules.push(self.current_module);
        id
    }

    pub(crate) fn register_list_bounds(&mut self) -> u32 {
        let id = self.traps.len() as u32;
        self.traps.push(TrapEntry::ListBounds);
        self.trap_modules.push(self.current_module);
        id
    }

    pub(crate) fn register_integer_overflow(&mut self, span: ByteSpan, ty: String) -> u32 {
        let id = self.traps.len() as u32;
        self.traps.push(TrapEntry::IntegerOverflow { span, ty });
        self.trap_modules.push(self.current_module);
        id
    }

    pub(crate) fn register_invalid_shift_count(
        &mut self,
        span: ByteSpan,
        value_ty: String,
        count_ty: String,
        width: u32,
    ) -> u32 {
        let id = self.traps.len() as u32;
        self.traps.push(TrapEntry::InvalidShiftCount {
            span,
            value_ty,
            count_ty,
            width,
        });
        self.trap_modules.push(self.current_module);
        id
    }

    pub(crate) fn register_invalid_clamp_bounds(&mut self, span: ByteSpan, ty: String) -> u32 {
        let id = self.traps.len() as u32;
        self.traps.push(TrapEntry::InvalidClampBounds { span, ty });
        self.trap_modules.push(self.current_module);
        id
    }

    pub(crate) fn register_pool_identity_exhausted(
        &mut self,
        span: ByteSpan,
        kind: &'static str,
        operation: &'static str,
    ) -> u32 {
        let id = self.traps.len() as u32;
        self.traps.push(TrapEntry::PoolIdentityExhausted {
            span,
            kind,
            operation,
        });
        self.trap_modules.push(self.current_module);
        id
    }

    pub(crate) fn register_invariant(
        &mut self,
        type_name: String,
        invariant_text: String,
        invariant_span: ByteSpan,
        site_span: ByteSpan,
        phase: String,
    ) -> u32 {
        let id = self.traps.len() as u32;
        let invariant_module = self.defining_module(&type_name);
        self.traps.push(TrapEntry::Invariant {
            type_name,
            invariant_text,
            invariant_span,
            invariant_module,
            site_span,
            phase,
        });
        self.trap_modules.push(self.current_module);
        id
    }

    /// The diagnostic of a trap raised in `source`; `sources` holds every module by index.
    fn to_diagnostic_in(
        &self,
        source: &SourceFile,
        sources: &[&SourceFile],
        trap_id: u32,
        call_site_id: Option<u32>,
    ) -> Diagnostic {
        match &self.traps[trap_id as usize] {
            TrapEntry::ListBounds => {
                use avocet_diag::{ErrorCode, SpanRole};
                let mut message = String::from("index_out_of_bounds");
                let mut span = None;
                if let Some((index, len, line, col)) = BOUNDS.take() {
                    message.push_str(&format!(" (index={index}, len={len})"));
                    span = source.character_span(line as usize, col as usize);
                }
                let mut diag = Diagnostic::builder(ErrorCode::E3023, message);
                if let Some(span) = span {
                    diag =
                        diag.with_span(source.diagnostic_span(span, SpanRole::Primary, None, true));
                }
                diag.build()
            }
            TrapEntry::Precondition {
                fn_name,
                contract_text,
                contract_span,
                callee_symbol,
            } => {
                let call_span =
                    call_site_id.and_then(|id| self.call_sites.get(id as usize).copied());
                build_precondition_violation(
                    source,
                    fn_name,
                    contract_text,
                    contract_span.source_in(sources),
                    call_span,
                    callee_symbol.clone(),
                )
            }
            TrapEntry::BuiltinPrecondition {
                fn_name,
                condition,
                span,
            } => build_builtin_precondition_violation(source, fn_name, condition, *span),
            TrapEntry::Postcondition {
                fn_name,
                contract_text,
                contract_span,
                fn_span,
                fn_symbol,
            } => build_postcondition_violation(
                source,
                fn_name,
                contract_text,
                contract_span.source_in(sources),
                *fn_span,
                fn_symbol.clone(),
            ),
            TrapEntry::Assertion {
                test_name,
                assert_span,
                message,
            } => build_assertion_violation(source, test_name, *assert_span, message.as_deref()),
            TrapEntry::DivisionByZero { span } => build_division_by_zero(source, *span),
            TrapEntry::CallbackReleased { span } => build_callback_released(source, *span),
            TrapEntry::IntegerOverflow { span, ty } => build_integer_overflow(source, *span, ty),
            TrapEntry::InvalidShiftCount {
                span,
                value_ty,
                count_ty,
                width,
            } => {
                let count = avocet_rt::aot::take_shift_context()
                    .map(|(raw, _, code, _)| match code {
                        5..=8 => match code {
                            5 => (raw as u8).to_string(),
                            6 => (raw as u16).to_string(),
                            7 => (raw as u32).to_string(),
                            _ => (raw as u64).to_string(),
                        },
                        _ => raw.to_string(),
                    })
                    .unwrap_or_else(|| "unknown".to_string());
                build_invalid_shift_count(source, *span, value_ty, *width, count_ty, &count)
            }
            TrapEntry::InvalidClampBounds { span, ty } => {
                let (lo_raw, hi_raw, type_code) =
                    avocet_rt::aot::take_clamp_context().unwrap_or((0, 0, 0));
                let (lo, hi) = format_clamp_values(lo_raw, hi_raw, type_code);
                build_invalid_clamp_bounds(source, *span, ty, ty, &lo, ty, &hi)
            }
            TrapEntry::PoolIdentityExhausted {
                span,
                kind,
                operation,
            } => build_pool_identity_exhausted(source, *span, kind, operation),
            TrapEntry::Invariant {
                type_name,
                invariant_text,
                invariant_span,
                invariant_module,
                site_span,
                phase,
            } => build_invariant_violation(
                source,
                type_name,
                invariant_text,
                invariant_module
                    .and_then(|module| sources.get(module))
                    .map(|definition| (*definition, *invariant_span)),
                *site_span,
                phase,
            ),
        }
    }

    pub(crate) fn to_diagnostic(
        &self,
        source: &SourceFile,
        trap_id: u32,
        call_site_id: Option<u32>,
    ) -> Diagnostic {
        self.to_diagnostic_in(source, &[source], trap_id, call_site_id)
    }

    pub(crate) fn to_diagnostic_multi(
        &self,
        sources: &[&SourceFile],
        trap_id: u32,
        call_site_id: Option<u32>,
    ) -> Diagnostic {
        let trap_mod = self
            .trap_modules
            .get(trap_id as usize)
            .copied()
            .unwrap_or(0);
        let source = sources[trap_mod.min(sources.len().saturating_sub(1))];
        let same_mod_call_site = call_site_id.filter(|&id| {
            self.call_site_modules
                .get(id as usize)
                .copied()
                .unwrap_or(usize::MAX)
                == trap_mod
        });
        self.to_diagnostic_in(source, sources, trap_id, same_mod_call_site)
    }
}
