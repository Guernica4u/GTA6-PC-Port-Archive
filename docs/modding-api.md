# Stable Modding API (Design Proposal)

**Status:** design proposal only. This document describes an API to review; it is
not implemented and commits no header, mod, DLL, or build change.

**Audience:** maintainers reviewing the `mods\` loader, the title lifecycle, and
the ScriptHook VI request (#594), plus mod authors who need a stable host
contract instead of hooking by executable offset.

**Related:**
[Controls & the current `mods\` loader](controls-and-input.md#4-native-mods-loader--trainers-worldsmith--z-rox--kerosene),
[environment variables](environment-variables.md),
[#533 Modding support (MANDY over Lucia)](https://github.com/larpcity/larp/issues/533),
[#594 ScriptHook VI support](https://github.com/larpcity/larp/pull/594).

---

## 1. Summary

`larp` already loads community `.dll` / `.asi` files from `mods\`. That loader is
deliberately small: it calls `LoadLibraryW` and stops there. A mod therefore gets
one `DllMain` call before the title is mapped, no host functions, no callbacks,
no build identity, and no agreed thread or failure contract.

This proposal adds a **versioned C ABI** beside the existing loader:

- a DLL/ASI may export `larp_mod_v1` and receive a host function table;
- the host calls four lifecycle points (`on_host_ready`, `on_title_mapped`,
  `on_frame`, `on_shutdown`) with documented threads and timing;
- every struct is versioned and size-negotiated;
- specific callback faults (access violations and C++ exceptions) are caught by
  a guard boundary; that is fault containment, not a sandbox, and a spinning
  thread cannot be preempted in-process;
- the title build (BLAKE3), console, title id, layer version, and per-mod data
  directory are available through the host table;
- existing DLLs/ASI that export nothing keep working exactly as they do today;
- the ScriptHook VI `victory_on_title_mapped` ABI gets a small compatibility
  path so a host DLL can be started at the right point without the loader
  guessing.

The API is **build-aware, not build-specific**: it tells a mod which build it is
on and whether the layer recognises it. It does not promise that title offsets
are stable, and it does not hide the fact that a native mod can do anything the
process can do.

---

## 2. Goals and non-goals

### Goals

1. **A stable host ABI for native mods.** C types, versioned structs, explicit
   calling convention, no Rust ABI, no C++ vtables, no STL across the boundary.
2. **Correct lifecycle timing.** A mod can act when the host is ready, when the
   title image is mapped but before title code runs, once per presented frame,
   and once at shutdown.
3. **Fault containment, not sandboxing.** A mod that returns an error, throws, or
   faults in a guarded callback should not take down the layer; it is logged,
   quarantined, and the title continues where that is safe. This is not a
   capability boundary: a spinning thread cannot be preempted, and a malicious
   mod has the process's full privileges.
4. **Build awareness.** The host reports the original executable's BLAKE3, the
   layer's known-build status, console, title id, and layer version. Mods can
   declare tested builds and require a known build.
5. **Diagnostics.** Startup and `zip-logs` say which mods loaded, their API
   version, metadata, callback status, and why one was skipped.
6. **Compatibility.** Existing `mods\` DLLs and ASIs, `LARP_NO_MODS`, the
   `winmm.dll` proxy, MFG Unlocker, and `LARP_HOST_NAME` keep their current
   behaviour.
7. **ScriptHook VI interop.** A host DLL that exports
   `victory_on_title_mapped` is called once, after imports are bound and before
   the title's first instruction, with the image and exe path it needs.

### Non-goals

- **No game files.** The API never ships, downloads, decrypts, or reads game
  assets or executables on the user's behalf. The user supplies the title.
- **No DRM bypass.** The API does not add decryption keys, licence checks,
  signature bypasses, or anti-tamper handling. It only describes the already
  mapped title to a local mod.
- **No automatic downloads or updates.** The host has no network functions in
  v1, never fetches a manifest, and never installs a mod. A mod may use the
  network itself; that is outside this contract.
- **No asset-replacement format in v1.** #533 (character/model replacement) needs
  a separate asset override design with validation and a safe disable path; a
  native host ABI does not solve it.
- **No sandbox.** Native DLLs are fully trusted code in the `larp` process. The
  API can provide safer defaults and fault containment for well-behaved mods,
  but it cannot make a malicious DLL safe or restrict what it may access.
- **No graphics API in v1.** No D3D12 device, swap chain, command queue, or
  title memory is exposed. Mods that need rendering hook the title themselves;
  v1 only reports frame timing and dimensions.
- **No promise of stable title offsets.** The build hash is information, not a
  licence to assume a layout. `larp_game::hooks` remains the authority for
  per-build detours.

---

## 3. Current behaviour and its gaps

### 3.1 What loads today

`apps/larp/src/mods.rs` does the following, in this order:

| Step | Behaviour |
|---|---|
| MFG Unlocker | `load_mfg()` loads `winmm.dll` / `MFGUnlocker.dll` when asked for by `LARP_MFG_UNLOCKER` / `LARP_MFG_UNLOCKER_DLL`. |
| `winmm.dll` | `load_winmm()` loads a proxy beside `larp.exe` by full path, or finds Windows' own. A proxy beside `larp.exe` can also be pulled in earlier by an NVIDIA query. |
| `mods\` | `load_mods()` scans `<larp-root>\mods`, `<exe-dir>\mods`, then `%LOCALAPPDATA%\larp\mods`. |
| Discovery | Top-level `.dll` and `.asi` only; sorted; duplicate **file names** (case-insensitive) keep the first root's file. |
| Load | `LoadLibraryW(path)`; no `GetProcAddress`, no entry point, no metadata read. |
| Failure | A Windows error is logged and the next file is tried. |
| Opt-out | `LARP_NO_MODS=1` skips the whole `mods\` scan. |
| Host name | `LARP_HOST_NAME` renames the main module while `winmm.dll`, MFG, and `mods\` load. |

All of this happens in `main` before `run::run`: `mods::load_all(host)` is called
at `apps/larp/src/main.rs` before the title executable is read, hashed, mapped,
or bound. The `DllMain` of every mod therefore runs while the title is not yet
mapped.

### 3.2 Timing today

```text
main: menu_choices -> advisor -> mods::load_all
                                  |-- load_mfg
                                  |-- load_winmm (proxy)
                                  `-- LoadLibrary(each mod)   <-- DllMain only
run::run: read exe -> BLAKE3 -> identify build -> map image
          -> set main image -> bind imports -> install hooks
          -> spawn_main                                      <-- title code starts
```

The loader therefore cannot give a mod what ScriptHook VI needs: a point after
the title is mapped and before title code runs. #594 tried to add exactly that
call in `run.rs`; it was closed because ScriptHook VI now starts from an
`xinput1_4.dll` proxy on its own. That workaround proves the gap but does not
give other mods a supported lifecycle.

Shutdown is also abrupt: `lifecycle::end()` calls `TerminateProcess` after the
title's suspend routines. `DllMain(DLL_PROCESS_DETACH)` is not a usable shutdown
hook, and a mod has no notification before the process disappears.

### 3.3 Gaps

| Gap | Consequence |
|---|---|
| **No host ABI** | A mod cannot log through `larp`, read the build, get a data directory, or report an error. It must locate and hook everything itself. |
| **No lifecycle callbacks** | A mod only gets `DllMain`; it has no pre-title-code point, no frame callback, and no shutdown callback. |
| **No version negotiation** | Any DLL/ASI is loaded. A mod built for an older host cannot say so; the host cannot refuse an incompatible ABI before calling it. |
| **No build identity at load** | The BLAKE3 is computed later in `run::run`; a `DllMain` hook cannot decide whether the build is tested. |
| **No manifest or metadata** | There is no id, version, publisher, tested-build list, or declared dependency. Duplicate file names are silently resolved by root order. |
| **Implicit load order** | Roots and lexicographic file order are deterministic but undocumented as a contract. There is no way to say "load after X". |
| **No per-mod fault containment** | A fault in `DllMain` or in a hook a mod installs is just a process crash. Nothing catches it per mod. |
| **No diagnostics** | Startup says only "mod loaded" or "Windows error N". `zip-logs` has no mod section. |
| **No thread contract** | Mods guess which thread is safe for their work; nothing tells them which thread a callback or host function runs on. |
| **No shutdown path** | `TerminateProcess` means no orderly save, flush, or release. |
| **No ScriptHook entry point** | A host DLL has to use a proxy DLL or poll for the image, which is exactly the race #594 describes. |

---

## 4. Community requests this addresses

### #594 — ScriptHook VI

The request is not for `larp` to implement ScriptHook VI. It is for one reliable
event: **call `victory_on_title_mapped` on host DLLs once the title is mapped and
before any title code runs.** ScriptHook VI then installs its own hooks, starts
its plugin threads, and owns its native SDK, overlay, and plugin loader.

The proposed `on_title_mapped` callback provides the same timing for ABI mods.
A compatibility shim calls the legacy `victory_on_title_mapped` export with the
struct #594 specifies; see [§8](#8-scripthook-vi-compatibility).

### #533 — MANDY over Lucia

This is an asset/model replacement request. A stable host ABI does not replace
Lucia with MANDY and should not pretend to. The correct track is a separate
asset override design:

- a documented override folder and manifest;
- validation before use (file type, size, hash, target build);
- a safe disable path (`LARP_NO_ASSET_MODS` or a settings toggle);
- clear "this build is not validated" reporting.

That is explicitly **out of scope for API v1** but is called out here so the two
requests are not conflated.

---

## 5. Proposed model

### 5.1 Trust model and opt-in

Native mods are code in the `larp` process. Once loaded, a DLL runs with the
same user token, handles, filesystem access, and network access as `larp`. There
is no capability isolation, no filesystem jail, and no meaningful in-process
sandbox. The proposal therefore uses explicit trust boundaries rather than a
false security claim:

1. **Presence in `mods\` is the opt-in.** The user put the file there. v1 does
   not add a silent download or a background installer.
2. **`LARP_NO_MODS=1` remains the master off switch.** It disables the API and
   legacy mods alike.
3. **The host never executes a file outside the documented roots and explicit
   environment lists.** The only additions are the opt-in
   `LARP_LOAD_DLLS` / `VICTORY_LOAD_DLLS` compatibility paths described in §8.
4. **Metadata is reported, not trusted.** An entry's `publisher` field and an
   Authenticode signature are labels for the log. Neither grants elevated
   behaviour, and neither blocks an otherwise loadable mod in v1.
5. **A mod's own network use is its own business.** The host provides no HTTP,
   download, update, or telemetry helper.

A future settings-menu toggle (`Mods: off / legacy only / API mods`) would make
the opt-in visible in the UI; see [§14](#14-open-questions-for-maintainers).

### 5.2 Discovery and manifest

Keep the current roots and order, and make them a documented contract:

1. `<larp-root>\mods`
2. `<exe-dir>\mods`
3. `%LOCALAPPDATA%\larp\mods`

Within each root, v1 scans top-level `*.dll` and `*.asi` only, sorted by full
path as the current loader does (which is file-name order inside one folder).
The first root wins a duplicate file name (case-insensitive), as today.
Subdirectories one level deep (`mods\<name>\<name>.dll`) are a phase-2 extension
so a mod can ship data and a manifest together.

For each candidate, before `LoadLibrary`:

1. Read the PE with `larp_pe::ImageInfo` and reject a non-x64 or unreadable file
   with a diagnostic. This does not execute code.
2. Look for an exported `larp_mod_v1` and/or `victory_on_title_mapped`.
3. If `larp_mod_v1` is exported, classify the file as an **API mod** and require
   a valid entry result before calling any callback.
4. Otherwise load it exactly as today as a **legacy mod**. A legacy mod still
   gets `DllMain` and, if it exports the symbol, the ScriptHook VI call.

An optional sidecar manifest is read for diagnostics and policy, never as a
substitute for the exported entry:

```toml
# mods/hello.mod.toml
api = 1
id = "com.example.hello"
name = "Hello"
version = "1.0.0"
publisher = "Example"
tested_builds = ["b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93"]
requires_known_build = true
```

The exported entry remains authoritative for `id`, callbacks, and metadata. If
the manifest and entry disagree, the entry wins and the host logs a warning.
If a manifest names API 1 but the DLL has no `larp_mod_v1`, the file is treated
as legacy with a warning; a manifest can never turn arbitrary code into an API
mod.

### 5.3 Entry point and ABI

A v1 API mod exports one unmangled symbol:

```c
uint32_t __cdecl larp_mod_v1(const larp_host_v1 *host, larp_mod_v1 *entry);
```

- The host allocates and zeroes `entry`, sets `entry->struct_size` to the bytes
  it can accept and `entry->abi_version` to `LARP_MOD_ABI_V1`.
- The mod checks `host->abi_version` and `host->struct_size`, fills `entry`,
  sets `entry->struct_size` to the bytes it actually wrote, and returns
  `LARP_OK`.
- The host accepts the entry only if:
  - the return code is `LARP_OK`;
  - `entry->abi_version` is exactly supported;
  - `entry->struct_size` is at least the minimum v1 struct;
  - `on_host_ready` and `on_title_mapped` are non-null;
  - `id` is a non-empty ASCII/UTF-8 reverse-DNS-style identifier.
- A non-zero return, a bad size, or a missing required callback marks the mod
  **incompatible**: it stays loaded, but no callback is ever called. The host
  does not call `FreeLibrary` during the run; unloading a DLL that may have
  started threads is more dangerous than leaving it resident.

For fast development iteration without ever unloading, the pattern that works
in practice is a thin permanent shim DLL plus versioned core DLLs: the shim
loads the next core, forwards the entry points, and carries a small opaque
persistent state block (allocations and trampolines stay alive) across reloads.
A mod that wants live reload should build that structure itself in phase 1.
Phase 2 may add an optional host-side opaque scratch slot for the same purpose;
it does not change the no-`FreeLibrary` rule.

Why a caller-provided struct instead of a returned pointer?

- The host controls the lifetime and size of the storage.
- A mod built against an older header can report a smaller size without writing
  past the host's buffer.
- A future additive field is ignored by an older host if `struct_size` does not
  cover it; no ABI bump is needed for a compatible tail addition.

**ABI rules:**

- Windows x64 only in v1. The header has a `sizeof(void *) == 8` compile-time
  check.
- **Fixed packing and alignment.** Every public struct in this header is
  emitted inside `#pragma pack(push, 8)` … `#pragma pack(pop)`, so the layout
  does not inherit an includer's ambient `#pragma pack(1)` or compiler flag.
  The header also carries compile-time `sizeof`/`offsetof` assertions for every
  struct and the fields the version negotiation depends on; a compiler that
  ignores the packing fails to build instead of silently changing the ABI.
  `struct_size` negotiation covers additive tail fields, not a different
  ambient packing.
- C types only: `uint32_t`, `uint64_t`, `wchar_t`, `char`, function pointers.
  No `bool`, enum-by-value, `size_t` field, Rust `String`, C++ vtable,
  `std::string`, or exception object crosses the boundary. No bitfields and no
  over-aligned fields; pointers and `uint64_t` are 8-byte aligned, `uint32_t`
  4-byte, `wchar_t` 2-byte.
- `LARP_MOD_CALL` is `__cdecl`. On the only supported target (Windows x64)
  that is the Microsoft x64 calling convention: integer/pointer arguments in
  RCX, RDX, R8, R9 then the stack, caller-cleaned, with the ABI's non-volatile
  registers preserved. It is written on the exported entry and on every
  callback typedef. There is no `__stdcall` variant in v1; a mod whose
  compiler default is another convention must still spell `LARP_MOD_CALL` on
  the entry and callbacks, as this header does.
- Strings are UTF-8 (`char`) or NUL-terminated UTF-16 (`wchar_t`), owned by the
  mod or host as documented, and valid for the process lifetime unless a copy
  function says otherwise.
- A major change is a new symbol (`larp_mod_v2`) and a new host struct. A minor
  change is an additive tail field behind `struct_size`, or a new host function
  returned in a later table.

### 5.4 Host functions

The host table gives a mod the minimum it needs without exposing title internals:

| Function | Purpose |
|---|---|
| `log` | Write a UTF-8 line at a level; host prefixes `[mod:<id>]`, validates UTF-8, and routes it through the existing `tracing` setup. |
| `title` | Return a read-only `larp_title_v1` snapshot (build, console, title profile: `TitleId`/`StoreId`), or `NULL` before the title is known. The pointer is stable until shutdown. |
| `data_dir` | Copy the mod's private data directory (UTF-16) into a caller buffer. |
| `config_get` / `config_set` | Read/write a small UTF-8 key/value store in the mod's private directory. Serialized by the host; no arbitrary file path. |
| `report_error` | Report a structured `code` and message. The host logs it and increments the mod's error count; repeated optional-callback errors can quarantine the mod. |
| `capabilities` | Bitmask of host features (frame events, config, legacy mapping) so a mod can degrade gracefully. |

`title()` returns:

```c
typedef struct larp_title_v1 {
    uint32_t struct_size;
    uint32_t abi_version;
    char build_id[65];          /* BLAKE3 hex, NUL; empty until identified */
    const wchar_t *build_label; /* static, may be NULL */
    const wchar_t *exe_path;    /* original title exe, static, may be NULL */
    uint64_t image_base;        /* mapped base, not preferred base */
    uint64_t image_size;        /* SizeOfImage */
    uint32_t console;           /* LARP_CONSOLE_SERIES_X / _S / UNKNOWN */
    uint32_t flags;             /* LARP_TITLE_* */
    uint32_t title_id;          /* MicrosoftGame.config TitleId, 0 if none */
    uint32_t reserved0;
    const char *store_id;       /* UTF-8, may be empty */
} larp_title_v1;
```

There is deliberately **no** `game_dir`, save path, settings handle, raw image
pointer, or D3D12 object here. `exe_path` is needed by host DLLs such as
ScriptHook VI; it is metadata, not an invitation to read or modify game files.
The "profile" part of the console/profile helper is the title's manifest
identity (`TitleId` and `StoreId`); v1 does not expose an Xbox user profile.

### 5.5 Lifecycle callbacks and threads

The names are part of the v1 contract; the exact function signatures are in
[§6](#6-c-abi-sketch).

| Callback | Runs on | When | Contract |
|---|---|---|---|
| `on_host_ready` | The thread that called `larp.exe run --execute` (main/loader thread), synchronously | After the title has been identified, the console chosen, and the image mapped, but before title DLLs are bound and before any title thread exists. | Host functions are live. `title()` is valid. Do not assume title code has run. Keep it short (target under 50 ms). |
| `on_title_mapped` | Same main/loader thread, synchronously | After title DLLs are mapped, imports are bound, and larp's hooks are installed; immediately before `spawn_main`. No title thread has started. | This is the ScriptHook VI point. Read `title()`, install hooks, create your own threads if needed. Do not call title code that expects a running game loop. Target under 500 ms. |
| `on_frame` | The layer's present thread (the thread that called `IDXGISwapChain::Present`), serialized; never concurrent with itself | After a successful present, once per presented frame. | Host functions are thread-safe. Do not block, sleep, join, or wait on the render thread. No D3D12/game calls unless the mod owns those hooks itself. Target under 1 ms. A long callback delays the next present; the host never calls it concurrently with itself. |
| `on_shutdown` | A host shutdown thread, serialized; the host stops frame dispatch first | Once, after the title's suspend notifications, before `TerminateProcess` / before `run` returns. | Flush and release. No `on_frame` or `on_title_mapped` follows. The host waits up to 1 s; if the callback does not return, it logs the overrun and proceeds to terminate. That hard stop may lose data. |

**Thread rules:**

- `log`, `title`, `data_dir`, `config_get`, `config_set`, `report_error`, and
  `capabilities` may be called from any thread, including threads a mod creates.
- `config_set` is serialized by the host; concurrent writes are allowed but the
  last writer wins.
- Callbacks are serialized per kind. `on_frame` will not overlap itself;
  `on_shutdown` will not overlap a callback. The host does not serialize a mod's
  own threads against the callbacks; the mod owns that.
- A mod must not call `FreeLibrary` on itself or `TerminateProcess`.
- A mod must not assume `on_frame` is the game's update tick. It is a present
  boundary. A future `on_tick` (phase 2) can cover game-logic timing.
- `on_frame` is not simulation-thread-safe. A mod that mutates live simulation
  or streaming state should hook the title's own main tick from
  `on_title_mapped` (installing its hooks there), not do the work in `on_frame`.
- On Linux/Proton, blocking Win32/GDI calls or synchronous file I/O inside
  `on_frame` stalls DXVK/Vulkan present pacing more noticeably than on native
  Windows. Hand a lock-free snapshot to a mod-owned worker thread instead of
  doing the work on the present thread.

### 5.6 Fault containment (not a sandbox)

Every host-to-mod call goes through one guard:

```text
host -> larp_mod_call_guarded(fn, user, args...) -> mod callback
         |-- SEH __try/__except (C++ exceptions too, built /EHa)
         |-- records exception code and faulting address
         `-- returns LARP_ERR_FAULT to the host
```

The guard is a tiny C shim (`apps/larp/src/mods/guard.c`, compiled by `cc` in
`build.rs`) because stable Rust has no `__try`/`__except`. It catches access
violations and C++ exceptions **in the guarded call path**. It is a fault
boundary, not a sandbox: it does not restrict what the mod may do, and it
**cannot** catch:

- `TerminateProcess`, `ExitProcess`, fast-fail, or a deliberate `int 3` handled
  as a fatal break;
- stack overflow or heap corruption outside the callback's own frame;
- a callback that hangs or deadlocks (see [Callback hangs](#57-callback-hangs));
- a Rust panic that aborts at the `extern "C"` boundary (Rust mods must not
  unwind across it);
- a malicious mod reading memory, files, the network, or the user's saves. The
  guard only catches some faults that happen inside a call it wraps.

The host also wraps its own Rust-side registration/dispatch in
`catch_unwind`, so a host bug in the callback path does not abort the process.

**Crash policy:** a fault in any callback logs the mod id, callback, exception
code, and address; the mod is marked **faulted**; `on_frame` is never called
again; `on_shutdown` is still attempted inside the guard so a well-behaved mod
can release resources. The title continues where it is safe to do so.

**Load failure:** a file that fails PE parsing, `LoadLibraryW`, the entry call,
or ABI validation is logged and skipped. It does not abort the scan and does not
prevent other mods from loading.

### 5.7 Callback hangs

The host detects a callback that does not return with a watchdog and logs the
mod id, callback, elapsed time, and thread. Detection is not recovery: the host
cannot preempt, suspend, or safely kill a spinning native thread inside the
`larp` process. There is no in-process timeout that is also a safe preemption
mechanism.

What the host does, and does not do:

- **Quarantine where safe.** After a callback overruns, the mod is marked slow
  or faulted. The host can stop scheduling *future* optional callbacks (notably
  `on_frame`), and will not re-enter a callback that is already running.
- **No preemption.** If `on_frame` runs on the present thread and never returns,
  the title's present stops; the host cannot skip to the next frame because it
  is still inside the call. If `on_title_mapped` hangs before `spawn_main`, the
  title never starts and the layer cannot safely proceed while the mod may be
  mid-install. If a mod spins on its own thread, that thread remains until the
  process ends.
- **Only a hard stop is `TerminateProcess`.** The layer's shutdown path can
  call `on_shutdown` with a best-effort deadline, then proceed to
  `TerminateProcess`. That is not safe preemption: it may interrupt a save, a
  file write, the title's suspend routines, or a mod's own flush, and can lose
  data. It is the only in-process way to end a spinning thread.
- **A worker thread does not fix this.** Moving `on_frame` to a mod worker can
  keep the present thread responsive and let the host quarantine future calls,
  but it still cannot kill the spinning worker. Only a separate process (phase
  3) gives enforceable isolation and timeouts.
- **Mod contract.** Callbacks must be bounded, must not block on locks held by
  the layer, and must not wait for the title or another callback. A mod that
  needs long work should copy what it needs and use its own thread, while
  respecting the host-function thread rules.

### 5.8 Build and version negotiation

The host knows three facts independently:

1. **Original title hash.** `run::run` computes BLAKE3 over the original
   executable before patching; `larp_game::identify` says whether it is a known
   build. This is the `build_id` in `larp_title_v1`.
2. **API version.** `LARP_MOD_ABI_V1` and the size of the host/entry structs.
3. **Layer version.** `CARGO_PKG_VERSION`, reported as a UTF-8 string.

Negotiation order:

1. Read `host->struct_size` and `host->abi_version` in the entry. If the host
   is newer than the mod, ignore trailing fields. If the host is older than the
   minimum v1, return `LARP_ERR_ABI`.
2. The host validates the entry's `struct_size` and `abi_version` as described
   in §5.3.
3. At `on_host_ready` and `on_title_mapped`, the host fills `larp_title_v1` with
   `LARP_TITLE_KNOWN_BUILD` set when `larp_game::identify` recognises the hash.
4. The host compares the build hash with the entry's `tested_builds` and logs
   `tested` / `other` / `unknown`. This is advisory.
5. If the entry sets `LARP_MOD_REQUIRES_KNOWN_BUILD` and the build is unknown,
   the host skips `on_title_mapped` and `on_frame`, logs
   `incompatible build`, and still calls `on_shutdown`. The mod stays loaded.
6. Legacy mods are never refused for a build mismatch; that would break the
   existing trainer ecosystem.

`image_base` is the actual mapped base (`image.base()`), not the PE's preferred
base. `image_size` is `ImageInfo::size_of_image`. `exe_path` is the path
`run::run` was given, kept alive for the whole run.

### 5.9 Diagnostics and logging

Startup (the `println!` summary in `run.rs`) gets a `mods` block:

```text
mods           hello.dll  api 1  com.example.hello 1.0.0  tested build  (publisher: Example, unverified)
mods           old.asi    legacy   (no larp_mod_v1; DllMain only)
mods           broken.dll api 1  rejected: entry returned 3
mods           shvi.dll   legacy   victory_on_title_mapped scheduled
```

Each line is also a `tracing` event with `mod_id`, `mod_path`, `api`, `build`,
`status`, and `reason` fields. The existing `LARP_LOG` filter controls detail;
the mod target is `larp::mods` so `LARP_LOG=larp=debug` shows the full path.

`zip-logs` gains a `mods.log` entry (or folds the `larp::mods` lines already in
`logs\*.log` into the bundle) and keeps the current username redaction. The docs
should say that a mod's own log is not automatically safe to share; the host
redacts only what it writes.

---

## 6. C ABI sketch

This is the reviewable shape, not a final header. Names may change during
review; the invariants (`struct_size`, `abi_version`, C types, caller-owned
buffers) should not.

```c
#ifndef LARP_MOD_H
#define LARP_MOD_H

#include <stddef.h>
#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

#define LARP_MOD_ABI_V1 1u

#ifdef _MSC_VER
#  define LARP_MOD_CALL __cdecl
#else
#  define LARP_MOD_CALL
#endif

#ifdef __cplusplus
#  define LARP_MOD_EXTERN extern "C"
#else
#  define LARP_MOD_EXTERN
#endif

#ifdef _MSC_VER
#  define LARP_MOD_EXPORT LARP_MOD_EXTERN __declspec(dllexport)
#else
#  define LARP_MOD_EXPORT LARP_MOD_EXTERN
#endif

typedef uint32_t larp_status;
#define LARP_OK                    0u
#define LARP_ERR_ABI               1u
#define LARP_ERR_INVALID           2u
#define LARP_ERR_BUFFER            3u
#define LARP_ERR_UNKNOWN           4u
#define LARP_ERR_UNSUPPORTED_BUILD 5u
#define LARP_ERR_FAULT             6u

typedef uint32_t larp_log_level;
#define LARP_LOG_ERROR 1u
#define LARP_LOG_WARN  2u
#define LARP_LOG_INFO  3u
#define LARP_LOG_DEBUG 4u
#define LARP_LOG_TRACE 5u

typedef uint32_t larp_console;
#define LARP_CONSOLE_UNKNOWN  0u
#define LARP_CONSOLE_SERIES_S 1u
#define LARP_CONSOLE_SERIES_X 2u

#define LARP_TITLE_MAPPED        (1u << 0)
#define LARP_TITLE_KNOWN_BUILD   (1u << 1)
#define LARP_TITLE_DIAGNOSTICS   (1u << 2)

/* Fixed layout: do not inherit the includer's ambient packing. */
#pragma pack(push, 8)

typedef struct larp_title_v1 {
    uint32_t struct_size;
    uint32_t abi_version;
    char build_id[65];          /* BLAKE3 hex, NUL; empty until identified */
    const wchar_t *build_label; /* static; may be NULL */
    const wchar_t *exe_path;    /* static; may be NULL */
    uint64_t image_base;
    uint64_t image_size;
    uint32_t console;
    uint32_t flags;
    uint32_t title_id;
    uint32_t reserved0;
    const char *store_id;       /* UTF-8; may be empty */
} larp_title_v1;

typedef struct larp_host_v1 {
    uint32_t struct_size;
    uint32_t abi_version;
    const char *layer_version;  /* UTF-8, static */
    void *user;

    void (LARP_MOD_CALL *log)(
        void *user, uint32_t level, const char *utf8_message);

    const larp_title_v1 *(LARP_MOD_CALL *title)(void *user);

    larp_status (LARP_MOD_CALL *data_dir)(
        void *user, wchar_t *buf, uint32_t capacity_chars,
        uint32_t *needed_chars);

    larp_status (LARP_MOD_CALL *config_get)(
        void *user, const char *key, char *buf, uint32_t capacity_bytes,
        uint32_t *needed_bytes);

    larp_status (LARP_MOD_CALL *config_set)(
        void *user, const char *key, const char *utf8_value);

    void (LARP_MOD_CALL *report_error)(
        void *user, const char *code, const char *utf8_message);

    uint64_t (LARP_MOD_CALL *capabilities)(void *user);
} larp_host_v1;

#define LARP_CAP_FRAME_EVENTS (1ull << 0)
#define LARP_CAP_CONFIG       (1ull << 1)
#define LARP_CAP_TITLE_MAPPED (1ull << 2)

typedef struct larp_frame_v1 {
    uint32_t struct_size;
    uint32_t abi_version;
    uint64_t index;          /* monotonically increasing */
    uint64_t monotonic_ns;
    uint32_t width;
    uint32_t height;
    uint32_t flags;          /* LARP_FRAME_PRESENTED */
    uint32_t reserved0;
} larp_frame_v1;

#define LARP_FRAME_PRESENTED (1u << 0)

#define LARP_MOD_REQUIRES_KNOWN_BUILD (1u << 0)

typedef struct larp_mod_v1 {
    uint32_t struct_size;   /* in: host capacity; out: bytes written */
    uint32_t abi_version;
    uint32_t flags;
    const char *id;         /* UTF-8, stable, e.g. com.example.hello */
    const char *name;
    const char *version;
    const char *publisher;  /* a claim; not verified in v1 */
    const char *tested_builds; /* ';'-separated BLAKE3 hex, may be NULL */
    void *user;             /* mod-owned; passed back to every callback */

    larp_status (LARP_MOD_CALL *on_host_ready)(void *user);
    larp_status (LARP_MOD_CALL *on_title_mapped)(
        void *user, const larp_title_v1 *title);
    larp_status (LARP_MOD_CALL *on_frame)(
        void *user, const larp_frame_v1 *frame);
    void (LARP_MOD_CALL *on_shutdown)(void *user, uint32_t reason);
} larp_mod_v1;

#pragma pack(pop)

#define LARP_SHUTDOWN_USER       1u
#define LARP_SHUTDOWN_TITLE_EXIT 2u
#define LARP_SHUTDOWN_ERROR      3u

typedef larp_status (LARP_MOD_CALL *larp_mod_v1_fn)(
    const larp_host_v1 *host, larp_mod_v1 *entry);

#define LARP_MOD_ENTRY_NAME "larp_mod_v1"

/* The two callbacks v1 requires. A mod may write a shorter struct only if it
 * still reaches `on_title_mapped`; on_frame/on_shutdown are optional tails. */
#define LARP_MOD_V1_MIN \
    (offsetof(larp_mod_v1, on_title_mapped) + sizeof(void *))

/* The host functions v1 requires; later fields are additive. */
#define LARP_HOST_V1_MIN \
    (offsetof(larp_host_v1, report_error) + sizeof(void *))

/* Layout is fixed by this header, not by the includer's ambient packing.
 * These are the Windows x64 numbers (the only v1 target); a compiler that
 * changes the layout fails to build rather than producing an incompatible
 * mod. Add a new assertion for every field an additive change appends. */
typedef char larp_static_assert_title_v1_size[(sizeof(larp_title_v1) == 136) ? 1 : -1];
typedef char larp_static_assert_title_v1_build_id[(offsetof(larp_title_v1, build_id) == 8) ? 1 : -1];
typedef char larp_static_assert_title_v1_store_id[(offsetof(larp_title_v1, store_id) == 128) ? 1 : -1];
typedef char larp_static_assert_host_v1_size[(sizeof(larp_host_v1) == 80) ? 1 : -1];
typedef char larp_static_assert_host_v1_log[(offsetof(larp_host_v1, log) == 24) ? 1 : -1];
typedef char larp_static_assert_host_v1_capabilities[(offsetof(larp_host_v1, capabilities) == 72) ? 1 : -1];
typedef char larp_static_assert_frame_v1_size[(sizeof(larp_frame_v1) == 40) ? 1 : -1];
typedef char larp_static_assert_mod_v1_size[(sizeof(larp_mod_v1) == 96) ? 1 : -1];
typedef char larp_static_assert_mod_v1_id[(offsetof(larp_mod_v1, id) == 16) ? 1 : -1];
typedef char larp_static_assert_mod_v1_on_host_ready[(offsetof(larp_mod_v1, on_host_ready) == 64) ? 1 : -1];
typedef char larp_static_assert_mod_v1_on_shutdown[(offsetof(larp_mod_v1, on_shutdown) == 88) ? 1 : -1];

#ifdef __cplusplus
}
#endif

/* C-compatible compile-time check: larp mods are Windows x64 only. */
typedef char larp_mod_pointer_size_check[(sizeof(void *) == 8) ? 1 : -1];

#endif /* LARP_MOD_H */
```

`LARP_MOD_EXPORT` in the example above is illustrative; a C++ mod should use
`extern "C" __declspec(dllexport)` explicitly. The host resolves the exact
unmangled name `larp_mod_v1`, not an ordinal.

The host must not read `on_frame` or `on_shutdown` unless
`entry->struct_size` covers them. That is how an older mod remains compatible
with a newer host, and how a newer mod reports a smaller struct to an older
host without writing past its buffer.

---

## 7. Example mod

The smallest useful mod: log a line, print the build at mapping time, count
frames, and log at shutdown.

```cpp
#include "larp_mod.h"

static const larp_host_v1 *g_host = nullptr;

static uint32_t on_host_ready(void *) {
    g_host->log(g_host->user, LARP_LOG_INFO, "hello: host ready");
    return LARP_OK;
}

static uint32_t on_title_mapped(void *, const larp_title_v1 *title) {
    char line[256];
    // The host guarantees `title` is valid here.
    std::snprintf(line, sizeof line,
                  "hello: title mapped build=%s known=%u console=%u",
                  title->build_id,
                  (title->flags & LARP_TITLE_KNOWN_BUILD) ? 1u : 0u,
                  title->console);
    g_host->log(g_host->user, LARP_LOG_INFO, line);
    return LARP_OK;
}

static uint32_t on_frame(void *, const larp_frame_v1 *frame) {
    if (frame->index % 300 == 0) {
        g_host->log(g_host->user, LARP_LOG_DEBUG, "hello: 300 frames");
    }
    return LARP_OK;
}

static void on_shutdown(void *, uint32_t reason) {
    g_host->log(g_host->user, LARP_LOG_INFO,
                reason == LARP_SHUTDOWN_USER ? "hello: user closed"
                                              : "hello: title ended");
}

extern "C" __declspec(dllexport)
uint32_t __cdecl larp_mod_v1(const larp_host_v1 *host, larp_mod_v1 *entry) {
    if (!host || !entry) return LARP_ERR_INVALID;
    if (host->abi_version != LARP_MOD_ABI_V1 ||
        host->struct_size < LARP_HOST_V1_MIN) return LARP_ERR_ABI;
    if (entry->struct_size < sizeof(larp_mod_v1)) return LARP_ERR_BUFFER;

    *entry = {};
    entry->struct_size = sizeof(larp_mod_v1);
    entry->abi_version = LARP_MOD_ABI_V1;
    entry->flags = 0;
    entry->id = "com.example.hello";
    entry->name = "Hello";
    entry->version = "1.0.0";
    entry->publisher = "Example";
    entry->tested_builds =
        "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
    entry->user = nullptr;
    entry->on_host_ready = on_host_ready;
    entry->on_title_mapped = on_title_mapped;
    entry->on_frame = on_frame;
    entry->on_shutdown = on_shutdown;

    g_host = host;
    return LARP_OK;
}
```

Build it as an x64 DLL and put it in `Larp\mods\`. No manifest is required. A
manifest is useful only for a tested-build list and a human-readable name before
the DLL is loaded.

---

## 8. ScriptHook VI compatibility

### What is needed

ScriptHook VI's hosted-start ABI is small and already documented in #594:

```c
struct TitleInfo {            // version 1
    uint32_t struct_size;
    uint32_t version;
    void    *image_base;
    uint64_t image_size;
    const wchar_t *exe_path;  // kept alive for the whole run
};
int victory_on_title_mapped(const TitleInfo *);
```

The host can call it at the same point as `on_title_mapped`:

1. Title executable read, hashed, identified, mapped.
2. Title DLLs mapped and imports bound.
3. larp's own hooks installed.
4. For each loaded mod: call the API `on_title_mapped` callbacks (in load order).
5. For each DLL the loader loaded that exports `victory_on_title_mapped`: call
   it with a `TitleInfo` whose `image_base` is `image.base()`, `image_size` is
   `ImageInfo::size_of_image`, and `exe_path` points at the original executable
   path kept alive for the run. An API mod that exports both entry points is
   called on both; it can ignore the legacy path or use only that one.
6. `spawn_main`.

The order in step 5 is deliberately after API callbacks so a mod that uses both
sees a defined order (API first, legacy second). The legacy call is made once
per DLL per process. Its `int` return is logged; a non-zero return is reported
but does not abort the layer.

Host DLLs outside `mods\`:

- `LARP_LOAD_DLLS` and, for compatibility, `VICTORY_LOAD_DLLS` are
  `;`-separated lists of DLL paths. Each existing file is loaded after the
  `mods\` scan and before `on_title_mapped`, is classified as API or legacy the
  same way, and is included in the same `title_mapped` dispatch.
- Empty entries, relative paths, and missing files are logged and skipped.
- `LARP_NO_MODS=1` disables these lists too, because they are mods in every
  sense except their folder.
- This is an explicit environment opt-in. The host never discovers a path from
  a manifest, a URL, or a registry key.

### What is out of scope

`larp` does not implement ScriptHook VI itself. Out of scope for this API:

- generated native headers and the ~6800-native table;
- `script_register`, `wait()`, plugin script threads, and the script VM;
- `script_function_call`, script globals/statics, entity enumeration;
- keyboard/present callbacks and the D3D12 overlay/menu toolkit;
- the `.asi` plugin loader under `<game>\shvi\plugins`;
- native database files and per-build native resolution.

Those remain ScriptHook VI's code. larp's obligation is the mapping event and
the build/exe metadata; if ScriptHook VI starts from its own
`xinput1_4.dll` proxy, that is also fine and outside larp's mod list. A user who
puts `shvi_core.dll` in `mods\` gets the supported path; a user who uses the
proxy gets ScriptHook VI's own path.

### How to test

- **Ordering test (no game):** a mock DLL exports only
  `victory_on_title_mapped`, records whether the title image is mapped, and
  writes its `TitleInfo` fields to a file. The host must call it once, before
  `spawn_main`, with a non-null `image_base`, the expected `image_size`, and a
  path that stays valid.
- **Real test (manual, build 1.0.2.1):** put `shvi_core.dll` in `mods\`, put
  `hello_engine.asi` in the game's `shvi\plugins`, and copy the native table as
  ScriptHook VI requires. Check `larp`'s log for one `victory_on_title_mapped`
  line and `shvi.log` for the hello-engine hash line repeating every 5 s.
  Then repeat with `LARP_LOAD_DLLS` pointing at `shvi_core.dll` outside
  `mods\`.
- **Regression test:** a legacy DLL with no such export loads through
  `DllMain` exactly as before and produces no mod callback.
- **Failure test:** a mock export throws/faults; the guard logs it, the title
  still starts, and no second call is made.

---

## 9. Trust boundary, security, and privacy

### Trust boundary: fully trusted native code

Mods are native DLLs loaded into the `larp` process. They run with **the same
privileges as `larp`**: the same user token and integrity level, the same open
handles, the same filesystem view, and the same network access. The API adds no
capability tokens, no filesystem jail, no per-mod user profile, and no process
boundary.

Consequently:

- **There is no sandbox and no capability isolation.** A loaded mod can read,
  write, or delete anything the user can, including saves, game files, `larp`'s
  logs and configuration, the user's profile, and credentials available to the
  process.
- **The host cannot guarantee that a malicious mod cannot read saves, game
  files, or the network.** It cannot prevent process injection, token theft,
  file exfiltration, or network access from the mod's own threads. The host only
  controls which files it chooses to load and what its own helper functions do.
- **`data_dir`, `config_get`, and `config_set` are conveniences, not security
  controls.** They give a well-behaved mod a private-looking place to store
  state; they do not stop the same mod from opening any other path.
- **The SEH/C++ guard and watchdog are fault containment, not isolation.** They
  catch some faults in a guarded call and detect some overruns. A mod can bypass
  them, corrupt memory, call `TerminateProcess`, or spin forever.
- **Loading is an explicit user decision and the user's responsibility.** Putting
  a DLL/ASI in `mods\` is the opt-in. `LARP_NO_MODS=1` is an all-or-nothing
  switch, not a sandbox, and there is no per-mod permission prompt in v1.
- **Signature and publisher checks are reporting only.** They are not
  enforcement, not a trust allowlist, and not a safety signal. A signed mod can
  be malicious or incompatible; an unsigned mod can be fine.
- **The only real isolation options are outside this API:** do not load the
  mod, run `larp` as a separate Windows user or in a VM/container with limited
  access, or wait for the out-of-process host (phase 3). v1 does not implement
  any of those as a security boundary.

| Question | v1 answer |
|---|---|
| Can `larp` stop a mod reading my saves? | No. It can only avoid loading the mod. |
| Can `larp` stop a mod using the network? | No. `larp` does not proxy or police the mod's sockets. |
| Can `larp` stop a mod writing outside its data folder? | No. `data_dir` is a convention, not a jail. |
| Does the fault guard make a malicious mod safe? | No. It catches some faults in wrapped calls; it is not a sandbox. |
| Does a valid signature mean the mod is safe? | No. It reports who signed it, if anyone; it does not grant trust. |
| Can a mod be unloaded or killed if it hangs? | Not safely in-process. `TerminateProcess` is the hard stop and may lose data. |

The practical contract is therefore: **only load native mods you trust, from a
source you trust, and treat them as part of `larp` itself.**

### No game files, no DRM bypass, no downloads

The host API has no function that reads, writes, decrypts, or fetches game
content. It never downloads a mod, manifest, update, or native table. It does
not expose a licence key, a decryption routine, or an anti-tamper bypass. The
only title metadata it exposes is what the layer already prints at startup
(build hash, mapped base, image size, exe path, console, title id).

### Explicit opt-in

- Putting a DLL/ASI in one of the documented `mods\` roots is the opt-in.
- `LARP_NO_MODS=1` disables all mods, including API and environment-listed ones.
- A settings-menu `Mods` row (phase 2) should show `off / legacy / API` and
  require a restart.
- No silent enable, no automatic install, no background update check.

### Signature and publisher reporting (not enforcement)

- v1: `publisher` is a self-declared string in the entry. The log says so; do
  not present it as verified.
- Phase 2: for each loaded DLL, call `WinVerifyTrust` once with offline
  revocation/cache flags (`WTD_CACHE_ONLY_URL_RETRIEVAL`,
  `WTD_REVOCATION_CHECK_NONE`), report `signed` / `unsigned` / `invalid` and
  the signer subject when available. This is **reporting only**. It does not
  block unsigned mods and does not create a trust allowlist. A signature proves
  who signed a binary, not that the binary is safe or compatible.
- Do not treat a known publisher as permission to skip the ABI, build, or
  failure checks.

### Log redaction

- The host log helper prefixes `[mod:<id>]`, rejects invalid UTF-8 by replacing
  it, and caps a line length so a mod cannot flood the log with one event.
- `larp zip-logs` already redacts `C:\Users\<name>`; it must also cover the
  `mods` section and any host-written mod log.
- Mod authors must not log tokens, session ids, save paths, or personal data.
  This is guidance, not a sandbox; a native mod can write its own file.
- The host never logs the full contents of a mod's config or data directory.

### User data boundaries

- `data_dir` is `data\<title-id>\mods\<mod-id>\`; the `config_get`/`config_set`
  host helpers operate only inside it. A mod that calls the filesystem directly
  is not restricted by them.
- The API does not expose the title's save folder, storage quota, settings file,
  or cache. This is an API boundary, not a sandbox: a mod can still open those
  paths itself, and that is outside the supported contract.
- Uninstalling means deleting the DLL and its data folder; v1 does not add an
  automatic cleanup command. A `larp mods list/remove` command is phase 2.
- The host does not send telemetry about installed mods. `zip-logs` is a local
  archive the user chooses to create.

---

## 10. Buffer ownership

Pointers cross a DLL boundary with no shared allocator and no ownership transfer.
The rule is simple: **each side owns what it allocated, the other side reads it
only for the documented lifetime, and nobody frees memory it did not allocate.**

### Ownership and lifetime

| Pointer | Owner | Valid until | Mod may write? | Host may retain? |
|---|---|---|---|---|
| `larp_host_v1 *` and its function table | host | whole process | No | n/a |
| `larp_title_v1 *` from `title()` | host | `on_shutdown` returns | No | n/a |
| `larp_frame_v1 *` passed to `on_frame` | host | the callback returns | No | No |
| `larp_mod_v1 *` entry | mod | `on_shutdown` returns | Only while filling it in `larp_mod_v1` | Host may copy fields; does not own/free it |
| `entry->user` | mod | `on_shutdown` returns | Yes, mod-owned | Host passes it back unchanged; never dereferences |
| `data_dir` / `config_get` output buffers | caller (mod) | caller chooses | Host writes into them | No |
| `log` / `report_error` message strings | mod | the call returns | No | Host copies before returning |
| `config_set` key/value strings | mod | the call returns | No | Host copies before returning |
| `TitleInfo` and `exe_path` for `victory_on_title_mapped` | host | the call (`exe_path`: whole run) | No | ScriptHook VI may keep `exe_path`; it must copy anything else |

**The mod must copy anything it wants to keep after a callback returns.** A frame
snapshot or a log string is not valid after the call. v1 has no pointer that is
valid "until the next callback"; anything not marked host-lifetime is call-scoped.
The title snapshot is the one long-lived exception: its pointer is stable until
shutdown, but it is still read-only.

**The host must copy anything it wants to keep.** The host may read the entry's
metadata strings for diagnostics, but it must not free them, and it must not
assume they remain valid after `on_shutdown` returns (or after the process ends,
whichever comes first). The simplest mod implementation uses static strings or
leaks them for the process lifetime.

### `struct_size` rules

- The caller sets `struct_size` to the number of bytes it can accept before the
  call. The callee must not read or write past that value.
- The callee sets `struct_size` to the number of bytes it actually wrote. The
  host accepts the result only if it is at least the v1 minimum and no larger
  than the capacity it passed.
- The host reads only the fields covered by the smaller of the host capacity and
  the callee's reported size. It ignores a newer tail it does not know.
- A callee that reports a larger size than the caller's capacity has violated the
  contract. The host rejects the entry and logs it; it does not trust the extra
  bytes.
- Reserved fields must be zero. `abi_version` must be exactly
  `LARP_MOD_ABI_V1`; a different major is a different symbol/struct, not a
  same-struct reinterpretation.
- A size field is a contract, not memory protection. A mod that writes past its
  own buffer can corrupt the host even if `struct_size` looks correct.

### No cross-allocator frees

- The host never calls `free`, `delete`, `CoTaskMemFree`, or any other
  deallocator on memory the mod allocated.
- The mod never frees the host table, the title snapshot, a frame snapshot, or
  any string supplied by the host.
- Strings are copied explicitly. There is no `BSTR`, no shared `std::string`, and
  no allocator handshake in v1.
- If a mod receives a buffer to fill, the buffer belongs to the caller. The host
  fills at most `capacity` bytes/characters and never retains the pointer.
  A too-small buffer returns `LARP_ERR_BUFFER` and the required size; the mod
  allocates a larger buffer and calls again.

### If a mod writes out of bounds

The API cannot validate an arbitrary non-null pointer or the true size of a
caller-provided buffer. The host checks null, capacity, and `struct_size`, but a
mod that lies about capacity or passes a bad pointer is outside the contract:

- an out-of-bounds write may corrupt host memory inside the same page and go
  undetected by SEH;
- passing an invalid output buffer to `data_dir` or `config_get` may fault in
  host code, which the mod guard does not wrap because the call is host code;
- writing past the entry's reported size may make the host read garbage;
- the result can be a crash, corrupted state, or silent misbehaviour. This is a
  mod bug, not something the API promises to contain.

That is one more reason the trust boundary is explicit: the ABI is a contract
for cooperating native code, not a memory-safety boundary.

---

## 11. Phases

### Phase 1 — MVP

Deliver the smallest reviewable API that solves #594 and gives mods a stable
starting point:

- `apps/larp/include/larp_mod.h` with the v1 structs above.
- `mods\` discovery with PE export peek, optional sidecar manifest, deterministic
  order, and legacy fallback.
- Entry call and ABI validation.
- `on_host_ready`, `on_title_mapped`, `on_frame`, `on_shutdown`.
- Host functions: `log`, `title`, `report_error`, `capabilities`.
  (`data_dir`, `config_get`, `config_set` may land in phase 1 if the config
  layout is agreed; otherwise phase 2.)
- SEH/C++ guard shim and per-mod fault quarantine; explicitly fault containment,
  not a sandbox.
- Build hash/known-build flags; `requires_known_build`.
- Diagnostics in startup and `zip-logs`, including the trust boundary and
  buffer-ownership rules in the modding guide.
- ScriptHook VI `victory_on_title_mapped` shim and `LARP_LOAD_DLLS` /
  `VICTORY_LOAD_DLLS`.
- Mock mod source in `tools/mock-mod/` (built by CI, never committed as a
  binary).

### Phase 2 — Manageable mods

- Manifest priorities and `load_after` dependencies; one-folder-per-mod layout.
- `larp mods list` / `larp mods check` (load, validate, print; no title needed).
- Per-mod config/data UI and a menu toggle.
- Authenticode signature/publisher reporting.
- Real `on_tick` for game-logic timing, or a documented decision that
  `on_frame` is present-only.
- Unload/reload policy for development builds.
- More host helpers only when a real mod needs them; no speculative surface.

### Phase 3 — Larger surface

- Graphics/present extension (swap chain, overlay) as a separate opt-in ABI.
- Out-of-process mod host for hard isolation and enforceable timeouts; this is
  the only place hard preemption is possible.
- Asset override pipeline for #533, with its own manifest, validation, and safe
  disable.
- ScriptHook VI plugin host integration only if ScriptHook VI asks for it; it
  already owns that layer.

---

## 12. Test strategy

No test in this section is run by this design PR. They are the acceptance plan
for the implementation PR.

| Scenario | How | Expected |
|---|---|---|
| Discovery order | Temp roots with same-named files; assert full path order and first-root dedupe. | Exactly the documented order; duplicates reported once. |
| PE classification | DLLs with `larp_mod_v1`, only `victory_on_title_mapped`, neither, and a non-x64 file. | API / legacy+SHVI / legacy / skipped with a reason. |
| ABI too old/new | Mock returns `abi_version = 2`, a too-small `struct_size`, a missing `on_title_mapped`, and a non-zero status. | Each rejected with a specific log; other mods still load. |
| Entry crash | Mock raises a simple access violation in `larp_mod_v1`. | Guard catches the exception; mod faulted; no callbacks; layer continues. |
| Callback crash | Mock raises a simple access violation in each of `on_host_ready`, `on_title_mapped`, `on_frame`, `on_shutdown`. | Same; `on_frame` never called again; shutdown attempted once. Heap corruption or a fast-fail is outside this guarantee. |
| C++ exception | Mock throws `std::runtime_error` from a callback. | Guard built with `/EHa` catches; quarantine; layer continues. |
| Buffer contract | Mock passes a too-small `data_dir`/`config_get` buffer, then retries; copies frame data before returning. | `LARP_ERR_BUFFER` with the needed size; retry succeeds; no crash. |
| Out-of-bounds write | Mock deliberately writes past a host-provided buffer. | No host guarantee: it may corrupt memory or crash. The test records the limit; only process isolation would contain it. |
| Hang | Mock spins in `on_frame`, `on_title_mapped`, or `on_shutdown`. | Watchdog logs the overrun; the host cannot preempt the thread. `on_frame` on the present thread can stall the title; `on_title_mapped` can prevent the title from starting; `on_shutdown` proceeds after the best-effort deadline to `TerminateProcess`, possibly losing data. The harness may need to kill the process; no recovery is claimed. |
| Shutdown once | Mock records every callback to a file. | `on_shutdown` exactly once, after all other callbacks, before process end. |
| Build mismatch | Mock requires a known build; host reports unknown/other. | `on_title_mapped`/`on_frame` skipped; explicit log; `on_shutdown` still called. |
| Legacy mod | Existing trainer-like DLL with only `DllMain`. | Loads exactly as today; no host functions; no callbacks. |
| `LARP_NO_MODS=1` | Set the variable, load a mock. | Nothing from `mods\` or `LARP_LOAD_DLLS` is loaded. |
| `LARP_LOAD_DLLS` | Valid path, missing path, empty entry, relative path. | Valid loaded; others logged and skipped. |
| Log redaction | Mock logs a path containing the Windows username; run `zip-logs`. | Archive contains `<user>`, not the username. |
| ScriptHook order | Mock export records image base, size, exe path, and call count. | Called once after binding and before title code; fields correct. |
| Real SHVI | Manual on build 1.0.2.1 with `shvi_core.dll` + `hello_engine.asi`. | larp log shows one `victory_on_title_mapped`; `shvi.log` shows the hello-engine hash line every 5 s; F4 trainer works. |

**Test hygiene:** the mock DLL is source (`tools/mock-mod/`), never a committed
binary, matching `CONTRIBUTING.md`'s "zero copyrighted or binary files" rule.
CI builds it with the same toolchain as `larp`. In-game tests are reported
honestly with GPU/driver/OS, as the PR rules require.

---

## 13. File and API sketch

No files below are created by this design PR; this is the intended shape for
the implementation.

| Path | Purpose |
|---|---|
| `apps/larp/include/larp_mod.h` | Public C header; the only file a mod author needs to vendor. |
| `apps/larp/src/mods/mod.rs` | Orchestration: scan, classify, load, dispatch, shutdown. |
| `apps/larp/src/mods/abi.rs` | Rust mirrors of the C structs, size/version checks, constants. |
| `apps/larp/src/mods/discovery.rs` | Roots, ordering, dedupe, PE export peek. |
| `apps/larp/src/mods/manifest.rs` | Optional `.mod.toml` parsing and diagnostics. |
| `apps/larp/src/mods/host.rs` | Host function table, `log`, `title`, config, error counter. |
| `apps/larp/src/mods/guard.c` | `__try/__except` + C++ exception boundary, built by `cc`. |
| `apps/larp/src/mods/diagnostics.rs` | Startup summary and `zip-logs` support. |
| `apps/larp/src/mods/tests/` | Unit tests for ABI, discovery, guard, ordering. |
| `tools/mock-mod/` | Source for the mock API/legacy/ScriptHook DLLs used by tests. |
| `larp-gpu` present hook | A small `on_present` listener in `larp_gpu::host` (or an existing equivalent) so `apps/larp` can dispatch `on_frame` without a dependency cycle. |
| `docs/modding-api.md` | This document; user-facing modding guide comes later. |

Integration points in existing code:

- `apps/larp/src/main.rs`: `mods::load_all` returns/keeps a registry; entry calls
  happen there, before `run::run`.
- `apps/larp/src/run.rs`: after `identify`, console selection, and image map,
  call `mods::host_ready(...)`; after hooks and before `spawn_main`, call
  `mods::title_mapped(...)`; register the present listener.
- `crates/larp-hle/src/modules/lifecycle.rs`: `end()` calls
  `mods::shutdown(LARP_SHUTDOWN_USER/TITLE_EXIT)` before `TerminateProcess`;
  normal `run` return calls it before the process exits.
- `apps/larp/src/ziplogs.rs`: include/redact the `larp::mods` log section.

No new crate is required for phase 1. A separate `crates/larp-mod-api` with Rust
bindings can follow if Rust mods become a supported use case; it must remain a
thin `repr(C)` wrapper over the same header.

---

## 14. Open questions for maintainers

1. **Is automatic loading of `larp_mod_v1` acceptable, or should API mods require
   a settings/environment flag?** Presence in `mods\` is already an opt-in. A
   `LARP_MOD_API=1` gate would reduce accidental loading but is not a security
   boundary; API mods still run with full process privileges.
2. **Should `on_frame` run on the present thread or a dedicated mod worker?**
   The present thread is low-latency and matches render timing, but a hang stops
   presenting and the host cannot recover. A worker keeps the present thread
   responsive and lets the host quarantine future calls, but it still cannot
   kill a spinning worker; only an out-of-process host can enforce a timeout.
3. **Is the C shim (`cc` + `/EHa`) acceptable?** It is the only practical way to
   catch both SEH and C++ exceptions in-process. If adding a C build step is
   not acceptable, v1 must document weaker fault containment (SEH only, or no
   guard) and move hard isolation to phase 3. In all cases, the guard is not a
   sandbox.
4. **Where should the header live for distribution?** `apps/larp/include` is
   simple, but mod authors may expect a versioned SDK zip or a `larp-sdk`
   repository. The header must be versioned with the layer.
5. **Is the `victory_on_title_mapped` shim in phase 1?** #594 was closed because
   ScriptHook VI now self-starts from an `xinput1_4.dll` proxy. The shim is
   still the clean path for `mods\` and `LARP_LOAD_DLLS`; if maintainers want
   #594 closed permanently, this can move to a separate compatibility PR.
6. **Should `LARP_LOAD_DLLS` / `VICTORY_LOAD_DLLS` exist?** They are explicit
   opt-in paths for host DLLs outside `mods\`, but they widen the loader surface.
   The alternative is "put it in `mods\`", which is simpler and safer.
7. **What is the build policy for unknown hashes?** Warn and call API mods by
   default, or refuse API mods unless `requires_known_build = false`? The
   former keeps development builds usable; the latter is safer for offsets.
8. **Manifest format and location.** A sidecar `<stem>.mod.toml` is easy to
   review; a `mods\<name>\mod.toml` folder is easier to ship data with. Which
   becomes the documented layout?
9. **Signature reporting scope.** Is `WinVerifyTrust` + signer subject enough,
   or should the host also report the file hash and a "not verified" marker in
   the startup summary? Do not turn this into enforcement without a separate
   trust design.
10. **Shutdown semantics.** Is a best-effort `on_shutdown` before
    `TerminateProcess` enough, or should the layer delay termination for a fixed
    deadline (for example 1 s) so mods can flush? Delaying can make a window
    close feel slow, and it still cannot preempt a spinning callback. The only
    hard stop is `TerminateProcess`, which may lose data.
11. **Game tick vs present.** Do mods need `on_tick` (game update thread) in
    phase 1 for script-like work, or is `on_frame` enough until a real mod asks?
12. **Data directory naming.** `data\<title-id>\mods\<mod-id>\` uses the mod's
    self-declared id; two mods can claim the same id. Should the host enforce
    uniqueness and refuse the second, or namespace by file name as a fallback?
13. **How visible should the trust boundary be?** Should the first load show a
    one-time warning that mods run with full process privileges, and should
    `larp mods list` label publisher/signature data as "reported, not
    verified"? This is documentation/UX, not enforcement.

---

## 15. References

- [Current `mods\` loader and controls documentation](controls-and-input.md#4-native-mods-loader--trainers-worldsmith--z-rox--kerosene)
- [Environment variables (`LARP_NO_MODS`, `LARP_HOST_NAME`)](environment-variables.md)
- [Troubleshooting and crash reports](troubleshooting-and-crashes.md)
- [Contributing rules](../CONTRIBUTING.md)
- [#533 Modding support (MANDY over Lucia)](https://github.com/larpcity/larp/issues/533)
- [#594 ScriptHook VI support](https://github.com/larpcity/larp/pull/594)
- ScriptHook VI: <https://github.com/modpapi/scripthook-vi>
