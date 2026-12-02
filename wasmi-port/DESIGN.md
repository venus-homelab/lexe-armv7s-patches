# wasmi port — restore WebAssembly in lexe armv7s (design, 2026-12-02)

Goal: bring `WebAssembly` (and `node:wasi`) back to the lexe armv7s build by
replacing the wasmz engine with wasmi, without forking lexe's 5000-line
`lexe_webassembly` module.

## 0. Ground truth (all verified by experiment, not docs)

| Experiment | Result |
|---|---|
| wasmi (latest, MSRV 1.86) validating undici's `llhttp-wasm.wasm` (54 KB, non-SIMD) | **validates OK under default features** (host) |
| same, `llhttp_simd-wasm.wasm` | fails: "SIMD support is not enabled" — irrelevant, undici falls back to non-SIMD on any error (and `UNDICI_NO_WASM_SIMD=1` forces it) |
| instantiating llhttp-wasm with 8 stubbed `env` callbacks + `llhttp_execute("HTTP/1.1 200 OK...")` | rc=0, parsed OK (host) |
| cross-compiling the wasmi probe: `cargo build -Zbuild-std=panic_abort,core,std --target armv7s-apple-ios` | **links clean, Mach-O armv7s** |
| running the probe on iPad4 (A6X, iOS 10.3.3) | **ALL GREEN** — module OK, alloc/execute/free OK, memory.grow OK |

llhttp-wasm ground truth: 8 imports, all `env` functions (wasm_on_url/status/
headers_complete/... classic llhttp callbacks), exports `memory` + `_initialize`
+ `__indirect_function_table` + ~35 llhttp functions. No WASI imports. ~54 KB.
Source of binaries: `undici/lib/llhttp/*.js` (base64-embedded wasm).

Host playground: `~/homelab/wasmi-lab/` (probe source + both wasm binaries).

## 1. Engine API surfaces

**wasmz** (being replaced): Zig engine + C API; Rust side is a safe wrapper,
single file `crates/wasmz/src/lib.rs` (1385 lines), git dep
`Ray-D-Song/wasmz v0.1.7`. Types: `Engine, Store, Module, Memory, Global,
Table (+TableHostFunc, TableEntry), WasiHost, Linker, Instance, Val, ValKind,
Error(ErrorKind::Compile/Link/Runtime/HostTrap/Unknown), HostFunc,
TrappableHostFunc`. Key methods: `Engine::new/new_with_limit(u64)/validate`,
`Module::compile(&Engine, &[u8])`, `Memory::new(initial,max,shared,is_64)`,
`data_ptr/data_len/pages/grow_seq/identity/as_slice/as_slice_mut/grow`,
`Global::new(kind,mutable,init)/get/set`, `Table::get_entry/set_instance_func/
set_host_func/grow*`, `WasiHost::set_args/set_env/add_preopen/set_stdio_fds/
set_return_on_exit/exit_code`, `Linker::define_func/define_trappable_func/
define_memory/define_global/define_table/add_wasi`,
`Instance::new(&Store,&Module,Option<&Linker>)/run_start/call_start/initialize/
export_func_info(name)->(idx,usize,usize)/func_sig(idx)/call(name,args,kinds)/
call_index(...)/export_memory/global/table/memory()/memory_grow/is_memory64`,
`validate(&[u8])`.

**wasmi** (target): pure Rust, `Engine/Store/Module/Instance/Linker/Memory/
Table/Global/Func/TypedFunc/Caller/Val`, everything Store-borrowed, typed
`Result` errors, SIMD behind optional feature (off by default).

## 2. Architectural deltas that shape the port

1. **Handle independence vs Store-borrowing.** wasmz handles operate without a
   Store (`Memory::grow(&mut self)`, `Instance::call(&self,..)`); wasmi needs
   `&mut Store` for nearly everything. → The shim keeps
   `Rc<RefCell<Store>>` inside every handle. Single-threaded QuickJS, no Send
   requirement.
2. **Raw memory views.** wasmz `Memory::data_ptr/as_slice` return views into
   engine-owned memory. lexe **never holds them across engine calls** — its
   JS-visible `memory.buffer` is a *copy mirror* keyed by
   `(identity, grow_seq)` (`memory.rs::materialize`,
   `copy_wasm_to_existing_mirror`, `sync_all_js_to_wasm/sync_all_wasm_to_js`
   wrapping every exported call, `instance.rs:152-154,416-426`). → The shim
   serves `as_slice/as_slice_mut` from a scratch buffer copied out of the
   Store on demand. No zero-copy expectations anywhere.
3. **Identity/seq.** Mirrors key on `memory.identity()` (u64) and
   `memory.grow_seq()`. → Shim assigns unique ids and tracks a grow counter
   per Memory.
4. **Error model.** wasmz reads error details from an ambient context
   (`ErrorKind` + message); wasmi returns typed `Result<_, Error>`. → Shim maps
   wasmi errors to `ErrorKind::Compile/Link/Runtime` at each API boundary;
   `HostTrap` carries JS-captured messages
   (`capture_js_error_for_wasmz` flow) via wasmi host-func traps.
5. **Funcref tables.** wasmz `Table::set_instance_func(index, owner, func_idx)`
   + `Instance::call_index`. wasmi models funcref as `Val::FuncRef(Func)`.
   → Shim resolves (owner instance, func index) to a wasmi `Func` handle at
   set-time and stores real funcrefs in the wasmi Table.
6. **WASI.** wasmz ships a WASI p1 host (`WasiHost` config + `add_wasi`).
   wasmi has none. → The shim implements preview1 syscalls against Rust std
   (args/env/clock/random/fd read-write-seek/path_open/fdstat/filestat/preopen
   fd table/proc_exit with `return_on_exit` + `exit_code`). Contained inside
   the shim; lexe's `wasi.rs` (node:wasi API layer) is untouched.

## 3. Plan: drop-in shim crate, zero edits to lexe_webassembly

New crate `wasmi-port/wasmz-shim/` exposing the **exact `wasmz` pub API** on
top of wasmi. Integration = one line in `lexe_webassembly/Cargo.toml`
(git dep → path dep) + re-enable the `webassembly` feature in
`lexe_core/base` and `lexe_modules/base` (revert part of
`patches/lexe-src-changes.patch`). All 17 module files stay as upstream wrote
them.

Work breakdown (shim, ~1400-1800 lines est.):

| Area | Est. | Risk |
|---|---|---|
| Engine/Store/Module/validate/compile | ~150 | low |
| Memory (mirror snapshots, grow_seq, is_64/shared rejection) | ~250 | medium (borrow discipline) |
| Global/Table (+TableHostFunc, funcref resolution) | ~250 | medium |
| Linker (define_func/trappable, define_memory/global/table) | ~200 | low |
| Instance (instantiate+start, export_func_info/func_sig, call/call_index) | ~300 | medium (index↔Func mapping) |
| Val/ValKind conversion | ~80 | low |
| Error mapping (kinds, traps, JS capture) | ~120 | medium |
| WASI p1 host (args/env/stdio/preopen/fd table/fs ops/clock/random/proc_exit) | ~500 | medium-high (syscall surface) |

Milestones:
1. **M1**: shim compiles; lexe builds with feature restored (host cargo check).
2. **M2**: device `typeof WebAssembly === "object"`; JS-level
   `new WebAssembly.Module/Instance` + memory/table/global smoke tests pass.
3. **M3**: undici path — on-device probe instantiates llhttp-wasm and parses an
   HTTP response through `llhttp_execute` with real callbacks (extend
   wasmi-lab probe).
4. **M4**: WASI p1 green; `node:wasi` smoke test.
5. **M5**: pi e2e — fetch-shim can be retired or kept; undici-installed fetch
   works natively (revert `pi/patch-undici-noop.sh` to re-test); codemode
   quickjs-wasi unblocked.

## 4. Known risks

- QuickJS `Persistent`/GC interplay with shim `Rc` cycles (instance ↔ host
  funcs). wasmz wrapper had the same shape (`Rc<Instance>`), mirroring its
  patterns should suffice.
- wasmi `Store` borrow conflicts if lexe ever nests engine calls inside host
  callbacks. Host callbacks run via wasmi `Caller`, which is precisely the
  re-entrant-safe path; wasmz's `TrappableHostFunc` maps onto it.
- Performance on A6X (register-machine interpreter vs wasm3): llhttp parse of
  a few hundred KB/s of SSE is comfortably in range; exact numbers measured at
  M3.
- wasmi MSRV 1.86 + edition 2024: host nightly already compiles it; the lexe
  build uses a recent nightly with build-std, verified by the armv7s probe.

## 5. Status log

- 2026-12-02 (night): **M4–M5 DONE.**
  - WASI preview-1 host implemented in the shim (`src/wasi.rs`, ~900 lines):
    full 47-function set on `wasi_snapshot_preview1` — args/environ (sizes+get),
    clock_time_get/clock_res_get, random_get (/dev/urandom), fd_write/fd_read
    (stdio via raw host fds, files via cloned handles), fd_close/seek/
    fdstat_get/filestat_get, fd_prestat_get/prestat_dir_name, path_open/
    create_directory/remove_directory/unlink_file/rename/filestat_get,
    fd_readdir (dirent packing with cookie), poll_oneoff (minimal),
    proc_exit (exit code recorded on the embedder's WasiHost handle, trap
    surfaced through call_start/initialize), sched_yield; exotic fds/sock
    return ENOSYS.
  - `WasiHost` is now an Rc-shared handle: lexe reads `exit_code()` from its
    own copy after the call; `add_wasi` binds the host at instantiate time.
  - **iPad4 verified**: `node:wasi` smoke (WASI module: fd_write→stdout
    "hello wasi", proc_exit → exit code 0); pi's codemode VM
    (`quickjs-wasi/quickjs.wasm`, 637 KB) compiled, instantiated and
    `initialize()`d successfully (env.* stubs + WASI imports all satisfied).
  - **M5**: pi chunk restored from backup (undici re-installs as
    globalThis.fetch) and launcher back to plain cli.js. Provider requests
    now traverse the native stack: undici → EnvHttpProxyAgent → Client →
    llhttp-wasm → wasmi. Server responses surface verbatim (400 Model
    unavailable / 429 FreeUsageLimit / 410 Deprecated) — the HTTP lifecycle
    is fully working on-device. A 200 SSE session could not be demonstrated
    solely because the relay's free quota/models are unavailable today.
  - Rollback path (if ever needed): `pi.bak-fetchshim` launcher +
    re-run `pi/patch-undici-noop.sh` restores the fetch-shim mode.
- 2026-12-02 (evening): **M1–M3 DONE.**

- 2026-12-02 (evening): **M1–M3 DONE.**
  - `wasmz-shim` complete for the non-WASI surface: Engine/Store/Module/
    Memory/Global/Table/Linker/Instance/HostFn; 3/3 unit tests green.
  - Architecture notes that differ from the original design:
    - Store sharing uses `Rc<UnsafeCell<StoreCore>>` + `Deref` (not
      `RefCell`): wasmi executes wasm *inside* the shim call while host
      callbacks re-enter shim handles (lexe's `sync_all_*`), which a
      `RefCell` would panic on. Unchecked aliasing mirrors wasmz's C-level
      semantics; safety rests on single-threaded QuickJS + the thread-bound
      assertion.
    - Funcref identity: wasmi handles have no public Hash/Eq, so the shim
      recovers the **wasm function index space from the original binary**
      with wasmparser (imports order + export name→index) and keys
      everything on real wasm indices; funcref *values* flowing as plain
      `Val::FuncRef` use synthetic high-range tokens
      (`SYNTH_FUNC_BASE = 1<<31`).
    - Start sections run inside `Instance::new` (wasmi only offers
      `instantiate_and_start`); `run_start` is a no-op, `call_start` /
      `initialize` call the `_start` / `_initialize` exports.
  - lexe integration (patches/lexe-src-changes.patch + wasmi-integration.patch):
    `webassembly` feature re-enabled in base, wasmz git dep swapped for the
    shim path dep, and 2 one-line hooks in `realm.rs` (`install` +
    `realm(ctx)` → `wasmz::set_active_store`) so standalone objects land in
    the realm's store.
  - Verified end-to-end:
    - host native lexe: `typeof WebAssembly === "object"`, Module/Instance/
      exports calls, standalone Memory/Global
    - **iPad4 (armv7s/iOS 10.3.3): `typeof WebAssembly === "object"`,
      add(20,22)=42, Memory 65536 bytes, and undici's llhttp-wasm
      instantiated + `llhttp_execute` parsing a real HTTP/1.1 response with
      the full callback lifecycle (rc=0, 7 callbacks)**
  - Debugging note for posterity: undici's llhttp `TYPE` enum is
    `{BOTH:0, REQUEST:1, RESPONSE:2}` (≠ llhttp C's REQUEST=0/RESPONSE=1);
    passing 1 parses responses as requests → `HPE_INVALID_METHOD`.
- 2026-12-02: pi HTTP unblocked device-side (see `pi/README.md`); ground-truth
  experiments (§0) done; design written.
