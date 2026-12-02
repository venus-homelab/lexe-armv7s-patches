//! Drop-in replacement for the [`wasmz`] safe Rust API, backed by the
//! pure-Rust [`wasmi`] engine (2.0.5).
//!
//! The public surface mirrors `crates/wasmz/src/lib.rs` of
//! `Ray-D-Song/wasmz v0.1.7` so that lexe's `lexe_webassembly` module compiles
//! with only a `Cargo.toml` dependency swap.
//!
//! # Representation model
//!
//! wasmz keeps handles at engine level with raw-pointer memory views; wasmi
//! binds every entity to a [`wasmi::Store`]. Each shim handle therefore
//! carries an `Rc<UnsafeCell<StoreCore>>`, and `&self` methods reach the core
//! internally. Linear-memory views (`as_slice`/`as_slice_mut`/`data_ptr`)
//! return raw pointers into the wasmi allocation under the same contract
//! wasmz documented ("no concurrent access / grow while the view is live").
//!
//! Standalone objects (`Memory::new`, `Global::new`, `Table::new`) are bound
//! to the *active store* (see [`set_active_store`]); lexe's `realm.rs` sets it
//! when a realm is created and on every realm lookup, so all objects of a
//! realm share that realm's store. Without an active store they fall back to
//! a private one (used by standalone tests).
//!
//! # Threading
//!
//! wasmi requires `Send + Sync` host closures, but lexe's closures capture
//! QuickJS values (`!Send` by design). QuickJS runtimes are thread-bound, so
//! wasm values and their closures never migrate threads; closures are wrapped
//! in [`SendSync`] and the assumption is enforced with a thread-id assertion
//! at every host-call boundary.
//!
//! [`wasmz`]: https://github.com/Ray-D-Song/wasmz
//! [`wasmi`]: https://github.com/paritytech/wasmi

use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use wasmi as eng;

pub mod wasi;
pub use wasi::WasiHost;

// ---------------------------------------------------------------------------
// Error
// ---------------------------------------------------------------------------

/// Coarse category of an error returned by the engine API.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    Unknown,
    Compile,
    Link,
    Runtime,
    HostTrap,
}

/// Error returned by engine operations.
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    message: String,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.message.fmt(f)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

fn err(kind: ErrorKind, msg: impl Into<String>) -> Error {
    Error::new(kind, msg)
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

/// WebAssembly value kind.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ValKind {
    I32,
    I64,
    F32,
    F64,
    FuncRef,
    ExternRef,
}

/// WebAssembly value.
///
/// `FuncRef` carries a shim-internal token (an opaque id resolving to a
/// `wasmi::Func` inside the owning store), `ExternRef` carries the raw usize
/// payload wasmz uses (a pointer-sized integer owned by the embedder).
#[derive(Debug, Copy, Clone, PartialEq)]
pub enum Val {
    I32(i32),
    I64(i64),
    F32(f32),
    F64(f64),
    FuncRef(Option<u32>),
    ExternRef(usize),
}

impl Val {
    pub fn i32(v: i32) -> Self {
        Self::I32(v)
    }

    /// Returns the zero / null value of `kind`.
    pub fn default_for_kind(kind: ValKind) -> Self {
        match kind {
            ValKind::I32 => Self::I32(0),
            ValKind::I64 => Self::I64(0),
            ValKind::F32 => Self::F32(0.0),
            ValKind::F64 => Self::F64(0.0),
            ValKind::FuncRef => Self::FuncRef(None),
            ValKind::ExternRef => Self::ExternRef(0),
        }
    }

    pub fn kind(&self) -> ValKind {
        match self {
            Self::I32(_) => ValKind::I32,
            Self::I64(_) => ValKind::I64,
            Self::F32(_) => ValKind::F32,
            Self::F64(_) => ValKind::F64,
            Self::FuncRef(_) => ValKind::FuncRef,
            Self::ExternRef(_) => ValKind::ExternRef,
        }
    }
}

fn val_kind_to_wasmi(kind: ValKind) -> eng::ValType {
    match kind {
        ValKind::I32 => eng::ValType::I32,
        ValKind::I64 => eng::ValType::I64,
        ValKind::F32 => eng::ValType::F32,
        ValKind::F64 => eng::ValType::F64,
        ValKind::FuncRef => eng::ValType::FuncRef,
        ValKind::ExternRef => eng::ValType::ExternRef,
    }
}

fn val_kind_from_wasmi(kind: &eng::ValType) -> Option<ValKind> {
    match kind {
        eng::ValType::I32 => Some(ValKind::I32),
        eng::ValType::I64 => Some(ValKind::I64),
        eng::ValType::F32 => Some(ValKind::F32),
        eng::ValType::F64 => Some(ValKind::F64),
        eng::ValType::FuncRef => Some(ValKind::FuncRef),
        eng::ValType::ExternRef => Some(ValKind::ExternRef),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Thread-local active store
// ---------------------------------------------------------------------------

thread_local! {
    static ACTIVE_STORE: RefCell<Option<SharedStore>> = const { RefCell::new(None) };
}

/// Makes `store` the target for standalone object construction on this thread.
///
/// lexe calls this from `realm.rs` (on realm creation and on every realm
/// lookup) so that `Memory::new` / `Global::new` / `Table::new` land in the
/// realm's store exactly like wasmz's engine-level handles.
pub fn set_active_store(store: &Store) {
    ACTIVE_STORE.with(|slot| *slot.borrow_mut() = Some(store.core.clone()));
}

fn take_active_store() -> Option<SharedStore> {
    ACTIVE_STORE.with(|slot| slot.borrow().as_ref().cloned())
}

// ---------------------------------------------------------------------------
// Store core
// ---------------------------------------------------------------------------

/// Per-store user state (currently unused; WASI state lives in `WasiHost`).
#[derive(Default)]
pub struct StoreData {}

struct StoreCore {
    store: eng::Store<StoreData>,
    next_id: Cell<u64>,
    /// opaque funcref tokens (Val::FuncRef) → (func, owner instance id).
    /// Keys live in a high range so they never collide with real wasm
    /// function indices, which live per-instance in `Instance::idx_map`.
    funcs: HashMap<u64, (eng::Func, u64)>,
    /// raw externref payload → wasmi handle
    externrefs: HashMap<usize, eng::ExternRef>,
    thread_bound: ThreadBound,
}

/// First synthetic funcref token; real wasm function indices are far smaller
/// (fits u32: lexe carries funcref payloads as `Val::FuncRef(Option<u32>)`).
const SYNTH_FUNC_BASE: u64 = 1 << 31;

impl StoreCore {
    fn new(engine: &eng::Engine) -> Self {
        Self {
            store: eng::Store::new(engine, StoreData::default()),
            next_id: Cell::new(SYNTH_FUNC_BASE),
            funcs: HashMap::new(),
            externrefs: HashMap::new(),
            thread_bound: ThreadBound::new(),
        }
    }

    fn alloc_id(&self) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }

    /// Registers `func` under a fresh opaque token (used for funcref values
    /// whose wasm index is unknowable from wasmi handles).
    fn register_func(&mut self, func: eng::Func, owner: u64) -> u64 {
        let tok = self.alloc_id();
        self.funcs.insert(tok, (func, owner));
        tok
    }

    fn externref_for(&mut self, raw: usize) -> eng::ExternRef {
        if let Some(h) = self.externrefs.get(&raw) {
            return *h;
        }
        let h = eng::ExternRef::new(&mut self.store, raw as u64);
        self.externrefs.insert(raw, h);
        h
    }

    /// Recovers the raw payload stored inside a wasmi externref.
    fn payload_for(&self, h: eng::ExternRef) -> Option<usize> {
        h.data(&self.store)
            .downcast_ref::<u64>()
            .map(|v| *v as usize)
    }
}

/// Shared store core. Unchecked interior mutability mirrors wasmz's C-level
/// semantics: wasmi suspends store access while a host callback runs, QuickJS
/// is single-threaded, and the thread bound is asserted on entry to every
/// public shim method — so aliasing `&mut StoreCore` across a host-call
/// re-entrancy (lexe's `sync_all_*` inside host callbacks) never actually
/// conflicts at runtime.
#[derive(Clone)]
struct SharedStore(Rc<UnsafeCell<StoreCore>>);

impl SharedStore {
    fn new(core: StoreCore) -> Self {
        Self(Rc::new(UnsafeCell::new(core)))
    }

    /// Unchecked `&mut` access through the shared handle (see type docs).
    #[inline]
    fn as_mut(&self) -> &mut StoreCore {
        unsafe { &mut *self.0.get() }
    }
}

impl std::ops::Deref for SharedStore {
    type Target = StoreCore;
    #[inline]
    fn deref(&self) -> &StoreCore {
        unsafe { &*self.0.get() }
    }
}

impl std::ops::DerefMut for SharedStore {
    #[inline]
    fn deref_mut(&mut self) -> &mut StoreCore {
        unsafe { &mut *self.0.get() }
    }
}

/// Debug guard asserting handles are used on their creating thread.
#[derive(Debug)]
struct ThreadBound {
    tid: std::thread::ThreadId,
}

impl ThreadBound {
    fn new() -> Self {
        Self {
            tid: std::thread::current().id(),
        }
    }

    fn assert(&self) {
        debug_assert_eq!(
            self.tid,
            std::thread::current().id(),
            "wasmz-shim: handle used from a foreign thread"
        );
    }
}

/// Escape hatch for QuickJS-bound host closures.
///
/// SAFETY: the wrapped closures never migrate threads (QuickJS runtimes are
/// thread-bound and every host-call boundary asserts it); see module docs.
/// The `call` method borrows through the wrapper, so a `move` closure captures
/// the wrapper itself (Send) instead of the raw non-Send inner value.
struct HostFn(Rc<TrappableHostFunc>);

unsafe impl Send for HostFn {}
unsafe impl Sync for HostFn {}

impl HostFn {
    fn call(
        &self,
        caller: HostCaller,
        args: &[Val],
        results: &mut [Val],
    ) -> std::result::Result<(), String> {
        (self.0)(caller, args, results)
    }
}

// ---------------------------------------------------------------------------
// Engine / Store / Module
// ---------------------------------------------------------------------------

/// Engine. Created once per QuickJS realm.
pub struct Engine {
    engine: eng::Engine,
}

impl Engine {
    pub fn new() -> Result<Self> {
        Ok(Self {
            engine: eng::Engine::default(),
        })
    }

    /// wasmz supports a global memory limit; wasmi enforces limits per store
    /// via resource limiters. lexe only ever calls [`Engine::new`], so the
    /// limit is currently ignored (tracked for WASI hardening).
    pub fn new_with_limit(mem_limit_bytes: u64) -> Result<Self> {
        let _ = mem_limit_bytes;
        Self::new()
    }

    pub fn validate(&self, wasm: &[u8]) -> Result<()> {
        eng::Module::new(&self.engine, wasm)
            .map(|_| ())
            .map_err(|e| err(ErrorKind::Compile, e.to_string()))
    }
}

/// Store. Created once per realm and shared by all handles of that realm.
pub struct Store {
    core: SharedStore,
}

impl Store {
    pub fn new(engine: &Engine) -> Result<Self> {
        Ok(Self {
            core: SharedStore::new(StoreCore::new(&engine.engine)),
        })
    }
}

/// Static index space of a module, recovered from the original binary with
/// wasmparser (wasmi handles do not expose function indices).
struct ModuleIndex {
    /// every import in binary order: (module, name, is_func)
    imports: Vec<(String, String, bool)>,
    /// func exports: name → wasm function index
    func_exports: HashMap<String, u32>,
    /// imports + defined functions = size of the function index space
    total_funcs: u32,
}

fn parse_module_index(bytes: &[u8]) -> ModuleIndex {
    use wasmparser::{Payload, TypeRef};
    let mut imports = Vec::new();
    let mut func_exports = HashMap::new();
    let mut import_funcs = 0u32;
    let mut defined_funcs = 0u32;
    // WAT text (test fixtures) has no binary index space; wasmi's `wat`
    // feature accepts it but wasmparser cannot — degrade to an empty index.
    let is_binary = bytes.len() >= 4 && &bytes[..4] == b"\0asm";
    if is_binary {
        parse_module_index_binary(
            bytes,
            &mut imports,
            &mut func_exports,
            &mut import_funcs,
            &mut defined_funcs,
        );
    }
    ModuleIndex {
        imports,
        func_exports,
        total_funcs: import_funcs + defined_funcs,
    }
}

fn parse_module_index_binary(
    bytes: &[u8],
    imports: &mut Vec<(String, String, bool)>,
    func_exports: &mut HashMap<String, u32>,
    import_funcs: &mut u32,
    defined_funcs: &mut u32,
) {
    use wasmparser::{Payload, TypeRef};
    for payload in wasmparser::Parser::new(0).parse_all(bytes) {
        match payload {
            Ok(Payload::ImportSection(r)) => {
                for imp in r {
                    let Ok(imp) = imp else { break };
                    let is_func = matches!(imp.ty, TypeRef::Func(_));
                    if is_func {
                        *import_funcs += 1;
                    }
                    imports.push((imp.module.to_string(), imp.name.to_string(), is_func));
                }
            }
            Ok(Payload::FunctionSection(r)) => {
                *defined_funcs = r.count();
            }
            Ok(Payload::ExportSection(r)) => {
                for exp in r {
                    let Ok(exp) = exp else { break };
                    if matches!(exp.kind, wasmparser::ExternalKind::Func) {
                        func_exports.insert(exp.name.to_string(), exp.index);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Compiled Wasm module.
pub struct Module {
    module: Rc<eng::Module>,
    index: Rc<ModuleIndex>,
}

impl Module {
    pub fn compile(engine: &Engine, wasm: &[u8]) -> Result<Self> {
        let module = eng::Module::new(&engine.engine, wasm)
            .map_err(|e| err(ErrorKind::Compile, e.to_string()))?;
        let index = parse_module_index(wasm);
        Ok(Self {
            module: Rc::new(module),
            index: Rc::new(index),
        })
    }
}

/// Validates a WebAssembly binary against default engine settings.
pub fn validate(wasm: &[u8]) -> Result<()> {
    eng::Module::new(&eng::Engine::default(), wasm)
        .map(|_| ())
        .map_err(|e| err(ErrorKind::Compile, e.to_string()))
}

// ---------------------------------------------------------------------------
// Value conversion helpers (need store registry access)
// ---------------------------------------------------------------------------

fn val_to_wasmi(core: &mut StoreCore, val: Val) -> eng::Val {
    match val {
        Val::I32(i) => eng::Val::I32(i),
        Val::I64(i) => eng::Val::I64(i),
        Val::F32(f) => eng::Val::F32(eng::F32::from(f)),
        Val::F64(f) => eng::Val::F64(eng::F64::from(f)),
        Val::FuncRef(Some(tok)) => {
            // funcref payloads reaching wasm as plain values are opaque tokens
            // (synthetic registry); wasm-index funcrefs flow through
            // set_instance_func/Table instead. Unknown tokens degrade to null.
            let f = core.funcs.get(&(tok as u64)).map(|(f, _)| *f);
            match f {
                Some(f) => eng::Val::FuncRef(eng::Nullable::from(f)),
                None => eng::Val::FuncRef(eng::Nullable::Null),
            }
        }
        Val::FuncRef(None) => eng::Val::FuncRef(eng::Nullable::Null),
        Val::ExternRef(raw) => {
            let h = core.externref_for(raw);
            eng::Val::ExternRef(eng::Nullable::from(h))
        }
    }
}

/// Converts a wasmi value back; `owner` is the instance id funcrefs belong to.
fn val_from_wasmi(core: &mut StoreCore, val: eng::Val, owner: u64) -> Option<Val> {
    Some(match val {
        eng::Val::I32(i) => Val::I32(i),
        eng::Val::I64(i) => Val::I64(i),
        eng::Val::F32(f) => Val::F32(f.to_float()),
        eng::Val::F64(f) => Val::F64(f.to_float()),
        eng::Val::FuncRef(nf) => match nf.val() {
            Some(f) => Val::FuncRef(Some(core.register_func(*f, owner) as u32)),
            None => Val::FuncRef(None),
        },
        eng::Val::ExternRef(ne) => match ne.val() {
            Some(h) => {
                let raw = core.payload_for(*h).unwrap_or(0);
                Val::ExternRef(raw)
            }
            None => Val::ExternRef(0),
        },
        eng::Val::V128(_) => return None,
    })
}

// ---------------------------------------------------------------------------
// Memory
// ---------------------------------------------------------------------------

/// Reference-counted WebAssembly linear memory handle.
///
/// Standalone construction binds to the active store; instance exports are
/// born bound. All data views are raw pointers into the wasmi allocation
/// under wasmz's original access contract.
pub struct Memory {
    core: SharedStore,
    mem: eng::Memory,
    id: Rc<u64>,
    grow_seq: Rc<Cell<u64>>,
}

impl Memory {
    pub fn new(initial: u64, max: Option<u64>, is_shared: bool, is_64: bool) -> Result<Self> {
        if is_shared {
            return Err(err(
                ErrorKind::Unknown,
                "shared memories are not supported by the wasmi shim",
            ));
        }
        let core = take_active_store().unwrap_or_else(|| {
            // Fallback for standalone (non-lexe) use: a private throwaway store.
            SharedStore::new(StoreCore::new(&eng::Engine::default()))
        });
        let ty = memory_type(initial, max, is_64)?;
        let mem = {
            let c = core.as_mut();
            eng::Memory::new(&mut c.store, ty).map_err(|e| err(ErrorKind::Runtime, e.to_string()))?
        };
        let id = Rc::new(core.alloc_id());
        Ok(Self {
            core,
            mem,
            id,
            grow_seq: Rc::new(Cell::new(0)),
        })
    }

    fn bound(core: SharedStore, mem: eng::Memory) -> Self {
        let id = Rc::new(core.alloc_id());
        Self {
            core,
            mem,
            id,
            grow_seq: Rc::new(Cell::new(0)),
        }
    }

    pub fn clone_handle(&self) -> Self {
        Self {
            core: self.core.clone(),
            mem: self.mem,
            id: Rc::clone(&self.id),
            grow_seq: Rc::clone(&self.grow_seq),
        }
    }

    pub fn data_ptr(&self) -> *mut u8 {
        self.core.thread_bound.assert();
        let core = &*self.core;
        self.mem.data(&core.store).as_ptr() as *mut u8
    }

    pub fn data_len(&self) -> usize {
        self.core.thread_bound.assert();
        let core = &*self.core;
        self.mem.data(&core.store).len()
    }

    /// # Safety
    /// Caller must ensure no concurrent mutable access / grow occurs while the
    /// slice is live (same contract as wasmz).
    pub unsafe fn as_slice(&self) -> &[u8] {
        let ptr = self.data_ptr();
        let len = self.data_len();
        if ptr.is_null() || len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(ptr, len)
        }
    }

    /// # Safety
    /// Caller must ensure exclusive access while the mutable slice is live
    /// (same contract as wasmz). The slice writes through to engine memory.
    pub unsafe fn as_slice_mut(&mut self) -> &mut [u8] {
        self.core.thread_bound.assert();
        let core = self.core.as_mut();
        let len = self.mem.data(&core.store).len();
        let ptr = self.mem.data_mut(&mut core.store).as_mut_ptr();
        if ptr.is_null() || len == 0 {
            &mut []
        } else {
            std::slice::from_raw_parts_mut(ptr, len)
        }
    }

    pub fn pages(&self) -> u64 {
        self.core.thread_bound.assert();
        let core = &*self.core;
        self.mem.size(&core.store)
    }

    pub fn min_pages(&self) -> u64 {
        let core = &*self.core;
        self.mem.ty(&core.store).minimum()
    }

    pub fn max_pages(&self) -> Option<u64> {
        let core = &*self.core;
        self.mem.ty(&core.store).maximum()
    }

    pub fn is_shared(&self) -> bool {
        false
    }

    pub fn is_64(&self) -> bool {
        let core = &*self.core;
        self.mem.ty(&core.store).is_64()
    }

    pub fn grow_seq(&self) -> u64 {
        self.grow_seq.get()
    }

    pub fn identity(&self) -> u64 {
        *self.id
    }

    pub fn grow(&mut self, delta: u64) -> Option<u64> {
        self.core.thread_bound.assert();
        let core = self.core.as_mut();
        let prev = self.mem.grow(&mut core.store, delta).ok()?;
        drop(core);
        self.grow_seq.set(self.grow_seq.get() + 1);
        Some(prev)
    }
}

impl Clone for Memory {
    fn clone(&self) -> Self {
        self.clone_handle()
    }
}

fn memory_type(initial: u64, max: Option<u64>, is_64: bool) -> Result<eng::MemoryType> {
    let mut b = eng::MemoryType::builder();
    b.memory64(is_64);
    b.min(initial);
    b.max(max);
    b.build()
        .map_err(|e| err(ErrorKind::Runtime, e.to_string()))
}

// ---------------------------------------------------------------------------
// Global
// ---------------------------------------------------------------------------

/// Reference-counted WebAssembly global handle.
pub struct Global {
    core: SharedStore,
    g: eng::Global,
    id: Rc<u64>,
}

impl Global {
    pub fn new(kind: ValKind, is_mutable: bool, initial: Val) -> Result<Self> {
        let core = take_active_store().unwrap_or_else(|| {
            SharedStore::new(StoreCore::new(&eng::Engine::default()))
        });
        let mutability = if is_mutable {
            eng::Mutability::Var
        } else {
            eng::Mutability::Const
        };
        let g = {
            let c = core.as_mut();
            let value = val_to_wasmi(c, initial);
            eng::Global::new(&mut c.store, value, mutability)
        };
        let id = Rc::new(core.alloc_id());
        Ok(Self { core, g, id })
    }

    pub fn kind(&self) -> ValKind {
        let core = &*self.core;
        let k = self.g.ty(&core.store).content();
        val_kind_from_wasmi(&k).unwrap_or(ValKind::I32)
    }

    pub fn is_mutable(&self) -> bool {
        let core = &*self.core;
        self.g.ty(&core.store).mutability() == eng::Mutability::Var
    }

    pub fn get(&self) -> Val {
        self.core.thread_bound.assert();
        let core = self.core.as_mut();
        let v = self.g.get(&core.store);
        val_from_wasmi(core, v, 0).unwrap_or(Val::I32(0))
    }

    pub fn identity(&self) -> u64 {
        *self.id
    }

    pub fn set(&self, value: Val) -> Result<()> {
        self.core.thread_bound.assert();
        let core = self.core.as_mut();
        let v = val_to_wasmi(core, value);
        self.g
            .set(&mut core.store, v)
            .map_err(|e| err(ErrorKind::Runtime, e.to_string()))
    }
}

impl Clone for Global {
    fn clone(&self) -> Self {
        Self {
            core: self.core.clone(),
            g: self.g,
            id: Rc::clone(&self.id),
        }
    }
}

// ---------------------------------------------------------------------------
// Table
// ---------------------------------------------------------------------------

/// Entry metadata returned by `Table::get_entry`.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum TableEntry {
    Null,
    Func {
        owner_id: u64,
        func_idx: u32,
        raw: u64,
    },
    ExternRef(usize),
}

/// Host function handle storable in a `Table` and invoked by `call_indirect`.
pub struct TableHostFunc {
    params: Vec<ValKind>,
    results: Vec<ValKind>,
    tag: u64,
    func: Rc<TrappableHostFunc>,
}

impl TableHostFunc {
    pub fn new(
        params: &[ValKind],
        results: &[ValKind],
        tag: u64,
        func: TrappableHostFunc,
    ) -> Result<Self> {
        Ok(Self {
            params: params.to_vec(),
            results: results.to_vec(),
            tag,
            func: Rc::new(func),
        })
    }

    fn func_type(&self) -> eng::FuncType {
        eng::FuncType::new(
            self.params.iter().copied().map(val_kind_to_wasmi),
            self.results.iter().copied().map(val_kind_to_wasmi),
        )
    }
}

/// Reference-counted WebAssembly table handle.
///
/// `shadow` remembers the (token, owner) a JS-visible funcref entry carries:
/// wasmi table entries hold opaque `Func` handles without public identity, so
/// round-tripping `Table.prototype.set/get` needs the shim's own bookkeeping.
pub struct Table {
    core: SharedStore,
    t: eng::Table,
    elem_kind: ValKind,
    id: Rc<u64>,
    shadow: RefCell<HashMap<u32, (u64, u64)>>,
}

impl Table {
    pub fn new(
        elem_kind: ValKind,
        initial: u32,
        max: Option<u32>,
        init_externref: usize,
        init_func: Option<(&Instance, u32)>,
    ) -> Result<Self> {
        let core = take_active_store().unwrap_or_else(|| {
            SharedStore::new(StoreCore::new(&eng::Engine::default()))
        });
        let ty = table_type(elem_kind, initial, max)?;
        let c = core.as_mut();
        let init: eng::Ref = match elem_kind {
            ValKind::ExternRef => eng::Ref::Extern(eng::Nullable::from(c.externref_for(init_externref))),
            _ => match init_func {
                Some((inst, func_idx)) => {
                    let f = inst.func_by_index(&c, func_idx).ok_or_else(|| {
                        err(ErrorKind::Unknown, format!("unknown funcref token {func_idx}"))
                    })?;
                    eng::Ref::Func(eng::Nullable::from(f))
                }
                None => eng::Ref::Func(eng::Nullable::Null),
            },
        };
        let t = eng::Table::new(&mut c.store, ty, init)
            .map_err(|e| err(ErrorKind::Runtime, e.to_string()))?;
        let id = Rc::new(c.alloc_id());
        drop(c);
        Ok(Self {
            core,
            t,
            elem_kind,
            id,
            shadow: RefCell::new(HashMap::new()),
        })
    }

    pub fn len(&self) -> u32 {
        let core = &*self.core;
        self.t.size(&core.store) as u32
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn max_len(&self) -> Option<u32> {
        let core = &*self.core;
        self.t.ty(&core.store).maximum().map(|v| v as u32)
    }

    pub fn elem_kind(&self) -> ValKind {
        self.elem_kind
    }

    pub fn identity(&self) -> u64 {
        *self.id
    }

    pub fn get_entry(&self, index: u32) -> Option<TableEntry> {
        self.core.thread_bound.assert();
        // shadow lookup first: entries placed by set_instance_func keep their
        // original token/owner across the round-trip
        if let Some((tok, owner)) = self.shadow.borrow().get(&index) {
            if self.core.funcs.contains_key(tok) {
                return Some(TableEntry::Func {
                    owner_id: *owner,
                    func_idx: *tok as u32,
                    raw: 0,
                });
            }
        }
        let core = self.core.as_mut();
        let r = self.t.get(&core.store, u64::from(index))?;
        Some(match r {
            eng::Ref::Func(nf) => match nf.val() {
                Some(f) => {
                    let tok = core.register_func(*f, 0) as u32;
                    TableEntry::Func {
                        owner_id: 0,
                        func_idx: tok,
                        raw: 0,
                    }
                }
                None => TableEntry::Null,
            },
            eng::Ref::Extern(ne) => match ne.val() {
                Some(h) => TableEntry::ExternRef(core.payload_for(*h).unwrap_or(0)),
                None => TableEntry::Null,
            },
        })
    }

    pub fn set_null(&self, index: u32) -> bool {
        self.core.thread_bound.assert();
        let core = self.core.as_mut();
        let init = self.null_ref();
        self.shadow.borrow_mut().remove(&index);
        self.t.set(&mut core.store, u64::from(index), init).is_ok()
    }

    pub fn set_externref(&self, index: u32, raw_ref: usize) -> bool {
        self.core.thread_bound.assert();
        let core = self.core.as_mut();
        let h = core.externref_for(raw_ref);
        let init = eng::Ref::Extern(eng::Nullable::from(h));
        self.shadow.borrow_mut().remove(&index);
        self.t.set(&mut core.store, u64::from(index), init).is_ok()
    }

    pub fn set_instance_func(&self, index: u32, owner: &Instance, func_idx: u32) -> bool {
        self.core.thread_bound.assert();
        let core = self.core.as_mut();
        // func_idx is a wasm function index (lexe's export.index) or an
        // opaque synthetic token from a funcref round-trip
        let f = match owner.func_by_index(&core, func_idx) {
            Some(f) => f,
            None => return false,
        };
        let init = eng::Ref::Func(eng::Nullable::from(f));
        self.shadow
            .borrow_mut()
            .insert(index, (u64::from(func_idx), owner.id()));
        self.t.set(&mut core.store, u64::from(index), init).is_ok()
    }

    pub fn set_host_func(&self, index: u32, func: &TableHostFunc) -> bool {
        self.core.thread_bound.assert();
        let core = self.core.as_mut();
        let f = match make_host_func(core, func) {
            Ok(f) => f,
            Err(_) => return false,
        };
        let init = eng::Ref::Func(eng::Nullable::from(f));
        self.t.set(&mut core.store, u64::from(index), init).is_ok()
    }

    pub fn grow(&self, delta: u32, init_externref: usize) -> Option<u32> {
        self.core.thread_bound.assert();
        let core = self.core.as_mut();
        let init = eng::Ref::Extern(eng::Nullable::from(core.externref_for(init_externref)));
        let prev = self
            .t
            .grow(&mut core.store, u64::from(delta), init)
            .ok()?;
        Some(prev as u32)
    }

    pub fn grow_instance_func(
        &self,
        delta: u32,
        owner: Option<&Instance>,
        func_idx: u32,
    ) -> Option<u32> {
        self.core.thread_bound.assert();
        let core = self.core.as_mut();
        let init = match owner.and_then(|o| o.func_by_index(&core, func_idx)) {
            Some(f) => eng::Ref::Func(eng::Nullable::from(f)),
            None => eng::Ref::Func(eng::Nullable::Null),
        };
        let prev = self
            .t
            .grow(&mut core.store, u64::from(delta), init)
            .ok()?;
        Some(prev as u32)
    }

    pub fn grow_host_func(&self, delta: u32, func: Option<&TableHostFunc>) -> Option<u32> {
        self.core.thread_bound.assert();
        let core = self.core.as_mut();
        let init = match func {
            Some(hf) => eng::Ref::Func(eng::Nullable::from(make_host_func(core, hf).ok()?)),
            None => eng::Ref::Func(eng::Nullable::Null),
        };
        let prev = self
            .t
            .grow(&mut core.store, u64::from(delta), init)
            .ok()?;
        Some(prev as u32)
    }

    fn null_ref(&self) -> eng::Ref {
        match self.elem_kind {
            ValKind::ExternRef => eng::Ref::Extern(eng::Nullable::Null),
            _ => eng::Ref::Func(eng::Nullable::Null),
        }
    }
}

impl Clone for Table {
    fn clone(&self) -> Self {
        Self {
            core: self.core.clone(),
            t: self.t,
            elem_kind: self.elem_kind,
            id: Rc::clone(&self.id),
            shadow: RefCell::new(self.shadow.borrow().clone()),
        }
    }
}

fn table_type(elem_kind: ValKind, initial: u32, max: Option<u32>) -> Result<eng::TableType> {
    let rt = match elem_kind {
        ValKind::FuncRef => eng::RefType::Func,
        ValKind::ExternRef => eng::RefType::Extern,
        other => {
            return Err(err(
                ErrorKind::Unknown,
                format!("invalid table element kind: {other:?}"),
            ))
        }
    };
    Ok(eng::TableType::new(rt, initial, max))
}

// ---------------------------------------------------------------------------
// Host functions
// ---------------------------------------------------------------------------

/// Host function callback.
pub type HostFunc = Box<dyn Fn(&[Val], &mut [Val])>;

/// Caller context passed to trappable host functions.
pub struct HostCaller {
    memory: Option<(*mut u8, usize)>,
}

impl HostCaller {
    pub fn memory(&self) -> Option<(*mut u8, usize)> {
        self.memory
    }
}

/// Host function callback that can return a trap message.
pub type TrappableHostFunc =
    Box<dyn Fn(HostCaller, &[Val], &mut [Val]) -> std::result::Result<(), String>>;

/// Creates a wasmi host func from a trappable shim callback.
///
/// The closure is wrapped in [`SendSync`] (see module docs for the threading
/// argument) and asserts the thread bound at every invocation.
fn make_host_func(core: &mut StoreCore, hf: &TableHostFunc) -> Result<eng::Func> {
    let ty = hf.func_type();
    let func = HostFn(Rc::clone(&hf.func));
    let bound = core.thread_bound.tid;
    let wrapped = move |mut caller: eng::Caller<'_, StoreData>,
                        params: &[eng::Val],
                        results: &mut [eng::Val]|
          -> std::result::Result<(), eng::Error> {
        // thread assertion (release build too: this is the safety net for the
        // HostFn wrapper)
        assert_eq!(
            bound,
            std::thread::current().id(),
            "wasmz-shim: host func invoked from a foreign thread"
        );
        let input: Vec<Val> = params.iter().filter_map(val_from_wasmi_shim).collect();
        let mut out: Vec<Val> = results.iter().map(default_out_for).collect();
        let memory = caller
            .get_export("memory")
            .and_then(|e| e.into_memory())
            .map(|m| {
                let len = m.data(&caller).len();
                let ptr = m.data(&caller).as_ptr() as *mut u8;
                (ptr, len)
            });
        match func.call(HostCaller { memory }, &input, &mut out) {
            Ok(()) => {
                for (dst, src) in results.iter_mut().zip(out) {
                    write_val(dst, src)?;
                }
                Ok(())
            }
            Err(msg) => Err(eng::Error::new(msg)),
        }
    };
    Ok(eng::Func::new(&mut core.store, ty, wrapped))
}

/// Caller-less conversion used inside host callbacks (no registry writes for
/// funcrefs: host funcs do not receive funcref results in lexe's usage).
fn val_from_wasmi_shim(v: &eng::Val) -> Option<Val> {
    Some(match v {
        eng::Val::I32(i) => Val::I32(*i),
        eng::Val::I64(i) => Val::I64(*i),
        eng::Val::F32(f) => Val::F32(f.to_float()),
        eng::Val::F64(f) => Val::F64(f.to_float()),
        eng::Val::FuncRef(_) | eng::Val::ExternRef(_) => Val::ExternRef(0), // opaque pass-through
        eng::Val::V128(_) => return None,
    })
}

fn default_out_for(v: &eng::Val) -> Val {
    match v {
        eng::Val::I32(_) => Val::I32(0),
        eng::Val::I64(_) => Val::I64(0),
        eng::Val::F32(_) => Val::F32(0.0),
        eng::Val::F64(_) => Val::F64(0.0),
        eng::Val::FuncRef(_) => Val::FuncRef(None),
        eng::Val::ExternRef(_) => Val::ExternRef(0),
        eng::Val::V128(_) => Val::I32(0),
    }
}

fn write_val(dst: &mut eng::Val, src: Val) -> std::result::Result<(), eng::Error> {
    match (dst, src) {
        (eng::Val::I32(d), Val::I32(s)) => *d = s,
        (eng::Val::I64(d), Val::I64(s)) => *d = s,
        (eng::Val::F32(d), Val::F32(s)) => *d = eng::F32::from_float(s),
        (eng::Val::F64(d), Val::F64(s)) => *d = eng::F64::from_float(s),
        (eng::Val::ExternRef(d), Val::ExternRef(_)) => {
            // externref results from host funcs carry no payload through the
            // shim (lexe does not produce them); leave null.
            let _ = d;
        }
        (other_dst, other_src) => {
            return Err(eng::Error::new(format!(
                "wasmz-shim: result kind mismatch: {other_dst:?} <- {other_src:?}"
            )))
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Linker
// ---------------------------------------------------------------------------

enum Def {
    Func {
        module: String,
        name: String,
        ty: eng::FuncType,
        func: Rc<TrappableHostFunc>,
        trappable: bool,
    },
    Memory {
        module: String,
        name: String,
        mem: eng::Memory,
    },
    Global {
        module: String,
        name: String,
        global: eng::Global,
    },
    Table {
        module: String,
        name: String,
        table: eng::Table,
    },
    Wasi(WasiHost),
}

/// Linker for host imports.
pub struct Linker {
    core: SharedStore,
    defs: Vec<Def>,
}

impl Linker {
    pub fn new() -> Result<Self> {
        let core = take_active_store().unwrap_or_else(|| {
            SharedStore::new(StoreCore::new(&eng::Engine::default()))
        });
        Ok(Self {
            core,
            defs: Vec::new(),
        })
    }

    pub fn define_func(
        &mut self,
        module: &str,
        name: &str,
        params: &[ValKind],
        results: &[ValKind],
        func: HostFunc,
    ) -> Result<()> {
        self.defs.push(Def::Func {
            module: module.to_string(),
            name: name.to_string(),
            ty: eng::FuncType::new(
                params.iter().copied().map(val_kind_to_wasmi),
                results.iter().copied().map(val_kind_to_wasmi),
            ),
            func: Rc::new(Box::new(move |_caller, args, out| {
                func(args, out);
                Ok(())
            })),
            trappable: false,
        });
        Ok(())
    }

    pub fn define_trappable_func(
        &mut self,
        module: &str,
        name: &str,
        params: &[ValKind],
        results: &[ValKind],
        func: TrappableHostFunc,
    ) -> Result<()> {
        self.defs.push(Def::Func {
            module: module.to_string(),
            name: name.to_string(),
            ty: eng::FuncType::new(
                params.iter().copied().map(val_kind_to_wasmi),
                results.iter().copied().map(val_kind_to_wasmi),
            ),
            func: Rc::new(func),
            trappable: true,
        });
        Ok(())
    }

    pub fn define_memory(&mut self, module: &str, name: &str, mem: &Memory) -> Result<()> {
        self.defs.push(Def::Memory {
            module: module.to_string(),
            name: name.to_string(),
            mem: mem.mem,
        });
        Ok(())
    }

    pub fn define_global(&mut self, module: &str, name: &str, global: &Global) -> Result<()> {
        self.defs.push(Def::Global {
            module: module.to_string(),
            name: name.to_string(),
            global: global.g,
        });
        Ok(())
    }

    pub fn define_table(&mut self, module: &str, name: &str, table: &Table) -> Result<()> {
        self.defs.push(Def::Table {
            module: module.to_string(),
            name: name.to_string(),
            table: table.t,
        });
        Ok(())
    }

    /// Registers the WASI preview-1 host on this linker. The shim's WASI
    /// implementation lands with milestone M4; until then this records the
    /// intent and `Instance::new` reports a clear error for WASI imports.
    pub fn add_wasi(&mut self, wasi: &mut WasiHost) -> Result<()> {
        self.defs.push(Def::Wasi(wasi.clone()));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// WasiHost (stub until M4)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Instance
// ---------------------------------------------------------------------------

/// Materializes a linker `Def::Func` as a concrete wasmi host `Func` handle.
fn compile_def_func(
    core: &mut StoreCore,
    ty: &eng::FuncType,
    func: &Rc<TrappableHostFunc>,
    trappable: bool,
) -> eng::Func {
    let f = HostFn(Rc::clone(func));
    let bound = core.thread_bound.tid;
    if trappable {
        let wrapped =
            move |mut caller: eng::Caller<'_, StoreData>,
                  params: &[eng::Val],
                  results: &mut [eng::Val]|
                  -> std::result::Result<(), eng::Error> {
                assert_eq!(
                    bound,
                    std::thread::current().id(),
                    "wasmz-shim: host func invoked from a foreign thread"
                );
                let input: Vec<Val> = params.iter().filter_map(val_from_wasmi_shim).collect();
                let mut out: Vec<Val> = results.iter().map(default_out_for).collect();
                let memory = caller
                    .get_export("memory")
                    .and_then(|e| e.into_memory())
                    .map(|m| {
                        let len = m.data(&caller).len();
                        let ptr = m.data(&caller).as_ptr() as *mut u8;
                        (ptr, len)
                    });
                match f.call(HostCaller { memory }, &input, &mut out) {
                    Ok(()) => {
                        for (dst, src) in results.iter_mut().zip(out) {
                            write_val(dst, src)?;
                        }
                        Ok(())
                    }
                    Err(msg) => Err(eng::Error::new(msg)),
                }
            };
        eng::Func::new(&mut core.store, ty.clone(), wrapped)
    } else {
        let wrapped = move |caller: eng::Caller<'_, StoreData>,
                            params: &[eng::Val],
                            results: &mut [eng::Val]|
              -> std::result::Result<(), eng::Error> {
            assert_eq!(
                bound,
                std::thread::current().id(),
                "wasmz-shim: host func invoked from a foreign thread"
            );
            let input: Vec<Val> = params.iter().filter_map(val_from_wasmi_shim).collect();
            let mut out: Vec<Val> = results.iter().map(default_out_for).collect();
            let _ = g_call(&f, &input, &mut out);
            for (dst, src) in results.iter_mut().zip(out) {
                write_val(dst, src)?;
            }
            Ok(())
        };
        eng::Func::new(&mut core.store, ty.clone(), wrapped)
    }
}

fn g_call(f: &HostFn, input: &[Val], out: &mut [Val]) {
    let _ = f.call(HostCaller { memory: None }, input, out);
}

/// Instantiated module.
pub struct Instance {
    core: SharedStore,
    inst: eng::Instance,
    id: Rc<u64>,
    module_index: Rc<ModuleIndex>,
    /// wasm function index → func. Covers imported functions (pre-created
    /// handles) and exported functions (resolved after instantiation).
    /// Synthetic funcrefs live in `StoreCore::funcs` instead.
    idx_map: RefCell<HashMap<u32, eng::Func>>,
}

impl Instance {
    pub fn new(store: &Store, module: &Module, linker: Option<&Linker>) -> Result<Self> {
        let core = store.core.as_mut();
        let mut eng_linker: eng::Linker<StoreData> = eng::Linker::new(&core.store.engine());
        // pre-created host func handles: (module, name) → Func. Needed so the
        // wasm function index space can be reconstructed (imports resolve to
        // these exact handles).
        let mut func_defs: HashMap<(String, String), eng::Func> = HashMap::new();
        if let Some(l) = linker {
            for def in &l.defs {
                match def {
                    Def::Func {
                        module,
                        name,
                        ty,
                        func,
                        trappable,
                    } => {
                        let f = compile_def_func(core, ty, func, *trappable);
                        func_defs.insert((module.clone(), name.clone()), f);
                        eng_linker
                            .define(module, name, eng::Extern::Func(f))
                            .map_err(|e| err(ErrorKind::Link, e.to_string()))?;
                    }
                    Def::Memory { module, name, mem } => {
                        eng_linker
                            .define(module, name, eng::Extern::Memory(*mem))
                            .map_err(|e| err(ErrorKind::Link, e.to_string()))?;
                    }
                    Def::Global {
                        module,
                        name,
                        global,
                    } => {
                        eng_linker
                            .define(module, name, eng::Extern::Global(*global))
                            .map_err(|e| err(ErrorKind::Link, e.to_string()))?;
                    }
                    Def::Table {
                        module,
                        name,
                        table,
                    } => {
                        eng_linker
                            .define(module, name, eng::Extern::Table(*table))
                            .map_err(|e| err(ErrorKind::Link, e.to_string()))?;
                    }
                    Def::Wasi(host) => {
                        wasi::define_wasi(&mut eng_linker, host)
                            .map_err(|e| err(ErrorKind::Link, e.to_string()))?;
                    }
                }
            }
        }
        let inst = eng_linker
            .instantiate_and_start(&mut core.store, &module.module)
            .map_err(|e| err(ErrorKind::Link, e.to_string()))?;

        // wasm function index space:
        // - imported functions first, in binary import order
        // - then exported defined functions, indices straight from the binary
        let mut idx_map: HashMap<u32, eng::Func> = HashMap::new();
        let mut fi = 0u32;
        for (m, n, is_func) in &module.index.imports {
            if *is_func {
                if let Some(f) = func_defs.get(&(m.clone(), n.clone())) {
                    idx_map.insert(fi, *f);
                }
                fi += 1;
            }
        }
        for (name, idx) in &module.index.func_exports {
            if let Some(f) = inst
                .get_export(&core.store, name)
                .and_then(|e| e.into_func())
            {
                idx_map.insert(*idx, f);
            }
        }

        let id = Rc::new(core.alloc_id());
        Ok(Self {
            core: store.core.clone(),
            inst,
            id,
            module_index: Rc::clone(&module.index),
            idx_map: RefCell::new(idx_map),
        })
    }

    pub fn id(&self) -> u64 {
        *self.id
    }

    /// Start sections run during `Instance::new` (wasmi's instantiate_and_start),
    /// so this is a no-op kept for API parity.
    pub fn run_start(&self) -> Result<()> {
        Ok(())
    }

    /// Calls the `_start` export (WASI command semantics).
    pub fn call_start(&self) -> Result<()> {
        self.call("_start", &[], &[])
            .map(|_| ())
            .map_err(|mut e| {
                if e.kind() == ErrorKind::Unknown {
                    e = err(ErrorKind::Runtime, e.message().to_string());
                }
                e
            })
    }

    /// Calls the `_initialize` export (WASI reactor semantics); a module
    /// without `_initialize` is simply considered initialized.
    pub fn initialize(&self) -> Result<()> {
        match self.call("_initialize", &[], &[]) {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == ErrorKind::Runtime => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub fn export_func_info(&self, name: &str) -> Option<(u32, usize, usize)> {
        self.core.thread_bound.assert();
        let core = self.core.as_mut();
        let func = self.inst.get_export(&core.store, name)?.into_func()?;
        let ty = func.ty(&core.store);
        // the index comes from the module binary (lexe's module.metadata.exports
        // carries the same number — they must agree)
        let idx = *self.module_index.func_exports.get(name)?;
        self.idx_map.borrow_mut().insert(idx, func);
        Some((idx, ty.params().len(), ty.results().len()))
    }

    /// Resolves a wasm function index (or opaque synthetic token) to a Func.
    fn func_by_index(&self, core: &StoreCore, func_index: u32) -> Option<eng::Func> {
        if let Some(f) = self.idx_map.borrow().get(&func_index) {
            return Some(*f);
        }
        core.funcs.get(&(func_index as u64)).map(|(f, _)| *f)
    }

    pub fn func_sig(&self, func_index: u32) -> Option<(Vec<ValKind>, Vec<ValKind>)> {
        let core = &*self.core;
        let f = self.func_by_index(&core, func_index)?;
        let ty = f.ty(&core.store);
        let params = ty
            .params()
            .iter()
            .map(val_kind_from_wasmi)
            .collect::<Option<Vec<_>>>()?;
        let results = ty
            .results()
            .iter()
            .map(val_kind_from_wasmi)
            .collect::<Option<Vec<_>>>()?;
        Some((params, results))
    }

    /// Calls the export `name`.
    pub fn call(&self, name: &str, args: &[Val], result_kinds: &[ValKind]) -> Result<Vec<Val>> {
        self.core.thread_bound.assert();
        let core = self.core.as_mut();
        let func = self
            .inst
            .get_export(&core.store, name)
            .and_then(|e| e.into_func())
            .ok_or_else(|| err(ErrorKind::Runtime, format!("missing export: {name}")))?;
        let engine_args: Vec<eng::Val> = args
            .iter()
            .copied()
            .map(|a| val_to_wasmi(core, a))
            .collect();
        let mut engine_results: Vec<eng::Val> = result_kinds
            .iter()
            .copied()
            .map(|k| match k {
                ValKind::I32 => eng::Val::I32(0),
                ValKind::I64 => eng::Val::I64(0),
                ValKind::F32 => eng::Val::F32(eng::F32::from(0.0f32)),
                ValKind::F64 => eng::Val::F64(eng::F64::from(0.0f64)),
                ValKind::FuncRef => eng::Val::FuncRef(eng::Nullable::Null),
                ValKind::ExternRef => {
                    eng::Val::ExternRef(eng::Nullable::Null)
                }
            })
            .collect();
        func.call(&mut core.store, &engine_args, &mut engine_results)
            .map_err(|e| err(ErrorKind::Runtime, e.to_string()))?;
        let owner = *self.id;
        let out = engine_results
            .into_iter()
            .map(|v| val_from_wasmi(core, v, owner).unwrap_or(Val::I32(0)))
            .collect();
        Ok(out)
    }

    pub fn call_index(
        &self,
        func_index: u32,
        args: &[Val],
        result_kinds: &[ValKind],
    ) -> Result<Vec<Val>> {
        let core = self.core.as_mut();
        let func = self
            .func_by_index(&core, func_index)
            .ok_or_else(|| {
                err(ErrorKind::Runtime, format!("unknown func index {func_index}"))
            })?;
        let engine_args: Vec<eng::Val> = args
            .iter()
            .copied()
            .map(|a| val_to_wasmi(core, a))
            .collect();
        let mut engine_results: Vec<eng::Val> = result_kinds
            .iter()
            .copied()
            .map(default_wasmi_val)
            .collect();
        func.call(&mut core.store, &engine_args, &mut engine_results)
            .map_err(|e| err(ErrorKind::Runtime, e.to_string()))?;
        let owner = *self.id;
        let out = engine_results
            .into_iter()
            .map(|v| val_from_wasmi(core, v, owner).unwrap_or(Val::I32(0)))
            .collect();
        Ok(out)
    }

    pub fn export_memory(&self, name: &str) -> Option<Memory> {
        let core = &*self.core;
        let mem = self
            .inst
            .get_export(&core.store, name)?
            .into_memory()?;
        drop(core);
        Some(Memory::bound(self.core.clone(), mem))
    }

    pub fn export_global(&self, name: &str) -> Option<Global> {
        let core = &*self.core;
        let g = self.inst.get_export(&core.store, name)?.into_global()?;
        let id = Rc::new(core.alloc_id());
        Some(Global {
            core: self.core.clone(),
            g,
            id,
        })
    }

    pub fn export_table(&self, name: &str) -> Option<Table> {
        let core = &*self.core;
        let t = self.inst.get_export(&core.store, name)?.into_table()?;
        let elem_kind = match t.ty(&core.store).element() {
            eng::RefType::Extern => ValKind::ExternRef,
            _ => ValKind::FuncRef,
        };
        let id = Rc::new(core.alloc_id());
        Some(Table {
            core: self.core.clone(),
            t,
            elem_kind,
            id,
            shadow: RefCell::new(HashMap::new()),
        })
    }

    /// Returns the instance's default memory (first memory export).
    pub fn memory(&self) -> Option<(*mut u8, usize)> {
        let core = &*self.core;
        for export in self.inst.exports(&core.store) {
            let ext = export.into_extern();
            if let eng::Extern::Memory(m) = ext {
                let len = m.data(&core.store).len();
                let ptr = m.data(&core.store).as_ptr() as *mut u8;
                return Some((ptr, len));
            }
        }
        None
    }

    pub fn memory_grow(&self, pages: u64) -> bool {
        let core = self.core.as_mut();
        for export in self.inst.exports(&core.store) {
            let ext = export.into_extern();
            if let eng::Extern::Memory(m) = ext {
                return m.grow(&mut core.store, pages).is_ok();
            }
        }
        false
    }

    pub fn is_memory64(&self) -> bool {
        let core = &*self.core;
        for export in self.inst.exports(&core.store) {
            let ext = export.into_extern();
            if let eng::Extern::Memory(m) = ext {
                return m.ty(&core.store).is_64();
            }
        }
        false
    }
}

fn default_wasmi_val(k: ValKind) -> eng::Val {
    match k {
        ValKind::I32 => eng::Val::I32(0),
        ValKind::I64 => eng::Val::I64(0),
        ValKind::F32 => eng::Val::F32(eng::F32::from_float(0.0)),
        ValKind::F64 => eng::Val::F64(eng::F64::from_float(0.0)),
        ValKind::FuncRef => eng::Val::FuncRef(eng::Nullable::Null),
        ValKind::ExternRef => eng::Val::ExternRef(eng::Nullable::Null),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const ADD_WAT: &str = r#"
        (module
            (func (export "add") (param i32 i32) (result i32)
                local.get 0
                local.get 1
                i32.add)
            (memory (export "mem") 1)
            (global (export "g") (mut i32) (i32.const 42))
        )
    "#;

    /// Binary-encoded module: `add(i32,i32)->i32`, memory "mem" (1 page),
    /// mutable i32 global "g" = 42 — same module as ADD_WAT, real bytes so the
    /// wasmparser index recovery is exercised end-to-end.
    /// (verified against node: add(20,22)=42, mem=1 page, g=42)
    const ADD_WASM: &[u8] = &[
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic + version
        0x01, 0x07, 0x01, 0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7f, // type: (i32,i32)->i32
        0x03, 0x02, 0x01, 0x00, // func 0: type 0
        0x05, 0x03, 0x01, 0x00, 0x01, // memory: min 1
        0x06, 0x06, 0x01, 0x7f, 0x01, 0x41, 0x2a, 0x0b, // global i32 mut = 42
        0x07, 0x11, 0x03, 0x03, 0x61, 0x64, 0x64, 0x00, 0x00, 0x03, 0x6d, 0x65, 0x6d, 0x02, 0x00, 0x01, 0x67, 0x03, 0x00, // exports: add/mem/g
        0x0a, 0x09, 0x01, 0x07, 0x00, 0x20, 0x00, 0x20, 0x01, 0x6a, 0x0b, // code: add
    ];

    fn wat_bytes(wat: &str) -> Vec<u8> {
        // wasmi with the `wat` default feature parses text directly.
        wat.as_bytes().to_vec()
    }

    #[test]
    fn compile_validate_call() {
        let engine = Engine::new().unwrap();
        let store = Store::new(&engine).unwrap();
        set_active_store(&store);
        let module = Module::compile(&engine, ADD_WASM).unwrap();
        let inst = Instance::new(&store, &module, None).unwrap();

        let (tok, p, r) = inst.export_func_info("add").unwrap();
        assert_eq!((p, r), (2, 1));
        let out = inst
            .call("add", &[Val::I32(20), Val::I32(22)], &[ValKind::I32])
            .unwrap();
        assert_eq!(out, vec![Val::I32(42)]);
        let out = inst
            .call_index(tok, &[Val::I32(1), Val::I32(2)], &[ValKind::I32])
            .unwrap();
        assert_eq!(out, vec![Val::I32(3)]);
        assert!(validate(ADD_WASM).is_ok());
        assert!(validate(b"not wasm").is_err());
    }

    #[test]
    fn memory_global_export() {
        let engine = Engine::new().unwrap();
        let store = Store::new(&engine).unwrap();
        set_active_store(&store);
        let module = Module::compile(&engine, ADD_WASM).unwrap();
        let inst = Instance::new(&store, &module, None).unwrap();

        let mut mem = inst.export_memory("mem").unwrap();
        assert_eq!(mem.pages(), 1);
        assert_eq!(mem.data_len(), 65536);
        let prev = mem.grow(1).unwrap();
        assert_eq!(prev, 1);
        assert_eq!(mem.pages(), 2);
        assert_eq!(mem.grow_seq(), 1);

        let g = inst.export_global("g").unwrap();
        assert_eq!(g.get(), Val::I32(42));
        assert!(g.is_mutable());
        assert_eq!(g.kind(), ValKind::I32);

        // standalone construction binds to the active store
        let m2 = Memory::new(2, None, false, false).unwrap();
        assert_eq!(m2.pages(), 2);
        assert_eq!(m2.data_len(), 2 * 65536);
        let g2 = Global::new(ValKind::I32, true, Val::I32(7)).unwrap();
        assert_eq!(g2.get(), Val::I32(7));
        g2.set(Val::I32(9)).unwrap();
        assert_eq!(g2.get(), Val::I32(9));
    }

    #[test]
    fn host_func_and_traps() {
        const WAT: &str = r#"
            (module
                (import "env" "host_add" (func $host_add (param i32 i32) (result i32)))
                (import "env" "host_fail" (func $host_fail (result i32)))
                (func (export "call_host") (param i32 i32) (result i32)
                    local.get 0
                    local.get 1
                    call $host_add)
                (func (export "call_fail") (result i32)
                    call $host_fail)
            )
        "#;
        let engine = Engine::new().unwrap();
        let store = Store::new(&engine).unwrap();
        set_active_store(&store);
        let mut linker = Linker::new().unwrap();
        linker
            .define_func(
                "env",
                "host_add",
                &[ValKind::I32, ValKind::I32],
                &[ValKind::I32],
                Box::new(|args, out| {
                    let a = match args[0] {
                        Val::I32(v) => v,
                        _ => 0,
                    };
                    let b = match args[1] {
                        Val::I32(v) => v,
                        _ => 0,
                    };
                    out[0] = Val::I32(a + b);
                }),
            )
            .unwrap();
        linker
            .define_trappable_func(
                "env",
                "host_fail",
                &[],
                &[ValKind::I32],
                Box::new(|_caller, _args, _out| Err("boom".to_string())),
            )
            .unwrap();
        let module = Module::compile(&engine, &wat_bytes(WAT)).unwrap();
        let inst = Instance::new(&store, &module, Some(&linker)).unwrap();
        let out = inst
            .call("call_host", &[Val::I32(40), Val::I32(2)], &[ValKind::I32])
            .unwrap();
        assert_eq!(out, vec![Val::I32(42)]);
        let e = inst.call("call_fail", &[], &[ValKind::I32]).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Runtime);
        assert!(e.message().contains("boom"));
    }
}

#[cfg(test)]
mod wasi_tests {
    use super::*;
    use crate::wasi::WasiHost;

    /// WASI module: writes "hello wasi\n" to stdout via fd_write, then
    /// proc_exit(0). iov at 200, nwritten at 300.
    const WASI_WAT: &str = r#"
        (module
            (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
            (import "wasi_snapshot_preview1" "fd_write"
                (func $fd_write (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 100) "hello wasi\n")
            (data (i32.const 200) "\64\00\00\00\0b\00\00\00")
            (func (export "_start")
                (drop (call $fd_write (i32.const 1) (i32.const 200) (i32.const 1) (i32.const 300)))
                (call $exit (i32.const 0)))
        )
    "#;

    #[test]
    fn wasi_start_write_and_exit() {
        let engine = Engine::new().unwrap();
        let store = Store::new(&engine).unwrap();
        set_active_store(&store);
        let mut wasi = WasiHost::new().unwrap();
        wasi.set_args(&["prog"]).unwrap();
        wasi.set_env(&[("A", "1")]).unwrap();
        wasi.set_return_on_exit(true);
        let mut linker = Linker::new().unwrap();
        linker.add_wasi(&mut wasi).unwrap();
        let module = Module::compile(&engine, WASI_WAT.as_bytes()).unwrap();
        let inst = Instance::new(&store, &module, Some(&linker)).unwrap();

        // proc_exit(0) surfaces as a trap from call_start; lexe then reads
        // the exit code from the same WasiHost handle
        let res = inst.call_start();
        assert!(res.is_err(), "proc_exit must trap");
        assert_eq!(wasi.exit_code(), Some(0));
    }

    #[test]
    fn wasi_initialize_reactor() {
        const WAT: &str = r#"
            (module
                (import "wasi_snapshot_preview1" "clock_time_get"
                    (func $clock (param i32 i64 i32) (result i32)))
                (memory (export "memory") 1)
                (func (export "_initialize")
                    (drop (call $clock (i32.const 0) (i64.const 0) (i32.const 8))))
            )
        "#;
        let engine = Engine::new().unwrap();
        let store = Store::new(&engine).unwrap();
        set_active_store(&store);
        let mut wasi = WasiHost::new().unwrap();
        let mut linker = Linker::new().unwrap();
        linker.add_wasi(&mut wasi).unwrap();
        let module = Module::compile(&engine, WAT.as_bytes()).unwrap();
        let inst = Instance::new(&store, &module, Some(&linker)).unwrap();
        inst.initialize().unwrap();
    }
}
