# FlClash32 on Windows 7 SP1 (x86)

**Experimental, not a verified Windows 7 release.** Extract the entire ZIP to
a new directory and run `FlClash32.exe`. Keep `concord.exe` beside it. The
current Win32 shell supports file and URL import, config validation, start/stop,
mode selection, system proxy and a log tail. It starts the core directly.
Tailscale is disabled; there is no service installation or TUN switch in the UI.
The five-page UI below is a proposal, not part of the ZIP.

Keep `geoip.metadb`, `GeoSite.dat` and `ASN.mmdb` beside `FlClash32.exe`
so first startup needs no direct GitHub access for these databases. The shell
copies only missing databases to the core home and preserves existing files
under any recognized name. See `GEO-DATA.txt` for sources and checksums.

## Stage A: build and compatibility checks

`.github/workflows/windows-x86-win7.yml` runs only on `workflow_dispatch`.
It builds a separate `FlClash-<version>-windows-x86-win7-portable.zip`, not
the Win10 artifact. Rust 1.78 raised the supported minimum for the ordinary
[`*-pc-windows-*` targets](https://blog.rust-lang.org/2024/02/26/Windows-7/)
to Windows 10. Changing a PE version alone does not change the APIs used.

### Target and native dependencies

- [i686-win7-windows-msvc](https://doc.rust-lang.org/rustc/platform-support/win7-windows-msvc.html)
  is Tier 3 without a distributed target std. `nightly-2026-12-26`
  ([1.103.0-nightly](https://github.com/rust-lang/rust/blob/6f5af70d544a37fcfaffeca6e18b7dd13ba9deaf/src/version))
  satisfies edition 2024 and Rust 1.100. `RUSTUP_TOOLCHAIN` takes
  [precedence](https://rust-lang.github.io/rustup/overrides.html) over Concord's
  toolchain file. With `--target`, build scripts and proc macros use the
  nightly host toolchain; target flags apply to the Win7 side.
- Build target std from `rust-src`. Concord `75f4014` uses `panic = "unwind"`
  in release, so keep the default `-Z build-std` including unwind support.
  The shell and helper use `panic = "abort"` and `-Z build-std=std,panic_abort`.
  The crate list is not a panic-strategy switch.
- Apply `patches/concord-i686.patch` then `patches/concord-win7.patch` and
  build from `concord/` for `.cargo/config.toml` discovery. Rust requests
  `+crt-static`; [cc 1.10](https://docs.rs/cc/1.10.0/cc/) normally selects
  `/MT` from `CARGO_CFG_TARGET_FEATURE` for MSVC, including the QuickJS and
  AWS-LC C builds. The BoringSSL CMake toolchain sets `MultiThreaded` rather
  than the Win10 patch's `MultiThreadedDLL`. No CRT DLL is bundled.
- `CFLAGS_i686_win7_windows_msvc` and `CXXFLAGS_i686_win7_windows_msvc`
  are valid target-qualified forms. `cc` combines flags; even QuickJS's
  generic `CFLAGS` does not replace them. `cmake` and `boring-sys` also
  accept the underscore form for `CMAKE_TOOLCHAIN_FILE`. `_WIN32_WINNT`
  and `WINVER` select SDK declarations, not a runtime compatibility guarantee.
  `pentium4` and `/arch:SSE2` set the baseline, not a ban on CPU-dispatched
  assembly or a check of the embedded x86 Wintun 0.14.1 binary.
- [aws-lc-rs 1.19.0](https://github.com/aws/aws-lc-rs/blob/v1.19.0/aws-lc-rs/Cargo.toml)
  forwards `bindgen` to `aws-lc-sys?/bindgen`, but uses the non-FIPS sys
  crate without default features here. Version 0.47.0 provides universal
  bindings. Forcing regeneration adds a missing lockfile edge. Keep `--locked`
  for Concord and helper; the shell has no checked-in lockfile. BoringSSL
  and x86 QuickJS still need host libclang, x86 MSVC/SDK headers and the
  correct Clang ABI target. NASM is required for x86 assembly.
- `getrandom` 0.3.4 and 0.4.3 select `windows_legacy` (`RtlGenRandom`) for
  vendor `win7`. [AWS-LC](https://github.com/aws/aws-lc/blob/cd481c207e38f06aeb5766f4a1cdfce10a4c0af8/crypto/rand_extra/windows.c)
  selects `BCryptGenRandom` at `_WIN32_WINNT=0x0601`. In contrast,
  [boring-sys 5.4.0](https://docs.rs/crate/boring-sys/5.4.0/source/deps/boringssl/crypto/rand/windows.cc)
  looks up `ProcessPrng` dynamically on desktop and aborts if unavailable.
  The workflow selects its existing `BCryptGenRandom` path in a temporary
  source copy, leaving the registry and Win10 build untouched.

### Packaging and limits

- The pinned Go 1.27.3 toolchain does not support Win7. For the core build
  only, `GO` names a nonexistent absolute path: `find` does not try PATH.
  `Refusal` warns unless `CONCORD_DIST_RELEASE` is present (even empty) or
  `CONCORD_TSNET_REQUIRED=1`. An empty `CONCORD_TSNET_SHA256` is also an
  error. The workflow checks the release tree and allows only the three
  EXEs in the package, without depending on Cargo JSON messages. The Win7
  patch also refuses runtime tsnet loading, including a leftover DLL.
- The helper embeds the name and SHA-256 of this `concord.exe`, with no
  companion library. `helper.exe` is a build artifact, not an installed
  service; the upstream installer expects `FlClashHelperService.exe`.
- Link only the final EXEs with `/SUBSYSTEM:WINDOWS,6.01` (shell, matching
  `windows_subsystem`) or `/SUBSYSTEM:CONSOLE,6.01` (core/helper). Check
  PE32 i386, subsystem version <= 6.1 at optional-header offsets 48/50 and
  EXE type at 68. Audit the embedded Wintun input separately too.
- `dumpbin /imports` checks named imports, including delay imports, against
  a denylist, not a full Win7 export database. It rejects dynamic CRTs,
  `bcryptprimitives.dll`, `combase.dll`, selected newer API sets and APIs
  such as `WaitOnAddress`. The [Win7 API set schema](https://www.geoffchappell.com/studies/windows/win32/apisetschema/history/sets61.htm)
  has `libraryloader-l1-1-0` with `LoadLibraryExA/W`, not `l1-2-*`. Some
  [search flags](https://learn.microsoft.com/windows/win32/api/libloaderapi/nf-libloaderapi-loadlibraryexw)
  require KB2533623. Ordinals, dynamic lookups, API arguments and instruction
  paths still need runtime checks.
- `windows-sys` 0.61 imports `CoTaskMemFree` from `combase.dll` (Win8+),
  so the Win7 patch links it from `ole32.dll` instead; on a real Win7 SP1
  x86 machine, start TUN with the default Wintun path and verify that
  `program_files()` resolves Program Files and frees the returned buffer.

### Acceptance still required

1. Build on the Windows runner and inspect the actual MSVC links, import
   logs and ZIP. A successful run is not a Win7 boot test.
2. On Win7 SP1 x86 without added VC/UCRT runtimes, validate a local file,
   start/stop the core, switch modes, test proxy restoration and exercise
   TLS including the BoringSSL path. Test on the intended CPU baseline.
   URL import uses WinINet and the system TLS/root store, not the bundled CA file.
3. Exercise file replacement and deletion: the patch also retries classic
   rename on `STATUS_INVALID_INFO_CLASS`. The disposition fallback handles
   invalid parameter, unsupported and invalid function; actual return codes
   and filesystem semantics need testing. Verify service and driver loading
   separately before claiming helper or TUN support.

## Stage B: proposed 0.8.92-style UI

The reference is the classic Material You look, not a promise of an exact
port. Compare actual Win7 x86 builds before choosing a host:

| Host | Trade-offs to validate |
| --- | --- |
| Sciter.JS | Potentially smaller; verify x86 availability, Win7 rendering, CSS/JS differences and redistribution terms with GPL packaging. |
| CEF 109 x86 | Chromium 109 was the last Win7 line. Larger, multi-process and obsolete; check binary availability, notices and memory. No remote content in a privileged UI. |
| miniblink | Estimate: +20 MB. Verify Win7 x86 support and JS callbacks into the Rust shell via the C API. Main risks: unclear redistribution terms and binary provenance. |
| Native custom draw | Avoids a web runtime; more layout, accessibility and rendering work in the shell. |

Prototype Sciter first if compatible. Fall back to CEF 109 if we cannot
confirm permission to redistribute Sciter. Avoid miniblink until its license
and the origin of its binaries can be verified. Keep local assets and a
narrow shell bridge. The standalone `concord run` controller
exposes the following routes; the embedded host API is a different contract.

- Dashboard: start/stop via shell, mode via `PATCH /configs`, `GET /traffic`
  and `GET /memory` streams.
- Proxies: `GET /proxies`, `GET /group`, `PUT /proxies/{group}` and
  `GET /proxies/{name}/delay`.
- Profiles: URL/file import, list, switch and update via shell; validate
  the rewritten runtime profile before standalone `PUT /configs`.
- Rules: read-only `GET /rules`.
- Tools/settings: system proxy via shell and `GET /logs` stream. Later:
  `GET /connections` (snapshot or WebSocket), `GET /version`, language/theme.

MVP excludes TUN controls, WebDAV, per-app proxy, rule editing, custom
overwrites, Tailscale and auto-update. No UI runtime is bundled in Stage A.
