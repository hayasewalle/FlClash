# FlClash32 on Windows 7 SP1 (x86)

**Experimental, not a verified Windows 7 release.** Extract the entire ZIP to
a new directory and run `FlClash32.exe`. Keep `concord.exe` beside it. The Stage B MVP loads the five-page UI
from the EXE using the packaged `sciter.dll`. If the DLL is absent or the UI
fails to initialize, the original Win32 shell still supports URL/file import,
validation, start/stop, mode selection, system proxy and a log tail. Both
start the core directly. Tailscale is disabled; there is no service installation
or TUN switch in the UI.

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
  for Concord and helper; the shell has no checked-in lockfile yet, so its
  test/build steps cannot take `--locked` (generation steps are in the header
  comment of `windows-x86/Cargo.toml`). BoringSSL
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
  EXEs and the pinned Sciter DLL as package binaries, without depending on Cargo JSON messages. The Win7
  patch also refuses runtime tsnet loading, including a leftover DLL.
- The helper embeds the name and SHA-256 of this `concord.exe`, with no
  companion library; the Win10 workflow now injects the same
  `CORE_NAME`/`CORE_SHA256` (and `CORE_LIBRARY` when tsnet was built).
  Both workflows smoke the packaged `concord.exe` (`-v`/`--help`) and
  `helper.exe` (unknown-command error) on the x64 runner before zipping;
  that proves imports resolve under WoW64, not on Win7. Actions are
  pinned by commit SHA, the build token is `contents: read` with
  `persist-credentials: false`, and only the Win10 release job holds
  `contents: write`. `helper.exe` is a build artifact, not an installed
  service; the upstream installer expects `FlClashHelperService.exe`.
- Link only the final EXEs with `/SUBSYSTEM:WINDOWS,6.01` (shell, matching
  `windows_subsystem`) or `/SUBSYSTEM:CONSOLE,6.01` (core/helper). Check
  PE32 i386, subsystem version <= 6.1 at optional-header offsets 48/50 and
  EXE type at 68. `windows-x86/verify_win7.py` applies the PE and import
  gate to the EXEs, Sciter and the embedded Wintun input. The Win10 workflow
  runs the same Win7 gate on Sciter alone in addition to its own PE32 check.
- `dumpbin /imports` checks named imports, including delay imports, against
  a denylist, not a full Win7 export database. It rejects dynamic CRTs,
  `bcryptprimitives.dll`, `combase.dll`, `shcore.dll`, `sechost.dll`,
  `onecore*.dll`, `msvcp_win.dll`, every `ext-ms-win-*` set, and every
  `api-ms-win-*` set not ending in `-l1-1-0` (so `file-l1-2-0`,
  `processthreads-l1-1-1`, `synch-l1-2-0` all fail), plus APIs such as
  `WaitOnAddress`, `RtlWaitOnAddress`, `GetFileInformationByHandleEx`,
  `DnsQueryEx` and the `WinHttpWebSocket*` family. Ordinal imports name no
  symbol to check, so the gate rejects them instead of skipping them. The
  [Win7 API set schema](https://www.geoffchappell.com/studies/windows/win32/apisetschema/history/sets61.htm)
  has `libraryloader-l1-1-0` with `LoadLibraryExA/W`, not `l1-2-*`. Some
  [search flags](https://learn.microsoft.com/windows/win32/api/libloaderapi/nf-libloaderapi-loadlibraryexw)
  require KB2533623. Dynamic lookups, API arguments and instruction
  paths still need runtime checks.
- Vendored mio statically imported the ntdll wait-completion-packet calls
  (`NtCreateWaitCompletionPacket` and friends, Windows 8+); the denylist
  missed ntdll symbols, the gate passed, and `concord.exe` failed to load
  on Win7 with `STATUS_ENTRYPOINT_NOT_FOUND`. The Win7 patch resolves them
  at runtime instead: absent, the high-resolution timer disables itself
  and `HandleWait` (TUN read waits) blocks a thread on the handle and
  posts the completion packet itself. The denylist now names all three.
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

## Stage B: implemented MVP, pending Windows validation

Both x86 workflows run `windows-x86/fetch_sciter.py`. It downloads
[`bin/windows/x32/sciter.dll`](https://github.com/c-smile/sciter-js-sdk/blob/e3f9580f25a2ca09eca8b7a725c0af7ec4e80f54/bin/windows/x32/sciter.dll)
from `c-smile/sciter-js-sdk` commit `e3f9580f25a2ca09eca8b7a725c0af7ec4e80f54`
(4.4.8.34.9361, windowed API v9, 6,372,352 bytes) and the SDK notice
`sciter-sdk-LICENSE.txt`. Download or digest failure stops the build. DLL SHA-256:
`08ea16fb3f0889a42a7d6654e8bb1332f248c115a82195bfa5e27eed7ec26687`.

This Application uses Sciter Engine (http://sciter.com/), copyright Terra Informatica Software, Inc.

- Only use a trusted package directory. The shell loads the sibling DLL by
  absolute path at runtime. HTML, CSS and JS are embedded; the host rejects
  resource requests other than the two embedded style and script URLs. No
  script file or socket access is enabled. `Window.this.xcall` dispatches
  named actions, not arbitrary HTTP, filesystem paths or commands.
- The classic 0.8.92-style dashboard shows process and system proxy status,
  confirmed routing mode, `/traffic` rates and totals, `/memory` and group
  selections. Controller workers use WinINet direct to `127.0.0.1:9090`
  after checking listener ownership. UI-thread polling drains results;
  disconnects clear live values. Core exit and proxy restoration do not
  depend on the script timer.
- Profiles: import or select while stopped. A URL import replaces
  `subscription.yaml`. Start to validate and apply. The remembered URL is
  in `state.txt`, not logged by the shell. Keep this file private.
- Proxies: expand groups, choose a Selector/fixed member and verify `now`,
  test one node or a whole group (5 s probe timeout, 13 s HTTP timeout),
  and sort by measured latency. Automatic groups are read-only. Missing
  results in a completed group test are failures, not zero latency.
- Rules: searchable, read-only snapshot, 60 rows per page. Refresh for new
  hit counts. Tools: system proxy, last 16 KiB of `core.log`, shell/core
  versions and the profiles folder. No WebDAV, per-app proxy, rule editing,
  custom overrides, Tailscale controls or automatic updates.

On Win7 SP1 x86 and Win10 x86, check both the packaged UI and the fallback
with the DLL moved away. Exercise a failed import, mode and selection
read-back, Unicode node names, partial and all-failed group tests, search,
core exit during a probe, close cancellation and proxy restoration. Verify
rendering and startup on an SSE2 machine; the PE gate does not test CPU or
GPU compatibility, or recover from a native crash inside the DLL.
