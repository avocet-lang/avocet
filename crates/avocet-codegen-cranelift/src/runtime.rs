use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Mutex;

use avocet_diag::{
    ByteSpan, ContextSymbol, Diagnostic, SourceFile, build_assertion_violation,
    build_builtin_postcondition_violation, build_builtin_precondition_violation,
    build_callback_released, build_division_by_zero, build_integer_overflow,
    build_invalid_clamp_bounds, build_invalid_shift_count, build_invariant_violation,
    build_pool_identity_exhausted, build_postcondition_violation, build_precondition_violation,
};
use avocet_mir::MirContract;

/// A failed check with everything its diagnostic needs from the run. The thread that fails
/// records it as one value, so it can be reported after other tests or by another thread.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Trap {
    id: u32,
    call_site: TrapCallSite,
    operands: TrapOperands,
}

/// How a JIT trap identified its calling site.
#[derive(Clone, Copy, Debug)]
enum TrapCallSite {
    /// Legacy JIT user-function call-site index recorded via `CURRENT_CALL_SITE`.
    Legacy(Option<u32>),
    /// Hidden `$call_site` MIR identifier passed into a `std` body (`0` = unknown).
    Mir(u32),
}

/// The values that a check compared, for the traps whose diagnostics name them.
#[derive(Clone, Copy, Debug)]
enum TrapOperands {
    None,
    ListBounds(ListBounds),
    Shift { count: i64, type_code: i64 },
    Clamp { lo: i64, hi: i64, type_code: i64 },
}

#[derive(Clone, Copy, Debug)]
struct ListBounds {
    index: i64,
    len: i64,
    line: u32,
    col: u32,
}

impl TrapOperands {
    /// Takes what this thread recorded immediately before a trap.
    fn take_recorded() -> Self {
        let bounds = LIST_BOUNDS.take();
        let shift = avocet_rt::aot::take_shift_context();
        let clamp = avocet_rt::aot::take_clamp_context();
        if let Some(bounds) = bounds {
            Self::ListBounds(bounds)
        } else if let Some((count, _, type_code, _)) = shift {
            Self::Shift { count, type_code }
        } else if let Some((lo, hi, type_code)) = clamp {
            Self::Clamp { lo, hi, type_code }
        } else {
            Self::None
        }
    }
}

thread_local! {
    /// The first contract, assertion or runtime check that failed in a test run.
    static ACTIVE_TRAP: Cell<Option<Trap>> = const { Cell::new(None) };
    /// The operands of a list bounds check that failed, until `avocet_rt_trap` takes them.
    static LIST_BOUNDS: Cell<Option<ListBounds>> = const { Cell::new(None) };
    /// Tracks the active call-site ID immediately prior to a user function call.
    static CURRENT_CALL_SITE: Cell<i32> = const { Cell::new(-1) };
}

/// The traps of tasks. The runtime passes one word from the worker to the threads that wait for
/// the task, and it can pass the same word twice (`await`, then the end of the scope).
struct TaskTraps {
    runs: usize,
    traps: Vec<Trap>,
}

static TASK_TRAPS: Mutex<TaskTraps> = Mutex::new(TaskTraps {
    runs: 0,
    traps: Vec::new(),
});

/// Keeps the traps of tasks while tests run. A test joins its tasks, so none is needed after the
/// last run ends.
pub(crate) struct TaskTrapScope;

impl TaskTrapScope {
    pub(crate) fn enter() -> Self {
        TASK_TRAPS.lock().unwrap().runs += 1;
        Self
    }
}

impl Drop for TaskTrapScope {
    fn drop(&mut self) {
        let mut tasks = TASK_TRAPS.lock().unwrap();
        tasks.runs -= 1;
        if tasks.runs == 0 {
            tasks.traps = Vec::new();
        }
    }
}

// The JIT unwinds to its caller via avocet_rt_trap instead of exiting the host.
pub(crate) extern "C" fn jit_list_bounds(index: i64, len: i64, line: u32, col: u32) {
    LIST_BOUNDS.set(Some(ListBounds {
        index,
        len,
        line,
        col,
    }));
}

pub(crate) fn clear_trap_state() {
    let _ = TrapOperands::take_recorded();
    ACTIVE_TRAP.set(None);
    CURRENT_CALL_SITE.set(-1);
}

pub(crate) fn take_trap() -> Option<Trap> {
    ACTIVE_TRAP.take()
}

/// Called from JIT-compiled code just before invoking a user function. Returns the previous
/// call site.
pub(crate) extern "C" fn avocet_rt_set_call_site(call_site_id: i64) -> i64 {
    i64::from(CURRENT_CALL_SITE.replace(call_site_id as i32))
}

/// Called from JIT-compiled code when a `requires`, `ensures`, `assert` or runtime check fails.
pub(crate) extern "C" fn avocet_rt_trap(trap_id: i64) {
    // Taken also when an earlier trap is reported: they must not stay for a later one.
    let operands = TrapOperands::take_recorded();
    if avocet_rt_has_trap() == 0 {
        ACTIVE_TRAP.set(Some(Trap {
            id: trap_id as u32,
            call_site: TrapCallSite::Legacy(u32::try_from(CURRENT_CALL_SITE.get()).ok()),
            operands,
        }));
    }
}

/// Called from JIT-compiled `std` body code with its hidden `$call_site` identifier.
/// Does not read `CURRENT_CALL_SITE`.
pub(crate) extern "C" fn avocet_rt_trap_at(trap_id: i64, call_site: i64) {
    let operands = TrapOperands::take_recorded();
    if avocet_rt_has_trap() == 0 {
        ACTIVE_TRAP.set(Some(Trap {
            id: trap_id as u32,
            call_site: TrapCallSite::Mir(u32::try_from(call_site).unwrap_or(0)),
            operands,
        }));
    }
}

/// Called from JIT-compiled code after a user function call to unwind cleanly on trap.
pub(crate) extern "C" fn avocet_rt_has_trap() -> i64 {
    ACTIVE_TRAP.with(|cell| i64::from(cell.get().is_some()))
}

/// Ends the trap of a task on its worker. Returns zero without one, or the word that
/// `restore_task_trap` accepts.
pub(crate) extern "C" fn take_task_trap() -> u64 {
    take_trap().map_or(0, |trap| {
        let mut tasks = TASK_TRAPS.lock().unwrap();
        tasks.traps.push(trap);
        tasks.traps.len() as u64
    })
}

/// Continues the trap of a task on the thread that waited for it.
pub(crate) extern "C" fn restore_task_trap(word: u64) {
    if word != 0 && avocet_rt_has_trap() == 0 {
        ACTIVE_TRAP.set(Some(TASK_TRAPS.lock().unwrap().traps[word as usize - 1]));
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
    /// An `ensures` of a built-in function; `span` covers the call.
    BuiltinPostcondition {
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

impl TrapEntry {
    /// The span of a trap of RFC-0022: `E3020`, `E3021`, `E3024` or `E3025`.
    fn numeric_span(&self) -> Option<ByteSpan> {
        match self {
            Self::DivisionByZero { span }
            | Self::IntegerOverflow { span, .. }
            | Self::InvalidShiftCount { span, .. }
            | Self::InvalidClampBounds { span, .. } => Some(*span),
            _ => None,
        }
    }

    /// Source span of any trap in its defining module (`None` only for `ListBounds`, whose
    /// line/col arrive as direct call arguments).
    fn source_span(&self) -> Option<ByteSpan> {
        match self {
            Self::Precondition { contract_span, .. }
            | Self::Postcondition { contract_span, .. } => Some(contract_span.span),
            Self::BuiltinPrecondition { span, .. }
            | Self::BuiltinPostcondition { span, .. }
            | Self::DivisionByZero { span }
            | Self::CallbackReleased { span }
            | Self::IntegerOverflow { span, .. }
            | Self::InvalidShiftCount { span, .. }
            | Self::InvalidClampBounds { span, .. }
            | Self::PoolIdentityExhausted { span, .. } => Some(*span),
            Self::Assertion { assert_span, .. } => Some(*assert_span),
            Self::Invariant { site_span, .. } => Some(*site_span),
            Self::ListBounds => None,
        }
    }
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
    /// MIR `$call_site` identifiers (`(module_number << 20) | local_id`) to `(module_idx, span)`.
    mir_call_sites: HashMap<u32, (usize, ByteSpan)>,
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
            TrapEntry::Postcondition { .. } | TrapEntry::BuiltinPostcondition { .. } => {
                AotTrapKind::Postcondition.with_id(id)
            }
            TrapEntry::CallbackReleased { .. } => AotTrapKind::CallbackReleased.with_id(id),
            _ => i64::from(id),
        }
    }

    /// Where each trap of this table is, if it is a numeric one, by its number.
    pub(crate) fn numeric_spans(&self) -> impl Iterator<Item = Option<ByteSpan>> {
        self.traps.iter().map(TrapEntry::numeric_span)
    }

    /// Source span of every trap registered in this table, indexed by trap number.
    pub(crate) fn all_spans(&self) -> impl Iterator<Item = Option<ByteSpan>> {
        self.traps.iter().map(TrapEntry::source_span)
    }

    /// Whether `operand` is the [`Self::aot_operand`] of a numeric trap of this table.
    pub(crate) fn is_numeric_operand(&self, operand: i64) -> bool {
        let id = operand as u32;
        let trap = self.traps.get(id as usize);
        trap.and_then(TrapEntry::numeric_span).is_some() && self.aot_operand(id) == operand
    }

    /// Whether `operand` is the [`Self::aot_operand`] of a `Precondition` trap of this table.
    pub(crate) fn is_precondition_operand(&self, operand: i64) -> bool {
        let id = operand as u32;
        matches!(
            self.traps.get(id as usize),
            Some(TrapEntry::Precondition { .. } | TrapEntry::BuiltinPrecondition { .. })
        ) && self.aot_operand(id) == operand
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

    pub(crate) fn register_mir_call_sites(
        &mut self,
        module_idx: usize,
        sites: &[avocet_mir::call_site::CallSite],
    ) {
        for site in sites {
            if site.id != 0 {
                self.mir_call_sites.insert(site.id, (module_idx, site.span));
            }
        }
    }

    fn resolve_call_site<'a>(
        &self,
        sources: &[&'a SourceFile],
        call_site: TrapCallSite,
    ) -> Option<(&'a SourceFile, ByteSpan)> {
        match call_site {
            TrapCallSite::Legacy(id) => {
                let id = id? as usize;
                let span = *self.call_sites.get(id)?;
                let module = *self.call_site_modules.get(id)?;
                Some((*sources.get(module)?, span))
            }
            TrapCallSite::Mir(id) => {
                if id == 0 {
                    return None;
                }
                let &(module, span) = self.mir_call_sites.get(&id)?;
                Some((*sources.get(module)?, span))
            }
        }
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

    pub(crate) fn register_builtin_postcondition(
        &mut self,
        fn_name: String,
        condition: String,
        span: ByteSpan,
    ) -> u32 {
        let id = self.traps.len() as u32;
        self.traps.push(TrapEntry::BuiltinPostcondition {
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
        trap: Trap,
    ) -> Diagnostic {
        let mut diag = match &self.traps[trap.id as usize] {
            TrapEntry::ListBounds => {
                use avocet_diag::{ErrorCode, SpanRole};
                let mut message = String::from("index_out_of_bounds");
                let mut span = None;
                if let TrapOperands::ListBounds(ListBounds {
                    index,
                    len,
                    line,
                    col,
                }) = trap.operands
                {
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
                let call = self.resolve_call_site(sources, trap.call_site);
                return build_precondition_violation(
                    call.map_or(source, |(source, _)| source),
                    fn_name,
                    contract_text,
                    contract_span.source_in(sources),
                    call.map(|(_, span)| span),
                    callee_symbol.clone(),
                );
            }
            TrapEntry::BuiltinPrecondition {
                fn_name,
                condition,
                span,
            } => build_builtin_precondition_violation(source, fn_name, condition, *span),
            TrapEntry::BuiltinPostcondition {
                fn_name,
                condition,
                span,
            } => build_builtin_postcondition_violation(source, fn_name, condition, *span),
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
                let count = match trap.operands {
                    TrapOperands::Shift { count, type_code } => match type_code {
                        5 => (count as u8).to_string(),
                        6 => (count as u16).to_string(),
                        7 => (count as u32).to_string(),
                        8 => (count as u64).to_string(),
                        _ => count.to_string(),
                    },
                    _ => "unknown".to_string(),
                };
                build_invalid_shift_count(source, *span, value_ty, *width, count_ty, &count)
            }
            TrapEntry::InvalidClampBounds { span, ty } => {
                let (lo, hi) = match trap.operands {
                    TrapOperands::Clamp { lo, hi, type_code } => {
                        format_clamp_values(lo, hi, type_code)
                    }
                    _ => ("unknown".to_string(), "unknown".to_string()),
                };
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
        };
        if matches!(trap.call_site, TrapCallSite::Mir(_))
            && let Some((caller_source, caller_span)) =
                self.resolve_call_site(sources, trap.call_site)
        {
            diag.spans.push(caller_source.diagnostic_span(
                caller_span,
                avocet_diag::SpanRole::Secondary,
                Some("called from here".to_string()),
                false,
            ));
        }
        diag
    }

    pub(crate) fn to_diagnostic(&self, source: &SourceFile, trap: Trap) -> Diagnostic {
        self.to_diagnostic_in(source, &[source], trap)
    }

    pub(crate) fn to_diagnostic_multi(&self, sources: &[&SourceFile], trap: Trap) -> Diagnostic {
        let trap_mod = self
            .trap_modules
            .get(trap.id as usize)
            .copied()
            .unwrap_or(0);
        let source = sources[trap_mod.min(sources.len().saturating_sub(1))];
        self.to_diagnostic_in(source, sources, trap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use avocet_diag::SpanRole;

    #[test]
    fn precondition_uses_the_call_sites_own_module() {
        let definition = SourceFile::new("std.par.avo", "requires left == right\n");
        let caller = SourceFile::new("main.avo", "\n    par.dot_f64(a, b)\n");
        let mut table = TrapTable::default();
        table.traps.push(TrapEntry::Precondition {
            fn_name: "dot_f64".into(),
            contract_text: "requires left == right".into(),
            contract_span: ClauseSpan {
                module: Some(0),
                span: ByteSpan::new(0, 22),
            },
            callee_symbol: ContextSymbol {
                name: "dot_f64".into(),
                signature: String::new(),
                contracts: Vec::new(),
            },
        });
        table.trap_modules.push(0);
        table.set_current_module(1);
        let call_site = table.register_call_site(ByteSpan::new(5, 22));
        let trap = Trap {
            id: 0,
            call_site: TrapCallSite::Legacy(Some(call_site)),
            operands: TrapOperands::None,
        };

        let diag = table.to_diagnostic_multi(&[&definition, &caller], trap);
        assert_eq!(diag.spans.len(), 2);
        assert_eq!(diag.spans[0].role, SpanRole::Primary);
        assert_eq!(
            (
                &*diag.spans[0].file,
                diag.spans[0].line,
                diag.spans[0].col_start
            ),
            ("main.avo", 2, 5)
        );
        assert_eq!(diag.spans[1].role, SpanRole::Secondary);
        assert_eq!(&diag.spans[1].file, "std.par.avo");
        assert_eq!(&diag.patches[0].edits[0].file, "main.avo");

        // A missing source must not turn the span into a position in the definition.
        let diag = table.to_diagnostic_multi(&[&definition], trap);
        assert_eq!(diag.spans.len(), 1);
        assert_eq!(diag.spans[0].role, SpanRole::Primary);
        assert_eq!(&diag.spans[0].file, "std.par.avo");
        assert!(diag.patches.is_empty());
    }

    #[test]
    fn mir_precondition_uses_mir_call_site_and_ignores_current_call_site() {
        let definition = SourceFile::new("stdlib/std/par.avo", "requires a.len == b.len\n");
        let caller = SourceFile::new("case.avo", "\n    par.dot_f64(a, b)\n");
        let decoy = SourceFile::new("decoy.avo", "other()\n");
        let mut table = TrapTable::default();
        table.traps.push(TrapEntry::Precondition {
            fn_name: "dot_f64".into(),
            contract_text: "requires a.len == b.len".into(),
            contract_span: ClauseSpan {
                module: Some(0),
                span: ByteSpan::new(0, 23),
            },
            callee_symbol: ContextSymbol {
                name: "dot_f64".into(),
                signature: String::new(),
                contracts: Vec::new(),
            },
        });
        table.trap_modules.push(0);
        // Register a decoy legacy call site in module 2 and set CURRENT_CALL_SITE to it.
        table.set_current_module(2);
        let decoy_legacy = table.register_call_site(ByteSpan::new(0, 7));
        let mir_site_id = (2u32 << 20) | 1;
        table.register_mir_call_sites(
            1,
            &[avocet_mir::call_site::CallSite {
                id: mir_site_id,
                module: "case".into(),
                span: ByteSpan::new(5, 22),
            }],
        );

        clear_trap_state();
        avocet_rt_set_call_site(i64::from(decoy_legacy));
        avocet_rt_trap_at(0, i64::from(mir_site_id));
        let trap = take_trap().expect("recorded trap");

        let diag = table.to_diagnostic_multi(&[&definition, &caller, &decoy], trap);
        assert_eq!(diag.spans.len(), 2);
        assert_eq!(diag.spans[0].role, SpanRole::Primary);
        assert_eq!(
            (
                &*diag.spans[0].file,
                diag.spans[0].line,
                diag.spans[0].col_start
            ),
            ("case.avo", 2, 5)
        );
        assert_eq!(diag.spans[1].role, SpanRole::Secondary);
        assert_eq!(&diag.spans[1].file, "stdlib/std/par.avo");

        // Site ID 0 or an unregistered ID must omit the caller location.
        for unknown in [0u32, (9u32 << 20) | 42] {
            let unknown_trap = Trap {
                id: 0,
                call_site: TrapCallSite::Mir(unknown),
                operands: TrapOperands::None,
            };
            let diag = table.to_diagnostic_multi(&[&definition, &caller, &decoy], unknown_trap);
            assert_eq!(diag.spans.len(), 1);
            assert_eq!(diag.spans[0].role, SpanRole::Primary);
            assert_eq!(&diag.spans[0].file, "stdlib/std/par.avo");
            assert!(diag.patches.is_empty());
        }
    }

    #[test]
    fn mir_postcondition_and_internal_traps_keep_primary_and_add_caller_secondary() {
        let std_src = SourceFile::new(
            "stdlib/std/example.avo",
            "fn f(x: i64) -> i64\n    ensures result > 0\n{ return x + 1 }\n",
        );
        let caller = SourceFile::new("main.avo", "\n    example.f(x)\n");
        let mut table = TrapTable::default();
        table.traps.push(TrapEntry::Postcondition {
            fn_name: "f".into(),
            contract_text: "ensures result > 0".into(),
            contract_span: ClauseSpan {
                module: Some(0),
                span: ByteSpan::new(24, 42),
            },
            fn_span: ByteSpan::new(0, 19),
            fn_symbol: ContextSymbol {
                name: "f".into(),
                signature: String::new(),
                contracts: Vec::new(),
            },
        });
        table.trap_modules.push(0);
        let post_id = 0;
        let ovf_id = table.register_integer_overflow(ByteSpan::new(52, 57), "i64".into());
        let mir_site_id = (2u32 << 20) | 3;
        table.register_mir_call_sites(
            1,
            &[avocet_mir::call_site::CallSite {
                id: mir_site_id,
                module: "main".into(),
                span: ByteSpan::new(5, 17),
            }],
        );
        table.set_current_module(1);
        let legacy_site = table.register_call_site(ByteSpan::new(5, 17));

        // ensures violation with MIR site: keeps std primary and appends caller secondary.
        let post_diag = table.to_diagnostic_multi(
            &[&std_src, &caller],
            Trap {
                id: post_id,
                call_site: TrapCallSite::Mir(mir_site_id),
                operands: TrapOperands::None,
            },
        );
        assert_eq!(post_diag.spans[0].role, SpanRole::Primary);
        assert_eq!(&post_diag.spans[0].file, "stdlib/std/example.avo");
        let last = post_diag.spans.last().unwrap();
        assert_eq!(last.role, SpanRole::Secondary);
        assert_eq!((&*last.file, last.line, last.col_start), ("main.avo", 2, 5));
        assert_eq!(last.label.as_deref(), Some("called from here"));

        // Internal overflow trap with MIR site: keeps std primary and appends caller secondary.
        let ovf_diag = table.to_diagnostic_multi(
            &[&std_src, &caller],
            Trap {
                id: ovf_id,
                call_site: TrapCallSite::Mir(mir_site_id),
                operands: TrapOperands::None,
            },
        );
        assert_eq!(ovf_diag.spans.len(), 2);
        assert_eq!(ovf_diag.spans[0].role, SpanRole::Primary);
        assert_eq!(&ovf_diag.spans[0].file, "stdlib/std/example.avo");
        assert_eq!(ovf_diag.spans[1].role, SpanRole::Secondary);
        assert_eq!(
            (
                &*ovf_diag.spans[1].file,
                ovf_diag.spans[1].line,
                ovf_diag.spans[1].col_start
            ),
            ("main.avo", 2, 5)
        );

        // Site ID 0 omits the secondary caller span.
        let ovf_zero = table.to_diagnostic_multi(
            &[&std_src, &caller],
            Trap {
                id: ovf_id,
                call_site: TrapCallSite::Mir(0),
                operands: TrapOperands::None,
            },
        );
        assert_eq!(ovf_zero.spans.len(), 1);

        // Legacy traps without $call_site keep their existing format unchanged.
        let ovf_legacy = table.to_diagnostic_multi(
            &[&std_src, &caller],
            Trap {
                id: ovf_id,
                call_site: TrapCallSite::Legacy(Some(legacy_site)),
                operands: TrapOperands::None,
            },
        );
        assert_eq!(ovf_legacy.spans.len(), 1);
    }
}
