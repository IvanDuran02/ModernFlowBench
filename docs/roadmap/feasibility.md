# M2.0 first feasibility record

**Decision on 2026-12-28 · M2.2 remains blocked.** These probes justify further isolated experiments only. No provider, automatic installation or project execution is enabled. See the [required evidence](README.md#feasibility-record).

## Provider routes

[Codex authentication](https://developers.openai.com/codex/auth/) distinguishes subscription and API access. [Codex pricing](https://developers.openai.com/codex/pricing/) describes continuation with credits. Neither reference established a request-bound guarantee against paid overage for these candidate layouts. For every layout the issuer, validity, scope and enforcement of such a grant remain unverified. Block zero-cap subscription inference. No sign-in, remote calls, account data or model identity checks were used in the experiment.

| Candidate | Result and limitation | Next falsification test |
| --- | --- | --- |
| Trusted harness and remote tools | Provisional first experiment. A wrapper around an opaque turn failed the synthetic one-call limit. Host tool reach, isolation and automatic retries remain unknown. | Verify the actual harness build can redirect or disable file writes, shell, plugins and children. Require a provider-enforced turn cap or per-request mediation. |
| Confined harness and separate worker | Untested as a pair. The isolated worker probe below neither transfers auth nor proves separation from a live harness. | Place a synthetic account marker in the harness only. Check every tool route, cancellation and teardown across both boundaries. |
| Scoped inference proxy | Synthetic allowlist, lease expiry, revocation, account changes, missing overage proof, request count and usage response passed in process. No transport was tested. | Establish supported delegation without changing the selected account or tool loop. Test opaque retries and late responses after cancellation. |

Reproduce the policy counterexamples with `python3 -I scripts/check-routes.py`. This models a single serial lease. All three layouts still need session reset, release and effort evidence, metering reconciliation, cancellation and overhead measurements. T3 selection import is distinct from T3 execution. No launcher handshake is assumed.

## Storage routes

On one Linux amd64 ext4 host with Docker 29.10.2, overlayfs and cgroup v2, the [opt-in lab script](../../scripts/probe-m2.sh) twice demonstrated a read-only root, no default network interface, a 4 MiB scratch limit and a 64-inode ceiling (62 extra files). The worker used 64 MiB RAM, half a CPU and 16 PIDs as **configured limits**. No project, socket or credential mounts were requested. The script checks for a leftover container. It deliberately disables runtime logging.

Run only on a trusted disposable local Docker engine with an already reviewed Alpine image. Docker daemon access is privileged. The script pulls nothing, removes its own temporary files and requests automatic container removal. The tested local image ID was as follows.

```sh
./scripts/probe-m2.sh sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e
```

This bounded tmpfs consumes memory. Reject it as the general simulation backend. It proves nothing about persistent volumes, build caches, logs, crash cleanup or physical allocation. No VM or host quota changes were made. A preallocated disposable VM and an administrator-provisioned quota filesystem remain candidates. The VM executable was absent on this host. Before choosing a default, run the [full storage matrix](resources.md#storage-feasibility) on dedicated ext4 and XFS machines, including time, peak backing storage and teardown after forced interruption. Keep Android acceleration a separate decision.
