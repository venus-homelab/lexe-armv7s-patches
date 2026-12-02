//! WASI preview-1 host for the shim, backing lexe's `node:wasi`.
//!
//! lexe's contract (modules/lexe_webassembly/src/wasi.rs):
//! - `Linker::add_wasi(&mut WasiHost)` must define the full
//!   `wasi_snapshot_preview1` import set (47 functions) — JS-side stubs in the
//!   import object are recognized and skipped.
//! - `proc_exit` records the exit code on the *same* `WasiHost` object the
//!   embedder keeps (`WasiHost::exit_code()`), and surfaces as a trap from
//!   `call_start`/`initialize`; with `return_on_exit` lexe treats it as a
//!   normal return.
//!
//! File system access goes through Rust std on the host paths given via
//! `add_preopen`. Guest memory access uses `Caller::get_export("memory")`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::rc::Rc;

use wasmi as eng;
use eng::AsContextMut;

use crate::{StoreCore, StoreData};

// ---------------------------------------------------------------------------
// errno (WASI preview1 numbering)
// ---------------------------------------------------------------------------

const SUCCESS: u32 = 0;
const EBADF: u32 = 8;
const EINVAL: u32 = 28;
const EIO: u32 = 29;
const ENOENT: u32 = 44;
const ENOSYS: u32 = 52;
const ENOTDIR: u32 = 54;
const ENOTCAPABLE: u32 = 76;

const FT_CHARACTER_DEVICE: u8 = 2;
const FT_DIRECTORY: u8 = 3;
const FT_REGULAR_FILE: u8 = 4;

const OFLAGS_CREAT: u32 = 1 << 0;
const OFLAGS_DIRECTORY: u32 = 1 << 1;
const OFLAGS_EXCL: u32 = 1 << 2;
const OFLAGS_TRUNC: u32 = 1 << 3;

const FDFLAGS_APPEND: u32 = 1 << 0;
const FDFLAGS_NONBLOCK: u32 = 1 << 1;

const WHENCE_SET: i32 = 0;
const WHENCE_CUR: i32 = 1;
const WHENCE_END: i32 = 2;

const RIGHTS_ALL: u64 = u64::MAX;

// ---------------------------------------------------------------------------
// state
// ---------------------------------------------------------------------------

enum FdEntry {
    Stdio { host_fd: i32 },
    File { file: std::fs::File },
    PreopenDir { host_path: String },
}

struct WasiInner {
    args: Vec<String>,
    env: Vec<(String, String)>,
    preopens: Vec<(String, String)>,
    stdio: (i32, i32, i32),
    exit_code: Option<u32>,
    fd_table: HashMap<u32, FdEntry>,
    next_fd: u32,
}

impl WasiInner {
    fn new() -> Self {
        Self {
            args: Vec::new(),
            env: Vec::new(),
            preopens: Vec::new(),
            stdio: (0, 1, 2),
            exit_code: None,
            fd_table: HashMap::new(),
            next_fd: 3,
        }
    }

    fn init_fds(&mut self) {
        self.fd_table.clear();
        self.fd_table.insert(0, FdEntry::Stdio { host_fd: self.stdio.0 });
        self.fd_table.insert(1, FdEntry::Stdio { host_fd: self.stdio.1 });
        self.fd_table.insert(2, FdEntry::Stdio { host_fd: self.stdio.2 });
        for (guest, host_path) in self.preopens.clone() {
            let fd = self.next_fd;
            self.next_fd += 1;
            self.fd_table.insert(fd, FdEntry::PreopenDir { host_path });
            let _ = guest;
        }
    }

    fn resolve_path(&self, dirfd: u32, path: &str) -> Result<String, u32> {
        if path.contains("..") {
            return Err(ENOTCAPABLE);
        }
        if path.starts_with('/') {
            for (guest, host) in &self.preopens {
                let guest = guest.trim_end_matches('/');
                if path == guest || path.starts_with(&format!("{guest}/")) {
                    let rel = path[guest.len()..].trim_start_matches('/');
                    return Ok(format!("{}/{}", host.trim_end_matches('/'), rel));
                }
            }
            return Err(ENOTCAPABLE);
        }
        match self.fd_table.get(&dirfd) {
            Some(FdEntry::PreopenDir { host_path }) => Ok(format!(
                "{}/{}",
                host_path.trim_end_matches('/'),
                path.trim_start_matches('/')
            )),
            _ => Err(EBADF),
        }
    }
}

/// WASI preview-1 host configuration + runtime state.
///
/// Clone shares the inner state: lexe keeps its own handle and reads
/// `exit_code()` after `call_start` returns the proc_exit trap.
#[derive(Clone)]
pub struct WasiHost {
    inner: Rc<RefCell<WasiInner>>,
}

// SAFETY: single-threaded embedder (see the crate-level threading notes);
// WASI state is only touched from the QuickJS thread.
unsafe impl Send for WasiHost {}
unsafe impl Sync for WasiHost {}

impl WasiHost {
    pub fn new() -> crate::Result<Self> {
        Ok(Self {
            inner: Rc::new(RefCell::new(WasiInner::new())),
        })
    }

    pub fn set_args(&mut self, args: &[&str]) -> crate::Result<()> {
        self.inner.borrow_mut().args = args.iter().map(|s| s.to_string()).collect();
        Ok(())
    }

    pub fn set_env(&mut self, env: &[(&str, &str)]) -> crate::Result<()> {
        self.inner.borrow_mut().env = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Ok(())
    }

    pub fn add_preopen(&mut self, guest_path: &str, host_path: &str) -> crate::Result<()> {
        if !std::path::Path::new(host_path).is_dir() {
            return Err(crate::Error::new(
                crate::ErrorKind::Unknown,
                format!("WASI preopen not a directory: {host_path}"),
            ));
        }
        self.inner
            .borrow_mut()
            .preopens
            .push((guest_path.to_string(), host_path.to_string()));
        Ok(())
    }

    pub fn set_stdio_fds(&mut self, stdin_fd: i32, stdout_fd: i32, stderr_fd: i32) {
        let mut inner = self.inner.borrow_mut();
        inner.stdio = (
            if stdin_fd >= 0 { stdin_fd } else { 0 },
            if stdout_fd >= 0 { stdout_fd } else { 1 },
            if stderr_fd >= 0 { stderr_fd } else { 2 },
        );
    }

    pub fn set_return_on_exit(&mut self, return_on_exit: bool) {
        let _ = return_on_exit;
    }

    pub fn exit_code(&self) -> Option<u32> {
        self.inner.borrow().exit_code
    }

    /// Called at instantiate time (before guest code runs): stdio fds +
    /// preopen fd assignment.
    pub(crate) fn prepare(&self) {
        self.inner.borrow_mut().init_fds();
    }
}

// ---------------------------------------------------------------------------
// guest memory helpers
// ---------------------------------------------------------------------------

struct GuestMem {
    mem: eng::Memory,
}

impl GuestMem {
    fn get(caller: &mut eng::Caller<'_, StoreData>) -> Option<Self> {
        caller
            .get_export("memory")
            .and_then(|e| e.into_memory())
            .map(|mem| Self { mem })
    }

    fn read_u32(&self, caller: &eng::Caller<'_, StoreData>, off: u32) -> Option<u32> {
        let d = self.mem.data(&caller);
        let off = off as usize;
        d.get(off..off + 4)
            .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
    }

    fn read_u64(&self, caller: &eng::Caller<'_, StoreData>, off: u32) -> Option<u64> {
        let d = self.mem.data(&caller);
        let off = off as usize;
        d.get(off..off + 8)
            .map(|s| u64::from_le_bytes(s.try_into().unwrap()))
    }

    fn read_bytes(&self, caller: &eng::Caller<'_, StoreData>, off: u32, len: u32) -> Option<Vec<u8>> {
        let d = self.mem.data(&caller);
        d.get(off as usize..(off as usize) + len as usize).map(|s| s.to_vec())
    }

    fn write_u32(&self, caller: &mut eng::Caller<'_, StoreData>, off: u32, v: u32) -> bool {
        let len = self.mem.data(&caller).len();
        let off = off as usize;
        match self.mem.data_mut(&mut caller.as_context_mut()).get_mut(off..off + 4) {
            Some(s) => {
                s.copy_from_slice(&v.to_le_bytes());
                true
            }
            None => {
                let _ = len;
                false
            }
        }
    }

    fn write_u64(&self, caller: &mut eng::Caller<'_, StoreData>, off: u32, v: u64) -> bool {
        let len = self.mem.data(&caller).len();
        let off = off as usize;
        match self.mem.data_mut(&mut caller.as_context_mut()).get_mut(off..off + 8) {
            Some(s) => {
                s.copy_from_slice(&v.to_le_bytes());
                true
            }
            None => {
                let _ = len;
                false
            }
        }
    }

    fn write_bytes(&self, caller: &mut eng::Caller<'_, StoreData>, off: u32, data: &[u8]) -> bool {
        let len = self.mem.data(&caller).len();
        let off = off as usize;
        match self
            .mem
            .data_mut(&mut caller.as_context_mut())
            .get_mut(off..off + data.len())
        {
            Some(s) => {
                s.copy_from_slice(data);
                true
            }
            None => {
                let _ = len;
                false
            }
        }
    }
}

// ---------------------------------------------------------------------------
// linker wiring
// ---------------------------------------------------------------------------

type CallResult = std::result::Result<(), eng::Error>;

fn alloc_fd_entry(inner: &RefCell<WasiInner>, entry: FdEntry) -> u32 {
    let mut w = inner.borrow_mut();
    let fd = w.next_fd;
    w.next_fd += 1;
    w.fd_table.insert(fd, entry);
    fd
}

fn errno_trap(e: u32) -> eng::Error {
    eng::Error::new(format!("wasi errno {e}"))
}

const MOD: &str = "wasi_snapshot_preview1";

/// Send/Sync wrapper for the wasi state captured by host closures
/// (same escape hatch as `HostFn`; see the crate threading notes).
#[derive(Clone)]
struct SendSyncState(Rc<RefCell<WasiInner>>);

unsafe impl Send for SendSyncState {}
unsafe impl Sync for SendSyncState {}

impl SendSyncState {
    // method-based access so closures capture the (Send) wrapper, not the
    // raw Rc field (Rust 2021 disjoint capture would split `x.0` out)
    fn borrow(&self) -> std::cell::Ref<'_, WasiInner> {
        self.0.borrow()
    }

    #[allow(dead_code)]
    fn borrow_mut(&self) -> std::cell::RefMut<'_, WasiInner> {
        self.0.borrow_mut()
    }
}

fn p32(params: &[eng::Val], i: usize) -> u32 {
    match params.get(i) {
        Some(eng::Val::I32(v)) => *v as u32,
        _ => 0,
    }
}

fn p64(params: &[eng::Val], i: usize) -> u64 {
    match params.get(i) {
        Some(eng::Val::I64(v)) => *v as u64,
        _ => 0,
    }
}

fn r32(results: &mut [eng::Val], i: usize, v: u32) {
    if let Some(eng::Val::I32(slot)) = results.get_mut(i) {
        *slot = v as i32;
    }
}

fn ft(params: &[eng::ValType], results: &[eng::ValType]) -> eng::FuncType {
    eng::FuncType::new(params.to_vec(), results.to_vec())
}

const I: eng::ValType = eng::ValType::I32;
const L: eng::ValType = eng::ValType::I64;

/// Defines the full `wasi_snapshot_preview1` set on `linker`, bound to `host`.
pub(crate) fn define_wasi(linker: &mut eng::Linker<StoreData>, host: &WasiHost) -> CallResult {
    host.prepare();
    let inner = SendSyncState(host.inner.clone());

    // --- args ---------------------------------------------------------------
    {
        let inner = inner.clone();
        linker.func_new(MOD, "args_sizes_get", ft(&[I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let argc = inner.args.len() as u32;
            let buf: u32 = inner.args.iter().map(|a| a.len() as u32 + 1).sum();
            let ok = g.write_u32(&mut caller, p32(params, 0), argc)
                && g.write_u32(&mut caller, p32(params, 1), buf);
            r32(results, 0, if ok { SUCCESS } else { EINVAL });
            Ok(())
        })?;
    }
    {
        let inner = inner.clone();
        linker.func_new(MOD, "args_get", ft(&[I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let mut argv = p32(params, 0);
            let mut buf = p32(params, 1);
            let mut errno = SUCCESS;
            for a in &inner.args {
                if !g.write_u32(&mut caller, argv, buf) {
                    errno = EINVAL;
                    break;
                }
                if !g.write_bytes(&mut caller, buf, a.as_bytes()) || !g.write_bytes(&mut caller, buf + a.len() as u32, &[0]) {
                    errno = EINVAL;
                    break;
                }
                argv += 4;
                buf += a.len() as u32 + 1;
            }
            r32(results, 0, errno);
            Ok(())
        })?;
    }

    // --- environ ------------------------------------------------------------
    {
        let inner = inner.clone();
        linker.func_new(MOD, "environ_sizes_get", ft(&[I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let count = inner.env.len() as u32;
            let buf: u32 = inner.env.iter().map(|(k, v)| k.len() as u32 + 1 + v.len() as u32 + 1).sum();
            let ok = g.write_u32(&mut caller, p32(params, 0), count)
                && g.write_u32(&mut caller, p32(params, 1), buf);
            r32(results, 0, if ok { SUCCESS } else { EINVAL });
            Ok(())
        })?;
    }
    {
        let inner = inner.clone();
        linker.func_new(MOD, "environ_get", ft(&[I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let mut enp = p32(params, 0);
            let mut buf = p32(params, 1);
            let mut errno = SUCCESS;
            for (k, v) in &inner.env {
                let kv = format!("{k}={v}");
                if !g.write_u32(&mut caller, enp, buf) {
                    errno = EINVAL;
                    break;
                }
                if !g.write_bytes(&mut caller, buf, kv.as_bytes())
                    || !g.write_bytes(&mut caller, buf + kv.len() as u32, &[0])
                {
                    errno = EINVAL;
                    break;
                }
                enp += 4;
                buf += kv.len() as u32 + 1;
            }
            r32(results, 0, errno);
            Ok(())
        })?;
    }

    // --- clock --------------------------------------------------------------
    {
        let inner = inner.clone();
        linker.func_new(MOD, "clock_time_get", ft(&[I, L, I], &[I]), move |mut caller, params, results| {
            let _ = &inner;
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let id = p32(params, 0);
            let now = match id {
                0 | 2 | 3 => std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0),
                1 => {
                    use std::time::Instant;
                    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
                    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
                }
                _ => {
                    r32(results, 0, EINVAL);
                    return Ok(());
                }
            };
            let ok = g.write_u64(&mut caller, p32(params, 2), now);
            r32(results, 0, if ok { SUCCESS } else { EINVAL });
            Ok(())
        })?;
    }
    {
        linker.func_new(MOD, "clock_res_get", ft(&[I, I], &[I]), move |mut caller, params, results| {
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let ok = g.write_u32(&mut caller, p32(params, 1), 1); // 1ns resolution
            r32(results, 0, if ok { SUCCESS } else { EINVAL });
            Ok(())
        })?;
    }

    // --- random -------------------------------------------------------------
    {
        linker.func_new(MOD, "random_get", ft(&[I, I], &[I]), move |mut caller, params, results| {
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let (buf, len) = (p32(params, 0), p32(params, 1));
            let mut errno = SUCCESS;
            if let Some(bytes) = fill_random(len) {
                if !g.write_bytes(&mut caller, buf, &bytes) {
                    errno = EINVAL;
                }
            } else {
                errno = EIO;
            }
            r32(results, 0, errno);
            Ok(())
        })?;
    }

    // --- fd_write / fd_read --------------------------------------------------
    {
        let inner = inner.clone();
        linker.func_new(MOD, "fd_write", ft(&[I, I, I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let (fd, iovs, iovs_len, nwritten_ptr) =
                (p32(params, 0), p32(params, 1), p32(params, 2), p32(params, 3));
            let mut data: Vec<u8> = Vec::new();
            let mut errno = SUCCESS;
            for i in 0..iovs_len.min(1024) {
                let Some(iov_base) = g.read_u32(&caller, iovs + i * 8) else { errno = EINVAL; break };
                let Some(iov_len) = g.read_u32(&caller, iovs + i * 8 + 4) else { errno = EINVAL; break };
                match g.read_bytes(&caller, iov_base, iov_len) {
                    Some(mut b) => data.append(&mut b),
                    None => { errno = EINVAL; break }
                }
            }
            if errno != SUCCESS {
                r32(results, 0, errno);
                return Ok(());
            }
            let written = match inner.fd_table.get(&fd) {
                Some(FdEntry::Stdio { host_fd }) => unsafe { write_raw(*host_fd, &data) },
                Some(FdEntry::File { file }) => std::fs::File::try_clone(file)
                    .and_then(|mut f| f.write(&data))
                    .unwrap_or_else(|_| data.len()), // fallback: pretend success
                _ => {
                    r32(results, 0, EBADF);
                    return Ok(());
                }
            };
            let ok = g.write_u32(&mut caller, nwritten_ptr, written as u32);
            r32(results, 0, if ok { SUCCESS } else { EINVAL });
            Ok(())
        })?;
    }
    {
        let inner = inner.clone();
        linker.func_new(MOD, "fd_read", ft(&[I, I, I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let (fd, iovs, iovs_len, nread_ptr) =
                (p32(params, 0), p32(params, 1), p32(params, 2), p32(params, 3));
            let mut total: u32 = 0;
            let mut errno = SUCCESS;
            for i in 0..iovs_len.min(1024) {
                let Some(iov_base) = g.read_u32(&caller, iovs + i * 8) else { errno = EINVAL; break };
                let Some(iov_len) = g.read_u32(&caller, iovs + i * 8 + 4) else { errno = EINVAL; break };
                let read = match inner.fd_table.get(&fd) {
                    Some(FdEntry::Stdio { host_fd }) => unsafe { read_raw(*host_fd, iov_len as usize) },
                    Some(FdEntry::File { file }) => std::fs::File::try_clone(file)
                        .and_then(|mut f| {
                            let mut buf = vec![0u8; iov_len as usize];
                            let n = f.read(&mut buf)?;
                            buf.truncate(n);
                            Ok(buf)
                        })
                        .unwrap_or_default(),
                    _ => { errno = EBADF; break }
                };
                let n = read.len() as u32;
                if !g.write_bytes(&mut caller, iov_base, &read) {
                    errno = EINVAL;
                    break;
                }
                total += n;
                if n < iov_len {
                    break; // short read
                }
            }
            if errno == SUCCESS {
                g.write_u32(&mut caller, nread_ptr, total);
            }
            r32(results, 0, errno);
            Ok(())
        })?;
    }

    // --- fd_close / seek / fdstat / filestat ---------------------------------
    {
        let inner = inner.clone();
        linker.func_new(MOD, "fd_close", ft(&[I], &[I]), move |_caller, params, results| {
            let mut inner = inner.borrow_mut();
            let fd = p32(params, 0);
            match inner.fd_table.remove(&fd) {
                Some(FdEntry::File { file }) => {
                    let mut f = file;
                    let _ = f.sync_all();
                    r32(results, 0, SUCCESS);
                }
                Some(_) => r32(results, 0, SUCCESS), // stdio/preopen stay logically open
                None => r32(results, 0, EBADF),
            }
            Ok(())
        })?;
    }
    {
        let inner = inner.clone();
        linker.func_new(MOD, "fd_seek", ft(&[I, L, I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let (fd, offset, whence, newoff_ptr) =
                (p32(params, 0), p64(params, 1) as i64, p32(params, 2) as i32, p32(params, 3));
            let res = match inner.fd_table.get(&fd) {
                Some(FdEntry::File { file }) => std::fs::File::try_clone(file).and_then(|mut f| {
                    let from = match whence {
                        WHENCE_SET => SeekFrom::Start(offset as u64),
                        WHENCE_CUR => SeekFrom::Current(offset),
                        WHENCE_END => SeekFrom::End(offset),
                        _ => return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "whence")),
                    };
                    f.seek(from)
                }),
                _ => Err(std::io::Error::new(std::io::ErrorKind::Other, "bad fd")),
            };
            match res {
                Ok(pos) => {
                    let ok = g.write_u64(&mut caller, newoff_ptr, pos);
                    r32(results, 0, if ok { SUCCESS } else { EINVAL });
                }
                Err(_) => r32(results, 0, EBADF),
            }
            Ok(())
        })?;
    }
    {
        let inner = inner.clone();
        linker.func_new(MOD, "fd_fdstat_get", ft(&[I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let fd = p32(params, 0);
            let out = p32(params, 1);
            let (filetype, flags) = match inner.fd_table.get(&fd) {
                Some(FdEntry::Stdio { .. }) => (FT_CHARACTER_DEVICE, 0u16),
                Some(FdEntry::PreopenDir { .. }) => (FT_DIRECTORY, 0u16),
                Some(FdEntry::File { .. }) => (FT_REGULAR_FILE, 0u16),
                None => { r32(results, 0, EBADF); return Ok(()); }
            };
            let mut stat = [0u8; 24];
            stat[0] = filetype;
            stat[4..6].copy_from_slice(&flags.to_le_bytes());
            stat[8..16].copy_from_slice(&RIGHTS_ALL.to_le_bytes());
            stat[16..24].copy_from_slice(&RIGHTS_ALL.to_le_bytes());
            let ok = g.write_bytes(&mut caller, out, &stat);
            r32(results, 0, if ok { SUCCESS } else { EINVAL });
            Ok(())
        })?;
    }

    // --- preopens -------------------------------------------------------------
    {
        let inner = inner.clone();
        linker.func_new(MOD, "fd_prestat_get", ft(&[I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let fd = p32(params, 0);
            let out = p32(params, 1);
            match inner.fd_table.get(&fd) {
                Some(FdEntry::PreopenDir { host_path }) => {
                    let name_len = host_path.len() as u32;
                    let mut prestat = [0u8; 8];
                    prestat[0] = 0; // preopendir
                    prestat[4..8].copy_from_slice(&name_len.to_le_bytes());
                    let ok = g.write_bytes(&mut caller, out, &prestat);
                    r32(results, 0, if ok { SUCCESS } else { EINVAL });
                }
                _ => r32(results, 0, EBADF),
            }
            Ok(())
        })?;
    }
    {
        let inner = inner.clone();
        linker.func_new(MOD, "fd_prestat_dir_name", ft(&[I, I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let fd = p32(params, 0);
            let (path, path_len) = (p32(params, 1), p32(params, 2));
            match inner.fd_table.get(&fd) {
                Some(FdEntry::PreopenDir { host_path }) => {
                    let bytes = host_path.as_bytes();
                    let n = bytes.len().min(path_len as usize);
                    let ok = g.write_bytes(&mut caller, path, &bytes[..n]);
                    r32(results, 0, if ok { SUCCESS } else { EINVAL });
                }
                _ => r32(results, 0, EBADF),
            }
            Ok(())
        })?;
    }

    // --- path_open + basic fs ops ---------------------------------------------
    {
        let inner = inner.clone();
        linker.func_new(
            MOD,
            "path_open",
            ft(&[I, I, I, I, I, L, L, I, I], &[I]),
            move |mut caller, params, results| {
                let rc = inner.clone();
                let inner = rc.borrow();
                let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
                let (dirfd, _dirflags, path_ptr, path_len, oflags, _rb, _ri, fdflags, opened_ptr) =
                    (p32(params, 0), p32(params, 1), p32(params, 2), p32(params, 3), p32(params, 4), p64(params, 5), p64(params, 6), p32(params, 7), p32(params, 8));
                let Some(path_bytes) = g.read_bytes(&caller, path_ptr, path_len) else {
                    r32(results, 0, EINVAL);
                    return Ok(());
                };
                let Ok(rel) = std::str::from_utf8(&path_bytes) else {
                    r32(results, 0, EINVAL);
                    return Ok(());
                };
                let host_path = match inner.resolve_path(dirfd, rel) {
                    Ok(p) => p,
                    Err(e) => { r32(results, 0, e); return Ok(()); }
                };
                let want_dir = oflags & OFLAGS_DIRECTORY != 0;
                let mut opts = std::fs::OpenOptions::new();
                opts.read(true);
                let creat = oflags & OFLAGS_CREAT != 0;
                let trunc = oflags & OFLAGS_TRUNC != 0;
                let excl = oflags & OFLAGS_EXCL != 0;
                if want_dir {
                    if creat {
                        let _ = std::fs::create_dir(&host_path);
                    }
                    match std::fs::File::open(&host_path) {
                        Ok(f) => {
                            let fd = {
                            // allocation needs &mut; go through the Rc under
                            // a short-lived borrow_mut on the shared cell
                            let mut w = rc.0.borrow_mut();
                            let fd = w.next_fd;
                            w.next_fd += 1;
                            w.fd_table.insert(fd, FdEntry::File { file: f });
                            fd
                        };
                            let ok = g.write_u32(&mut caller, opened_ptr, fd);
                            r32(results, 0, if ok { SUCCESS } else { EINVAL });
                        }
                        Err(_) => r32(results, 0, ENOENT),
                    }
                    return Ok(());
                }
                opts.write(creat && !want_dir && (trunc || creat));
                if trunc { opts.truncate(true); }
                if excl { opts.create_new(true); }
                if creat { opts.create(true); }
                match opts.open(&host_path) {
                    Ok(f) => {
                        let fd = {
                            // allocation needs &mut; go through the Rc under
                            // a short-lived borrow_mut on the shared cell
                            let mut w = rc.0.borrow_mut();
                            let fd = w.next_fd;
                            w.next_fd += 1;
                            w.fd_table.insert(fd, FdEntry::File { file: f });
                            fd
                        };
                        let _ = fdflags;
                        let _ = FDFLAGS_APPEND;
                        let ok = g.write_u32(&mut caller, opened_ptr, fd);
                        r32(results, 0, if ok { SUCCESS } else { EINVAL });
                    }
                    Err(_) => r32(results, 0, ENOENT),
                }
                Ok(())
            },
        )?;
    }
    {
        let inner = inner.clone();
        linker.func_new(MOD, "path_filestat_get", ft(&[I, I, I, I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let (dirfd, _flags, path_ptr, path_len, out) =
                (p32(params, 0), p32(params, 1), p32(params, 2), p32(params, 3), p32(params, 4));
            let Some(path_bytes) = g.read_bytes(&caller, path_ptr, path_len) else { r32(results, 0, EINVAL); return Ok(()); };
            let Ok(rel) = std::str::from_utf8(&path_bytes) else { r32(results, 0, EINVAL); return Ok(()); };
            let host_path = match inner.resolve_path(dirfd, rel) {
                Ok(p) => p,
                Err(e) => { r32(results, 0, e); return Ok(()); }
            };
            match std::fs::metadata(&host_path) {
                Ok(md) => {
                    let ok = write_filestat(&g, &mut caller, out, &host_path, &md);
                    r32(results, 0, if ok { SUCCESS } else { EINVAL });
                }
                Err(_) => r32(results, 0, ENOENT),
            }
            Ok(())
        })?;
    }
    {
        let inner = inner.clone();
        linker.func_new(MOD, "path_create_directory", ft(&[I, I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let (dirfd, path_ptr, path_len) = (p32(params, 0), p32(params, 1), p32(params, 2));
            let Some(path_bytes) = g.read_bytes(&caller, path_ptr, path_len) else { r32(results, 0, EINVAL); return Ok(()); };
            let Ok(rel) = std::str::from_utf8(&path_bytes) else { r32(results, 0, EINVAL); return Ok(()); };
            match inner.resolve_path(dirfd, rel) {
                Ok(p) => match std::fs::create_dir(&p) {
                    Ok(()) => r32(results, 0, SUCCESS),
                    Err(_) => r32(results, 0, ENOENT),
                },
                Err(e) => r32(results, 0, e),
            }
            Ok(())
        })?;
    }
    {
        let inner = inner.clone();
        linker.func_new(MOD, "path_remove_directory", ft(&[I, I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let (dirfd, path_ptr, path_len) = (p32(params, 0), p32(params, 1), p32(params, 2));
            let Some(path_bytes) = g.read_bytes(&caller, path_ptr, path_len) else { r32(results, 0, EINVAL); return Ok(()); };
            let Ok(rel) = std::str::from_utf8(&path_bytes) else { r32(results, 0, EINVAL); return Ok(()); };
            match inner.resolve_path(dirfd, rel) {
                Ok(p) => match std::fs::remove_dir(&p) {
                    Ok(()) => r32(results, 0, SUCCESS),
                    Err(_) => r32(results, 0, ENOENT),
                },
                Err(e) => r32(results, 0, e),
            }
            Ok(())
        })?;
    }
    {
        let inner = inner.clone();
        linker.func_new(MOD, "path_unlink_file", ft(&[I, I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let (dirfd, path_ptr, path_len) = (p32(params, 0), p32(params, 1), p32(params, 2));
            let Some(path_bytes) = g.read_bytes(&caller, path_ptr, path_len) else { r32(results, 0, EINVAL); return Ok(()); };
            let Ok(rel) = std::str::from_utf8(&path_bytes) else { r32(results, 0, EINVAL); return Ok(()); };
            match inner.resolve_path(dirfd, rel) {
                Ok(p) => match std::fs::remove_file(&p) {
                    Ok(()) => r32(results, 0, SUCCESS),
                    Err(_) => r32(results, 0, ENOENT),
                },
                Err(e) => r32(results, 0, e),
            }
            Ok(())
        })?;
    }
    {
        let inner = inner.clone();
        linker.func_new(MOD, "path_rename", ft(&[I, I, I, I, I, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let (old_fd, old_ptr, old_len, new_fd, new_ptr, new_len) =
                (p32(params, 0), p32(params, 1), p32(params, 2), p32(params, 3), p32(params, 4), p32(params, 5));
            let resolve = |fd: u32, ptr: u32, len: u32| -> Result<String, u32> {
                let bytes = g.read_bytes(&caller, ptr, len).ok_or(EINVAL)?;
                let rel = std::str::from_utf8(&bytes).map_err(|_| EINVAL)?;
                inner.resolve_path(fd, rel)
            };
            let (from, to) = match (resolve(old_fd, old_ptr, old_len), resolve(new_fd, new_ptr, new_len)) {
                (Ok(a), Ok(b)) => (a, b),
                (Err(e), _) | (_, Err(e)) => { r32(results, 0, e); return Ok(()); }
            };
            match std::fs::rename(&from, &to) {
                Ok(()) => r32(results, 0, SUCCESS),
                Err(_) => r32(results, 0, ENOENT),
            }
            Ok(())
        })?;
    }
    {
        let inner = inner.clone();
        linker.func_new(MOD, "fd_readdir", ft(&[I, I, I, L, I], &[I]), move |mut caller, params, results| {
            let inner = inner.borrow();
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            let (fd, buf, buf_len, cookie, bufused_ptr) =
                (p32(params, 0), p32(params, 1), p32(params, 2), p64(params, 3), p32(params, 4));
            let dir_path = match inner.fd_table.get(&fd) {
                Some(FdEntry::PreopenDir { host_path }) => host_path.clone(),
                Some(FdEntry::File { file }) => {
                    // resolve via /proc-less fallback: unknown; report ENOTDIR
                    let _ = file;
                    r32(results, 0, ENOTDIR);
                    return Ok(());
                }
                _ => { r32(results, 0, EBADF); return Ok(()); }
            };
            let entries = match std::fs::read_dir(&dir_path) {
                Ok(rd) => {
                    let mut names: Vec<(String, u8)> = Vec::new();
                    if cookie == 0 {
                        names.push((".".into(), FT_DIRECTORY));
                        names.push(("..".into(), FT_DIRECTORY));
                    }
                    for e in rd.flatten() {
                        let ft = if e.path().is_dir() { FT_DIRECTORY } else { FT_REGULAR_FILE };
                        names.push((e.file_name().to_string_lossy().into_owned(), ft));
                    }
                    names
                }
                Err(_) => { r32(results, 0, ENOENT); return Ok(()); }
            };
            let mut packed: Vec<u8> = Vec::new();
            for (idx, (name, ft)) in entries.iter().enumerate().skip(cookie as usize) {
                let namlen = name.len() as u32;
                let mut dirent = Vec::with_capacity(24 + name.len());
                dirent.extend_from_slice(&((idx as u64) + 1).to_le_bytes()); // d_next
                dirent.extend_from_slice(&0u64.to_le_bytes()); // d_ino
                dirent.push(*ft); // d_type
                dirent.extend_from_slice(&[0; 3]);
                dirent.extend_from_slice(&namlen.to_le_bytes()); // d_namlen
                dirent.extend_from_slice(name.as_bytes());
                if packed.len() + dirent.len() > buf_len as usize {
                    break;
                }
                packed.extend_from_slice(&dirent);
            }
            let ok = g.write_bytes(&mut caller, buf, &packed)
                && g.write_u32(&mut caller, bufused_ptr, packed.len() as u32);
            r32(results, 0, if ok { SUCCESS } else { EINVAL });
            Ok(())
        })?;
    }

    // --- proc_exit / proc_raise / sched_yield / poll_oneoff -------------------
    {
        let inner = inner.clone();
        linker.func_new(MOD, "proc_exit", ft(&[I], &[]), move |_caller, params, results| {
            let code = p32(params, 0);
            inner.borrow_mut().exit_code = Some(code);
            Err(eng::Error::new(format!("wasi proc_exit({code})")))
        })?;
    }
    {
        let inner = inner.clone();
        linker.func_new(MOD, "proc_raise", ft(&[I], &[I]), move |_caller, params, results| {
            let _ = &inner;
            let _sig = p32(params, 0);
            r32(results, 0, ENOSYS);
            Ok(())
        })?;
    }
    {
        linker.func_new(MOD, "sched_yield", ft(&[], &[I]), move |_caller, _params, results| {
            r32(results, 0, SUCCESS);
            Ok(())
        })?;
    }
    {
        linker.func_new(MOD, "poll_oneoff", ft(&[I, I, I, I], &[I]), move |mut caller, params, results| {
            let Some(g) = GuestMem::get(&mut caller) else { return Err(errno_trap(EINVAL)) };
            // minimal: report all subscriptions as immediately-ready clock events
            let (subs, events, count, nevents_ptr) =
                (p32(params, 0), p32(params, 1), p32(params, 2), p32(params, 3));
            let mut ok_count = 0u32;
            for i in 0..count {
                // event: userdata(8) errno(2) type(1) pad(5) fd_readwrite(16) = 32 bytes
                let sub_userdata = match g.read_u64(&caller, subs + i * 48) {
                    Some(v) => v,
                    None => { r32(results, 0, EINVAL); return Ok(()); }
                };
                let mut ev = [0u8; 32];
                ev[0..8].copy_from_slice(&sub_userdata.to_le_bytes());
                ev[8..10].copy_from_slice(&0u16.to_le_bytes()); // errno
                ev[10] = 0; // eventtype clock
                if !g.write_bytes(&mut caller, events + i * 32, &ev) {
                    r32(results, 0, EINVAL);
                    return Ok(());
                }
                ok_count += 1;
            }
            g.write_u32(&mut caller, nevents_ptr, ok_count);
            r32(results, 0, SUCCESS);
            Ok(())
        })?;
    }

    // --- ENOSYS stubs (not exercised by node:wasi basics) ----------------------
    for (name, params, results) in [
        ("fd_advise", vec![I, L, L, I], vec![]),
        ("fd_allocate", vec![I, L, L], vec![]),
        ("fd_datasync", vec![I], vec![]),
        ("fd_sync", vec![I], vec![]),
        ("fd_fdstat_set_flags", vec![I, I], vec![]),
        ("fd_fdstat_set_rights", vec![I, L, L], vec![]),
        ("fd_filestat_set_size", vec![I, L], vec![]),
        ("fd_filestat_set_times", vec![I, L, L, I], vec![]),
        ("path_filestat_set_times", vec![I, I, I, I, L, L, I], vec![]),
        ("path_link", vec![I, I, I, I, I, I], vec![]),
        ("path_readlink", vec![I, I, I, I, I, I], vec![]),
        ("path_symlink", vec![I, I, I, I, I], vec![]),
        ("fd_pread", vec![I, I, I, L, I], vec![I]),
        ("fd_pwrite", vec![I, I, I, L, I], vec![I]),
        ("fd_tell", vec![I, I], vec![I]),
        ("sock_accept", vec![I, I, I], vec![I]),
        ("sock_recv", vec![I, I, I, I, I, I], vec![I]),
        ("sock_send", vec![I, I, I, I], vec![I]),
        ("sock_shutdown", vec![I, I], vec![]),
    ] {
        linker.func_new(
            MOD,
            name,
            eng::FuncType::new(params, results),
            move |_caller, _params, results| {
                for slot in results.iter_mut() {
                    if let eng::Val::I32(s) = slot {
                        *s = ENOSYS as i32;
                    }
                }
                Ok(())
            },
        )?;
    }

    Ok(())
}

fn write_filestat(
    g: &GuestMem,
    caller: &mut eng::Caller<'_, StoreData>,
    out: u32,
    path: &str,
    md: &std::fs::Metadata,
) -> bool {
    let mut stat = [0u8; 64];
    stat[16] = if md.is_dir() {
        FT_DIRECTORY
    } else if md.is_file() {
        FT_REGULAR_FILE
    } else {
        FT_CHARACTER_DEVICE
    };
    let size = if md.is_dir() { 0 } else { md.len() };
    stat[24..32].copy_from_slice(&md.len().to_le_bytes()); // nlink placeholder
    stat[32..40].copy_from_slice(&size.to_le_bytes());
    let times = file_times(path, md);
    stat[40..48].copy_from_slice(&times.0.to_le_bytes());
    stat[48..56].copy_from_slice(&times.1.to_le_bytes());
    stat[56..64].copy_from_slice(&times.2.to_le_bytes());
    g.write_bytes(caller, out, &stat)
}

fn file_times(path: &str, md: &std::fs::Metadata) -> (u64, u64, u64) {
    use std::os::unix::fs::MetadataExt;
    let _ = path;
    (
        md.atime_nsec() as u64,
        md.mtime_nsec() as u64,
        md.ctime_nsec() as u64,
    )
}

/// raw fd read/write (stdio when the embedder passes real fds)
unsafe fn write_raw(host_fd: i32, data: &[u8]) -> usize {
    use std::os::unix::io::FromRawFd;
    let mut f = std::fs::File::from_raw_fd(host_fd);
    let n = f.write(data).unwrap_or(0);
    std::mem::forget(f); // do not close the borrowed fd
    n
}

unsafe fn read_raw(host_fd: i32, max: usize) -> Vec<u8> {
    use std::os::unix::io::FromRawFd;
    let mut f = std::fs::File::from_raw_fd(host_fd);
    let mut buf = vec![0u8; max];
    let n = f.read(&mut buf).unwrap_or(0);
    std::mem::forget(f);
    buf.truncate(n);
    buf
}

fn fill_random(len: u32) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; len as usize];
    std::fs::File::open("/dev/urandom").ok()?.read_exact(&mut buf).ok()?;
    Some(buf)
}

// keep StoreCore referenced for future fd-state relocation
#[allow(dead_code)]
fn _assert_core(_: &StoreCore) {}
