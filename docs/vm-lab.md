# M2.4 disposable VM probes

[Supervisor](supervisor.md) · [Rust launcher](../crates/bench-cli/src/supervisor/vm/mod.rs) · [Host monitor](../crates/bench-cli/src/supervisor/vm/monitor.py) · [Guest init](../crates/bench-cli/src/supervisor/vm/init)

The optional `vm-lab` library feature runs four resource probes and an optional [two-stack integration probe](environment-lab.md) in a disposable x86-64 KVM guest. The CLI, normal CI and default builds launch no VMs. No source checkout, host directory, Docker socket, account, network interface or caller-supplied command enters the guest. The guest gets the built-in synthetic source and header. The monitor checks the returned payload digest for the disk, inode and stack probes.

## Lifetime and recovery

1. A trusted operator supplies a dedicated installation, approves a specific probe and separately approves cache provisioning on a miss. The controller binds the probe, monitor, init script, installation paths and job to the plan digest. A VM grant has a distinct type and a deadline up to 15 seconds on the Linux boot clock.
2. The supervisor reserves the single slot and stages its sealed input. It locks the verified inode and records dispatch intent before starting a transient user service. The monitor inherits the same locked description on stdin. QEMU inherits a duplicate in a separate descriptor set unconnected to guest devices. The monitor checks the QEMU descriptor at readiness.
3. The monitor enforces the boot-clock deadline independently of the Rust caller. Its serial buffer holds at most 65,536 bytes plus one overflow byte. On timeout or excess output it terminates QEMU and waits for exit. The systemd service has a separate 16-second maximum runtime, a one-second stop timeout and control-group termination. GNU timeout bounds the launch client independently. The Rust coordinator uses a separate 20-second boot-clock deadline for both the nonblocking reply pipe and client exit. Even a service retaining the pipe cannot extend this wait. This timer does not bound filesystem operations or process creation.
4. After runtime handoff, release and recovery must reacquire the image lock before recording stop intent. VM cleanup retries only lock contention for up to 250 ms. If a monitor, VM or launch client still holds it, the supervisor returns `Busy` without removing the image or releasing the slot. Retry resume after service shutdown. If ownership is uncertain, preserve the state and inspect the runner. Never remove a file to free a busy slot.
5. Results are observations of a probe only. On success the private monitor returns an exact ready line and one terminal line. Only the expected terminal outcome for that probe is accepted. Raw serial data stays in memory. Successful probes close as `Abandoned` in the synthetic job journal, with no grade, capture or successful worker receipt. A restart never dispatches the attempt a second time.

Failures return fixed stages through `Error::Vm` (launcher, service checks, installation, KVM access, storage, guest, protocol or timeout). A stage identifies the operation in progress, not the exact cause. `VmBusy` preserves the stage if cleanup also encounters a busy lock. A coordinator reply timeout leaves the reservation held for explicit recovery. In each of these cases check the slot and resume after shutdown. The controller discards stderr and never returns raw guest data.

The lock relies on cooperative descriptor retention in the pinned runtime and a single trusted writer. It cannot establish the absence of arbitrary descendants that drop their descriptors. Use a separate lab state directory and never open an active pool with a previous supervisor version. Do not run untrusted images, recipes or services.

## Measured gates

Tested on Arch Linux with kernel 7.3.11, QEMU 11.2.0, SeaBIOS 1.17.0 and BusyBox 1.36.1. The host service checks its cgroup v2 limits of one CPU, 512 MiB, no swap and 32 tasks. The guest receives one vCPU and 256 MiB RAM. A fresh anonymous raw file in `/var/tmp` backs the job volume. The monitor checks for 256 MiB of additional free space and at least 16 available inodes, preallocates 32 MiB, formats ext4 with 1,024 inodes and checks allocated blocks. There is no reusable writable disk.

| Probe | Required evidence |
| --- | --- |
| Disk | A burst larger than the guest volume fails with ENOSPC and fewer than 16 blocks remain available. |
| Inodes | File creation consumes the guest's available inodes. A fresh guest has no marker from the previous probe. |
| Serial | Oversized output stops the guest at the bounded reader. |
| Deadline | A sleeping guest is terminated by the monitor at its deadline. |
| Coordinator death | After readiness the test kills the timeout and systemd-run process group, verifies the launcher exited and the client closed its input, then kills the disposable Rust coordinator. Recovery refuses the busy slot while the independent service is populated. The test observes the populated service cgroup disappear after the deadline, then resumes twice and finds one dispatch, one release and no capture. |

These tests do not cover host power loss, suspend, arbitrary process-tree failure, independent storage pools, sustained I/O bandwidth or production orchestration. The operator still supplies capacity observations. The 32 MiB limit covers the ext4 job volume. The guest RAM disk, host service and journal have separate boundaries. Keep the [remaining release gates](roadmap/resources.md#tests-required-for-release) closed.

## Reproduce on a dedicated host

Use a trusted non-root Arch Linux runner with KVM access, a user systemd manager and CPU, memory and PID controllers delegated. Use Linux procfs, Python 3.11 or later, e2fsprogs, GNU timeout and a trusted local filesystem supporting anonymous files, hard links, flock and `RENAME_NOREPLACE`. The package manifest covers the extracted runtime and firmware archives. The guest kernel is a separate input. Preserve the Arch Linux 7.3.11-arch1-2 kernel image before upgrading the host or obtain it from the matching authenticated kernel archive. Set `MFB_VM_KERNEL` to its absolute path. Its required SHA-256 is `9a11541559fae300004c654b53be8e4ce95555870b36f5068267eb94cad45d19`. Obtain and authenticate those packages separately through a trusted distribution channel. In December 2026 the [Arch Linux Archive](https://archive.archlinux.org/packages/) still had all of them and the kernel package. The following Bash example only unpacks local inputs into a new private directory. It requires no root privileges, downloads or host installation.

```bash
set -euo pipefail
# MFB_PACKAGES is the absolute directory containing the reviewed Arch archives.
manifest="$PWD/scripts/lab/vm-packages.sha256"
(cd "$MFB_PACKAGES" && sha256sum --check "$manifest")
export MFB_VM_ROOT="$(mktemp -d /var/tmp/mfb-kvm.XXXXXXXX)"
export MFB_VM_KERNEL="${MFB_VM_KERNEL:-/usr/lib/modules/7.3.11-arch1-2/vmlinuz}"
while read -r digest archive; do
    bsdtar -xf "$MFB_PACKAGES/$archive" -C "$MFB_VM_ROOT" usr
done < "$manifest"
mkdir "$MFB_VM_ROOT/lib"
for lib in libcapstone.so.5 libcbor.so.0.14 libdaxctl.so.1 libfdt.so.1 libibverbs.so.1 \
           librdmacm.so.1 libslirp.so.0 libvdeplug.so.3 libxdp.so.1; do
    cp -L "$MFB_VM_ROOT/usr/lib/$lib" "$MFB_VM_ROOT/lib/"
done
cargo test --locked -p modernflowbench --features vm-lab --lib supervisor::tests::vm_ \
  -- --ignored --test-threads=1
```

The monitor pins the kernel, QEMU executable, `bios-256k.bin`, `linuxboot_dma.bin`, `kvmvapic.bin`, guest utility and private shared libraries by digest. It rejects extra entries in the dedicated library directory. The host OS, package tree, manager and their paths must remain trusted and immutable throughout the run. Remove only the private extracted lab tree after confirming the services have stopped. The lab never installs or updates these dependencies itself.
