# Build, check, and launch LARP

Run these commands from the checkout root with Python 3.10+ and the Rust
toolchain in `rust-toolchain.toml`.

```sh
python tools/agent-runner/run.py doctor
python tools/agent-runner/run.py check
python -B -m unittest discover -s tools/agent-runner
```

The default check runs the portable Rust crates with the lockfile. On native
Windows, `check windows` runs the workspace suite, `check dxil` runs the
synthetic disassembly test with `dxc` on PATH, and `check gpu` dispatches
synthetic shaders on a D3D12 device with Shader Model 6.6. Each suite runs
independently.

On Windows, install the MSVC C++ toolchain and Windows SDK, and provide DXC
through PATH or the `DXC` environment variable. Run
`python tools/agent-runner/run.py build` for a locked release build or append
`--profile diag` for diagnostics. With cargo-xwin and LLVM configured on Linux,
use `build --xwin`.

```sh
python tools/agent-runner/run.py smoke --binary /outside/runtime/larp.exe
python tools/agent-runner/run.py run --binary /outside/runtime/larp.exe --title /outside/input/title.exe --state /outside/state
```

`smoke` executes the supplied launcher and optional runner to check CLI
startup. An optional `--title` adds PE import inspection. Use a launcher and
runner you trust. The wrapper does not sandbox either executable.
`run` explicitly executes the supplied title, with cache and save directories
under `--state`. Use the same state path to reuse caches or separate state paths
for independent runs. Add `--capture-dir` with a fresh path to enable capture.
Both commands start the child in the resolved launcher directory. Use a
launcher installed in a directory you trust, with a separate directory for
`--state`. Keep title inputs, state, and captures outside the checkout.

For Wine, add `--runner /path/to/wine` for an already configured runtime using
the standard `Z:` host mapping. Repeat `--runner` for arguments, using
`--runner=VALUE` when the value begins with a dash. The wrapper inherits
the parent's environment. For runtime packages, use their shader and DLL
configuration. Builds under the repository's `target/` automatically use
`target/shader-replace/` if it exists, with `LARP_SHADER_REPLACE` taking
precedence.
