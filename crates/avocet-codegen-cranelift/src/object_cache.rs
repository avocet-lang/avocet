//! Persistent code generation caches (DESIGN-CG-007, ADR-0023).
//!
//! A *pack* is one file of keyed entries with a format number, an identity string naming what
//! the entries depend on besides their keys, and a SHA-256 of all of it. The Cranelift function
//! cache keeps one pack per module and target; the CLI's LLVM object cache one per module.
//! Every failure is a miss: a pack that is missing, truncated, corrupt, of another format or of
//! another identity reads as empty, and one that cannot be written is skipped.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::incremental_cache::CacheKvStore;
use cranelift_codegen::{Context, ir, isa};
use cranelift_module::{
    DataDescription, DataId, FuncId, FuncOrDataId, Linkage, Module, ModuleDeclarations,
    ModuleError, ModuleResult,
};
use cranelift_object::ObjectModule;
use sha2::{Digest, Sha256};

const PACK_MAGIC: &[u8; 8] = b"AVOCETPK";
/// The pack layout; a pack of another format is a miss.
pub const PACK_FORMAT: u32 = 1;

/// The entries of a pack, by key.
pub type PackEntries = HashMap<Vec<u8>, Vec<u8>>;

/// Reads the pack at `path` written with `identity`. Anything but an intact pack of this format
/// and identity is empty.
pub fn read_pack(path: &Path, identity: &str) -> PackEntries {
    fs::read(path)
        .ok()
        .and_then(|bytes| decode_pack(&bytes, identity))
        .unwrap_or_default()
}

fn decode_pack(bytes: &[u8], identity: &str) -> Option<PackEntries> {
    let body_len = bytes.len().checked_sub(32)?;
    let (body, digest) = bytes.split_at(body_len);
    if Sha256::digest(body).as_slice() != digest {
        return None;
    }
    let mut reader = Reader(body);
    if reader.take(8)? != PACK_MAGIC || reader.u32()? != PACK_FORMAT {
        return None;
    }
    let id_len = reader.u32()? as usize;
    if reader.take(id_len)? != identity.as_bytes() {
        return None;
    }
    let count = reader.u64()?;
    let mut entries = HashMap::new();
    for _ in 0..count {
        let key_len = reader.u32()? as usize;
        let key = reader.take(key_len)?.to_vec();
        let value_len = usize::try_from(reader.u64()?).ok()?;
        let value = reader.take(value_len)?.to_vec();
        entries.insert(key, value);
    }
    reader.0.is_empty().then_some(entries)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
}

/// Writes `entries` as the pack at `path`, replacing it by renaming a complete temporary file
/// so a concurrent reader sees the old pack or the new one. Entries are written in key order,
/// so equal entries make equal files. Returns whether the pack was written.
pub fn write_pack<'a>(
    path: &Path,
    identity: &str,
    entries: impl IntoIterator<Item = (&'a [u8], &'a [u8])>,
) -> bool {
    let mut entries: Vec<(&[u8], &[u8])> = entries.into_iter().collect();
    entries.sort_unstable();
    let mut bytes = Vec::new();
    bytes.extend_from_slice(PACK_MAGIC);
    bytes.extend_from_slice(&PACK_FORMAT.to_le_bytes());
    bytes.extend_from_slice(&(identity.len() as u32).to_le_bytes());
    bytes.extend_from_slice(identity.as_bytes());
    bytes.extend_from_slice(&(entries.len() as u64).to_le_bytes());
    for (key, value) in entries {
        bytes.extend_from_slice(&(key.len() as u32).to_le_bytes());
        bytes.extend_from_slice(key);
        bytes.extend_from_slice(&(value.len() as u64).to_le_bytes());
        bytes.extend_from_slice(value);
    }
    let digest = Sha256::digest(&bytes);
    bytes.extend_from_slice(&digest);
    let Some(parent) = path.parent() else {
        return false;
    };
    if fs::create_dir_all(parent).is_err() {
        return false;
    }
    let temp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    if fs::write(&temp, bytes).is_ok() && fs::rename(&temp, path).is_ok() {
        return true;
    }
    let _ = fs::remove_file(&temp);
    false
}

static TEMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The SHA-256 of `bytes`, a pack key for content-addressed entries.
pub fn content_key(bytes: &[u8]) -> Vec<u8> {
    Sha256::digest(bytes).to_vec()
}

/// A file-name segment for `text`: ASCII letters, digits, `.` and `_` kept, anything else `_`.
pub fn file_segment(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The identity of Cranelift function packs. Cranelift's own key covers the function, the
/// target and the flags, and each entry carries the Cranelift version.
const CRANELIFT_IDENTITY: &str = "avocet-cranelift-functions-pool-descriptor-v6";
const CRANELIFT_CANARY_IDENTITY: &str =
    "avocet-cranelift-functions-pool-descriptor-v6-map-slot-canary";
const CRANELIFT_PACK_EXTENSION: &str = "clif-pack";

fn cranelift_identity() -> &'static str {
    if crate::jit::map_slot_canary_enabled() {
        CRANELIFT_CANARY_IDENTITY
    } else {
        CRANELIFT_IDENTITY
    }
}

/// The pack of `module` for `target` (`None`: the host) in the cache directory `dir`.
pub fn cranelift_pack_path(dir: &Path, module: &str, target: Option<&str>) -> PathBuf {
    dir.join(format!(
        "{}.{}.{CRANELIFT_PACK_EXTENSION}",
        file_segment(module),
        file_segment(target.unwrap_or("host"))
    ))
}

/// Removes the Cranelift packs of `target` in `dir` that belong to none of `modules`: modules
/// a workspace no longer has. Best effort.
pub fn remove_stale_cranelift_packs(dir: &Path, modules: &[&str], target: Option<&str>) {
    let keep: HashSet<PathBuf> = modules
        .iter()
        .map(|module| cranelift_pack_path(dir, module, target))
        .collect();
    let suffix = format!(
        ".{}.{CRANELIFT_PACK_EXTENSION}",
        file_segment(target.unwrap_or("host"))
    );
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let stale = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(&suffix))
            && !keep.contains(&path);
        if stale {
            let _ = fs::remove_file(path);
        }
    }
}

/// The compiled functions of one module: those of the last build, and those this build used.
#[derive(Default)]
struct FunctionStore {
    loaded: PackEntries,
    /// Keys this build looked up and found.
    found: RefCell<HashSet<Vec<u8>>>,
    /// Entries this build compiled.
    inserted: PackEntries,
}

impl CacheKvStore for FunctionStore {
    fn get(&self, key: &[u8]) -> Option<Cow<'_, [u8]>> {
        let value = self.loaded.get(key)?;
        self.found.borrow_mut().insert(key.to_vec());
        Some(Cow::Borrowed(value))
    }

    fn insert(&mut self, key: &[u8], val: Vec<u8>) {
        self.inserted.insert(key.to_vec(), val);
    }
}

/// How a module's functions were defined.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheUse {
    /// Functions whose compiled code came from the cache.
    pub reused: usize,
    /// Functions defined in all.
    pub defined: usize,
}

impl std::ops::AddAssign for CacheUse {
    fn add_assign(&mut self, other: Self) {
        self.reused += other.reused;
        self.defined += other.defined;
    }
}

/// An [`ObjectModule`] that defines functions through a persistent function cache: everything
/// but function definition is passed through. Without a cache it compiles as `ObjectModule`.
pub struct CachedObjectModule {
    inner: ObjectModule,
    cache: Option<(PathBuf, FunctionStore)>,
    usage: CacheUse,
}

impl CachedObjectModule {
    /// `pack`: the module's pack file, or `None` to compile without a cache.
    pub fn new(inner: ObjectModule, pack: Option<PathBuf>) -> Self {
        let identity = cranelift_identity();
        let cache = pack.map(|path| {
            let loaded = read_pack(&path, identity);
            (
                path,
                FunctionStore {
                    loaded,
                    ..FunctionStore::default()
                },
            )
        });
        Self {
            inner,
            cache,
            usage: CacheUse::default(),
        }
    }

    /// Writes the functions this build used back to the pack, dropping those it did not, and
    /// returns the module and how its functions were defined.
    pub fn finish(self) -> (ObjectModule, Option<CacheUse>) {
        let Some((path, store)) = self.cache else {
            return (self.inner, None);
        };
        let found = store.found.into_inner();
        let kept = store
            .loaded
            .iter()
            .filter(|(key, _)| found.contains(*key) && !store.inserted.contains_key(*key))
            .chain(&store.inserted)
            .map(|(key, value)| (key.as_slice(), value.as_slice()));
        write_pack(&path, cranelift_identity(), kept);
        (self.inner, Some(self.usage))
    }
}

impl Module for CachedObjectModule {
    fn isa(&self) -> &dyn isa::TargetIsa {
        self.inner.isa()
    }

    fn declarations(&self) -> &ModuleDeclarations {
        self.inner.declarations()
    }

    fn get_name(&self, name: &str) -> Option<FuncOrDataId> {
        self.inner.get_name(name)
    }

    fn target_config(&self) -> isa::TargetFrontendConfig {
        self.inner.target_config()
    }

    fn make_context(&self) -> Context {
        self.inner.make_context()
    }

    fn clear_context(&self, ctx: &mut Context) {
        self.inner.clear_context(ctx)
    }

    fn make_signature(&self) -> ir::Signature {
        self.inner.make_signature()
    }

    fn clear_signature(&self, sig: &mut ir::Signature) {
        self.inner.clear_signature(sig)
    }

    fn declare_function(
        &mut self,
        name: &str,
        linkage: Linkage,
        signature: &ir::Signature,
    ) -> ModuleResult<FuncId> {
        self.inner.declare_function(name, linkage, signature)
    }

    fn declare_anonymous_function(&mut self, signature: &ir::Signature) -> ModuleResult<FuncId> {
        self.inner.declare_anonymous_function(signature)
    }

    fn declare_data(
        &mut self,
        name: &str,
        linkage: Linkage,
        writable: bool,
        tls: bool,
    ) -> ModuleResult<DataId> {
        self.inner.declare_data(name, linkage, writable, tls)
    }

    fn declare_anonymous_data(&mut self, writable: bool, tls: bool) -> ModuleResult<DataId> {
        self.inner.declare_anonymous_data(writable, tls)
    }

    fn declare_func_in_func(&mut self, func_id: FuncId, func: &mut ir::Function) -> ir::FuncRef {
        self.inner.declare_func_in_func(func_id, func)
    }

    fn declare_data_in_func(&self, data: DataId, func: &mut ir::Function) -> ir::GlobalValue {
        self.inner.declare_data_in_func(data, func)
    }

    fn declare_func_in_data(&self, func_id: FuncId, data: &mut DataDescription) -> ir::FuncRef {
        self.inner.declare_func_in_data(func_id, data)
    }

    fn declare_data_in_data(&self, data_id: DataId, data: &mut DataDescription) -> ir::GlobalValue {
        self.inner.declare_data_in_data(data_id, data)
    }

    fn define_function_with_control_plane(
        &mut self,
        func: FuncId,
        ctx: &mut Context,
        ctrl_plane: &mut ControlPlane,
    ) -> ModuleResult<()> {
        let Some((_, store)) = &mut self.cache else {
            return self
                .inner
                .define_function_with_control_plane(func, ctx, ctrl_plane);
        };
        // As `ObjectModule::define_function`, with the compiled code from the cache when the
        // function, target and flags are the same as in a former build.
        let reused = match ctx.compile_with_cache(self.inner.isa(), store, ctrl_plane) {
            Ok((_, reused)) => reused,
            Err(err) => return Err(ModuleError::from(err)),
        };
        self.usage.defined += 1;
        self.usage.reused += usize::from(reused);
        let code = ctx
            .compiled_code()
            .expect("compile_with_cache leaves the compiled code");
        self.inner.define_function_bytes(
            func,
            &ctx.func,
            code.buffer.alignment as u64,
            code.code_buffer(),
            code.buffer.relocs(),
        )
    }

    fn define_function_bytes(
        &mut self,
        func_id: FuncId,
        func: &ir::Function,
        alignment: u64,
        bytes: &[u8],
        relocs: &[cranelift_codegen::FinalizedMachReloc],
    ) -> ModuleResult<()> {
        self.inner
            .define_function_bytes(func_id, func, alignment, bytes, relocs)
    }

    fn define_data(&mut self, data_id: DataId, data: &DataDescription) -> ModuleResult<()> {
        self.inner.define_data(data_id, data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_pack(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "avocet-pack-{label}-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        dir.join("module.pack")
    }

    #[test]
    fn packs_round_trip_and_reject_anything_damaged_or_foreign() {
        let path = temp_pack("round-trip");
        let entries: Vec<(&[u8], &[u8])> = vec![(b"k1", b"value one"), (b"k2", b"")];
        assert!(write_pack(&path, "id", entries.iter().copied()));
        let read = read_pack(&path, "id");
        assert_eq!(read.len(), 2);
        assert_eq!(read[b"k1".as_slice()], b"value one");
        assert_eq!(read[b"k2".as_slice()], b"");

        // Another identity, a flipped byte, a truncation, another format: all empty.
        assert!(read_pack(&path, "other").is_empty());
        let good = fs::read(&path).unwrap();
        let mut flipped = good.clone();
        flipped[20] ^= 1;
        fs::write(&path, &flipped).unwrap();
        assert!(read_pack(&path, "id").is_empty());
        fs::write(&path, &good[..good.len() - 1]).unwrap();
        assert!(read_pack(&path, "id").is_empty());
        let mut other_format = good[..good.len() - 32].to_vec();
        other_format[8] = 99;
        let digest = Sha256::digest(&other_format);
        other_format.extend_from_slice(&digest);
        fs::write(&path, &other_format).unwrap();
        assert!(read_pack(&path, "id").is_empty());
        assert!(read_pack(&path.with_extension("missing"), "id").is_empty());

        // Equal entries make equal files, in any order.
        let reversed: Vec<(&[u8], &[u8])> = entries.iter().rev().copied().collect();
        assert!(write_pack(&path, "id", reversed));
        assert_eq!(fs::read(&path).unwrap(), good);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn old_map_layout_function_pack_is_not_reused() {
        let path = temp_pack("old-map-layout");
        for old_identity in [
            "avocet-cranelift-functions",
            "avocet-cranelift-functions-map-layout-v2",
            "avocet-cranelift-functions-map-v1-abi-v3",
            "avocet-cranelift-functions-tuple-layout-v5",
        ] {
            assert!(write_pack(
                &path,
                old_identity,
                [(b"function".as_slice(), b"old code".as_slice())]
            ));
            assert!(read_pack(&path, CRANELIFT_IDENTITY).is_empty());
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn stale_packs_of_the_same_target_are_removed() {
        let path = temp_pack("stale");
        let dir = path.parent().unwrap().to_path_buf();
        for (module, target) in [("app", None), ("gone", None), ("gone", Some("aarch64"))] {
            assert!(write_pack(
                &cranelift_pack_path(&dir, module, target),
                CRANELIFT_IDENTITY,
                []
            ));
        }
        remove_stale_cranelift_packs(&dir, &["app"], None);
        assert!(cranelift_pack_path(&dir, "app", None).exists());
        assert!(!cranelift_pack_path(&dir, "gone", None).exists());
        assert!(cranelift_pack_path(&dir, "gone", Some("aarch64")).exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
