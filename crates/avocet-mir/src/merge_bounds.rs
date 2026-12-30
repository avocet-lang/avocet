//! Proves that the element moves of a merge sort stay inside its work lists (RFC-0013).
//!
//! `sort_by` lowering names the variables of its merge loops, and this module checks on the CFG
//! that they obey the invariants of a merge. The names are only a hint: a relation counts at a
//! loop header when it holds on every path that enters the loop and on every path around it, so
//! a wrong hint or a changed lowering leaves the runtime checks in place.
//!
//! The header of the merge loop keeps `lo <= i <= mid <= j <= hi <= n` and `k = i + j - mid`,
//! and both work lists have `n` elements. The equation is what bounds the right run: once
//! `i == mid`, `k < hi` implies `j < hi`, which no branch of the loop tests.
//!
//! Arithmetic on `i64` traps instead of wrapping, so on every path that continues the values
//! are the mathematical ones.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use avocet_hir::{LocalId, Ty};
use avocet_parser::{AssignOp, BinaryOp, UnaryOp};

use crate::cfg::{
    MirCfgArg, MirCfgBody, MirInst, MirOperand, MirPlace, MirRvalue, MirTerminator, TempId,
};
use crate::control_flow::ControlFlow;

/// The variables of one merge sort, as its lowering names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MergeLocals {
    /// The work lists that the moves write and read.
    pub dst: LocalId,
    pub src: LocalId,
    /// The next position of the merged run. It identifies the sort within its function.
    pub out: LocalId,
    pub len: LocalId,
    pub width: LocalId,
    pub lo: LocalId,
    pub mid: LocalId,
    pub hi: LocalId,
    /// The next unmerged positions of the left and the right run.
    pub left: LocalId,
    pub right: LocalId,
}

impl MergeLocals {
    /// Reads the variables from the operands of a `__list_move` call: the work lists, the
    /// position to write, and the variables after the position to read.
    pub(crate) fn from_operands(
        lists: [&MirPlace; 2],
        out: &MirOperand,
        merge: &[MirCfgArg],
    ) -> Option<Self> {
        let local = |place: &MirPlace| match place {
            MirPlace::Local { id, .. } => Some(*id),
            _ => None,
        };
        let integer = |operand: &MirOperand| match operand {
            MirOperand::Place(place) => local(place),
            _ => None,
        };
        let [len, width, lo, mid, hi, left, right] = merge else {
            return None;
        };
        Some(Self {
            dst: local(lists[0])?,
            src: local(lists[1])?,
            out: integer(out)?,
            len: integer(&len.operand)?,
            width: integer(&width.operand)?,
            lo: integer(&lo.operand)?,
            mid: integer(&mid.operand)?,
            hi: integer(&hi.operand)?,
            left: integer(&left.operand)?,
            right: integer(&right.operand)?,
        })
    }

    fn integers(&self) -> [LocalId; 8] {
        [
            self.len, self.width, self.lo, self.mid, self.hi, self.left, self.right, self.out,
        ]
    }
}

/// Blocks visited per sort before the proof is given up. A sort with a short comparator takes
/// about a hundred.
const MAX_STEPS: usize = 10_000;

/// Inequalities per entailment before it counts as not proven.
const MAX_FACTS: usize = 128;

/// Marks the moves of every sort whose indices are proven to be inside the work lists.
pub(crate) fn mark_moves_in_bounds(body: &mut MirCfgBody, sorts: &[MergeLocals]) {
    for sort in sorts {
        let Some(moves) = Prover::new(body, sort).and_then(Prover::prove) else {
            continue;
        };
        for (block, inst) in moves {
            if let MirInst::ListMove { in_bounds, .. } = &mut body.blocks[block].insts[inst] {
                *in_bounds = true;
            }
        }
    }
}

/// Unknown integers in one [`State`]: the variables of a merge and the lengths of a few lists.
const SYMBOLS: usize = 16;

/// `constant + sum(factors[symbol] * symbol)`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Linear {
    factors: [i64; SYMBOLS],
    constant: i64,
}

impl Linear {
    fn constant(constant: i64) -> Self {
        Self {
            constant,
            ..Self::default()
        }
    }

    fn is_constant(&self) -> bool {
        self.factors == [0; SYMBOLS]
    }

    fn times(mut self, by: i64) -> Option<Self> {
        for factor in &mut self.factors {
            *factor = factor.checked_mul(by)?;
        }
        self.constant = self.constant.checked_mul(by)?;
        Some(self)
    }

    fn plus(mut self, other: Self) -> Option<Self> {
        for (factor, other) in self.factors.iter_mut().zip(other.factors) {
            *factor = factor.checked_add(other)?;
        }
        self.constant = self.constant.checked_add(other.constant)?;
        Some(self)
    }

    fn minus(self, other: Self) -> Option<Self> {
        self.plus(other.times(-1)?)
    }

    fn offset(self, by: i64) -> Option<Self> {
        self.plus(Self::constant(by))
    }

    /// The integer condition `self < 0`, written as `-self - 1 >= 0`.
    fn negated(self) -> Option<Self> {
        Self::constant(-1).minus(self)
    }

    /// Divides `self >= 0` by the common divisor of its factors. The symbols are integers, so
    /// the constant rounds down.
    fn reduced(mut self) -> Self {
        let divisor = self.factors.iter().fold(0, |divisor, factor| {
            let (mut a, mut b) = (divisor, factor.unsigned_abs());
            while b != 0 {
                (a, b) = (b, a % b);
            }
            a
        });
        if let Ok(divisor @ 2..) = i64::try_from(divisor) {
            self.factors
                .iter_mut()
                .for_each(|factor| *factor /= divisor);
            self.constant = self.constant.div_euclid(divisor);
        }
        self
    }
}

/// Whether no integers satisfy `fact >= 0` for every fact (Fourier-Motzkin elimination).
/// `false` also means that the search was given up.
fn is_contradiction(facts: impl IntoIterator<Item = Linear>) -> bool {
    let mut facts: Vec<Linear> = facts.into_iter().map(Linear::reduced).collect();
    loop {
        if facts.iter().any(|f| f.is_constant() && f.constant < 0) {
            return true;
        }
        // The symbol whose elimination adds the fewest facts.
        let next = (0..SYMBOLS)
            .filter_map(|symbol| {
                let lower = facts.iter().filter(|f| f.factors[symbol] > 0).count();
                let upper = facts.iter().filter(|f| f.factors[symbol] < 0).count();
                (lower + upper > 0).then_some((lower * upper, symbol))
            })
            .min();
        let Some((_, symbol)) = next else {
            return false;
        };
        let (with, mut rest): (Vec<Linear>, Vec<Linear>) =
            facts.into_iter().partition(|f| f.factors[symbol] != 0);
        let (lower, upper): (Vec<Linear>, Vec<Linear>) =
            with.into_iter().partition(|f| f.factors[symbol] > 0);
        for low in &lower {
            for up in &upper {
                let combined = up.factors[symbol]
                    .checked_neg()
                    .and_then(|factor| low.times(factor))
                    .zip(up.times(low.factors[symbol]))
                    .and_then(|(low, up)| low.plus(up));
                let Some(combined) = combined else {
                    return false;
                };
                let combined = combined.reduced();
                if !rest.contains(&combined) {
                    rest.push(combined);
                }
            }
        }
        if rest.len() > MAX_FACTS {
            return false;
        }
        facts = rest;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Var {
    Local(usize),
    Temp(TempId),
}

impl From<LocalId> for Var {
    fn from(local: LocalId) -> Self {
        Self::Local(local.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Value {
    Int(Linear),
    Bool(bool),
    /// True exactly when the term is not negative.
    NotNegative(Linear),
    /// A list with this many elements.
    List(Linear),
}

/// What is known at one point of one path. A variable that is missing can hold anything.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct State {
    values: BTreeMap<Var, Value>,
    /// Terms that are not negative.
    facts: BTreeSet<Linear>,
    symbols: usize,
}

impl State {
    fn int(&self, local: LocalId) -> Option<Linear> {
        match self.values.get(&Var::from(local))? {
            Value::Int(value) => Some(*value),
            _ => None,
        }
    }

    fn len(&self, list: LocalId) -> Option<Linear> {
        match self.values.get(&Var::from(list))? {
            Value::List(len) => Some(*len),
            _ => None,
        }
    }

    /// Whether one fact alone implies `term >= 0`.
    fn knows(&self, term: Linear) -> bool {
        self.facts
            .iter()
            .any(|fact| fact.factors == term.factors && fact.constant <= term.constant)
    }

    /// Whether the facts imply `term >= 0`.
    fn proves(&self, term: Option<Linear>) -> bool {
        term.is_some_and(|term| {
            self.knows(term)
                || term.negated().is_some_and(|negated| {
                    is_contradiction(self.facts.iter().copied().chain([negated]))
                })
        })
    }

    fn proves_index(&self, index: Option<Linear>, len: Option<Linear>) -> bool {
        let last = len.and_then(|len| len.offset(-1));
        let below = index.zip(last).and_then(|(index, last)| last.minus(index));
        self.proves(index) && self.proves(below)
    }

    /// A value about which nothing is known.
    fn fresh(&mut self) -> Option<Linear> {
        let mut value = Linear::default();
        *value.factors.get_mut(self.symbols)? = 1;
        self.symbols += 1;
        Some(value)
    }
}

/// The relations that may hold at a loop header, one bit each.
type Relations = u32;

const OUT_IS_LEFT_PLUS_RIGHT: Relations = 1 << 0;
const DST_HAS_LEN: Relations = 1 << 1;
const SRC_HAS_LEN: Relations = 1 << 2;
const EQUATIONS: u32 = 3;
const INEQUALITIES: usize = 10;
const ALL_RELATIONS: Relations = (1 << (EQUATIONS as usize + INEQUALITIES)) - 1;

/// The terms that the bits after the equations declare not negative.
fn inequalities(sort: &MergeLocals, state: &State) -> [Option<Linear>; INEQUALITIES] {
    // `upper - lower - gap`
    let at_most = |lower: LocalId, upper: LocalId, gap: i64| {
        state.int(upper)?.minus(state.int(lower)?)?.offset(-gap)
    };
    [
        state.int(sort.width).and_then(|width| width.offset(-1)),
        state.int(sort.lo),
        at_most(sort.lo, sort.left, 0),
        at_most(sort.left, sort.mid, 0),
        at_most(sort.mid, sort.right, 0),
        at_most(sort.right, sort.hi, 0),
        at_most(sort.hi, sort.len, 0),
        // These hold between the loop tests and the move, so that a loop in the comparator
        // does not forget the tests.
        at_most(sort.left, sort.mid, 1),
        at_most(sort.right, sort.hi, 1),
        at_most(sort.out, sort.hi, 1),
    ]
}

fn left_plus_right(sort: &MergeLocals, state: &State) -> Option<Linear> {
    let (left, right) = (state.int(sort.left)?, state.int(sort.right)?);
    left.plus(right)?.minus(state.int(sort.mid)?)
}

struct Prover<'a> {
    body: &'a MirCfgBody,
    sort: &'a MergeLocals,
    flow: Arc<ControlFlow>,
    /// The position of the assignment to `len`, which every path to the sort passes.
    start: (usize, usize),
    /// Whether a move can follow the block.
    reaches_move: Vec<bool>,
    moves: Vec<(usize, usize)>,
    /// The integers and conditions worth following: the variables of the merge and the
    /// temporaries computed from them. Any other value would only tell equal paths apart.
    merge_values: HashSet<Var>,
    steps: usize,
}

impl<'a> Prover<'a> {
    fn new(body: &'a MirCfgBody, sort: &'a MergeLocals) -> Option<Self> {
        let insts = || {
            body.blocks.iter().enumerate().flat_map(|(block, bb)| {
                let insts = bb.insts.iter().enumerate();
                insts.map(move |(index, inst)| ((block, index), inst))
            })
        };
        let is_local = |place: &MirPlace, local: LocalId| matches!(place, MirPlace::Local { id, .. } if *id == local);
        let mut starts = insts().filter(
            |(_, inst)| matches!(inst, MirInst::Assign { place, .. } if is_local(place, sort.len)),
        );
        let (start, _) = starts.next()?;
        let moves: Vec<_> = insts()
            .filter(|(_, inst)| {
                matches!(inst, MirInst::ListMove { dst_index: MirOperand::Place(index), .. }
                    if is_local(index, sort.out))
            })
            .map(|(at, _)| at)
            .collect();
        let flow = body.control_flow();
        let is_after_start =
            |block: usize| block != start.0 && flow.dominators().dominates(start.0, block);
        if starts.next().is_some() || !moves.iter().all(|&(block, _)| is_after_start(block)) {
            return None;
        }
        let mut reaches_move = vec![false; body.blocks.len()];
        let mut pending: Vec<usize> = moves.iter().map(|&(block, _)| block).collect();
        while let Some(block) = pending.pop() {
            if !std::mem::replace(&mut reaches_move[block], true) {
                pending.extend(flow.predecessors(block));
            }
        }
        let mut merge_values: HashSet<Var> = sort.integers().map(Var::from).into();
        loop {
            let known = merge_values.len();
            for (_, inst) in insts().filter(|((block, _), _)| reaches_move[*block]) {
                if let MirInst::Assign {
                    place: MirPlace::Temp(temp),
                    rvalue,
                    ..
                } = inst
                    && operands(rvalue).into_iter().flatten().any(|operand| {
                        matches!(operand, MirOperand::Place(place)
                            if variable(place).is_some_and(|var| merge_values.contains(&var)))
                    })
                {
                    merge_values.insert(Var::Temp(*temp));
                }
            }
            if merge_values.len() == known {
                break;
            }
        }
        Some(Self {
            body,
            sort,
            flow,
            start,
            reaches_move,
            moves,
            merge_values,
            steps: 0,
        })
    }

    /// The positions of the moves if every one of them is in bounds on every path.
    ///
    /// Each loop header starts with all relations and loses those that some path to it does not
    /// establish. The relations left when nothing changes hold by induction.
    fn prove(mut self) -> Option<Vec<(usize, usize)>> {
        let mut headers = BTreeMap::new();
        let mut changed = BTreeSet::new();
        // What the last pass from the start and from each header found.
        let mut found = BTreeMap::new();
        let start = self.follow(self.start, State::default(), &mut headers, &mut changed)?;
        while let Some(header) = changed.pop_first() {
            let state = self.header_state(headers[&header]);
            let moves = self.follow((header, 0), state, &mut headers, &mut changed)?;
            found.insert(header, moves);
        }
        let mut reached = BTreeSet::new();
        for moves in found.into_values().chain([start]) {
            for (at, in_bounds) in moves {
                if !in_bounds {
                    return None;
                }
                reached.insert(at);
            }
        }
        (reached.len() == self.moves.len()).then_some(self.moves)
    }

    /// Any values that satisfy `relations`.
    fn header_state(&self, relations: Relations) -> State {
        let sort = self.sort;
        let integers = sort.integers();
        let mut state = State::default();
        for local in integers {
            if let Some(value) = state.fresh() {
                state.values.insert(local.into(), Value::Int(value));
            }
        }
        if relations & OUT_IS_LEFT_PLUS_RIGHT != 0
            && let Some(out) = left_plus_right(sort, &state)
        {
            state.values.insert(sort.out.into(), Value::Int(out));
        }
        for (list, bit) in [(sort.dst, DST_HAS_LEN), (sort.src, SRC_HAS_LEN)] {
            if relations & bit != 0
                && let Some(len) = state.int(sort.len)
            {
                state.values.insert(list.into(), Value::List(len));
            }
        }
        for (index, term) in inequalities(sort, &state).into_iter().enumerate() {
            if relations & (1 << (EQUATIONS as usize + index)) != 0 {
                state.facts.extend(term);
            }
        }
        state
    }

    /// The part of `relations` that holds in `state`.
    fn established(&self, relations: Relations, state: &State) -> Relations {
        let sort = self.sort;
        let len = state.int(sort.len);
        let out = left_plus_right(sort, state);
        let mut holds = 0;
        for (bit, equal) in [
            (
                OUT_IS_LEFT_PLUS_RIGHT,
                out.is_some() && out == state.int(sort.out),
            ),
            (DST_HAS_LEN, len.is_some() && len == state.len(sort.dst)),
            (SRC_HAS_LEN, len.is_some() && len == state.len(sort.src)),
        ] {
            if equal {
                holds |= bit;
            }
        }
        for (index, term) in inequalities(sort, state).into_iter().enumerate() {
            let bit = 1 << (EQUATIONS as usize + index);
            if relations & bit != 0 && state.proves(term) {
                holds |= bit;
            }
        }
        relations & holds
    }

    /// Follows every path from `at` to the next loop headers, where it drops the relations that
    /// the path does not establish and records the header in `changed`. Returns the moves on the
    /// way and whether each is in bounds, or `None` when the paths are too many.
    fn follow(
        &mut self,
        at: (usize, usize),
        state: State,
        headers: &mut BTreeMap<usize, Relations>,
        changed: &mut BTreeSet<usize>,
    ) -> Option<BTreeMap<(usize, usize), bool>> {
        let mut moves = BTreeMap::new();
        let mut seen = HashSet::new();
        let mut pending = vec![(at, state)];
        while let Some(((block, first), mut state)) = pending.pop() {
            self.steps += 1;
            if self.steps > MAX_STEPS {
                return None;
            }
            let bb = &self.body.blocks[block];
            for (index, inst) in bb.insts.iter().enumerate().skip(first) {
                if self.moves.contains(&(block, index)) {
                    *moves.entry((block, index)).or_insert(true) &=
                        self.move_is_in_bounds(inst, &mut state);
                }
                self.step(inst, &mut state);
            }
            let mut branches = Vec::new();
            match &bb.terminator {
                MirTerminator::SwitchBool {
                    cond,
                    then_bb,
                    else_bb,
                } => match self.read(cond, &mut state) {
                    Some(Value::Bool(cond)) => {
                        branches.push((if cond { then_bb.0 } else { else_bb.0 }, None));
                    }
                    // A condition is often stored and tested again, which leaves one way.
                    Some(Value::NotNegative(term)) => {
                        let negated = term.negated();
                        if !negated.is_some_and(|negated| state.knows(negated)) {
                            branches.push((then_bb.0, Some(term)));
                        }
                        if !state.knows(term) {
                            branches.push((else_bb.0, negated));
                        }
                    }
                    _ => branches.extend([(then_bb.0, None), (else_bb.0, None)]),
                },
                terminator => branches.extend(terminator.successors().map(|succ| (succ.0, None))),
            }
            for (target, fact) in branches {
                // The start is reached again only by a new run of the sort.
                if target == self.start.0 || !self.reaches_move[target] {
                    continue;
                }
                let mut state = state.clone();
                state.facts.extend(fact);
                let is_header = self
                    .flow
                    .predecessors(target)
                    .iter()
                    .any(|&pred| self.flow.dominators().dominates(target, pred));
                if is_header {
                    let known = headers.get(&target).copied();
                    let holds = self.established(known.unwrap_or(ALL_RELATIONS), &state);
                    if known != Some(holds) {
                        headers.insert(target, holds);
                        changed.insert(target);
                    }
                } else if seen.insert((target, state.clone())) {
                    pending.push(((target, 0), state));
                }
            }
        }
        Some(moves)
    }

    fn move_is_in_bounds(&self, inst: &MirInst, state: &mut State) -> bool {
        let MirInst::ListMove {
            dst,
            dst_index,
            src,
            src_index,
            ..
        } = inst
        else {
            return false;
        };
        [(dst, dst_index), (src, src_index)]
            .into_iter()
            .all(|(list, index)| {
                let index = match self.read(index, state) {
                    Some(Value::Int(index)) => Some(index),
                    _ => None,
                };
                let len = variable(list).and_then(|var| match state.values.get(&var) {
                    Some(Value::List(len)) => Some(*len),
                    _ => None,
                });
                state.proves_index(index, len)
            })
    }

    /// Applies one instruction to `state`. What it does not model, it forgets.
    fn step(&self, inst: &MirInst, state: &mut State) {
        match inst {
            MirInst::StorageLive { local, .. } | MirInst::StorageDead { local, .. } => {
                state.values.remove(&Var::from(*local));
            }
            MirInst::Assign { place, rvalue, .. } => {
                let value = self.evaluate(rvalue, state);
                self.assign(place, value, state);
            }
            MirInst::CompoundAssign {
                place,
                op,
                operand,
                place_ty: Ty::I64,
                ..
            } => {
                let op = match op {
                    AssignOp::AddAssign => Some(BinaryOp::Add),
                    AssignOp::SubAssign => Some(BinaryOp::Sub),
                    AssignOp::MulAssign => Some(BinaryOp::Mul),
                    _ => None,
                };
                let target = MirOperand::Place(place.clone());
                let value = op.and_then(|op| self.binary(op, &target, operand, state));
                self.assign(place, value, state);
            }
            MirInst::CompoundAssign { place, .. } => self.assign(place, None, state),
            MirInst::Eval { rvalue, .. } => {
                self.evaluate(rvalue, state);
            }
            // A move changes no length. The others only read their operands.
            MirInst::ListMove { .. }
            | MirInst::ContractCheck { .. }
            | MirInst::DeferCleanup { .. }
            | MirInst::PromoteAtomic { .. }
            | MirInst::FfiPin { .. }
            | MirInst::FfiUnpin { .. } => {}
            // Later passes insert these.
            MirInst::Dup { .. } | MirInst::Drop { .. } | MirInst::MakeUnique { .. } => {
                state.values.clear();
            }
        }
    }

    fn assign(&self, place: &MirPlace, value: Option<Value>, state: &mut State) {
        let Some(var) = variable(place) else {
            if let Some(root) = root(place) {
                state.values.remove(&root);
            }
            return;
        };
        let is_followed = match value {
            Some(Value::List(_)) => true,
            _ => self.merge_values.contains(&var),
        };
        match value.filter(|_| is_followed) {
            Some(value) => state.values.insert(var, value),
            None => state.values.remove(&var),
        };
    }

    fn evaluate(&self, rvalue: &MirRvalue, state: &mut State) -> Option<Value> {
        match rvalue {
            MirRvalue::Use(operand) => self.read(operand, state),
            MirRvalue::Unary {
                op: UnaryOp::Not,
                operand,
            } => match self.read(operand, state)? {
                Value::Bool(value) => Some(Value::Bool(!value)),
                Value::NotNegative(term) => Some(Value::NotNegative(term.negated()?)),
                _ => None,
            },
            MirRvalue::Binary { op, left, right } => self.binary(*op, left, right, state),
            MirRvalue::Call { callee, args } => {
                let receiver = callee
                    .split(['.', '['])
                    .next()
                    .and_then(|name| self.body.named_place(name))
                    .and_then(|place| variable(&place));
                if let Some(receiver) = receiver {
                    if let Some(copy) = self.full_slice(callee, receiver, args, state) {
                        return Some(copy);
                    }
                    // Some built-in methods change the length of their receiver.
                    state.values.remove(&receiver);
                }
                for arg in args.iter().filter(|arg| arg.pass_by_mut) {
                    if let MirOperand::Place(place) = &arg.operand
                        && let Some(root) = root(place)
                    {
                        state.values.remove(&root);
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// `xs.__slice(0, xs.len)` has the length of `xs`.
    fn full_slice(
        &self,
        callee: &str,
        list: Var,
        args: &[MirCfgArg],
        state: &mut State,
    ) -> Option<Value> {
        let (name, "__slice") = callee.rsplit_once('.')? else {
            return None;
        };
        let place = self.body.named_place(name)?;
        let [from, to] = args else {
            return None;
        };
        let len = self.list_len(&place, list, state)?;
        let from = self.read(&from.operand, state)?;
        let to = self.read(&to.operand, state)?;
        (from == Value::Int(Linear::constant(0)) && to == Value::Int(len))
            .then_some(Value::List(len))
    }

    fn binary(
        &self,
        op: BinaryOp,
        left: &MirOperand,
        right: &MirOperand,
        state: &mut State,
    ) -> Option<Value> {
        let (Value::Int(left), Value::Int(right)) =
            (self.read(left, state)?, self.read(right, state)?)
        else {
            return None;
        };
        Some(match op {
            BinaryOp::Add => Value::Int(left.plus(right)?),
            BinaryOp::Sub => Value::Int(left.minus(right)?),
            BinaryOp::Mul if left.is_constant() => Value::Int(right.times(left.constant)?),
            BinaryOp::Mul if right.is_constant() => Value::Int(left.times(right.constant)?),
            BinaryOp::Le => Value::NotNegative(right.minus(left)?),
            BinaryOp::Lt => Value::NotNegative(right.minus(left)?.offset(-1)?),
            BinaryOp::Ge => Value::NotNegative(left.minus(right)?),
            BinaryOp::Gt => Value::NotNegative(left.minus(right)?.offset(-1)?),
            _ => return None,
        })
    }

    fn read(&self, operand: &MirOperand, state: &mut State) -> Option<Value> {
        match operand {
            MirOperand::ConstInt(raw) => {
                let value: i64 = raw.replace('_', "").parse().ok()?;
                Some(Value::Int(Linear::constant(value)))
            }
            MirOperand::ConstBool(value) => Some(Value::Bool(*value)),
            MirOperand::Place(MirPlace::Field { base, field }) if field == "len" => {
                let len = self.list_len(base, variable(base)?, state)?;
                Some(Value::Int(len))
            }
            MirOperand::Place(place) => state.values.get(&variable(place)?).copied(),
            _ => None,
        }
    }

    /// The length of the list in `place`, which gets a name if nothing is known about it.
    fn list_len(&self, place: &MirPlace, list: Var, state: &mut State) -> Option<Linear> {
        let ty = match place {
            MirPlace::Local { id, .. } => &self.body.locals.by_id(*id)?.ty,
            MirPlace::Temp(id) => &self.body.temps.get(id.0)?.ty,
            _ => return None,
        };
        if !matches!(ty, Ty::List(_)) {
            return None;
        }
        if let Some(Value::List(len)) = state.values.get(&list) {
            return Some(*len);
        }
        let len = state.fresh()?;
        state.values.insert(list, Value::List(len));
        Some(len)
    }
}

fn variable(place: &MirPlace) -> Option<Var> {
    match place {
        MirPlace::Local { id, .. } => Some(Var::from(*id)),
        MirPlace::Temp(id) => Some(Var::Temp(*id)),
        _ => None,
    }
}

/// The operands of the computations that [`Prover::evaluate`] models.
fn operands(rvalue: &MirRvalue) -> [Option<&MirOperand>; 2] {
    match rvalue {
        MirRvalue::Use(operand) | MirRvalue::Unary { operand, .. } => [Some(operand), None],
        MirRvalue::Binary { left, right, .. } => [Some(left), Some(right)],
        _ => [None, None],
    }
}

fn root(place: &MirPlace) -> Option<Var> {
    match place {
        MirPlace::Field { base, .. } | MirPlace::Index { base, .. } => root(base),
        _ => variable(place),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use avocet_diag::SourceFile;

    const SORT: &str = "struct Rec {
    key: i64
}

fn sort(input: [Rec]) -> [Rec] {
    return input.sort_by(|a, b| a.key < b.key)
}
";

    /// The CFG of a sort before its moves are proven, and the variables of its merge.
    fn unproven_sort() -> (MirCfgBody, MergeLocals) {
        let source = SourceFile::new("sort.avo", SORT.to_string());
        let parsed = avocet_parser::parse(&source);
        let hir = avocet_hir::lower_and_check(&source, &parsed.program);
        let mir = crate::lower_and_check_for_codegen(&source, &hir.program);
        assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
        let function = mir.program.functions.iter().find(|f| f.sig.name == "sort");
        let mut body = function.expect("the sort function").cfg.clone();
        for inst in body.blocks.iter_mut().flat_map(|block| &mut block.insts) {
            if let MirInst::ListMove { in_bounds, .. } = inst {
                *in_bounds = false;
            }
        }
        let local = |name: &str| {
            let mut found = body
                .locals
                .iter()
                .filter(|l| without_ids(&l.name) == format!("${name}"));
            let local = found.next().unwrap_or_else(|| panic!("no local ${name}"));
            assert!(found.next().is_none(), "several locals ${name}");
            local.id
        };
        let sort = MergeLocals {
            dst: local("b"),
            src: local("a"),
            out: local("k"),
            len: local("n"),
            width: local("w"),
            lo: local("lo"),
            mid: local("mid"),
            hi: local("hi"),
            left: local("i"),
            right: local("j"),
        };
        (body, sort)
    }

    /// `text` with the numbers removed that end the names of lowered locals (`$mid8`).
    fn without_ids(text: &str) -> String {
        let mut in_name = false;
        text.chars()
            .filter(|&c| {
                in_name = c == '$' || in_name && c.is_ascii_alphanumeric();
                !(in_name && c.is_ascii_digit())
            })
            .collect()
    }

    fn proven_moves(body: &mut MirCfgBody, sort: &MergeLocals) -> Vec<bool> {
        mark_moves_in_bounds(body, &[*sort]);
        let insts = body.blocks.iter().flat_map(|block| &block.insts);
        insts
            .filter_map(|inst| match inst {
                MirInst::ListMove { in_bounds, .. } => Some(*in_bounds),
                _ => None,
            })
            .collect()
    }

    /// The only instruction whose text ends with `text`.
    fn inst<'a>(body: &'a mut MirCfgBody, text: &str) -> &'a mut MirInst {
        let mut found = body
            .blocks
            .iter_mut()
            .flat_map(|block| &mut block.insts)
            .filter(|inst| without_ids(&inst.to_string()).ends_with(text));
        let inst = found.next().unwrap_or_else(|| panic!("no `{text}`"));
        assert!(found.next().is_none(), "several `{text}`");
        inst
    }

    fn set_operator(body: &mut MirCfgBody, text: &str, operator: BinaryOp) {
        let MirInst::Assign {
            rvalue: MirRvalue::Binary { op, .. },
            ..
        } = inst(body, text)
        else {
            panic!("`{text}` is no binary operation");
        };
        *op = operator;
    }

    fn set_step(body: &mut MirCfgBody, text: &str, step: i64) {
        let MirInst::CompoundAssign { operand, .. } = inst(body, text) else {
            panic!("`{text}` is no compound assignment");
        };
        *operand = MirOperand::ConstInt(step.to_string());
    }

    #[test]
    fn the_lowered_merge_is_in_bounds() {
        let (mut body, sort) = unproven_sort();
        assert_eq!(proven_moves(&mut body, &sort), [true, true]);
    }

    #[test]
    fn a_merge_that_leaves_its_runs_keeps_the_checks() {
        for (text, operator) in [
            ("$k < $hi", BinaryOp::Le),
            ("$i < $mid", BinaryOp::Le),
            ("$j >= $hi", BinaryOp::Gt),
            ("$lo < $n", BinaryOp::Ge),
        ] {
            let (mut body, sort) = unproven_sort();
            set_operator(&mut body, text, operator);
            assert_eq!(
                proven_moves(&mut body, &sort),
                [false, false],
                "{text} -> {operator:?}"
            );
        }
        for (text, step) in [
            ("$i += 1", 2),
            ("$j += 1", 2),
            ("$k += 1", 0),
            ("$k += 1", 2),
            ("$w *= 2", -2),
        ] {
            let (mut body, sort) = unproven_sort();
            set_step(&mut body, text, step);
            assert_eq!(
                proven_moves(&mut body, &sort),
                [false, false],
                "{text} -> {step}"
            );
        }
    }

    #[test]
    fn a_work_list_of_unknown_length_keeps_the_checks() {
        // A copy that leaves out the first element.
        let (mut body, sort) = unproven_sort();
        let slice = body
            .blocks
            .iter_mut()
            .flat_map(|block| &mut block.insts)
            .find_map(|inst| match inst {
                MirInst::Assign {
                    rvalue: MirRvalue::Call { callee, args },
                    ..
                } if callee.ends_with(".__slice") => Some(args),
                _ => None,
            });
        slice.expect("a work list copy")[0].operand = MirOperand::ConstInt("1".to_string());
        assert_eq!(proven_moves(&mut body, &sort), [false, false]);

        // A method call that can change the length of a work list during the merge.
        let (mut body, sort) = unproven_sort();
        let list = body.locals.by_id(sort.src).unwrap().name.clone();
        let step = inst(&mut body, "$k += 1").clone();
        let MirInst::CompoundAssign { span, .. } = step else {
            panic!("no compound assignment");
        };
        let block = body
            .blocks
            .iter_mut()
            .find(|block| block.insts.contains(&step))
            .unwrap();
        block.insts.push(MirInst::Eval {
            rvalue: MirRvalue::Call {
                callee: format!("{list}.clear"),
                args: Vec::new(),
            },
            span,
        });
        assert_eq!(proven_moves(&mut body, &sort), [false, false]);
    }

    #[test]
    fn wrong_names_for_the_variables_keep_the_checks() {
        let (body, sort) = unproven_sort();
        for wrong in [
            MergeLocals {
                left: sort.right,
                right: sort.left,
                ..sort
            },
            MergeLocals {
                mid: sort.hi,
                hi: sort.mid,
                ..sort
            },
            MergeLocals {
                lo: sort.width,
                width: sort.lo,
                ..sort
            },
            MergeLocals {
                len: sort.hi,
                hi: sort.len,
                ..sort
            },
            MergeLocals {
                out: sort.left,
                left: sort.out,
                ..sort
            },
        ] {
            assert_eq!(
                proven_moves(&mut body.clone(), &wrong),
                [false, false],
                "{wrong:?}"
            );
        }
    }

    fn linear(factors: &[i64], constant: i64) -> Linear {
        let mut linear = Linear::constant(constant);
        linear.factors[..factors.len()].copy_from_slice(factors);
        linear
    }

    #[test]
    fn contradictions_use_that_the_symbols_are_integers() {
        // 1 <= 2x <= 1
        assert!(is_contradiction([linear(&[2], -1), linear(&[-2], 1)]));
        // x <= y and y <= x
        assert!(!is_contradiction([
            linear(&[-1, 1], 0),
            linear(&[1, -1], 0)
        ]));
        // A factor that does not fit gives up.
        assert!(!is_contradiction([
            linear(&[i64::MAX, 2], -1),
            linear(&[-3, -i64::MAX], -1)
        ]));
    }

    /// No system of facts that some integers satisfy counts as a contradiction.
    #[test]
    fn satisfiable_facts_are_no_contradiction() {
        let mut seed = 1_u64;
        let mut random = |below: i64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            ((seed >> 33) as i64) % (2 * below + 1) - below
        };
        let (mut satisfiable, mut contradictions) = (0, 0);
        for _ in 0..3_000 {
            let facts: [Linear; 5] =
                std::array::from_fn(|_| linear(&[random(3), random(3), random(3)], random(4)));
            let has_solution = (-5..=5).any(|x| {
                (-5..=5).any(|y| {
                    (-5..=5).any(|z| {
                        facts.iter().all(|f| {
                            f.factors[0] * x + f.factors[1] * y + f.factors[2] * z + f.constant >= 0
                        })
                    })
                })
            });
            let is_contradiction = is_contradiction(facts);
            assert!(!(has_solution && is_contradiction), "{facts:?}");
            satisfiable += usize::from(has_solution);
            contradictions += usize::from(is_contradiction);
        }
        assert!(
            satisfiable > 100 && contradictions > 100,
            "{satisfiable} satisfiable, {contradictions} contradictions"
        );
    }
}
