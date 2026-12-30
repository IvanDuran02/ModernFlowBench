//! Linux observations. No database connection is needed here.
use super::*;
use Error::Unmeasured;
use std::io::Read;

pub(super) struct Computer {
    pub root: PathBuf,
    #[cfg(test)]
    pub disk: Option<(u64, u64)>,
}

fn read(path: &Path, name: &'static str) -> Result<String> {
    let mut s = String::new();
    File::open(path)
        .and_then(|f| f.take(65537).read_to_string(&mut s))
        .map_err(|_| Unmeasured(name))?;
    if s.len() > 65536 {
        return Err(Unmeasured(name));
    }
    if s.ends_with('\n') {
        s.pop();
    }
    Ok(s)
}

fn number(s: &str, name: &'static str) -> Result<u64> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Unmeasured(name));
    }
    s.parse().map_err(|_| Unmeasured(name))
}

fn field(path: &Path, key: &'static str) -> Result<u64> {
    parse_field(&read(path, key)?, key)
}

fn parse_field(s: &str, key: &'static str) -> Result<u64> {
    let mut lines = s
        .lines()
        .filter(|line| line.split_whitespace().next() == Some(key));
    let mut words = lines
        .next()
        .ok_or(Unmeasured(key))?
        .split_whitespace()
        .skip(1);
    let n = number(words.next().ok_or(Unmeasured(key))?, key)?;
    if lines.next().is_some()
        || (matches!(key, "MemAvailable:" | "MemTotal:") && words.next() != Some("kB"))
        || words.next().is_some()
    {
        return Err(Unmeasured(key));
    }
    Ok(n)
}

fn cpus(path: &Path, name: &'static str) -> Result<u64> {
    let mut last = None;
    let mut total = 0u64;
    for range in read(path, name)?.split(',') {
        let (lo, hi) = range.split_once('-').unwrap_or((range, range));
        let (lo, hi) = (number(lo, name)?, number(hi, name)?);
        if lo > hi || last.is_some_and(|n| n >= lo) || hi > u32::MAX as u64 {
            return Err(Unmeasured(name));
        }
        total += hi - lo + 1;
        last = Some(hi);
    }
    Ok(total * 1000)
}

fn limit(s: &str, name: &'static str) -> Result<u64> {
    if s == "max" {
        Ok(u64::MAX)
    } else {
        number(s, name)
    }
}

fn constrain(path: &Path, free: &mut Limits, total: &mut Limits) -> Result<()> {
    let get = |name: &'static str| read(&path.join(name), name);
    let controllers = get("cgroup.controllers")?;
    if controllers
        .split_whitespace()
        .any(|word| !word.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
    {
        return Err(Unmeasured("cgroup.controllers"));
    }
    let has = |name| controllers.split_whitespace().any(|c| c == name);
    if has("memory") {
        let cap = limit(&get("memory.max")?, "memory.max")?
            .min(limit(&get("memory.high")?, "memory.high")?);
        let current = number(&get("memory.current")?, "memory.current")?;
        let inactive = field(&path.join("memory.stat"), "inactive_file")?;
        total.ram_bytes = total.ram_bytes.min(cap);
        free.ram_bytes = free
            .ram_bytes
            .min(cap.saturating_sub(current.saturating_sub(inactive)));
    }
    if has("pids") {
        let cap = limit(&get("pids.max")?, "pids.max")?;
        let used = number(&get("pids.current")?, "pids.current")?;
        total.processes = total.processes.min(cap);
        free.processes = free.processes.min(cap.saturating_sub(used));
    }
    if has("cpuset") {
        free.cpu_millis = free.cpu_millis.min(cpus(
            &path.join("cpuset.cpus.effective"),
            "cpuset.cpus.effective",
        )?);
    }
    if has("cpu") {
        let s = get("cpu.max")?;
        let mut words = s.split_whitespace();
        let quota = words.next().ok_or(Unmeasured("cpu.max"))?;
        let period = number(words.next().ok_or(Unmeasured("cpu.max"))?, "cpu.max")?;
        if period == 0 || words.next().is_some() {
            return Err(Unmeasured("cpu.max"));
        }
        if quota != "max" {
            let millis = u128::from(number(quota, "cpu.max")?) * 1000 / u128::from(period);
            free.cpu_millis = millis.min(u128::from(free.cpu_millis)) as u64;
        }
    }
    Ok(())
}

pub(super) fn normalized(path: &str) -> bool {
    path.starts_with('/')
        && !path.contains('\0')
        && path.len() < 4096
        && path[1..].split('/').all(|c| !matches!(c, "" | "." | ".."))
}

/// What a single job of this user could get right now. It is the same reading
/// that a pool takes, but it reserves nothing.
pub fn free(folder: &File) -> Result<Limits> {
    Computer::host().free(folder)
}

impl Computer {
    /// Transient services of the user's own service manager start in `app.slice`.
    /// systemd creates that group with the first of them.
    pub fn free(&self, folder: &File) -> Result<Limits> {
        let uid = rustix::process::geteuid().as_raw();
        let mut parent = format!("/user.slice/user-{uid}.slice/user@{uid}.service");
        let apps = format!("{parent}/app.slice");
        match self.groups()?.join(&apps[1..]).try_exists() {
            Ok(true) => parent = apps,
            Ok(false) => {}
            Err(_) => return Err(Unmeasured("app.slice")),
        }
        Ok(self.available(folder, &parent)?.0)
    }

    pub fn host() -> Self {
        Self {
            root: "/".into(),
            #[cfg(test)]
            disk: None,
        }
    }

    fn identity(&self, path: &str, name: &'static str, uuid: bool) -> Result<String> {
        let s = read(&self.root.join(path), name)?;
        if s.len() != if uuid { 36 } else { 32 }
            || !s.bytes().enumerate().all(|(i, b)| {
                if uuid && matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit() && !b.is_ascii_uppercase()
                }
            })
        {
            return Err(Unmeasured(name));
        }
        Ok(Id::of(s.as_bytes()).hex())
    }

    pub fn machine(&self) -> Result<String> {
        self.identity("etc/machine-id", "machine-id", false)
    }
    pub fn boot(&self) -> Result<String> {
        self.identity("proc/sys/kernel/random/boot_id", "boot_id", true)
    }

    pub fn groups(&self) -> Result<PathBuf> {
        let root = self.root.join("sys/fs/cgroup");
        if !root.join("cgroup.controllers").is_file()
            || !matches!(root.join("cgroup.type").try_exists(), Ok(false))
        {
            return Err(Unmeasured("cgroup root"));
        }
        Ok(root)
    }

    pub fn populated(&self, job: &str) -> Result<bool> {
        let path = self.groups()?.join(&job[1..]);
        match path.try_exists() {
            Ok(false) => Ok(false),
            Ok(true) => match field(&path.join("cgroup.events"), "populated")? {
                0 => Ok(false),
                1 => Ok(true),
                _ => Err(Unmeasured("populated")),
            },
            Err(_) => Err(Unmeasured("populated")),
        }
    }

    pub fn used(&self, job: &str) -> Result<Limits> {
        if !self.populated(job)? {
            return Ok(Limits::default());
        }
        let path = self.root.join("sys/fs/cgroup").join(&job[1..]);
        let stat = path.join("memory.stat");
        let memory = read(&stat, "memory.stat").and_then(|s| {
            parse_field(&s, "active_anon")?
                .checked_add(parse_field(&s, "inactive_anon")?)
                .ok_or(Unmeasured("anon"))
        });
        let pids = read(&path.join("pids.current"), "pids.current")
            .and_then(|s| number(&s, "pids.current"));
        Ok(Limits {
            ram_bytes: memory?,
            processes: pids?,
            ..Limits::default()
        })
    }

    fn space(&self, folder: &File) -> Result<(u64, u64)> {
        #[cfg(test)]
        if let Some(space) = self.disk {
            return Ok(space);
        }
        let stat = rustix::fs::fstatvfs(folder).map_err(|_| Unmeasured("scratch"))?;
        Self::disk_space(folder.metadata()?.dev(), &stat)
    }

    pub fn disk_space(dev: u64, stat: &rustix::fs::StatVfs) -> Result<(u64, u64)> {
        if rustix::fs::major(dev) == 0
            || stat.f_files == 0
            || stat.f_frsize == 0
            || stat.f_favail > stat.f_files
            || stat.f_bavail > stat.f_blocks
        {
            return Err(Unmeasured("scratch"));
        }
        Ok((
            stat.f_bavail
                .checked_mul(stat.f_frsize)
                .ok_or(Unmeasured("scratch"))?,
            stat.f_favail,
        ))
    }

    pub fn available(&self, folder: &File, parent: &str) -> Result<(Limits, Limits)> {
        let proc = self.root.join("proc");
        let kernel =
            |name: &'static str| number(&read(&proc.join("sys/kernel").join(name), name)?, name);
        let load = read(&proc.join("loadavg"), "loadavg")?;
        let (running, tasks) = load
            .split_whitespace()
            .nth(3)
            .and_then(|s| s.split_once('/'))
            .ok_or(Unmeasured("loadavg"))?;
        let tasks = number(tasks, "loadavg")?;
        if number(running, "loadavg")? > tasks || tasks == 0 {
            return Err(Unmeasured("loadavg"));
        }
        let (scratch_bytes, files) = self.space(folder)?;
        let processes = kernel("pid_max")?.min(kernel("threads-max")?);
        let memory = read(&proc.join("meminfo"), "MemAvailable:")?;
        let bytes = |key| {
            parse_field(&memory, key)?
                .checked_mul(1024)
                .ok_or(Unmeasured(key))
        };
        let mut free = Limits {
            cpu_millis: cpus(&self.root.join("sys/devices/system/cpu/online"), "online")?,
            ram_bytes: bytes("MemAvailable:")?,
            processes: processes.saturating_sub(tasks),
            scratch_bytes,
            files,
        };
        let mut total = Limits {
            ram_bytes: bytes("MemTotal:")?,
            processes,
            scratch_bytes: u64::MAX,
            files: u64::MAX,
            ..free
        };
        let mut group = self.groups()?;
        for part in parent[1..].split('/') {
            group.push(part);
            constrain(&group, &mut free, &mut total)?;
        }
        Ok((free, total))
    }
}
