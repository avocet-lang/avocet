//! Core Wasm arena helpers. IDs carry a packed slot word and a stable pool identity token.

use super::wasm_emit::{
    FN_ALLOC, FN_LIST_NEW, FN_LIST_PUSH, FN_LIST_UNIQUE, FN_POOL_ID_EXHAUSTED_TRAP,
    FN_POOL_SLOT_EXHAUSTED_TRAP, FN_RC_DEC, FN_RC_INC, GLOBAL_NEXT_POOL_ID, LIST_BUFFER,
    WasmValType, finalize_wasm_body, wasm_i32, wasm_indexed,
};

const LIVE: u8 = 0; // i64 live count
const SLOTS: u8 = 8; // list of slot pointers, indexed by the low half of a handle
const FREE: u8 = 12; // head of the free list, encoded as index + 1
const GENERATION: u8 = 0;
const NEXT_FREE: u8 = 4;
const VALUE: u8 = 8; // pointer to a Some box, or zero for a free slot
const POOL_ID: u8 = 16;

pub(super) const FN_POOL_NEW: u32 = 8;
pub(super) const FN_POOL_UNIQUE: u32 = 9;
pub(super) const FN_POOL_INSERT: u32 = 10;
pub(super) const FN_POOL_FIND: u32 = 11;
pub(super) const FN_POOL_REMOVE: u32 = 12;
pub(super) const FN_POOL_CLEAR: u32 = 13;

struct Code {
    bytes: Vec<u8>,
    imports: u32,
}

impl Code {
    fn new(imports: u32) -> Self {
        Self {
            bytes: Vec::new(),
            imports,
        }
    }

    fn get(&mut self, local: u32) {
        wasm_indexed(&mut self.bytes, 0x20, local);
    }

    fn set(&mut self, local: u32) {
        wasm_indexed(&mut self.bytes, 0x21, local);
    }

    fn tee(&mut self, local: u32) {
        wasm_indexed(&mut self.bytes, 0x22, local);
    }

    fn i32(&mut self, value: i32) {
        wasm_i32(&mut self.bytes, value);
    }

    fn call(&mut self, function: u32) {
        wasm_indexed(&mut self.bytes, 0x10, function + self.imports);
    }

    fn op(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    fn load(&mut self, offset: u8) {
        self.op(&[0x28, 2, offset]);
    }

    fn store(&mut self, offset: u8) {
        self.op(&[0x36, 2, offset]);
    }

    fn slot(&mut self, list: u32, index: u32) {
        self.get(list);
        self.load(LIST_BUFFER as u8);
        self.get(index);
        self.i32(3);
        self.op(&[0x74, 0x6A]); // buffer + index * 8
    }

    fn handle(&mut self, slot: u32, index: u32) {
        self.get(slot);
        self.load(GENERATION);
        self.op(&[0xAD, 0x42, 32, 0x86]); // unsigned generation << 32
        self.get(index);
        self.op(&[0xAD, 0x84]); // | index
    }

    fn update_count(&mut self, op: u8) {
        self.get(0);
        self.get(0);
        self.op(&[0x29, 3, LIVE, 0x42, 1, op, 0x37, 3, LIVE]);
    }

    fn finish(self, locals: usize) -> Vec<u8> {
        finalize_wasm_body(&vec![WasmValType::I32; locals], &self.bytes)
    }
}

/// (capacity: i64) -> pool
pub(super) fn new(imports: u32) -> Vec<u8> {
    let mut c = Code::new(imports);
    // Allocate a unique nonzero monotonic u64 pool identity (RFC-0023); 0 means exhausted.
    c.op(&[0x23, GLOBAL_NEXT_POOL_ID]); // global.get NEXT_POOL_ID
    c.tee(3);
    c.op(&[0x50, 0x04, 0x40]); // i64.eqz; if
    c.call(FN_POOL_ID_EXHAUSTED_TRAP);
    c.op(&[0x00, 0x0B]); // unreachable; end
    c.get(3);
    c.op(&[0x42, 0x7F, 0x51, 0x04, 0x7E]); // local.get 3 == u64::MAX (-1i64) -> if (result i64)
    c.op(&[0x42, 0x00, 0x05]); // 0 else
    c.get(3);
    c.op(&[0x42, 0x01, 0x7C, 0x0B]); // local 3 + 1 end
    c.op(&[0x24, GLOBAL_NEXT_POOL_ID]); // global.set NEXT_POOL_ID

    c.i32(24);
    c.call(FN_ALLOC);
    c.set(1);
    // A negative capacity is treated as zero by the native API.
    c.op(&[0x42, 0]);
    c.get(0);
    c.get(0);
    c.op(&[0x42, 0, 0x53, 0x1B]); // select zero if capacity < 0
    c.i32(8);
    c.call(FN_LIST_NEW);
    c.tee(2);
    c.op(&[0x42, 0, 0x37, 3, 0]); // capacity is reserved, length starts at zero
    c.get(1);
    c.get(2);
    c.store(SLOTS);
    c.get(1);
    c.get(3);
    c.op(&[0x37, 3, POOL_ID]); // preserve monotonic pool identity across clones
    c.get(1);
    finalize_wasm_body(
        &[WasmValType::I32, WasmValType::I32, WasmValType::I64],
        &c.bytes,
    )
}

/// (pool: i32) -> pool with a private slot table
pub(super) fn unique(imports: u32) -> Vec<u8> {
    let mut c = Code::new(imports);
    c.get(0);
    c.i32(8);
    c.op(&[0x6B, 0x29, 3, 0, 0x50, 0x04, 0x40]); // unique if RC header is zero
    c.get(0);
    c.op(&[0x0F, 0x0B]);
    c.i32(24);
    c.call(FN_ALLOC);
    c.tee(1);
    c.get(0);
    c.i32(24);
    c.op(&[0xFC, 10, 0, 0]); // copy live count and free-list head

    // Count a temporary reference so list_unique copies the slot table.
    c.get(0);
    c.load(SLOTS);
    c.tee(2);
    c.call(FN_RC_INC);
    c.get(2);
    c.i32(0);
    c.call(FN_LIST_UNIQUE);
    c.set(2);
    c.get(1);
    c.get(2);
    c.store(SLOTS);
    c.get(2);
    c.load(0);
    c.set(3);
    c.op(&[0x02, 0x40, 0x03, 0x40]); // walk slots backwards
    c.get(3);
    c.op(&[0x45, 0x0D, 1]);
    c.get(3);
    c.i32(1);
    c.op(&[0x6B]);
    c.set(3);
    c.slot(2, 3);
    c.set(4);
    c.i32(16);
    c.call(FN_ALLOC);
    c.tee(5);
    c.get(4);
    c.load(0);
    c.i32(16);
    c.op(&[0xFC, 10, 0, 0]);
    c.get(4);
    c.get(5);
    c.store(0);
    c.op(&[0x0C, 0, 0x0B, 0x0B]);
    c.get(0);
    c.call(FN_RC_DEC);
    c.get(1);
    c.finish(5)
}

/// (pool: i32, some: i32) -> handle
pub(super) fn insert(imports: u32) -> Vec<u8> {
    let mut c = Code::new(imports);
    c.get(0);
    c.load(SLOTS);
    c.set(2);
    c.get(0);
    c.load(FREE);
    c.tee(3);
    c.op(&[0x04, 0x40]); // use the head if present
    c.get(3);
    c.i32(1);
    c.op(&[0x6B]);
    c.set(3);
    c.slot(2, 3);
    c.load(0);
    c.set(4);
    c.get(0);
    c.get(4);
    c.load(NEXT_FREE);
    c.store(FREE);
    c.op(&[0x05]); // append a new slot otherwise
    c.get(2);
    c.load(0);
    c.tee(3);
    // `FREE` stores `index + 1` in a u32, so `u32::MAX` (-1i32) is reserved and marks exhaustion.
    c.op(&[0x41, 0x7F, 0x46, 0x04, 0x40]); // if slots_len == u32::MAX
    c.call(FN_POOL_SLOT_EXHAUSTED_TRAP);
    c.op(&[0x00, 0x0B]); // unreachable; end
    c.i32(16);
    c.call(FN_ALLOC);
    c.tee(4);
    c.i32(1);
    c.store(GENERATION);
    c.get(2);
    c.get(4);
    c.op(&[0xAD]);
    c.op(&[0x42, 0]);
    c.call(FN_LIST_PUSH);
    c.op(&[0x0B]);
    c.get(4);
    c.get(1);
    c.store(VALUE);
    c.update_count(0x7C); // live count + 1
    c.handle(4, 3);
    c.get(0);
    c.op(&[0x29, 3, POOL_ID]);
    c.finish(3)
}

/// (pool: i32, slot word: i64, pool token: i64) -> live slot pointer, or zero
pub(super) fn find(imports: u32) -> Vec<u8> {
    let mut c = Code::new(imports);
    c.get(0);
    c.op(&[0x29, 3, POOL_ID]);
    c.get(2);
    c.op(&[0x52, 0x04, 0x40]); // reject IDs from other pools
    c.i32(0);
    c.op(&[0x0F, 0x0B]);
    c.get(0);
    c.load(SLOTS);
    c.set(3);
    c.get(1);
    c.op(&[0xA7]);
    c.tee(4);
    c.get(3);
    c.load(0);
    c.op(&[0x4F, 0x04, 0x40]); // index >= slot table length
    c.i32(0);
    c.op(&[0x0F, 0x0B]);
    c.slot(3, 4);
    c.load(0);
    c.tee(5);
    c.load(GENERATION);
    c.get(1);
    c.op(&[0x42, 32, 0x88, 0xA7, 0x47]); // generation != handle >> 32
    c.get(5);
    c.load(VALUE);
    c.op(&[0x45, 0x72, 0x04, 0x40]); // or slot is free
    c.i32(0);
    c.op(&[0x0F, 0x0B]);
    c.get(5);
    c.finish(3)
}

/// (pool: i32, slot word: i64, pool token: i64) -> previous Some box or zero
pub(super) fn remove(imports: u32) -> Vec<u8> {
    let mut c = Code::new(imports);
    c.get(0);
    c.get(1);
    c.get(2);
    c.call(FN_POOL_FIND);
    c.tee(3);
    c.op(&[0x45, 0x04, 0x40]);
    c.i32(0);
    c.op(&[0x0F, 0x0B]);
    c.get(3);
    c.load(VALUE);
    c.set(4);
    c.get(3);
    c.i32(0);
    c.store(VALUE);
    // RFC-0023: retire slot permanently at u32::MAX (generation = 0, excluded from FREE);
    // otherwise advance to Free(g + 1) and push index + 1 onto FREE.
    c.get(3);
    c.load(GENERATION);
    c.op(&[0x41, 0x7F, 0x46, 0x04, 0x40]); // if gen == u32::MAX (-1i32)
    c.get(3);
    c.i32(0);
    c.store(GENERATION);
    c.op(&[0x05]); // else
    c.get(3);
    c.get(3);
    c.load(GENERATION);
    c.i32(1);
    c.op(&[0x6A]);
    c.store(GENERATION);
    c.get(3);
    c.get(0);
    c.load(FREE);
    c.store(NEXT_FREE);
    c.get(0);
    c.get(1);
    c.op(&[0xA7]);
    c.i32(1);
    c.op(&[0x6A]);
    c.store(FREE);
    c.op(&[0x0B]); // end
    c.update_count(0x7D); // live count - 1
    c.get(4);
    c.finish(3)
}

pub(super) fn clear(imports: u32) -> Vec<u8> {
    let mut c = Code::new(imports);
    c.get(0);
    c.load(SLOTS);
    c.tee(1);
    c.load(0);
    c.set(2);
    c.i32(0);
    c.set(3);
    c.op(&[0x02, 0x40, 0x03, 0x40]);
    c.get(3);
    c.get(2);
    c.op(&[0x4F, 0x0D, 1]);
    c.slot(1, 3);
    c.load(0);
    c.set(4);
    c.get(0);
    c.handle(4, 3);
    c.get(0);
    c.op(&[0x29, 3, POOL_ID]);
    c.call(FN_POOL_REMOVE);
    c.op(&[0x1A]);
    c.get(3);
    c.i32(1);
    c.op(&[0x6A]);
    c.set(3);
    c.op(&[0x0C, 0, 0x0B, 0x0B]);
    c.finish(4)
}
