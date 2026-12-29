# Preparing a project offline

[Controller](../crates/bench-cli/src/prepare/mod.rs) · [Record](../crates/bench-core/src/suite/prepared/mod.rs) · [Schema](../crates/bench-core/src/suite/prepared/schema.json) · [Example](../crates/bench-core/src/suite/prepared/example.json) · [Independent check](../scripts/check-prepared.py)

The first preparation library builds a synthetic Rust library twice in separate sandboxes. A trusted Rust caller supplies the files. The `prepare` command, importing a [discovery inventory](preflight.md), fetching packages, running services and connecting the record to a [locked suite](suite.md) are still open. No model or harness participates.

## Review a build

1. Reserve one dedicated Linux runner with the [sandbox prerequisites](trials.md#requirements), system Python, GCC as the system C compiler and an installed x86-64 Rust toolchain. Locate its trusted absolute sysroot outside the project. The host queries the compiler in `/` with an empty environment to locate support files. It never invokes rustup or inspects a user package cache.
2. For a crate named `units`, `rust::library(root, "units")` takes the sysroot and returns an editable recipe and the installation. Edit the working directory, argument list and expected output together. On a system where `cc` resolves to `/usr/bin/gcc`, the default runs `/tools/bin/cargo build --frozen --lib --config profile.dev.incremental=false --config 'target.x86_64-unknown-linux-gnu.linker="/usr/bin/gcc"' --jobs 1 --target-dir /tmp/out`. Supply the manifest bytes, [tree](suite.md#private-formats), lockfile paths, recipe and installation to `Proposal::new`. Only use synthetic inputs that you control. The caller is responsible for matching the tree to the manifest at this stage.
3. Show the entire `Proposal::review()` privately. Confirm its digest only after checking the inputs, tools, unpinned files, arguments and limits. Give `Proposal::build` that confirmation, a private [suite store](suite.md#reopen-and-recheck) outside the project, and the available [capacity](supervisor.md#from-approval-to-release). A changed recipe needs a fresh confirmation. A decoded record carries no permission.
4. Each build receives a fresh read-only copy in `/work`, read-only tools, no network and an empty `/tmp` for home and scratch. The host passes the argument list over standard input to a fixed helper inside Bubblewrap. The helper starts the program directly with no input and discards its output. Only a bounded file digest or a failure signal comes back. The two SHA-256 digests must match. A reproducible artifact alone gives no evidence of correctness. The project controls its contents.

The service checks CPU, memory, swap and task limits before starting Bubblewrap. Outside the sandbox it checks the control group's `pids.events` for denied tasks after the build. The helper can report full scratch space only if it survives to inspect the filesystem and finds no free blocks or inodes at exit. It can miss a transient shortage if the program frees space before exiting. A nonzero exit alone cannot establish that a task should be excluded.

The user service manager stops the whole group after 30 seconds and the client gives up after 35 seconds. The caller holds the slot through teardown and must account separately for staging the source copy in the store. This path does not reserve a shared pool or enforce a separate inode quota.

## Which tools are pinned

The [Rust description](../crates/bench-cli/src/prepare/rust.rs) selects Cargo and rustc, compiler libraries, host target libraries, linker helpers, the system linker, GCC and selected support files. The controller resolves the full `/usr/bin/cc` link chain on the host. The final file must be under `/usr`. The recipe passes that same pinned file to Cargo, so GCC can find its plugin without exposing the system's `/etc/alternatives` directory.

GCC can keep `liblto_plugin.so` with its helper programs or with its libraries. The controller reads the selected compiler's `-print-search-dirs` output and looks for the plugin in the program directories first, then the library directories. The plugin only needs to be readable. An ordinary test checks all six support files when `/usr/bin/gcc` is installed.

The [launcher](../crates/bench-cli/src/prepare/linux.rs) also uses pinned system tools, the loader and selected runtime libraries. See `tools` for the exact list. All other files under `/usr` remain visible and unpinned, including additional programs, Python modules and shared libraries. The kernel and service manager are trusted.

Preparation streams at most 2 GiB of tools through SHA-256. `Installation::verify` checks the full list again from a supplied installation. A different host directory works if the same sandbox paths have the same contents and executable status. Within a session `Tools::check` checks device, inode, length and change time before and after each build. A missing or changed file stops preparation. The trusted installation must remain stable during use. The current trial runner has yet to call these checks.

## What the lab measured

On one Arch Linux x86-64 host with Rust 1.100.0, the release controller took 621 ms to resolve and hash 93 files (608,714,031 bytes) and construct the proposal. Checking their metadata took 67 µs on average over 100 calls in the same process. This was one run with no attempt to clear the filesystem cache.

With the default development profile the same source gave different Rust archives in two clean builds. The template disables incremental compilation. Both fresh builds then produced the same archive. The synthetic build script checked the read-only work tree and created a marker that must be absent at the start of each build. Removing the required README caused a build failure. This library has no external packages.

The build script also checked Cargo's choice of GCC and saw only loopback interfaces. Separate synthetic programs linked the output directory to `/usr/bin`, used up the task allowance and filled the scratch disk. The controller refused the linked output and identified each exhausted resource.

## Private prepared-environment-1

All fields and file names are private. Keep them out of reports. Use the [suite encoding](suite.md#private-formats) and its path rules. `Record::read` requires canonical bytes and a trusted SHA-256. It rejects duplicates, extra or missing fields, other versions and documents over 1 MiB. This is a new sidecar. Earlier suites and plans have none and keep their original digests. No migration runs.

| Field | Meaning |
| --- | --- |
| `format`, `platform` | `prepared-environment-1` and `linux-x86_64`. |
| `manifest_digest`, `snapshot_digest` | SHA-256 of the manifest bytes and the complete source tree respectively. |
| `lockfiles` | Up to 1,024 project-relative paths mapped to SHA-256 of the file bytes. |
| `recipe.root` | Project-relative working directory. Empty means the project root. |
| `recipe.argv` | 1 to 128 UTF-8 strings of at most 4,096 bytes each, without NUL. The first names a pinned executable. |
| `recipe.artifact` | Path below `/tmp/out`. The build must produce a regular file of 1 byte to 16 MiB. The helper refuses links from `out` through the final component. |
| `recipe.packages_digest`, `recipe.services_digest` | SHA-256 references to separate package and service inputs. Both must be null to build in this version of the controller. |
| `tools` | Up to 4,096 absolute paths under `/usr` or `/tools`. Each names `sha256` of the exact contents, positive file size `bytes` and Boolean `executable`. |
| `unpinned` | `["/usr"]`. The paths in `tools` are exceptions. |
| `driver_digest` | SHA-256 of the launch and preparation code, helpers and limits. |
| `limits` | `memory_bytes` 536870912 including scratch, no swap, `scratch_bytes` 268435456, `tasks` 48 processes and threads, `cpu_percent` 100 for one core and `timeout_seconds` 30 per build. |

## When a build stops

| Refusal | Next step |
| --- | --- |
| `Invalid`, `Limit` | Check the named path, argument, lock or size against the dictionary. For `tasks` reduce concurrency. For `scratch` reduce temporary output. |
| `Unsupported` | Use an installed Linux x86-64 toolchain and a standalone library. |
| `Tool` | Restore the named tool at the same sandbox path or review the updated installation. |
| `Root` | Select a directory containing files in the source snapshot. |
| `Approval` | Review the current record and confirm its digest. |
| `Capacity` | Supply the shortfall in the named pool or wait for capacity. |
| `Storage` | Check the private store, space and [leftovers](suite.md#clean-up-leftovers). |
| `Sandbox` | Check systemd, Bubblewrap and the limits. Creating many small files can exhaust memory before the helper can report a shortage of inodes. |
| `Artifact` | Check the named output, its path under `/tmp/out` and its size. |
| `Build` | The program returned a nonzero status. Check resource use, lockfile, inputs and arguments. |
| `Signal` | The build program was terminated by the reported Linux signal. Check the cause and resource use before retrying. |
| `Unstable` | Remove variable inputs from the build or use a reproducible output file. |

## Reproduce

Ordinary checks require no sandbox. The last command runs the opt-in synthetic lab on a trusted, disposable machine.

```sh
cargo test --locked -p modernflowbench-core --lib suite::prepared
cargo test --locked -p modernflowbench --lib prepare::
.venv/bin/python -I scripts/check-prepared.py
cargo test --release --locked -p modernflowbench --lib prepare::tests::rust_library -- --exact --ignored --nocapture
```
