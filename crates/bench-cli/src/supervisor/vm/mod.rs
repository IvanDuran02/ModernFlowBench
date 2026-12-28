//! Explicit, synthetic-only KVM lab. No user images, project commands,
//! provider connection, installation or grading. See docs/vm-lab.md.
use super::*;
use std::{
    io::ErrorKind,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};

/// Fixed diagnostics only. Never include guest output or local paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Launcher,
    Service,
    Installation,
    Kvm,
    Storage,
    Guest,
    Protocol,
    Timeout,
}

fn failure(message: &[u8]) -> Failure {
    match message {
        b"service\n" => Failure::Service,
        b"installation\n" => Failure::Installation,
        b"kvm\n" => Failure::Kvm,
        b"storage\n" => Failure::Storage,
        b"guest\n" => Failure::Guest,
        _ => Failure::Launcher,
    }
}

pub(super) fn retry_busy<T>(mut action: impl FnMut() -> Result<T>) -> Result<T> {
    let until = boot_ms() + 250;
    loop {
        match action() {
            Err(Error::Busy) if boot_ms() < until => std::thread::sleep(Duration::from_millis(10)),
            result => return result,
        }
    }
}

const MONITOR: &str = include_str!("monitor.py");
const INIT: &str = include_str!("init");

/// Fixed VM lab reservation. The host group includes the monitor and QEMU.
pub const LIMITS: Limits = Limits {
    cpu_millis: 1000,
    ram_bytes: 512 << 20,
    processes: 32,
    scratch_bytes: 32 << 20,
    files: 1024,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Probe {
    Disk,
    Inodes,
    Noise,
    Hang,
    Stacks,
}

impl Probe {
    fn arg(self) -> &'static str {
        match self {
            Self::Disk => "disk",
            Self::Inodes => "inodes",
            Self::Noise => "noise",
            Self::Hang => "hang",
            Self::Stacks => "stacks",
        }
    }

    pub(super) fn outcome(self, reply: &[u8]) -> Result<Observation> {
        match (self, reply) {
            (Self::Disk | Self::Inodes, b"passed\n") => Ok(Observation::GuestQuota),
            (Self::Noise, b"overflow\n") => Ok(Observation::OutputStopped),
            (Self::Stacks, b"passed\n") => Ok(Observation::StacksIsolated),
            (Self::Hang, b"expired\n") => Ok(Observation::DeadlineStopped),
            _ => Err(Error::Invalid),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observation {
    GuestQuota,
    OutputStopped,
    DeadlineStopped,
    StacksIsolated,
}

/// A dedicated trusted installation including the dependency libraries.
/// Neither path may be supplied by a checkout or worker.
pub struct Installation {
    pub root: PathBuf,
    pub kernel: PathBuf,
}

pub struct Approval {
    grant: Grant,
    installation: Installation,
    probe: Probe,
}

impl Installation {
    /// Confirms the separate VM launch and local provisioning decisions.
    /// The lab never falls back to running the fixture on the host.
    pub fn approve(
        self,
        supervisor: &Supervisor,
        mut job: Job,
        capacity: Capacity,
        probe: Probe,
        execute: bool,
        provision: bool,
    ) -> Result<Approval> {
        if [&self.root, &self.kernel].into_iter().any(|p| {
            !p.is_absolute()
                || p.to_str()
                    .is_none_or(|s| s.contains([':', '$', '%']) || s.len() > 4096)
        }) {
            return Err(Error::Invalid);
        }
        job.plan = Id::bind((
            "vm-lab-1",
            job.plan,
            probe,
            Id::of(MONITOR.as_bytes()),
            Id::of(INIT.as_bytes()),
            &self.root,
            &self.kernel,
        ));
        let grant = supervisor.approve_class(job, capacity, execute, provision, LIMITS, 15_000)?;
        Ok(Approval {
            grant,
            installation: self,
            probe,
        })
    }
}

impl Supervisor {
    /// Probe results are lab observations. A probe deliberately issues no
    /// successful worker receipt. Recovery never resubmits the transient unit.
    pub fn probe_vm(
        &mut self,
        approval: Approval,
        mut live: impl FnMut() -> Capacity,
    ) -> Result<Observation> {
        self.ensure_empty()?;
        self.state_headroom()?;
        let mut lease = self.reserve(&approval.grant, live())?;
        self.point("reserved");
        let result = self.dispatch(&mut lease, LIMITS, &mut live).and_then(|()| {
            let image = lease.held.take().ok_or(Error::Ownership)?;
            self.observe_vm(approval, &lease, image)
        });
        self.finish_probe(lease, result)
    }

    pub(super) fn finish_probe(
        &self,
        mut lease: Lease,
        result: Result<Observation>,
    ) -> Result<Observation> {
        if result == Err(Error::Vm(Failure::Timeout)) {
            // The service may still own the image. Require explicit recovery.
            return result;
        }
        let cleanup = retry_busy(|| self.release(&lease.attempt, None, lease.held.take()));
        if let (Err(Error::Busy), Err(Error::Vm(reason))) = (cleanup, result) {
            return Err(Error::VmBusy(reason));
        }
        cleanup?;
        result
    }

    fn observe_vm(&self, approval: Approval, lease: &Lease, image: File) -> Result<Observation> {
        let deadline = approval.grant.job.deadline_boot_ms;
        let uid = rustix::process::geteuid().as_raw();
        // systemd-run passes the same locked open description to the service.
        // The service and VM hold it independently of this coordinator.
        let until = boot_ms() + 20_000;
        let mut child = Command::new("/usr/bin/timeout")
            .process_group(0)
            .args(["--kill-after=1s", "20s", "/usr/bin/systemd-run"])
            .args([
                "--user",
                "--pipe",
                "--wait",
                "--collect",
                "--quiet",
                "--expand-environment=no",
                "--working-directory=/",
                "-p",
                "CPUQuota=100%",
                "-p",
                "MemoryMax=512M",
                "-p",
                "MemorySwapMax=0",
                "-p",
                "TasksMax=32",
                "-p",
                "RuntimeMaxSec=16s",
                "-p",
                "TimeoutStopSec=1s",
                "-p",
                "KillMode=control-group",
                "-p",
                "LimitCORE=0",
            ])
            .arg(format!("--unit=mfb-{}.service", lease.nonce.hex()))
            .args([
                "/usr/bin/env",
                "-i",
                "PATH=/usr/bin",
                "/usr/bin/python3",
                "-I",
                "-S",
                "-c",
                MONITOR,
            ])
            .arg(approval.installation.root)
            .arg(approval.installation.kernel)
            .arg(approval.probe.arg())
            .arg(deadline.to_string())
            .arg(INIT)
            .env_clear()
            .env("XDG_RUNTIME_DIR", format!("/run/user/{uid}"))
            .current_dir("/")
            .stdin(Stdio::from(image))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Error::Vm(Failure::Launcher))?;
        let response = collect(&mut child, until, |_child| {
            #[cfg(test)]
            if let Some(hook) = self.vm_ready {
                hook(_child);
            }
        });
        if response.is_err() && matches!(child.try_wait(), Ok(None)) {
            use rustix::process::{Pid, Signal, kill_process_group};
            // Only our launch group. The transient service has its own
            // deadline and retains the lock until the last holder exits.
            let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
            let _ = std::thread::Builder::new().spawn(move || {
                let _ = child.wait();
            });
        }
        let observation = approval
            .probe
            .outcome(&response?)
            .map_err(|_| Error::Vm(Failure::Protocol))?;
        if observation == Observation::DeadlineStopped {
            if self.clock.now() < deadline {
                return Err(Error::Vm(Failure::Protocol));
            }
        } else {
            self.fence(lease)?;
        }
        Ok(observation)
    }
}

// The service inherits the pipe too. A launcher exit alone does not imply
// EOF. Bound both waits by one boot-clock deadline and cap the whole reply.
fn collect(child: &mut Child, until: i64, mut on_ready: impl FnMut(&mut Child)) -> Result<Vec<u8>> {
    let mut pipe = child.stdout.take().ok_or(Error::Storage)?;
    rustix::fs::fcntl_setfl(&pipe, rustix::fs::OFlags::NONBLOCK).map_err(|_| Error::Storage)?;
    let mut bytes = [0; 40];
    let mut n = 0;
    let mut ready = false;
    while boot_ms() < until {
        match pipe.read(&mut bytes[n..]) {
            Ok(0) => {
                if let Some(status) = child.try_wait()? {
                    let reply = &bytes[if ready { 6 } else { 0 }..n];
                    if !status.success() || !ready {
                        return Err(Error::Vm(failure(reply)));
                    }
                    return Ok(reply.to_vec());
                }
            }
            Ok(count) => {
                n += count;
                if n == bytes.len() {
                    return Err(Error::Vm(Failure::Protocol));
                }
                if !ready && bytes[..n].starts_with(b"ready\n") {
                    ready = true;
                    on_ready(child);
                }
                continue;
            }
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
            Err(err) => return Err(err.into()),
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err(Error::Vm(Failure::Timeout))
}

#[test]
fn oversized_monitor_reply_is_a_protocol_failure() {
    let mut child = Command::new("/usr/bin/printf")
        .arg("x".repeat(40))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(
        collect(&mut child, boot_ms() + 1000, |_| panic!()),
        Err(Error::Vm(Failure::Protocol))
    );
}

#[test]
fn inherited_pipe_writer_cannot_extend_client_deadline() {
    let mut child = Command::new("/usr/bin/true")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Hold a duplicate writer open independently of the exited launcher.
    use std::os::fd::AsRawFd;
    let writer = File::options()
        .write(true)
        .open(format!(
            "/proc/self/fd/{}",
            child.stdout.as_ref().unwrap().as_raw_fd()
        ))
        .unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(
        collect(&mut child, boot_ms() + 50, |_| panic!()),
        Err(Error::Vm(Failure::Timeout))
    );
    drop(writer);
}
