# M2.5b authored suites and locked plans

[Roadmap](roadmap/README.md) · [Planner](../crates/bench-core/src/suite/mod.rs) · [Schema](../crates/bench-core/src/suite/schema.json) · [Fixture](../crates/bench-core/src/suite/fixture.json) · [Independent check](../scripts/check-suite.py) · [Private store](../crates/bench-cli/src/suite/mod.rs)

A comparison is only as good as its tasks. Before any agent runs, this library asks two questions. Can each grader tell a correct change from an incomplete or harmful one? Does every task work in every arm? Tasks that fail either question stay out, with a visible reason.

This is a library for trusted Rust callers. It takes a synthetic project, or a [discovered and prepared one](#use-a-prepared-project). For a prepared Rust project, [`bench suite build`](commands.md#save-cases-for-a-prepared-project) checks and saves cases from one file, [`bench suite validate`](commands.md#try-the-cases) tries them and [`bench suite freeze`](commands.md#freeze-the-suite) makes the suite. [`bench plan`](commands.md#plan-the-comparison) makes a [subscription plan](#subscription-plans) from it. The planner runs nothing itself. A trusted driver builds the project and reports what it saw. The default tests use an in-process driver. The optional [lab](#reproduce) repeats their decisions with GCC in a sandbox.

## From project to locked plan

Each step consumes the proof from the one before it. Skipping a step does not compile.

| Step | What has to hold |
| --- | --- |
| `Environment` | The unchanged project builds twice. A prepared one first has to match its discovery, its packages and its verifier. |
| `Cases` | Every imported byte, identifier and path is valid. No prompt, project file or file name contains a grader marker. |
| `Validated` | Every scripted edit ran twice with one driver and one seed. |
| `Suite` | At least one case is eligible. Rejected cases stay listed. |
| `Draft` | Every kept task works in every selected arm. A task that fails in one arm leaves all arms. |
| `Locked` | A person confirmed the digest of this exact draft. Only now does a schedule exist. |

Show `Draft::review` before asking for confirmation. It shows what is compared, the requested agent, the settings, the tasks, open questions, rejected cases, lost coverage, what happens to each component in each arm and [which folders are for output](#reserve-build-folders).

## Write a case

For a project from `bench prepare`, write all cases in [one file](commands.md#the-file-authored-cases-1). It has the fields below, and the command derives the records. In the library, a case is one [frozen candidate record](../plan/m0/01-data.md) with a prompt, an oracle and solutions. Put an array of records in `cases.json` and the other files next to it in `blobs/`, named by their SHA-256. The record must name `inventory_<namespace>` and `environment_<namespace>` of its environment and use the cutoff `synthetic`. Import reads regular files only. It refuses links, including symbolic links in the path to the folder.

**`authored-oracle-1`** says how a task is graded.

| Field | Values | Meaning |
| --- | --- | --- |
| `canary` | `mfb-canary-` and 32 lowercase hex digits | A marker used by this case only. Repeat it in the solutions. Both files have to contain it literally, without JSON escapes. |
| `task.family_id`, `task.stratum` | Identifiers | Related tasks, and the group used to report coverage. |
| `task.weight` | Positive integer without a unit | Relative weight. All cases together stay below 2^53. |
| `task.category` | A frozen task category | Copied into the plan. |
| `protected` | Files or folders | No scripted edit may touch them or anything below them, or put a file in the place of a folder above them. They do not have to exist yet, so check the spelling. |
| `checks[].check_id` | Identifier | Belongs to one requirement or guards existing behavior. |
| `checks[].input` | UTF-8, up to 64 KiB | Exact standard input. |
| `checks[].expected` | UTF-8, up to 64 KiB | Exact standard output. The driver never receives it. |

**`authored-solutions-1`** holds four scripted edits. The unchanged project is the fifth control, `noop`.

| Field | What it has to show |
| --- | --- |
| `partial` | Builds and changes an answer, but leaves a mandatory requirement open. |
| `reference`, `alternative` | Two different correct solutions. Both pass every check, including optional ones. |
| `regression` | Meets every requirement, including optional ones, and breaks something that worked before. Only regression checks may fail. `null` only without regression checks. |

An edit maps paths to `null` for a deletion, or to `exec`, `encoding` (`utf8` or `hex`) and the complete contents in `data`. Every entry has to change something, and no two edits may be equal.

A case that cannot prove itself is quarantined with one of these reasons.

| Reason | What happened | Next step |
| --- | --- | --- |
| `unverified` | The driver gave no usable result. The case has no quality rating. | Repair the driver and validate again. |
| `unstable` | Two runs of the same edit differed. | Remove time, randomness or unordered output. |
| `base_regression` | The unchanged project fails a regression check. | Correct the expected output or choose another check. |
| `already_met` | The unchanged project already meets a requirement. | Remove the requirement or write a check that fails first. |
| `reference_rejected`, `alternative_rejected` | A correct solution does not build or fails a check. | Build the solution, then compare it with the checks. One of them is wrong. |
| `partial_accepted` | The partial edit meets every mandatory requirement. | Add a check for what it lacks, or leave one mandatory requirement open in the edit. |
| `partial_unchanged` | The partial edit does not build or changes no answer. | Write an edit that solves one part of the task. |
| `regression_missed` | The harmful edit passes, or fails for another reason. | Strengthen the regression checks, or let the edit break only existing behavior. |

## Describe the current setup

**`profile-components-1`** lists everything that could make one arm differ from another, including parts that cannot be reproduced.

| Field | Values | Meaning |
| --- | --- | --- |
| `component_id` | Identifier | Name shown for each arm. |
| `kind` | `documentation`, `instructions`, `skill`, `memory`, `plugin`, `hook`, `mcp`, `defaults`, `permissions` | What it is. |
| `state` | See the next table | Whether it can be reproduced. |
| `material` | Boolean | The author's judgment that leaving it out could change results. |
| `paths` | Files or folders | Project files that belong to it. A folder includes everything below it. No file can have two owners. |
| `files` | Path to `exec`, `encoding` and `data` | Frozen copies for a fresh home directory. Only for available instructions, skills and memory. |

| State | Allowed kinds | `bare` | `ordinary` | `current` |
| --- | --- | --- | --- | --- |
| `available` | Documentation | Dropped | Retained | Retained |
| `available` | Instructions, skills, memory | Dropped | Dropped | Retained |
| `essential` | Documentation that the build needs | Retained | Retained | Retained |
| `replaced` | Defaults, permissions, without project files | Replaced | Replaced | Replaced |
| `blocked_credential`, `blocked_host` | All except documentation | Dropped | Dropped | Dropped |
| `unknown` | All except documentation, without project files | Unknown | Unknown | Unknown |

The [filename rules](../crates/bench-core/src/context.rs) shared with discovery report files that an agent might load. Each of them needs an owner before a plan can exist. Files that belong to a blocked component are left out of every arm. A replaced or unknown component cannot own project files, so that no arm loses them without a visible reason. Declare project settings as `blocked_host`, and as `material` if they could change results. Known agent files cannot count as documentation. Files that can start programs, such as `.mcp.json`, `.vscode/mcp.json` or hook settings, cannot count as documentation, instructions, skills or memory. Instructions, skills and memory in state `available` must be nothing but text. Agents also read [settings from Markdown](../crates/bench-core/src/suite/markdown.rs), such as hooks or another model in the front matter, and run commands written as `` !`command` ``. The planner refuses these commands, a fence of three backticks immediately followed by `!` anywhere in the text, invalid UTF-8 and NUL. Front matter has to be a plain list of known fields between two lines that are exactly `---`. Other openings or ends, such as `---json`, `+++` or `...`, and control characters or unusual line separators in it are refused, because other programs could read them differently. Spaces, empty lines, byte order marks and control characters before it change nothing. Home files have stricter rules, because the benchmark writes them itself. Each must be a Markdown file (`.md` or `.mdc`) in UTF-8 without the executable bit, inside the folder of a known agent such as `.codex` or `.claude`. Its place has to match the kind of the component. Skills are in `skills/<name>/`, memory is below a folder named `memory` or `memories`, and everything else counts as instructions. Known credential files and private keys are refused. These rules apply to every listed file, even if no selected arm uses it. Declare a skill that needs scripts, or a customization in another place, as `blocked_host` for now.

**If a material part is blocked,** a plan with `current` is refused. Setting `portable` accepts an arm without the listed parts. That arm is named `portable_current` and recorded as an ablation, so no report can present it as the full setup. A material part in state `unknown`, or an unknown part of the requested agent, does not stop a plan. It appears in `matched_blockers`, and a later report must not call the arms matched while that list has entries.

## Use a prepared project

`Environment::prepared` takes the project, the verifier and what [preparation](prepare.md#hand-the-result-to-a-suite) left behind. It compares every part before the first build, and again each time a suite or plan is reopened:

- The project is the one in the record and in the inventory, with the same context files.
- The manifest names the inventory, and the inventory names the exclusions.
- If the record has archives, they are exactly those that its one `Cargo.lock` lists. None is missing, extra, changed, executable or a link. Without archives nobody reads the lockfile, but a project that needs some cannot build.
- The verifier names the digest of this record.
- A record with Cargo also lists [rustdoc](prepare.md#which-tools-are-pinned). Without it `cargo test` would fail in every arm. This holds for saved suites and plans too, but no command could save one without rustdoc.

The suite keeps all of it, including the archives, so it reopens without the project folder or the package cache. Its records give the real origin of the project instead of `fixture`, `resource` is `other` and `isolation` is `restricted`, because the sandbox can read the `/usr` of the host. The exact limits are in the record. `Suite::preparation` and `Locked::preparation` return the parts. **They do not permit a build.** Someone still has to approve the record and supply the installed tools.

Two things do not work yet:

- **Python APIs.** `verifier-2` only knows Rust builds, so a suite would promise grades that never looked at the service. It is refused.
- **A tool update.** The record pins every tool by content. After an update, the project needs a new preparation, a new verifier and a new suite. Saved suites, grades and reports stay readable, but `recheck` and regrading refuse the new verifier. [Issue 125](https://github.com/IvanDuran02/ModernFlowBench/issues/125) tracks this.

## Keep linked names together

`File::link("AGENTS.md")` records a symbolic link with that exact target. `Tree::new` checks the [discovery rules](preflight.md#symbolic-links) and requires every chain to end at a selected regular file. A link whose target is missing, even one normally produced by a build, stops the suite before the first build. Supply a complete project or remove that link from the selected source. The planner checks names in memory. Each new workspace receives its own links. See [how an edit records a link](trials.md#what-counts-as-the-edit).

For `CLAUDE.md -> AGENTS.md`, list **both names** in the same instructions component. Bare and ordinary then lack both. Current retains both and checks the text in `AGENTS.md`. Include every intermediate name and every other alias, even a name an agent would never load. A chain outside all components stays ordinary source in every arm. The planner refuses mixed ownership, even if two components currently have the same disposition. It checks the context rules at every name. A link cannot turn agent settings into ordinary documentation. Home overlays and authored case inputs still take regular files only.

If a protected path is a link, protect its target too, all the way to the regular file. Otherwise an edit at the destination would change the protected input.

The planner allows protected paths to overlap managed files or folders. Scripted edits must still avoid both. For a [worker trial](trials.md), the grader restores all managed files from the full project. Only changes to the remaining source count against the protected paths.

## Reserve build folders

The plan reserves these directory names for output. Names match exactly at any depth. A file named `build`, a directory named `build-tools` and folders such as `bin`, `out`, `vendor` and `coverage` stay in the edit. Ignore files have no say.

| Use | Names |
| --- | --- |
| Builds and dependencies | `build`, `dist`, `node_modules`, `target`, `venv` |
| Git metadata | `.git` |
| Python environments and caches | `.venv`, `__pycache__`, `.mypy_cache`, `.pytest_cache`, [`.ruff_cache`](https://docs.astral.sh/ruff/settings/#cache-dir), [`.tox`](https://tox.wiki/en/stable/reference/config.html), [`.nox`](https://nox.thea.codes/en/stable/tutorial.html), [`.hypothesis`](https://hypothesis.readthedocs.io/en/latest/database.html) |
| Web builds and caches | [`.next`](https://nextjs.org/docs/app/api-reference/config/next-config-js/distDir), [`.nuxt`](https://nuxt.com/docs/4.x/directory-structure/nuxt), [`.svelte-kit`](https://svelte.dev/docs/kit/project-structure), [`.turbo`](https://turborepo.dev/docs/reference/configuration#cachedir), [`.parcel-cache`](https://parceljs.org/features/development/) |
| Other tool data | `.cache`, `.dart_tool`, [`.gradle`](https://docs.gradle.org/current/userguide/directory_layout.html) |

The review lists exceptions as exact project-relative paths. Each matching directory on the path of a project file, a scripted edit or a protected rule stays source. The planner decides once for all tasks and arms, including files that a profile hides. Reopening derives the same exceptions again.

Tracking `a/dist/index.js` keeps edits to it and new files beside it visible. A new `b/dist/` or `a/dist/node_modules/` still counts as output. Protecting `tests/` still quarantines changes to test source while allowing a new `tests/__pycache__/`. If the project already contains a file there, or a rule explicitly names that cache, it stays source too.

Keep new source out of reserved folders. A worker that creates `src/build/rates.def` can compile it locally, but the verifier will lack that file. The [private trial record](trials.md#what-counts-as-the-edit) helps explain the failure. Check the exceptions before locking. If a task needs such a directory, include it in the snapshot or a scripted solution, or leave that task out.

## Exclude symmetrically

Before a plan exists, the driver tries each eligible task in one selected arm after the other. The unchanged files and the reference solution must give the same answers as in the complete project. The first arm that fails decides, so the driver does not try the others for that task.

| Reason | What happened |
| --- | --- |
| `managed_path` | A scripted edit touches a file or folder that some selected arm lacks. Nothing had to run. |
| `build_break` | The project does not build in this arm. |
| `baseline_changed` | The unchanged project gives other answers in this arm. |
| `reference_rejected` | The reference solution does not build or gives other answers in this arm. |

An excluded task leaves every arm. The plan names the first arm that failed and compares tasks and weight before and after, per stratum. Excluding a task also takes evidence. The driver has to see the same different result twice, and a build failure counts only if the complete project still builds. Anything else refuses the plan.

To keep a task, mark documentation that the build needs as `essential`, or leave out `bare`.

## Lock the matrix

The schedule holds every kept task, arm and repetition exactly once. `order-1` decides the sequence. Its key for a value `x` is the lowercase SHA-256 of the compact JSON text `["order-1",seed,x]`.

1. Sort the arms by the key of `["arm",arm_id]` and the tasks by the key of `["task",task_id]`. The zero-based position of a task is its rank.
2. Run the repetitions one after another, starting with 1. In each, sort the tasks by the key of `["round",repetition,task_id]`.
3. For each task, rotate the arms left by `rank div 2 + (repetition − 1) div 2`, modulo the number of arms. Reverse them if `rank + repetition − 1` is odd.

The arms of one task therefore run next to each other. For any two arms in one repetition, the number of tasks where each goes first differs by at most one. Repetitions 1 and 2 use opposite arm orders for each task, and so do 3 and 4.

`ordinary` is always the baseline. It is compared with `current` or `portable_current` if selected, otherwise with `bare`. Plans are pilots. Synthetic plans allow no retries and require a spending limit of 0. [Subscription plans](#subscription-plans) have no dollar limit and can allow one repeat after a provider limit.

When locking a new plan, set `timeout_seconds` to 1 through 86,340 and `max_workers` to 1. For a [subscription plan](#subscription-plans) the most is 85,740. A [shared pool](admission.md) grants at most 24 hours, including 60 seconds for shutdown and 600 seconds that an attempt can [get back](trials.md#time-spent-waiting-for-the-provider). The same limit applies without a pool. Each plan runs one worker at a time. A pool can run several independent plans together. A refusal names the setting to change.

Older plans with up to 86,400 seconds or 64 workers still reopen with their original settings and digest. To use those settings in a new plan, first reduce them to the limits above.

## Reopen and recheck

A suite or plan needs only its confirmed digest to reopen. The library reads the stored inputs and driver observations, repeats every decision without running anything and requires the same digest. Changing a stored conclusion never works, even if all digests that refer to it are updated. Every record has to be there unchanged, including those that could be derived again.

`recheck` repeats every control and preflight with another driver. [Independent grading](grading.md) requires this step with the selected verifier. It returns new evidence with identifiers from a new namespace, which needs its own confirmation. It refuses if any case or task is decided differently, or if another arm is the first to fail. A driver without a usable result decides nothing, so two such drivers do not agree either. Remove a case that no driver can check before you freeze the suite.

The private store is a folder of its own that only its owner can use. `Store::create` makes this folder and refuses a path that exists. It holds an append-only SQLite file for suites and plans, a small file named `store` that marks the folder, and `copies`. Do not keep other files there, and do not move the folder or anything in it while the store is open. A moved store refuses to work until it is opened at its new path. Every operation opens the database again, so an open store always answers from the file that is there now. If `copies` was moved, only new trials are refused. Links, FIFOs, mounted files and files that others can use are refused in place of the database and the files that SQLite keeps next to it. `Store::open` changes nothing in a folder without that mark. If a crash interrupts `Store::create`, the mark is missing or incomplete. Make sure that you have the right folder and that it holds nothing but these files. Then delete it and create it again. Saving fails if a record is already there with other contents.

To back up a store, close it and copy the whole folder. Restore the whole copy to a new path, not single files into an old folder. A crash can leave a `suites.sqlite3-journal` there, and SQLite would apply it to the restored database and damage it.

A sandbox with a disk of its own can get a writable copy of the project and home files in `copies`. Its folder has the name `trial-` with a number, and the file `modernflowbench-trial` shows that it belongs to a trial. The trial does not get to see that file. The copy is deleted afterwards, or when the store opens again after a crash. If that fails, for example because the files belong to another user, saved suites and plans stay readable and current trials continue. New copies are refused until the old files are gone. Call `Store::tidy` after the last trial, because nothing else would report its leftovers. The [current sandbox](trials.md#what-a-worker-has) keeps its files in memory and does not use `copies`.

Every running trial locks its folder, so no store deletes it, wherever it was moved. Other folders in `copies` are deleted if they have that file or are empty. Everything else there stays and counts as leftovers, even if it appears while the store is open. Anything inside an old trial is deleted with it, except for another store. A store is never deleted, even if a trial made it, and neither is a folder whose `store` file cannot be checked. A deletion also stops at anything that is mounted there, and after five minutes, for example because a program keeps adding files. Both count as leftovers, and the next attempt continues. The file system has to support renames that never replace anything (`RENAME_NOREPLACE`), as ext4, XFS, Btrfs and tmpfs do.

The paths of a trial work in this process only, and only while the trial exists. Later they can lead to another one. Resolve them before you pass them to another program.

## When something is refused

| Refusal | Next step |
| --- | --- |
| `Format` | Compare the named document with the [schema](../crates/bench-core/src/suite/schema.json). Missing, repeated and extra fields are refused. |
| `Limit` | Reduce the named input. See the [limits](#limits). `blob` is one file of a case, and `blobs` all of them. `values` counts every object, list, text, number and constant in one document. |
| `Path` | Use a relative path without `.`, `..`, `.git` or control characters. A path cannot be both a file and a folder. |
| `Link` | Check the target and [ownership of all linked names](#keep-linked-names-together). |
| `Blob` | Supply the exact bytes for this SHA-256 as a regular file with one link. If this happens while reopening, restore the stored objects from a trusted copy. |
| `Case` | Fix the named part of the candidate. See the next table. |
| `Leak` | Remove the grader marker from the named file, prompt or model identifier. Check whether other grader contents were copied with it. |
| `Unhealthy` | Repair the project, recipe or driver until the unchanged project builds twice. |
| `Driver` | Use the driver that checked the environment, or `recheck` with the new one. Do not update the driver or its toolchain while a suite or plan is built. |
| `Prepared` | Follow the text. It names the part of the [preparation](#use-a-prepared-project) that is wrong or missing. |
| `Verifier` | This build does not know the named verifier version. Use the build that wrote the suite, or a newer one. The suite is not damaged. |
| `NoEligibleCase` | Fix the listed cases. |
| `Component` | Fix the named component. See the next table. |
| `Unreviewed` | Add the file to a component of the right kind. |
| `Incomplete` | Set `portable` to continue without the listed parts, or compare only `bare` and `ordinary`. |
| `NoDifference` | Leave this profile out. Its arm starts with the same files as `ordinary`. |
| `Config` | Correct the named setting. `namespace` means that a recheck needs a new one. |
| `Unenforceable` | Set the spending limit to 0. |
| `Unverified` | Repair the driver, then repeat the step. The named task and arm had no repeatable result. During `recheck` it can also name a case and its `controls`. |
| `NoContrast` | Every task was excluded. Use the [exclusion reasons](#exclude-symmetrically) to change the components, profiles or tasks. |
| `Mismatch` | Review the new draft and confirm its digest. While reopening, it means that stored objects were replaced or that this build decides differently. Restore them from a trusted copy, or use the build that wrote them. |
| `Disagreement` | Compare both drivers on the listed cases or tasks. Keep neither result until the difference is explained. |

| Reason in `Case` | Meaning |
| --- | --- |
| `version`, `environment`, `cutoff` | The record or its files have another version, belong to another environment or claim project history. |
| `prompt`, `canary`, `duplicate` | The prompt is empty, too long or not text. The marker is malformed, escaped or differs between files. An identifier or marker is used twice. |
| `requirements`, `checks` | A requirement repeats an identifier or has no weight or checks, or none is mandatory. A check is undefined, unused, used twice or too long. |
| `project_tests` | Use the reserved check only as a [project regression](grading.md#add-the-projects-tests) when the verifier names a test target. |
| `protected`, `protected_path` | A protected rule is not a valid path or is below a file of the project. A scripted edit touches a protected path or leaves no room for it. |
| `protected_link` | Add the destination of the protected link to the protected paths. |
| `regression_control`, `redundant_edit` | Regression checks and a harmful edit need each other, and one is missing. An edit is empty, repeats another or contains an entry without effect. |

| Reason in `Component` | Meaning |
| --- | --- |
| `state`, `empty` | The kind does not allow this state, a replaced or unknown component owns project files, or an available one has no files. |
| `path`, `claimed_twice`, `duplicate` | A path matches nothing, a file has two owners or an identifier is used twice. |
| `agent_file`, `runtime_file` | An agent file is declared as documentation, or a file that can start programs as text. |
| `home_file`, `credential` | A home file breaks the [rules above](#describe-the-current-setup), or it looks like a credential. |
| `settings` | Instructions, a skill or memory are not text or contain more than that. Remove the hook, command or unknown field from the frozen copy, or declare the component as `blocked_host`. |

Folders and the private store add six more. `Storage` means that a folder or file is missing, damaged, linked, mounted, open to other users or was moved while the store was open. `Leftovers` means that something in the named folder cannot be deleted. [Look at it first](#clean-up-leftovers), because it may not belong to an old trial. `Exists` means that there is already something at the path of a new store. Open it if it is a store, or choose another path. `Version` means another database schema, so use the matching build. `Busy` means that another process has the store open. `Unknown` means that no suite or plan with this digest was saved here.

### Clean up leftovers

The folder that `Leftovers` names can hold files that are still needed. Do not delete it before you have checked this:

1. Look for anything that did not come from a trial of this store, such as another store. Move it back to where it was. The folder of a trial has the file `modernflowbench-trial`.
2. Look for mounts at or below the folder, for example with `findmnt -o TARGET,SOURCE`. Unmount them. Their files belong elsewhere.
3. Look for processes that still use the folder, for example with `lsof +D`. End those of finished trials. If it is a running trial of another store, move its folder back.
4. Call `Store::tidy`. It deletes what is left of old trials.
5. If that still fails, delete by hand only what you recognize as files of an old trial, with the rights that this needs. For example, they can belong to another user.

## Private formats

**All fields are private.** None may appear in a report, telemetry or publication. A worker may see its prompt and the files of its own arm, nothing else. Changing a field in a fixed format requires a new format name.

`locked-plan-2` is fixed. `frozen-suite-2`, `prepared-environment-1` and `http-sqlite-1` are fixed since `frozen-suite-2` can hold a prepared environment. So are the [subscription formats](#subscription-plans) `locked-plan-3` and `plan-policy-2` since OpenCode runs on such a plan. Readers still check earlier plans under their original rules and digests. See also the [trial format](trials.md#private-formats).

Documents are compact UTF-8 JSON with sorted keys and integers up to 2^53 − 1. Digests are lowercase SHA-256 over those bytes. For a tree without links the digest covers a map from the SHA-256 of each path to `<0 or 1 for executable> <SHA-256 of contents>`. With links the digest covers the `tree-2` object. The snapshot, exclusions and context index of the frozen inventory use the [formats of discovery](preflight.md). The frozen recipe digest covers the `recipe` map below, or the [prepared record](prepare.md#private-prepared-environment-1).

| Format | Field | Meaning and units |
| --- | --- | --- |
| `observation-1` | `seen` | What the driver saw. `{"answers":[[check_id,text],…]}` with `null` for a missing answer, `"broken"` if the project did not build or `"lost"` if the driver failed. Equal observations share one document. |
| `observation-2` | `seen` | Why there are no answers. Only in the evidence of a [grade](grading.md#say-why-there-are-no-answers), never in a suite or plan. `{"unresolved":name}` if the project did not build and Cargo could not get the package `name`, 1 to 64 ASCII letters, digits, hyphens and underscores, starting with a letter. It decides like `"broken"`. `"unlinked"` if the project built but the verifier cannot run a separate program with the result. It decides like `"lost"`, and so does `{"outside":"memory"}` or `{"outside":{"processors":n}}` if [other programs got in the way](grading.md#when-other-programs-get-in-the-way). They used up the memory, or `n` percent of all processors until a time limit, 0 to 100. `{"refused":{"processes":n,"answers":rows}}` if the verifier [refused a process or thread](grading.md#when-an-edit-uses-up-all-processes) because `n` existed already, 1 to 1,024. `rows` are the answers as in `observation-1`, at least one of them `null`, and decide like those. `null` instead of `rows` means that the project did not build, and decides like `"broken"`. `{"stopped":limit}` with `time`, `memory` or `processes` if this limit stopped an example edit. It decides like `"lost"`, and a grade never has it. A reader refuses all of these in `observation-1` and everything else here. |
| `health-1` | `driver_digest`, `tree_digest` | Which driver built which files. |
| | `runs` | Digests of two observations without questions. |
| `control-evidence-1` | `candidate_id`, `control_id`, `seed`, `driver_digest`, `tree_digest` | Which edit ran, and how. |
| | `runs` | Digests of two observations with the same seed. |
| `rejections-1` | `rejected[]` | Candidate, validation and reason for each quarantined case. |
| | `index_digest` | The `frozen-suite-1` or `frozen-suite-2` document. |
| `frozen-suite-1` | `stamp.namespace` | 32 lowercase hex digits. Random and never reused outside tests. |
| | `stamp.created_ms` | Unix epoch, milliseconds. |
| | `stack`, `recipe` | Identifiers of the stack, and named build settings. The driver interprets them. |
| | `files` | Executable flag and content digest per project path. |
| | `candidates`, `driver_digest`, `seed` | Every imported record, including rejected ones, and how it was run. |
| | `calls[]` | Every driver call in order. `request_digest` covers the tree digest, the questions and the seed. `seen_digest` names the observation. |
| `frozen-suite-2` | `files` | Same fields as revision 1. A linked path holds `{"link":"<sha256>"}` instead of `exec` and `digest`. The separate object is the exact UTF-8 target text. |
| | `verifier` | Optional private [verifier-2](grading.md#private-evidence) with digest `driver_digest`. Revision 2 requires a link, a verifier pin or both. |
| | `prepared.record_digest` | Optional. SHA-256 of the prepared record, whose bytes are an object of the suite. It leads to the manifest, the inventory, the exclusions and any [service document](prepare.md#private-http-sqlite-1), which are stored the same way. Requires `verifier` and an empty `recipe`. |
| | `prepared.packages` | One row per registry archive, `{"exec":false,"digest":"<sha256>"}` under its file name. 1 to 1,024 rows, or no field. The contents are objects of the suite. |
| `workflow-1` | `workflow` | How agents work together. Always `solo`, which is one agent. |
| `profile-1` | `arm_id`, `source_digest`, `home_digest` | The files that one arm starts with. |
| | `components` | `disposition`, `reason`, `material` and `kind` per component. |
| `profile-2` | `source_digest` | Same fields as revision 1. Used when this arm retains links. Its source digest names a `tree-2` snapshot. |
| `preflight-1` | `excluded[]` | Task, first failing arm (`null` if it does not depend on one) and reason. |
| | `coverage[]` | Per stratum. `tasks` and `kept_tasks` are counts. `weight` and `kept_weight` have no unit. |
| | `driver_digest`, `seed` | How the preflight ran. The seed is the one of the suite. |
| `plan-policy-1` | `config` | Effective settings. `timeout_seconds` is in seconds, `max_spend_usd_micros` in millionths of a US dollar. |
| | `approvals`, `holdout`, `max_retries` | Always `[]`, `null` and 0. |
| | `order`, `seed`, `timeout`, `resource` | `order-1` and its seed, the same deadline for every arm, and `synthetic`, or `other` for a prepared project. |
| | `portable`, `matched_blockers` | Whether missing parts were accepted, and what prevents a matched claim. |
| | `index_digest` | The locked plan index, including its capture policy when present. |
| `locked-plan-1`, `locked-plan-2` | `suite_digest`, `components`, `calls` | The suite, the complete component list and every driver call of the preflight. |
| | `request.expected` | The requested model, release, harness, version and effort. `null` means unknown. |
| | `request.stamp`, `config`, `seed`, `portable` | Name and time of the plan, and the settings repeated in its policy. |
| `locked-plan-2` and later | `generated_dirs.names`, `generated_dirs.source_dirs` | Sorted lists of reserved directory names and exact exceptions, without trailing slashes. Each nested directory is checked separately. |
| New `locked-plan-2` | `activity_rules_digest` | SHA-256 of the private [activity rules](roadmap/activity.md#how-the-reader-recognizes-a-check). The same digest appears in the plan review and the manifest's blobs for all arms. Older indexes omit the field and keep their original digests. |

### Subscription plans

The [subscription runner](trials.md#running-a-declared-subscription) uses a synthetic provider and scripted worker. The core can replay the plan and derive results from its records.

A subscription needs a new proposal and confirmation. Every field below is private. No declaration or stored object authorizes disclosure or a call. Review the [billing warning](roadmap/providers.md#metering-and-limits), including possible paid overage, before granting either permission. Keep sign-in details out of the plan.

| Document | Fields | Meaning |
| --- | --- | --- |
| [Plan record](../crates/bench-core/src/suite/subscription-plan.schema.json) | `schema_version`, `protocol`, `reducer` | Both version fields are `subscription-1`. The `paired-subscription-1` reducer adds both attempts’ durations for one place and excludes the gap. Pairing and scoring follow `paired-1`. |
| | `global_usd_micros`, `max_retries`, `cell_limit` | Null dollar ceiling. Zero or one repeat for an observed provider limit. The time budget in milliseconds applies to each attempt. |
| `locked-plan-3` | `generated_dirs`, `activity_rules_digest` | The expanded output list and the command rules are both required. |
| | `request.expected` | The model and harness are required. `model_id` is the [label](opencode.md#model-and-effort) of the provider's name. `model` below has its exact spelling. A `null` effort means that none is set and the provider decides. It appears in `matched_blockers`, like a missing model release or harness version. |
| | `request.config` | `config_version` is `subscription-1`, `max_spend_usd_micros` is null and `max_workers` is one. Each attempt gets `timeout_seconds` seconds, up to 85,740, or 86,340 in a plan without `provider_wait_seconds`. |
| | `request.config.subscription` | `billing` is `subscription`. `provider_digest`, `account_digest` and `destination_digest` are opaque pins. A new window for this account leaves the plan unchanged. |
| | `harness_build_digest`, `settings_digest`, `repository` within the subscription | Pin program contents and controlled settings, including permissions, defaults and update policy. The only starting repository state is `none`. |
| | `model` within the subscription | What every request asks for, in the provider's spelling, with 1 to 128 visible ASCII characters. Grades [compare it](trials.md#another-model) with the names in the answers. Plans from before this field leave it out, keep their digests and get no such comparison. |
| | `provider_wait_seconds` within the subscription | How much time an attempt [gets back](trials.md#time-spent-waiting-for-the-provider) at most if it has to wait for its provider. Every new plan has it, and it is always 600. Plans from before this field leave it out. They keep their digests and their rule: nothing comes back, and a timeout after any wait is no loss. |
| | `calls_per_attempt`, `max_retries` within the subscription | One to 10,000 accepted model calls and zero or one provider-limit repeat per place. |
| `plan-policy-2` | `config`, `max_retries`, `approvals` | Repeat the locked settings and retry bound. The approvals list stays empty. The broker keeps the three revocable permissions separately from the plan. |
| | `max_attempts`, `max_calls` | The review shows both worst cases. Multiply the number of scheduled places by `1 + max_retries` for the attempt count. Multiply that by `calls_per_attempt` for the count of accepted model calls. Up to ten calls per attempt whose [replies break off](trials.md#a-reply-that-breaks-off) come on top. |

Proposals without a subscription use `locked-plan-2`. Its first list reserved only `.cache`, `.dart_tool`, `.mypy_cache`, `.pytest_cache`, `.venv`, `__pycache__` and the five names in the first row [above](#reserve-build-folders). The reader rebuilds that list or the expanded one and checks the entire digest. A `locked-plan-1` index keeps the original whole-tree capture rules. It has no reserved folders. Reopen old plans, trials and grades under their original digests. Making a new proposal for the same project requires a fresh confirmation.

A revision 1 reader can open plain suites without a verifier pin. Use a reader that understands both revisions for linked plans and the prepared project verifier. A build from before the `prepared` field refuses such a suite as an unknown field. There is no conversion of older records. `locked-plan-3` keeps its name although it got the optional fields `model` and `provider_wait_seconds`. A changed field normally needs a new name, so that nobody reads a record by the wrong rule. Here this cannot happen: a plan without the field means exactly what it meant before, and a program from before the field refuses a plan that has it as an unknown field. Unknown revisions, a link in revision 1 and a revision 2 suite without a link or verifier pin are refused.

## Limits

- **Project size.** At most 20,000 files and links, 16 MiB per file and 96 MiB together. Each link counts once with its own target bytes. The limits apply to the original project, each arm, the edits applied to them and the complete tree used for grading. Leave room for additions. If a project exceeds a limit, choose a smaller self-contained root and repeat discovery with `--working-tree`, or select a smaller complete revision.
- **Archives.** At most 96 MiB of registry archives with 16 MiB each, counted apart from the project. The plan store and the grade journal of each run keep their own copy.
- **Other limits.** 1,000 cases with 4 MiB per file and 64 MiB of case inputs together, 1,000 checks per case, 1,000 stack identifiers and 32 MiB per document. 250,000 values in each imported document, because small values need far more memory than text. 32 MiB of different observations per suite and per plan. 50,000 cells, counted before exclusions.
- **Directory links.** [Issue 32](https://github.com/IvanDuran02/ModernFlowBench/issues/32) tracks internal folder aliases. A directory could expose many files under unreviewed names, so use individual file links for now.
- **Declarations.** Only project files are compared with the component list, and only by name. Forgotten documentation that is not named like a README, a missing global skill or a wrong `material` flag goes unnoticed.
- **Contents.** Names and places decide what counts as text for an agent. The rule about settings in Markdown knows the syntax that common agents document today. An agent with another syntax could still start a program that a file names.
- **Leaks.** The marker finds exact copies of grader files. It misses encoded, partial or paraphrased copies.
- **Trust.** A digest identifies a plan. It does not show who made it. Someone who can replace both the stored objects and the confirmed digest can invent evidence. Only `recheck` runs the project again.
- **Drivers.** The in-process driver imitates one small C program. The built-in [Parcel and Rewards verifiers](grading.md#isolated-verifier) require regular files. The [prepared project verifier](grading.md#prepared-project-verifier) supports links and the full suite size.
- **Agents.** [Trials](trials.md) apply the managed and protected paths to what a worker changed. Files of a trial that belong to another user, for example after a rootless container, are not supported. No suite here says anything about a real workflow.

### How the project limits were chosen

Trees stay in memory. The planner repeats work for each case and each profile. The sandbox also needs space rounded up to whole pages for each file. The [admission pool](admission.md) reserves disk for an edit and its rollback copy.

On one Linux machine with 4 KiB pages, we added distinct, evenly sized files to the five-case Parcel fixture. The release probe locked three arms, reopened the plan from memory and ran one scripted trial in Bubblewrap. The worker used the last KiB of the 96 MiB allowance. The complete result had exactly 20,000 entries. Lock took 1.02 s, reopen 1.04 s and the trial 0.70 s. The coordinator peaked at about 300 MiB of resident memory (306,712 KiB). The project used 156 MiB in `/work`. Rounding up the inputs and allowing for directory entries reserved 176 MiB of the fixture's 256 MiB trial budget, leaving 80 MiB for the worker.

For comparison, we also tested two other project limits with a worker that made no edit and the same 1 KiB of headroom. At 10,000 files and 64 MiB the plan took 0.46 s to reopen and the coordinator peaked at 201 MiB. At 20,000 files and 128 MiB it took 1.11 s with a peak of 391 MiB. We chose 96 MiB to leave room for the worker and other coordinators. These measurements use short paths, five cases and one machine. Many tiny files, long paths or more cases can cost more.

A later probe of the same kind measured prepared suites with 19,990 files and 1,024 archives. The archives add their own size once, so the planner loads them with the suite:

| Project and archives | Lock | Reopen a plan | Recheck | Reopen one grade | Stored objects |
| --- | --- | --- | --- | --- | --- |
| 1 and 0 MiB | 0.57 s | 0.72 s, 47 MiB peak | 0.6 s, 63 MiB | 0.7 s, 93 MiB | 5 MiB |
| 96 and 0 MiB | 0.86 s | 1.21 s, 141 MiB | 0.7 s, 158 MiB | 0.8 s, 188 MiB | 100 MiB |
| 96 and 96 MiB | 0.84 s | 1.11 s, 239 MiB | 0.7 s, 257 MiB | 0.9 s, 287 MiB | 196 MiB |

## Reproduce

The default tests need no compiler sandbox, network or account. The second command derives every object behind the example plans, including a linked project, in Python, without the Rust planner.

```sh
cargo test --locked -p modernflowbench-core --lib suite
.venv/bin/python -I scripts/check-suite.py
cargo test --locked -p modernflowbench --lib suite
```

The lab needs user systemd with cgroup limits, Bubblewrap, user namespaces and GCC 15 or newer. It compiles the synthetic project in one sandbox and starts another for every question. They have no network access and see nothing of the host except a read-only `/usr`. A result counts only if Bubblewrap reports that it started the program. A compiler that runs out of memory or a program above 4 MiB is a failure of the lab, not of the project. Each observation is compared with the in-process driver. A hostile program then looks for grader files, inherited variables, handles, network access, earlier output and other processes. Another test mounts folders inside a trial and in place of `copies`, and checks that their files survive. It also mounts a file in place of each database file.

```sh
cargo test --locked -p modernflowbench --lib suite::lab -- --ignored
```

All lab tests passed on Arch Linux with GCC 16.2.1, Bubblewrap 0.13.1 and systemd 263. On Ubuntu 26.04 all but the one that mounts folders [run daily](../CONTRIBUTING.md#linux-labs).

To repeat the size measurement with the [trial lab](trials.md#requirements), run the test alone so the coordinator's memory high-water mark belongs to this test.

```sh
cargo test --release --locked -p modernflowbench --lib trial::lab::a_project_at_the_suite_limits -- --ignored --exact --nocapture
```
