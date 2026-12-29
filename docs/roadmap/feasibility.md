# M2.0 feasibility decision

**2026-12-28 · Proceed to implementation with fakes.** Use a credential-free confined harness with a scoped inference broker, and one disposable Linux VM per active job with preallocated disk. These are provisional choices for M2.2–M2.4. No live account, automatic installer, real project execution or paid route is approved by this result. Repeat the relevant tests with the actual adapter at [M2.6b](README.md#m2-work-packages).

## Account and tool boundary

**Changed on 2026-12-29.** Subscriptions no longer need proof against paid overage. The user sets up the provider, and a run [stops safely](providers.md#when-the-allowance-runs-out) when the provider reports that the allowance has run out. The rest of this record still applies.

The [Codex authentication guide](https://developers.openai.com/codex/auth/) distinguishes subscription and API access. [Codex pricing](https://developers.openai.com/codex/pricing/) describes continued usage with credits. As of this review neither reference established a request-bound guarantee against paid overage. Across all layouts, issuer, scope, validity through settlement and enforcement remain unknown for a live zero-overage grant. Refuse zero-cap subscription use until all four are proven. Reject a metered route without an enforceable ceiling covering every call. Never substitute an API account for a subscription. No T3 execution, automatic selection import or account state was tested.

| Layout | Decision and observations | Required next evidence |
| --- | --- | --- |
| Trusted harness with remote tools | Reject direct CLI wrapping. The tested build executed a local read in its own namespace. A read-only sandbox returned the planted account marker to the mock provider. The opaque-turn counterexample made two calls on one authorization. | Reconsider only after verifying a remote executor for every local file, shell, plugin, child and hook path. |
| Confined authenticated harness with separate worker | Reject as the default. The standalone worker check only found the marker absent in a new namespace. It ran without a concurrent authenticated harness and cannot establish separation. The harness still offered local execution in the co-located test. | Demonstrate exclusive routing to the worker and reliable cancellation across both processes. |
| Credential-free harness with scoped proxy | Provisional. A fresh namespace per trial plus a loopback fake endpoint exercised a real CLI tool turn twice. The endpoint saw no Authorization header, received the requested effort and reconciled both calls. One request reached the endpoint before termination. After revocation the endpoint refused a late request sent by the test client. This does not prove cancellation of the harness process tree. | Test a broker outside the job namespace in M2.2 with fakes and again in M2.6b with authorized live evidence. Require typed operations, authenticated leases, atomic reservations, durable reconciliation and verified model, release and account evidence. |

Run `python3 -I scripts/check-routes.py` for the serial fake policy tests. Run [the optional CLI experiment](../../scripts/lab/probe-codex.py) on an isolated trusted Linux lab host with Bubblewrap, unprivileged user namespaces, system Python and a reviewed standalone Codex binary. Use `python3 -I scripts/lab/probe-codex.py /absolute/path/to/codex`. It mounts system tools read-only, creates private settings, uses a new network namespace with loopback and runs only synthetic commands. Closing each namespace discards its files. No account, installed settings, project or remote endpoint is needed.

Tested with Bubblewrap 0.13.1 and Codex CLI 0.180.0 (SHA-256 `046cfe6da4cb02263537141873d63f8a7b457062aabc4a47d99a08c37ccec51b`). Each completed trial took 10.18 s including CLI startup and shutdown. The separate worker check took 0.06 s and the interruption trial 0.11 s. The mock returned 8 input and 4 output tokens twice. The CLI reported 16 and 8. Its fallback metadata warning excludes a verified identity claim. The fake endpoint shares the namespace and carries no credential. The test establishes transport feasibility, not production credential protection or a speed comparison.

## Storage and recovery

**Single-job VM · provisional.** The physical host used ext4. The isolated Docker hosts inside KVM used real ext4 and XFS filesystems on separate fresh virtual disks. Results cover these guest filesystems. Physical XFS backing, shared storage, sustained contention, nested Android acceleration and long simulations require independent measurements.

| Probe on both Docker hosts | Acceptance observation |
| --- | --- |
| Writable root, named volume and BuildKit cache mount, each in its own VM | A 900 MiB write exhausted the 768 MiB disk in each case. |
| Runtime log and temporary directory | 8 MiB of output rotated into two bounded files totaling 1,025–2,099 KiB. A 4 MiB tmpfs refused the oversized write. |
| Inodes | Empty file creation failed with zero available inodes before the 60,000-file guard. |
| Forced interruption and fresh run | Kill QEMU during repeated writes, reap it, check fixed disk length and host reserve, remove the disk, then successfully repeat the root trial. |

**Root-only quota · reject.** In an additional XFS project-quota trial, a 16 MiB container limit stopped a 32 MiB root write while a 32 MiB volume write succeeded under the same settings. See [Docker storage options](https://docs.docker.com/reference/cli/dockerd/#overlay2size). The [earlier tmpfs test](../../scripts/probe-m2.sh) bounded 4 MiB and 64 inodes but consumes RAM. A pre-provisioned quota runner remains possible only with coverage of every writable location.

The 17 trials passed with two vCPUs, 1,536 MiB guest RAM, one non-sparse 768 MiB raw disk, no network adapter, no host share and a separate RAM-backed guest system. Time from disk allocation to daemon readiness and fixture import ranged from 0.93 to 1.07 s. Total trial times ranged from 1.35 to 2.43 s. Child high-water RSS reached 1,645,288 KiB. The host required over 2 GiB spare beyond disk allocation. Setup and image construction were outside these timings. These are engineering measurements, not release budgets. The production supervisor still needs independent lease expiry, host reservations, log caps and recovery when the supervisor itself dies.

### Reproduce on a dedicated lab machine

Use a non-root Arch Linux x86-64 host with KVM access, a trusted absolute scratch location with at least 4 GiB free, matching kernel and modules, Docker engine binaries, buildx, QEMU, SeaBIOS, cpio, zstd, e2fsprogs and xfsprogs. No host mounts, package installation or host Docker daemon are required by the scripts. Obtain a reviewed Alpine root filesystem export separately. Treat the archive and binaries as executable trusted inputs. Do not supply an audited project's image.

```sh
export TMPDIR=/var/tmp
lab=$(mktemp -d)
bash scripts/lab/build-guest.sh "$ALPINE_EXPORT" "$BUILDX" "$lab/guest"
python3 -I scripts/lab/storage.py "$KERNEL" "$lab/guest" "$FIRMWARE_DIRECTORY"
rm "$lab/guest"
rmdir "$lab"
```

The [builder](../../scripts/lab/build-guest.sh) packages the [guest init](../../scripts/lab/storage-init) with local runtime dependencies. The [driver](../../scripts/lab/storage.py) formats only a new raw file per trial, monitors serial output and removes its own temporary directory. The lab used Arch kernel 7.3.11, Docker 29.10.2 with overlay2, buildx 0.39.1, xfsprogs 7.3.0 and QEMU 11.2.0. Tested SHA-256 inputs follow. Archive metadata can change rebuilt hashes.

| Input | Digest |
| --- | --- |
| Alpine local image ID | `deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e` |
| Export | `50e88624b5738da59c8a36db2701e8ac6245b6627732653d5ba41fe8d1fbd3ad` |
| Guest archive | `95b8f9dab31eae437bd2c1971906423ffe35e2b94ff2c556a933665c98ecda41` |
| Kernel | `9a11541559fae300004c654b53be8e4ce95555870b36f5068267eb94cad45d19` |
| QEMU binary | `8cc3545d26692ed42549f6dec529d717d0af91c0dbbf7da78f720bf18ddc3f5f` |
| Docker daemon | `ed8fe38a6ec287eb9a90a24ff106c2a7299f140308ed84fe2f97d6685ad1b131` |

## Planning impact

Budget an initial 2–4 engineering weeks for the broker, ledger and adapter contracts (M2.2–M2.3), 3–5 for supervision and environment construction (M2.4–M2.5), and 4–7 for locked cases, execution, grading, recovery, concurrency and review through M2.9. These are planning estimates for one engineer and exclude live access, device support and external review delays. Re-estimate after the first complete project. If no live billing path qualifies, keep the runner offline and withhold the real pilot gate.
