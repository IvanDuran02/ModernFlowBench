//! Bubblewrap cannot hide where a mount comes from. The name of a disk often
//! contains that of its owner, so somebody has to see it before a worker can
//! tell it to a provider.
use super::{Error, Result};
use crate::prepare::Copies;
use rustix::fs::{AtFlags, CWD, StatxFlags, statx};
use std::{collections::BTreeSet, fs, io, path::Path};

/// The names of disks and of folders on them that every worker can read in
/// `/proc/self/mountinfo`, ready for a terminal. They have no fixed order in
/// that file, but here they do.
pub fn disks() -> Result<Vec<String>> {
    let mounts = fs::read("/proc/self/mountinfo")?;
    // All workers get `/usr`, and most of them a copy of some tool.
    let used = [mount("/usr".as_ref())?, mount(&Copies::default().base)?];
    let found = names(&String::from_utf8_lossy(&mounts), used);
    found.ok_or(Error::Sandbox("cannot tell which disks a worker sees"))
}

/// The number of the mount with this folder.
fn mount(path: &Path) -> Result<u64> {
    let stat = statx(CWD, path, AtFlags::empty(), StatxFlags::MNT_ID);
    Ok(stat.map_err(io::Error::from)?.stx_mnt_id)
}

/// `None` without a line for each of the used mounts.
fn names(mounts: &str, used: [u64; 2]) -> Option<Vec<String>> {
    let mut missing = BTreeSet::from(used);
    let mut names = BTreeSet::new();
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
    missing.is_empty().then(|| names.collect())
}

#[test]
fn everything_that_names_a_disk_is_listed() {
    let names = |mounts: &str| names(mounts, [34, 60]);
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

    // This computer has at least the disk with `/usr`, or it is in memory.
    let disks = disks().unwrap();
    assert!(disks.iter().all(|name| !name.is_empty()), "{disks:?}");
}
