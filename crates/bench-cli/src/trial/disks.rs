//! Bubblewrap cannot hide where a mount comes from, nor the label of its file
//! system or the name of the kernel. The name of a disk often contains that of
//! its owner, and the others can, so somebody has to see them before a worker
//! can tell them to a provider.
use super::{Error, Result};
use crate::prepare::Copies;
use rustix::fs::{AtFlags, CWD, StatxFlags, statx};
use std::{
    collections::BTreeSet,
    fs, io,
    path::Path,
    process::{Command, Stdio},
};

/// What a person can have named and every worker can read, ready for a
/// terminal. Each list has a fixed order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visible {
    /// Disks and folders on them, from `/proc/self/mountinfo`.
    pub disks: Vec<String>,
    /// Labels of the file systems with `/usr` and the copies of tools.
    pub labels: Vec<String>,
    /// The release of the kernel.
    pub kernel: String,
    /// The NIS domain. Few computers have one.
    pub domain: Option<String>,
}

pub fn visible() -> Result<Visible> {
    let mounts = fs::read("/proc/self/mountinfo")?;
    // All workers get `/usr`, and most of them a copy of some tool.
    let used = [mount("/usr".as_ref())?, mount(&Copies::default().base)?];
    let found = names(&String::from_utf8_lossy(&mounts), used);
    let (disks, places) = found.ok_or(Error::Sandbox("cannot tell which disks a worker sees"))?;
    let system = |name: &str| fs::read_to_string(Path::new("/proc/sys/kernel").join(name));
    Ok(Visible {
        disks,
        labels: labels(include_str!("labels.py"), &places)?,
        kernel: shown(&system("osrelease")?),
        domain: domain(&system("domainname")?),
    })
}

fn shown(name: &str) -> String {
    name.trim_end_matches('\n').escape_debug().to_string()
}

/// The kernel says `(none)` if nobody has set one.
fn domain(text: &str) -> Option<String> {
    let name = shown(text);
    (!name.is_empty() && name != "(none)").then_some(name)
}

fn labels(script: &str, places: &BTreeSet<String>) -> Result<Vec<String>> {
    let output = Command::new("/usr/bin/python3")
        .args(["-IS", "-c", script])
        .args(places)
        .env_clear()
        .stdin(Stdio::null())
        .output()?;
    let found = output.status.success().then_some(&output.stdout);
    let found = found.and_then(|text| serde_json::from_slice(text).ok());
    let found: BTreeSet<String> =
        found.ok_or(Error::Sandbox("cannot tell which labels a worker sees"))?;
    let named = found.iter().filter(|label| !label.is_empty());
    Ok(named.map(|label| shown(label)).collect())
}

/// The number of the mount with this folder.
fn mount(path: &Path) -> Result<u64> {
    let stat = statx(CWD, path, AtFlags::empty(), StatxFlags::MNT_ID);
    Ok(stat.map_err(io::Error::from)?.stx_mnt_id)
}

/// The names, and the mount points of their file systems as the kernel writes
/// them. `None` without a line for each of the used mounts.
fn names(mounts: &str, used: [u64; 2]) -> Option<(Vec<String>, BTreeSet<String>)> {
    let mut missing = BTreeSet::from(used);
    let (mut names, mut places) = (BTreeSet::new(), BTreeSet::new());
    for line in mounts.lines() {
        // The kernel writes a space in a name as `\\040`.
        let (place, disk) = line.split_once(" - ")?;
        let place: Vec<_> = place.split(' ').collect();
        let disk: Vec<_> = disk.split(' ').collect();
        let (id, root, target) = (place[0].parse().ok()?, *place.get(3)?, *place.get(4)?);
        // A bind of `/usr` brings everything that is mounted below.
        if !missing.remove(&id) && !used.contains(&id) && !target.starts_with("/usr/") {
            continue;
        }
        places.insert(target.to_owned());
        let [kind, source, options] = disk[..] else {
            return None;
        };
        if source != kind && source != "none" {
            let name = source.strip_prefix("/dev/").unwrap_or(source);
            names.insert(name.strip_prefix("mapper/").unwrap_or(name));
        }
        let values = options
            .split(',')
            .filter_map(|option| option.split_once('='));
        let values = values.map(|(_, value)| value);
        let folders = values.filter(|value| value.contains('/')).chain([root]);
        names.extend(folders.filter(|folder| *folder != "/"));
    }
    let names = names.iter().map(|name| name.escape_debug().to_string());
    missing.is_empty().then(|| (names.collect(), places))
}

#[test]
fn everything_that_names_a_disk_is_listed() {
    let names = |mounts: &str| names(mounts, [34, 60]).map(|found| found.0);
    let list = |names: &[&str]| Some(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>());
    let root = "34 2 253:0 / / rw,relatime shared:1 - ext4 /dev/mapper/ann--laptop-root rw\n";
    let var = "60 34 0:26 /@var /var rw - btrfs /dev/nvme0n1p2 rw,subvolid=5,subvol=/@var\n";
    let both = [root, var].concat();
    let all = ["/@var", "ann--laptop-root", "nvme0n1p2"];
    assert_eq!(names(&both), list(&all));
    // One of them is not there, or a line has another form.
    assert_eq!(names(root), None);
    assert_eq!(names(var), None);
    assert_eq!(names(&format!("{both}61 34 0:26 / /srv rw ext4\n")), None);
    // Others stay out, except for those in `/usr`.
    let other = "61 34 8:1 / /usrlocal rw - ext4 /dev/sda1 rw\n";
    assert_eq!(names(&format!("{both}{other}")), list(&all));
    let below = other.replace("/ /usrlocal", "/ann /usr/local");
    let more = ["/@var", "/ann", "ann--laptop-root", "nvme0n1p2", "sda1"];
    assert_eq!(names(&format!("{both}{below}")), list(&more));
    // Neither of these is on a disk of its own.
    let layers = "34 2 0:52 / / rw - overlay overlay rw,lowerdir=/home/ann/image,index=off\n";
    let memory = "60 34 0:40 / /var/tmp rw - tmpfs tmpfs rw,size=1024k\n";
    assert_eq!(
        names(&[layers, memory].concat()),
        list(&["/home/ann/image"])
    );
    let share = "60 34 0:40 / /var/tmp rw - nfs4 server:/home/a\\040b rw,addr=10.0.0.1\n";
    let expected = ["/home/ann/image", "server:/home/a\\\\040b"];
    assert_eq!(names(&[layers, share].concat()), list(&expected));
}

#[test]
fn only_file_systems_that_a_worker_gets_are_asked_for_their_label() {
    let mounts = "34 2 253:0 / / rw - ext4 /dev/sda1 rw\n\
        60 34 0:26 / /var/tmp rw - btrfs /dev/sda2 rw\n\
        61 34 8:3 / /usr/a\\040b rw - ext4 /dev/sda3 rw\n\
        62 34 8:4 / /home rw - ext4 /dev/sda4 rw\n";
    let (_, places) = names(mounts, [34, 60]).unwrap();
    assert_eq!(Vec::from_iter(&places), ["/", "/usr/a\\040b", "/var/tmp"]);
}

/// Nobody can give a file system a label without being root, so the answers
/// of the kernel are invented here.
#[test]
fn every_label_is_listed_once_and_harmless() {
    let ask = |answers: &str, places: &[&str]| {
        let fake = format!(
            "import errno, fcntl, os\nANSWERS = {answers}\n\
             def ioctl(file, request, label):\n    \
                 assert request == 0x81009431 and len(label) == 256\n    \
                 answer = ANSWERS[os.readlink(f'/proc/self/fd/{{file}}')]\n    \
                 if isinstance(answer, int): raise OSError(answer, 'invented')\n    \
                 label[:len(answer)] = answer\n\
             fcntl.ioctl = ioctl\n"
        );
        let places = places.iter().map(|place| (*place).to_owned()).collect();
        labels(&(fake + include_str!("labels.py")), &places)
    };
    let both = "{'/': b'ann-root', '/usr': b'ann-usr', '/proc': b'ann-usr'}";
    assert_eq!(ask(both, &["/"]).unwrap(), ["ann-root"]);
    let all = ["/", "/usr", "/proc"];
    assert_eq!(ask(both, &all).unwrap(), ["ann-root", "ann-usr"]);
    // No label, or a file system that has none to ask for.
    let none = "{'/': b'', '/usr': errno.ENOTTY, '/proc': errno.EOPNOTSUPP}";
    assert_eq!(ask(none, &all).unwrap(), Vec::<String>::new());
    let wild = "{'/': b'a\\x1b[2J\\n\\xff b\\0rest'}";
    assert_eq!(ask(wild, &["/"]).unwrap(), ["a\\u{1b}[2J\\n\\\\xff b"]);
    // The kernel writes `/usr` like this if its name had a strange letter.
    assert_eq!(ask(both, &["/\\165sr"]).unwrap(), ["ann-usr"]);
    // Nobody can agree to something unknown.
    let lost = Err(Error::Sandbox("cannot tell which labels a worker sees"));
    assert_eq!(ask("{'/': errno.EIO}", &["/"]), lost);
    assert_eq!(ask(both, &["/", "/no such folder"]), lost);
}

#[test]
fn a_kernel_and_a_domain_can_carry_a_name() {
    assert_eq!(shown("6.12.0-ann\n"), "6.12.0-ann");
    assert_eq!(shown("6.12\u{1b}[2J\n"), "6.12\\u{1b}[2J");
    assert_eq!(domain("ann.example\n").as_deref(), Some("ann.example"));
    assert_eq!([domain("(none)\n"), domain("\n")], [None, None]);

    // This computer has at least the disk with `/usr`, or it is in memory.
    let found = visible().unwrap();
    let names = found.disks.iter().chain(&found.labels).chain(&found.domain);
    let mut names = names.chain([&found.kernel]);
    assert!(names.all(|name| !name.is_empty() && !name.contains('\n')));
}
