# users-0.11.0 base.rs — iOS (armv7s) target support

users 0.11.0 (final release, 2021) cfg-gates its BSD family to
`target_os = "macos"` etc. and never lists `target_os = "ios"`, so iOS hits
the non-macos branches: `os::UserExtras`/`os::GroupExtras` unresolved
(E0425/E0433) and `getgrouplist` called with the wrong signature
(gid u32 / groups *mut gid_t instead of Apple's c_int / *mut c_int).

Patch (applied to the USTC registry copy, mirrored here):
* `all(unix, target_os="macos")` -> `all(unix, any(macos, ios))` (buff: Vec<i32>,
  getgrouplist i32 branch) — 2 sites
* `all(unix, not(target_os="macos"))` -> `not(any(macos, ios))` — 2 sites
* unix module gate / UserExtras+GroupExtras alias list: insert `target_os="ios"`
* bsd module gate / UserExtras alias list: insert `target_os="ios"`

libc-0.2.186 evidence: BSD `passwd` fields (pw_change/pw_class/pw_expire) are
shared across all Apple targets; `getgrouplist` = (c_char, c_int, *mut c_int,
*mut c_int) under `apple/mod.rs` — identical for iOS and macOS.
