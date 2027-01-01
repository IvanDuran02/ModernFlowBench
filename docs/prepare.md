# Preparing a project offline

[Controller](../crates/bench-cli/src/prepare/mod.rs) · [Record](../crates/bench-core/src/suite/prepared/mod.rs) · [Schema](../crates/bench-core/src/suite/prepared/schema.json) · [Example](../crates/bench-core/src/suite/prepared/example.json) · [Independent check](../scripts/check-prepared.py)

The preparation library builds a Rust library, Rust program or [Python API with SQLite](#python-api-with-sqlite) twice in separate sandboxes. The examples use synthetic projects only. No model or harness participates. The [`bench prepare` command](commands.md#prepare-a-discovered-project) does the steps below. [`bench suite build`](commands.md#save-cases-for-a-prepared-project) then checks and saves cases for a Rust result, and [`bench suite validate`](commands.md#try-the-cases) and [`freeze`](commands.md#freeze-the-suite) hand it [to a suite](#hand-the-result-to-a-suite).

## Start with discovery

1. Call `preflight::discover(request)`. Store the returned `Inventory` together in trusted private stage storage. It contains the resolved repository path, inventory ID and SHA-256 of the exact manifest bytes. Only the ID belongs in command output. Keep the checkout and private state separate.
2. Call [`prepare::discovery::propose(&inventory, Choices::default())`](../crates/bench-cli/src/prepare/discovery.rs). It captures the original commit even if HEAD moved, or rescans the explicitly selected working tree. It compares the manifest, inventory and four sidecars byte for byte, including scope, context, policy and exclusions. Resolve open sensitive matches, missing link targets and external inputs before proceeding. The [suite limits](suite.md#private-formats) apply during capture.
3. For open choices, show the single private list of `Decision` values. Each gives a stable `reason`, what was `found`, what is `missing` and a suggested `fix`. Pass the chosen project-relative `entry`, target, trusted toolchain, service or limits on the next call. Without a supported selection there is no proposal.
4. On success, review the source selection, exclusion count, project settings, toolchain and proposal. If `packages` is nonempty, the record already covers [their archives](#local-registry-archives), so one approval is enough. Review both the final record and any service document. After two successful builds, `Prepared::source()` retains the verified tree alongside the package copies and service.

The [metadata reader](../crates/bench-cli/src/prepare/detect.py) uses isolated system Python 3.11+ in `/`. It receives at most 4 MiB of names and selected UTF-8 metadata before JSON encoding. It parses TOML and Python syntax as data. It never imports project modules. Its process has 128 MiB and two CPU seconds. Only the selected file, the manifests above it and the nearest toolchain file must be readable. Other broken or linked manifests, such as test fixtures, appear among the settings as `(unreadable)`.

- **Rust.** Choose the `Cargo.toml` of one crate. Its `Cargo.lock` lies beside it or, for a member of a workspace, [at the top of the workspace](#a-crate-of-a-workspace). The reader finds the library and the programs as Cargo does, in `src/main.rs`, `src/bin` and declared `[[bin]]` tables. Use `lib:NAME` or `bin:NAME` if there is more than one. If the library has an unsupported crate type or path, the reader asks before it goes on with a program alone. Review project Cargo configuration paths, build scripts, local proc macros and toolchain files. These hints cannot enumerate code in dependency archives.
- **Installed tools.** Without an explicit sysroot the controller checks `/usr` and folder names under `$RUSTUP_HOME/toolchains` (default `$HOME/.rustup/toolchains`). It never runs those candidates during selection. The nearest toolchain file requires a matching channel folder, optionally suffixed by `-x86_64-unknown-linux-gnu`. This also holds for a sysroot that you supply. The system installation cannot prove a channel by its name. For a compiler in `/usr` the pins cover `librustc_driver` in `/usr/lib` and the standard library. Other shared libraries, such as the distribution's LLVM, stay unpinned. A system compiler with its driver in another folder is refused. This selection has only been tested with synthetic files. Supply a trusted absolute sysroot if several match or the folder list exceeds 255. Keep installations outside the checkout.
- **Python.** Choose `app.py`. The reader looks for `db/migrate.sql` or `db/migrations` and `db/seed.sql` beside it and in its ancestors. It checks direct imports and common requirements and project declarations for external packages and database clients. The name of any Python file or its folders in the project counts as local. Dynamic imports, local names and conditional dependencies can defeat these hints. The offline build and readiness check still have to pass.

### A crate of a workspace

Choose the crate that the tasks are about. The top `Cargo.toml` can only be chosen if it has a `[package]` of its own. The crate is built in its own folder, and Cargo finds the workspace above it:

- **The lock file** is the one beside the nearest `Cargo.toml` above with a `[workspace]` table. Cargo ignores a `Cargo.lock` in the folder of a member. If there is one, the approval screen says so.
- **Settings of the workspace** count the same in the preparation, in a trial and in grading. That holds for `[workspace.package]`, `[workspace.dependencies]`, `[profile]`, `[patch]`, and for a `.cargo/config.toml` and a toolchain file at the top.
- **A `.cargo/config.toml` in the folder of the crate** counts in the preparation and in grading. An agent starts at the top of the project, and Cargo reads this file only for commands that are started in that folder. So put settings that matter at the top.
- **Only this crate is built,** with the features that it asks for. `cargo build --workspace` can turn on more features of a shared dependency. Code that needs them does not build here.

Two kinds of crates are refused with a message: one that names its workspace with `package.workspace`, and one that the workspace lists under `exclude`.

## Review a Rust build

1. Reserve one dedicated Linux runner with the [sandbox prerequisites](trials.md#requirements), system Python, GCC as the system C compiler and an installed x86-64 Rust toolchain. Locate its trusted absolute sysroot outside the project. The host queries the compiler in `/` with an empty environment to locate support files. Tool discovery never invokes rustup or searches user package caches.
2. For a crate named `units`, `rust::library(root, "units")` takes the sysroot and returns an editable recipe and the installation. Edit the working directory, argument list and expected output together. Preparation accepts any recipe, but the [verifier](grading.md#prepared-project-verifier) only two: this default, and the same command with `--bin <name>` instead of `--lib` and the output `debug/<name>`. In both the working directory, the name, the packages and the pinned linker can differ. On a system where `cc` resolves to `/usr/bin/gcc`, the default runs `/tools/bin/cargo build --frozen --lib --config profile.dev.incremental=false --config 'target.x86_64-unknown-linux-gnu.linker="/usr/bin/gcc"' --jobs 1 --target-dir /tmp/out --config 'build.build-dir="/tmp/out"'`. Supply the manifest bytes, [tree](suite.md#private-formats), lockfile paths, recipe and installation to `Proposal::new`. Only use synthetic inputs that you control. The caller is responsible for matching the tree to the manifest at this stage. A suite checks it later.
3. Show the entire `Proposal::review()` privately. For registry dependencies, supply [their archives](#local-registry-archives) after the approval. Confirm its digest only after checking the inputs, tools, unpinned files, arguments and limits. Give `Proposal::build` that confirmation, a private [suite store](suite.md#reopen-and-recheck) outside the project, and the available [capacity](supervisor.md#from-approval-to-release). A changed recipe needs a fresh confirmation. A decoded record carries no permission.
4. Each build receives a fresh read-only copy in `/work`, read-only tools, a private network namespace with only loopback and an empty `/tmp` for home and scratch. It also has the [usual device files](grading.md#where-the-sandbox-of-the-agent-is-different), but no terminal. The system call `socket` can only open Unix, IPv4, IPv6 and Netlink sockets, because others such as vsock can leave that namespace. `socketpair` is not limited, but the kernel offers it for few kinds of sockets, and both ends stay in the sandbox. Programs cannot use io_uring, which could open such sockets without this call. So a project that requires io_uring cannot be prepared. The same rules hold for every arm and for grading. Three small files, `/etc/hosts`, `/etc/host.conf` and `/etc/gai.conf`, are the same in all sandboxes that run code of a project. They lead `localhost` first to 127.0.0.1 and then to ::1, so tests can start a server at either address. The last two only count for programs that ask glibc. Go reads `/etc/hosts` itself and also puts 127.0.0.1 first. Three effects are no mistake of the project. A client that tries only the first address misses a server at ::1. At any free port, Python's asyncio opens both addresses in random order with a port for each, so a test that uses the first of these ports with 127.0.0.1 fails about half the time. And a program that asks only for IPv4 addresses gets 127.0.0.1 twice. `/etc` has nothing else except at most two [links to approved compilers](#which-tools-are-pinned). The host passes the argument list over standard input to a fixed helper inside Bubblewrap. The helper starts the program directly with no input and discards its output. Only a bounded file digest or a failure signal comes back. The two SHA-256 digests must match. A reproducible artifact alone gives no evidence of correctness. The project controls its contents.

The service checks CPU, memory, swap and task limits before starting Bubblewrap. Outside the sandbox it checks the control group's `pids.events` for denied tasks after the build. This counts only the limit of the build itself. If the limit of a container or of the whole user session refuses a process, the build just fails. The helper can report full scratch space only if it survives to inspect the filesystem and finds no free blocks or inodes at exit. It can miss a transient shortage if the program frees space before exiting. A nonzero exit alone cannot establish that a task should be excluded.

By default the user service manager stops the whole group after 30 seconds. The client gives up five seconds after the configured timeout. Use `Proposal::with_limits` for others. The caller holds the slot through teardown and must account separately for staging the source and package copies in the store. This path does not reserve a shared pool or enforce a separate inode quota.

## Hand the result to a suite

`prepare::preparation(record, service, packages, &snapshot)` collects what a suite keeps: the record, the service document, the archives and the exact manifest, inventory and exclusions of the discovery. Take the first three from the `Prepared` result, or read the stored parts again after a restart. `preflight::Inventory::recapture` supplies the snapshot. The function reads the service against the project again. Then:

1. [Review a verifier](grading.md#prepared-project-verifier) for the same record.
2. Give the project, the parts and the verifier to `Environment::prepared`. It [compares all of them](suite.md#use-a-prepared-project) before the first build.

`prepare::preparation` approves and runs nothing. `Environment::prepared` builds the unchanged project twice with the approved verifier. It refuses a Python API for now. It also refuses a record that lists Cargo without rustdoc, as earlier builds made it. Prepare such a project again. Do the same if a Rust project was prepared before `/usr/bin/c++` belonged to the approved tools and this computer has that compiler. `bench` then says that a tool is missing or changed, but there is nothing to restore.

## Python API with SQLite

Use the same dedicated runner and approval process with system Python 3.11+ and SQLite. No packages or Rust toolchain are needed by the application. The [example](../crates/bench-cli/tests/http) has separate API, database and shared library directories.

1. Call [`python::api(&tree)`](../crates/bench-cli/src/prepare/python.rs) for an editable recipe and installation. The default compiles `api/app.py` to checked-hash bytecode at `/tmp/out/app.pyc`. It starts `/usr/bin/python3 -I -S -B /tmp/out/app.pyc` from `/work/api`. For different settings, edit `python::Service::default()`, call its `api(&tree)` method, then supply those settings as `Some(service)` to `Proposal::configured`. For the defaults use `Proposal::new`.
2. Review both `Proposal::review()` and `Proposal::service()` before confirming the record digest. Keep the service document returned by `Prepared::service()` with the record. An added migration or a change to any SQL file or setting changes the approval.
3. In each fresh sandbox the [controller](../crates/bench-cli/src/prepare/python/service.py) creates `/tmp/service.sqlite3` and applies each migration in order, then the seed. Plain statements commit automatically. A script can use its own `BEGIN` and `COMMIT`. Finish each transaction in the same file. Incomplete SQL or an open transaction stops startup and the sandbox discards its scratch database. Set `service.migration` to one file or to a folder like `db/migrations`. For a folder, the controller applies direct `.sql` files in bytewise filename order. Use names like `001_create.sql` and `002_index.sql`. It skips the seed and files with other suffixes, and refuses nested folders. The program gets the path through `DATABASE_PATH` and port 8080 through `PORT`. Bind to `127.0.0.1` and run in the foreground. The controller retries `GET /health` until it sees 200. By default readiness allows four seconds in total and at most two seconds per attempt, including the response body. Connection failures, timeouts, malformed HTTP and other statuses can be retried within that deadline. It sends SIGKILL to the application and its workers in the private PID namespace, waits briefly for teardown and asks a [separate sandboxed reader](../crates/bench-cli/src/prepare/python/query.py) to count the schema objects. No project database reaches the host.

**Preparation runs only the unchanged project.** The controller reports whether a failure appears to come from the project or the runner to help the user diagnose it. That message never decides a grade. For grading, the M3.3 verifier must compare the candidate with the unchanged project run at the same time, regardless of the helper's label.

For verification, keep the approved service settings and restore the original seed. Call `Service::document` on that tree with the candidate's migrations, including added files. In a shared sandbox the project can see the controller's command line through procfs. Keep hidden queries and expected answers out of the startup document and the arguments of both the application and the controller. Protection from a same-user child inspecting the controller's memory depends on Linux `ptrace_scope` being at least 1. For grading, keep hidden checks in a separate sandbox.

The controller accepts up to 32 ordered requests in one start as `(method, path, headers, body)`. Each has a 1.5 second deadline, a method of 1–16 ASCII letters, a path of up to 1,024 visible ASCII characters starting with `/` and up to 64 KiB of body bytes each way. Every HTTP status is an answer. Standard output and error from the program are discarded.

Pass an empty dictionary or up to 32 headers totaling at most 16 KiB including the colon, space and line ending per pair. Use distinct HTTP field names ignoring case, printable ASCII values and only synthetic credentials. The HTTP client manages `Content-Length` and `Transfer-Encoding`.

After shutdown the caller can supply one read-only SELECT of up to 4,096 UTF-8 bytes. The reader copies the database and any rollback journal or write-ahead log into a private scratch folder. SQLite can undo uncommitted writes and recover committed pages there. Only then does the reader reopen the copy read-only and run the supplied query. Budget scratch space for the copy and recovery alongside the original.

The reader allows ordinary SELECT statements, reads and function calls. Avoid recursive queries and virtual tables such as FTS5. SQLite may need additional permissions for them, and the reader refuses those operations. Check the query first on a known good solution.

On every Python version, the reader refuses a double quote anywhere in the supplied SELECT, even inside text or a comment. It returns `query-quotes` before opening the database. Use square brackets for names such as `[order]`, single quotes for text and `char(34)` for the double quote character itself.

SQLite can interpret a missing `"status"` column as the text `status`. Checking the supplied SELECT prevents this mistake while preserving SQLite's usual interpretation of the project's stored views.

On SQLite before 3.53.2, avoid `printf()` and `format()` in verification queries and anywhere in the database schema. Both names share the same implementation. [SQLite 3.53.1](https://github.com/sqlite/sqlite/blob/version-3.53.1/src/func.c#L295-L319) can return NULL when formatting exceeds the length limit. [SQLite 3.53.2](https://github.com/sqlite/sqlite/blob/version-3.53.2/src/func.c#L295-L328) reports the overflow.

On these older versions the reader refuses a query by text before running it, even for short values. From 3.53.2 on none of this applies. It searches the supplied SELECT and every statement stored in `sqlite_schema`, including views, columns and triggers that the query never uses:

- **Everywhere:** either name before an opening bracket or a comment. Letter case, quoted names, whitespace and a byte order mark make no difference.
- **In statements that contain the word `virtual`:** either name as a whole word. FTS4 calls a function that is only named in an option such as `uncompress=printf`.

The rule compares text, so it also refuses a table called `format`, a comment such as `/* date format (ISO) */` and an FTS4 table with a column called `format`. An ordinary column called `format` is fine. `committed` reports `query-format` as a compatibility error (`ValueError`), never as a project answer. Preparation and HTTP checks still work for such a project. Use a newer SQLite or compare the underlying values directly.

The reader has two seconds including recovery and returns at most 16 rows of 16 columns and 64 KiB of ASCII JSON. Use finite numbers, UTF-8 text or null. SQLite also limits individual values and encoded rows to 64 KiB during execution. Even a query that returns a single number can exceed this limit if it constructs a large string before measuring its length.

- The reader reports a missing, inaccessible or irregular database and recognized corruption as `database`. After recovery, a missing table or column in the supplied SELECT gives `query`, undecodable text or other unrepresentable output gives `query-value`, and excessive data gives a named size, row or column failure.
- Preparation reports `scratch` for a full volume at service exit or a failed copy with no space left. SQLite can also report a capacity limit when a database reaches its page or automatic ID limit. Space may already be free after a rollback. Treat these limits separately from project answers.
- A refused operation, missing evidence, other storage errors, an unexpected reader failure or a process that survives cleanup stops the check as a runner fault.

## Local registry archives

`discovery::propose` reads the `Cargo.lock` of the project and sets `recipe.packages_digest` if it lists registry packages. The [reader](../crates/bench-cli/src/prepare/rust/lock.rs) accepts the generated Cargo v3 and v4 layout up to 1 MiB and 1,024 distinct crates.io archives. Path packages stay in the source. Git dependencies, other registries, missing checksums and unfamiliar layouts leave the choice of the project open.

**One approval covers the archives and the build.** `Cargo.lock` names the SHA-256 of every archive, so the digest of the build follows from it before anybody has read one. An archive with other bytes cannot get into this build.

1. Use [`Cache::open`](../crates/bench-cli/src/prepare/cache.rs) with a new or empty private folder outside the project or an existing cache for the same trust scope. Choose `Budget` in archive bytes, archive count and positive idle seconds. `Cache::restore(record)` returns the archives of this build and when they were stored, or `None`. A set that somebody changed is as good as gone. `Error::Busy` means that another process has the cache open.
2. For [archives in a folder](../crates/bench-cli/src/prepare/packages.rs), pass its absolute path to `Found::look`. It needs one `name-version.crate` for each package and reads only their sizes. The path itself cannot contain links, because a person reads it before the approval. Show `Found::dir()` and `Found::size()`. No package manager or installer runs on the host.
3. After the approval, `Found::read` reads each file once and compares these bytes with the checksum. A file can be a link, because only the checksum decides. A folder, a pipe or a device is refused without opening it. `Error::Packages` lists everything that is missing or unusable at once.
4. Give the archives to `Proposal::supply`, which refuses any other set, and store them with `Cache::save`, all or none. Then call `Proposal::build`. It unpacks the archives once, as described below. The private database, the folder and other archives stay outside every sandbox.

The key covers the trust scope, platform, recipe, driver, limits, tool pins and lockfile hashes. Source-only edits can reuse a set. Every read compares all archives with the approved digest again. No build has a write path back to the cache. Whoever has restored a set keeps it in memory, so nobody can take it away from a running command. A frozen suite has its own copy.

`Cache::usage()` shows retained bytes and entries plus the database size including SQLite overhead. On open, inspection, insertion and lookup, idle entries expire and the least recently used sets go first until both limits hold. The limits apply to retained archive payloads. Allow separate space for database pages, the rollback journal, incoming archives and build copies. To reclaim space, close the cache and reopen it with lower limits. Zero entries clears the archive payloads.

### Unpacked packages

[`Offline`](../crates/bench-cli/src/prepare/rust/offline.rs) unpacks the approved archives for everything that runs offline. Both builds, every [worker](trials.md#registry-packages) and the [verifier](grading.md#registry-packages) use it, so they get the same files, byte for byte, at the same places:

| Place in the sandbox | Contents |
| --- | --- |
| `/packages/<name>-<version>/` | The files of one archive exactly as Cargo unpacks them, with its marker `.cargo-ok`. The list of checksums `.cargo-checksum.json` is added, because Cargo asks for it here. |
| `/.cargo/config.toml` | The settings that send Cargo there instead of to crates.io. Cargo reads them after those of the project, so a project can still set its own source. |

1. A [helper](../crates/bench-cli/src/prepare/rust/vendor.py) reads the archives in a sandbox with the limits of the build, without the project. It sends the name of each archive and then its files to the controller, and never writes to a folder of the host. Any archive that `cargo package` would not write [stops the preparation](#which-archives-are-accepted).
2. The controller checks each file before it keeps it. The archives have to be the approved ones, each once. The path has to be a valid project path and may occur only once.
3. The controller adds the checksums and settings and writes everything to a private folder. For builds and the verifier it is in the suite store, for workers next to the [copies of tools](trials.md#copies-of-tools), because they can read its path. Every sandbox mounts it read-only.
4. Before and after each use, `Offline::check` compares the metadata of every file and folder. Any change is an error, also a new file or the same bytes in another one.

An archive can have 16 MiB and all of them 96 MiB. The unpacked files have the limits of a project tree: 16 MiB each, 96 MiB together and 20,000 files, including the marker and the list of checksums of each package. Unpacking that needs more memory or time than a build has gives `Sandbox`. While it unpacks, the controller claims another 96 MiB of memory for the files. Afterwards every claim includes their disk space, files and folders.

#### Which archives are accepted

Programs disagree about unusual archives, often without an error. A file could then be missing or have another name than with Cargo, and a correct edit that uses the package would lose. So the helper reads the archive itself and accepts only what `cargo package` writes, now or in an old version. **Everything else is refused, even if Cargo can read it:**

| Part | Accepted |
| --- | --- |
| Compressed data | One complete gzip part and nothing after it |
| Header | GNU or ustar format with the right checksum and plain octal numbers |
| Entry | A regular file. A long name of up to 4 KiB can come before it. No folders, links or extended (pax) headers. |
| Path | UTF-8 below the folder of the package, without empty parts, `.`, `..` or a `/` at the end |
| Mode | The owner can read and write the file. Only the owner's right to execute it is kept. |
| End | The end of the data or an empty block, then up to 64 KiB of zeros |

`Error::Archive` names the archive and has one of these fixed reasons. No text from an archive gets there.

| Reason | What it usually means |
| --- | --- |
| is cut off | The author published an incomplete archive. |
| is damaged or has another format than the archives of cargo package | Another program packed it, for example with pax headers. |
| has something after its end | It has a second gzip part or files after the empty block. |
| has an entry for a folder, a link or a device | Plain `tar` packed it, not `cargo package`. |
| has a file path that cannot be used | The path leads out of the package, is longer than 4 KiB or is not allowed in a project, such as `.git`. |
| has two files with the same path | Programs disagree about which one counts. |
| has a file with unusual permissions | Its owner cannot read or write it, or it has a special bit. |
| has a file with more than 16 MiB | One file is larger than a project can have. |

If all packages together exceed the limits above, `Limit("packages")` names none of them.

A file named `.cargo-ok` in an archive is left out, as Cargo does, but has the same size limit. Times and other rights are not kept. We compared the result with the real Cargo 1.100, with folders and modes, for the 58 packages of this repository, one made by `cargo package`, 89 odd archives and 5,300 random ones. Whatever the helper accepted was the same.

**Compiling the packages can need more than the default limits.** A project with one synthetic package of 400 small generic functions already needed about 780 MiB, while a build has 512 MiB by default. It then ends with `Sandbox`, and `bench prepare` suggests a higher `--memory-mib` or `--timeout-seconds`. The build folder counts against `scratch_bytes`.

The folder with the unpacked files is deleted at the end. If the process crashes, it is deleted the next time that the store is opened, or that a run needs the folder for workers. Without registry packages there is no folder and nothing is mounted.

## Which tools are pinned

The [Rust description](../crates/bench-cli/src/prepare/rust.rs) selects Cargo, rustc and rustdoc, compiler libraries, host target libraries, linker helpers, the system linker, GCC and selected support files. The controller resolves the full `/usr/bin/cc` link chain on the host. The final file must be under `/usr`. The recipe passes that same pinned file to Cargo, so GCC can find its plugin without exposing the system's `/etc/alternatives` directory.

Build scripts often call `cc` or `c++`, for example through the `cc` crate. On Debian and Ubuntu these names lead through `/etc/alternatives`. So the preparation, every trial and every check of an answer have `/etc/alternatives/cc` and `/etc/alternatives/c++` as links to the approved compilers. They are there on every system, and only for approved files. A C++ compiler is approved too if `/usr/bin/c++` leads to one in `/usr`. A record without one gives no link. Other names that lead through this directory do not work in a sandbox, such as `awk` on Debian.

Agents later work with exactly these files. `cargo test` runs the examples in comments with rustdoc, so a toolchain without it is refused before the question. `cargo clippy` needs both `cargo-clippy` and `clippy-driver`, and `cargo fmt` needs both `cargo-fmt` and `rustfmt`. The controller takes each pair only if it is complete. Otherwise the approval screen has the line `Not supplied to agents: cargo clippy`, and `rust::unavailable` gives the same answer for any record. Other Cargo tools are never part of a preparation. Agents can still find [what the system has in `/usr/bin`](trials.md#tools-of-a-prepared-project).

The controller looks for `liblto_plugin.so` in the program directories listed by the selected GCC's `-print-search-dirs`. A copy only in the library search path cannot supply the linker plugin. The plugin only needs to be readable. An ordinary test checks all six support files when `/usr/bin/gcc` is installed.

For Python the isolated system interpreter reports the locations of its SQLite extension, selected standard library modules and loaded SQLite and Python libraries. Tool discovery runs in `/` with an empty environment and reads no project files.

The [launcher](../crates/bench-cli/src/prepare/linux.rs) also uses pinned system tools, the loader and selected runtime libraries. See `tools` for the exact list. All other files under `/usr` remain visible and unpinned, including additional programs, Python modules and shared libraries. The kernel and service manager are trusted.

Preparation streams at most 2 GiB of tools through SHA-256. `Installation::verify` checks the full list again from a supplied installation. A different host directory works if the same sandbox paths have the same contents and executable status. Within a session `Tools::check` checks device, inode, length and change time before and after each build. A missing or changed file stops preparation. The trusted installation must remain stable during use. The trial runner [repeats these checks](trials.md#tools-of-a-prepared-project) around every launch. It gives agents a [copy](trials.md#copies-of-tools) that does not show the login name. The build sandbox uses the installation itself. A build can read that path, the name of the computer and the name of the disk, but it has no network to send them.

## What the lab measured

On one Arch Linux x86-64 host with Rust 1.100.0, the release controller took 621 ms to resolve and hash 93 files (608,714,031 bytes) and construct the proposal. Checking their metadata took 67 µs on average over 100 calls in the same process. This was one run with no attempt to clear the filesystem cache. With rustdoc, Clippy and rustfmt it was 98 files (646,233,143 bytes) in 478 ms, and 77 µs per check.

With the default development profile the same source gave different Rust archives in two clean builds. The template disables incremental compilation. It also sets Cargo's build folder, because a project can move that folder into its read-only source. Both fresh builds then produced the same archive. The synthetic build script checked the read-only work tree and created a marker that must be absent at the start of each build. Removing the required README caused a build failure. That standalone case also passed on [hosted Ubuntu](https://github.com/IvanDuran02/ModernFlowBench/actions/runs/52596215922).

A second case on Arch Linux compiled a synthetic dependency from a local registry archive. The lab then removed the registry directory, reopened the cache and rebuilt without a fetch. The cold and warm runs produced identical records and artifacts. No real package cache was read.

A third case used as many packages as possible: 12 archives with 19,956 files and 91 MiB of contents. Preparing the project, opening its verifier and one grading observation took 5.2 s instead of 1.8 s without packages, on an AMD Ryzen 9 7900X. Of that, the observation took 1.1 s instead of 0.6 s. The peak memory of the controller rose from 108 to 212 MiB. These files only have to be read. Real packages take longer because Cargo compiles them in every build.

The build script also checked Cargo's choice of GCC and saw only loopback interfaces. Separate synthetic programs linked the output directory to `/usr/bin`, used up the task allowance and filled the scratch disk. The controller refused the linked output and identified each exhausted resource.

On Arch Linux the API lab built the same bytecode twice. A [separate start](../crates/bench-cli/tests/http/check.py) used two migrations and sent 32 requests, including a 64 KiB JSON body with synthetic headers. The same POST returned 201 then 409. A GET returned 200 with a balance of 17. After the server and a detached worker stopped, the reader saw two committed rows totaling 17 and refused writes. The lab also tested an unanswered first readiness request, responses delayed by 1.2 seconds, incomplete SQL, explicit transactions, a long migration, failed startup, damaged databases and excessive output. A stored view using `state = "active"` returned one row totaling 10 on both the original connection and the private copy. The reader refused double quotes in supplied names, text and comments. After a writer died during a 12 MiB update the reader saw the preceding commit with both journal modes. The bytes of the original database and its companion files stayed unchanged.

## Private prepared-environment-1

Both `prepared-environment-1` and `http-sqlite-1` are fixed since [suites](suite.md#private-formats) can hold them. A changed field needs a new format name. The default examples keep their exact bytes and digests. Earlier readers refuse edited limits. The driver digest tracks changes to the actual launcher.

All fields and file names are private. Keep them out of reports. Use the [suite encoding](suite.md#private-formats) and its path rules. `Record::read` requires canonical bytes and a trusted SHA-256. It rejects duplicates, extra or missing fields, other versions and documents over 1 MiB. This is a new sidecar. Earlier suites and plans have none and keep their original digests. No migration runs.

| Field | Meaning |
| --- | --- |
| `format`, `platform` | `prepared-environment-1` and `linux-x86_64`. |
| `manifest_digest`, `snapshot_digest` | SHA-256 of the manifest bytes and the complete source tree respectively. |
| `lockfiles` | Up to 1,024 project-relative paths mapped to SHA-256 of the file bytes. |
| `recipe.root` | Project-relative working directory. Empty means the project root. |
| `recipe.argv` | 1 to 128 UTF-8 strings of at most 4,096 bytes each, without NUL. The first names a pinned executable. |
| `recipe.artifact` | Path below `/tmp/out`. The build must produce a regular file of 1 byte to 256 MiB. The debug program of a project with packages is often far above 16 MiB. The helper refuses links from `out` through the final component. |
| `recipe.packages_digest`, `recipe.services_digest` | The package pin is null or the [tree digest](suite.md#private-formats) of the verified archive filenames and bytes as ordinary files. The service pin is null or the SHA-256 of the [service document](#private-http-sqlite-1). The controller supports one of these inputs at a time. |
| `tools` | Up to 4,096 absolute paths under `/usr` or `/tools`. Each names `sha256` of the exact contents, positive file size `bytes` and Boolean `executable`. A Rust toolchain takes about 100 of them and 20 KB of the record. |
| `unpinned` | `["/usr"]`. The paths in `tools` are exceptions. |
| `driver_digest` | SHA-256 of the launch and preparation code, helpers and limits. |
| `limits` | `memory_bytes` 64 MiB to 64 GiB (default 512 MiB) including `scratch_bytes` 1 MiB to RAM (default 256 MiB). Both use multiples of 4,096 bytes. No swap. `tasks` 8–1,024 processes and threads (1,024), `cpu_percent` 100–6,400 (100 for one core), `timeout_seconds` 1–3,600 (30 per build). A record from before the higher limit of `tasks` has at most 128, usually 48. It keeps its bytes, its digest and its limit. |

## Private http-sqlite-1

[Schema](../crates/bench-cli/src/prepare/python/schema.json) · [Example](../crates/bench-cli/src/prepare/python/example.json)

All fields and files are private. Use the same canonical encoding as the prepared record. `Service::read` takes a parsed document, the frozen source tree and its expected service digest. It rederives the entire document and checks that digest. Reject duplicate keys when importing bytes. Earlier records with a null service pin need no document and retain their original meaning.

| Field | Meaning |
| --- | --- |
| `format` | Exactly `http-sqlite-1`. |
| `service.start` | 1–128 arguments, each at most 4,096 UTF-8 bytes without NUL. First is `/usr/bin/python3`. No shell. |
| `service.port_env`, `service.database_env` | Distinct variable names, up to 64 ASCII letters, digits or underscores, starting with a letter or underscore. Exclude `PATH`, `HOME`, `LANG` and the prefix `LD_`. |
| `service.migration`, `service.seed` | Project-relative paths. The migration names one file or a flat folder containing 1–128 migration scripts with at most 1 MiB in total. The seed names a separate file. Each script must be a regular file with nonblank UTF-8 text, no NUL and at most 65,536 bytes. |
| `migration_digests`, `seed_digest` | Map of full project-relative migration paths to SHA-256 of their bytes, and SHA-256 of the seed bytes. |
| `service.ready_path`, `service.ready_status` | A GET path as above and the required integer HTTP status, 200–599. |
| `service.readiness` | Omit for defaults. Otherwise set integer milliseconds with 1 ≤ `attempt_ms` ≤ `total_ms` ≤ 9,000. Defaults are 2,000 and 4,000 respectively. |
| `startup` | Ordered stage and deadline pairs from the environment graph. All migrations together have 3,000 milliseconds. The seed has 3,000 and readiness uses the configured total. The outer service deadline still applies. |

## When a build stops

| Refusal | Next step |
| --- | --- |
| `Invalid`, `Limit` | Check the named path, argument, lock or size against the dictionary. For `tasks` reduce concurrency. For `packages` no single archive is wrong, but all of them together are too large. For `scratch` reduce temporary output. |
| `Unsupported` | Check the installed Linux x86-64 toolchain and the generated lockfile. |
| `Archive` | Use another version of the named package. Its archive is the right one, but [nothing here can unpack it](#which-archives-are-accepted). |
| `PackageSource` | Select an absolute local registry directory without links and leave it in place through approval. |
| `Package` | Restore the named regular archive with its exact lockfile checksum. For a damaged cached copy, approve a new fetch. |
| `Tool` | Restore the named tool at the same sandbox path or review the updated installation. |
| `Root` | Select a directory containing files in the source snapshot. |
| `Approval` | Review the current record and confirm its digest. |
| `Capacity` | Supply the shortfall in the named pool or wait for capacity. |
| `CacheOwner` | The nonempty folder lacks the expected ownership marker. This can happen after an interrupted first open or with another trust scope. Leave the files alone and choose a fresh private folder. If the folder is still empty after a failed open, fix its permissions and those of its parents and retry in place. |
| `Storage` | Check ownership, scope and exclusive access to the private cache or store, space and [leftovers](suite.md#clean-up-leftovers). |
| `Service` | Check the named SQL stage, application exit, readiness path and status, response, database file or query result. For `migration-transaction` or `seed-transaction`, end the transaction before the file ends. For `query-value`, select JSON-compatible values. |
| `Sandbox` | Check systemd, Bubblewrap and the limits. Creating many small files can exhaust memory before the helper can report a shortage of inodes. |
| `Artifact` | Check the named output, its path under `/tmp/out` and its size. |
| `Build` | The program returned a nonzero status. Check resource use, lockfile, inputs and arguments. |
| `Signal` | The build program was terminated by the reported Linux signal. Check the cause and resource use before retrying. |
| `Unstable` | Remove variable inputs from the build or use a reproducible output file. |

## Reproduce

Ordinary checks require no sandbox. The last three commands run the opt-in synthetic labs on a trusted, disposable machine.

```sh
cargo test --locked -p modernflowbench-core --lib suite::prepared
cargo test --locked -p modernflowbench --lib prepare::
.venv/bin/python -I scripts/check-prepared.py
cargo test --release --locked -p modernflowbench --lib prepare::tests::rust_library -- --exact --ignored --nocapture
cargo test --release --locked -p modernflowbench --lib prepare::tests::packages::archives_are_unpacked_in_the_sandbox -- --exact --ignored
cargo test --release --locked -p modernflowbench --lib prepare::tests::http::python_api -- --exact --ignored --nocapture
```
