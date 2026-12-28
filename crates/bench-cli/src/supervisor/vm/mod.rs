//! Explicit, synthetic-only KVM lab. No user images, project commands,
//! provider connection, installation or grading. See docs/vm-lab.md.
use super::*;
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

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
}

impl Probe {
    fn arg(self) -> &'static str {
        match self {
            Self::Disk => "disk",
            Self::Inodes => "inodes",
            Self::Noise => "noise",
            Self::Hang => "hang",
        }
    }

    pub(super) fn outcome(self, reply: &[u8]) -> Result<Observation> {
        match (self, reply) {
            (Self::Disk | Self::Inodes, b"passed\n") => Ok(Observation::GuestQuota),
            (Self::Noise, b"overflow\n") => Ok(Observation::OutputStopped),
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
        let lease = self.reserve(&approval.grant, live())?;
        self.point("reserved");
        let result = self
            .dispatch(&lease, LIMITS, &mut live)
            .and_then(|image| self.observe_vm(approval, &lease, image));
        self.release(&lease.attempt, None)?;
        result
    }

    fn observe_vm(&self, approval: Approval, lease: &Lease, image: File) -> Result<Observation> {
        let deadline = approval.grant.job.deadline_boot_ms;
        let uid = rustix::process::geteuid().as_raw();
        // systemd-run passes the same locked open description to the service.
        // The service and VM hold it independently of this coordinator.
        let mut child = Command::new("/usr/bin/timeout")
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
            .map_err(|_| Error::Unsupported)?;
        let mut pipe = child.stdout.take().ok_or(Error::Storage)?;
        let mut ready = [0; 6];
        let started = pipe.read_exact(&mut ready).is_ok() && &ready == b"ready\n";
        if started {
            self.point("vm_ready");
        }
        let mut reply = Vec::new();
        let read = pipe.take(32).read_to_end(&mut reply);
        let status = child.wait()?;
        read?;
        if !started || !status.success() {
            return Err(Error::Unsupported);
        }
        let observation = approval.probe.outcome(&reply)?;
        if observation == Observation::DeadlineStopped {
            if self.clock.now() < deadline {
                return Err(Error::Invalid);
            }
        } else {
            self.fence(lease)?;
        }
        Ok(observation)
    }
}
