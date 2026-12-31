//! What a worker can find out about the user and the computer.
use super::*;
use crate::{
    prepare::{
        Copies,
        tests::{installation, pins},
    },
    trial::tests::{
        installed::executable,
        prepared::{lock_packages, start_on},
    },
};
use modernflowbench_core::suite::fixture::{cargo_lock, request};

/// The real sandbox with copies in a folder of the test.
pub(super) struct In(pub PathBuf);

impl Host for In {
    fn ready(&self) -> Result<()> {
        Systemd.ready()
    }
    fn digest(&self) -> String {
        Systemd.digest()
    }
    fn copies(&self) -> Copies {
        let base = self.0.clone();
        Copies {
            base,
            ..Copies::default()
        }
    }
    fn open(&self, spec: &Spec<'_>) -> Result<Box<dyn sandbox::Room>> {
        Systemd.open(spec)
    }
    fn clear(&self, name: &str) -> Result<Proof> {
        Systemd.clear(name)
    }
}

const LOGIN: &str = "invented-login";
const CARGO: &str = "/tools/bin/cargo";
const RUSTDOC: &str = "/tools/bin/rustdoc";
const DRIVER: &str = "/tools/lib/driver.so";

/// Look for NAMES in everything but the programs of this computer.
const SEARCH: &str = r#"
import ctypes, errno, fcntl, os, re, socket, struct
found = []
# A computer can be called `Arch`, and `Architecture` does not name it.
WORDS = [re.compile(rb"(?<![A-Za-z0-9])%b(?![A-Za-z0-9])" % re.escape(n.encode())) for n in NAMES]
def look(place, data):
    found.extend([place, n] for n, word in enumerate(WORDS) if word.search(data))
look("names", repr([os.uname(), socket.gethostname(), dict(os.environ)]).encode())
for root, folders, files in os.walk("/"):
    if root == "/":
        folders[:] = [name for name in folders if name not in ("usr", "sys")]
    for name in folders + files:
        path = os.path.join(root, name)
        look(path, path.encode())
        try:
            look(path, os.readlink(path).encode())
        except OSError:
            pass
        # The two programs hold the names, and all kernels have many symbols.
        if name in folders or path in ("/adapter", "/tools/agent", "/proc/kallsyms"):
            continue
        if not (os.path.isfile(path) and os.access(path, os.R_OK)):
            continue
        try:
            with open(path, "rb") as file:
                look(path, file.read(1 << 20))
        except OSError:
            pass
with open("/proc/self/mountinfo") as file:
    mounts = file.read()
def visible(path):
    try:
        return bool(os.listdir(path) if os.path.isdir(path) else open(path, "rb").read(1))
    except OSError:
        return False
known = {folder: [name for name in os.listdir(folder) if not name.isdigit() and visible(folder + name)]
         for folder in ("/proc/", "/proc/sys/", "/proc/sys/fs/", "/proc/sys/kernel/")}
users = [open(f"/proc/{process}/uid_map").read().split() for process in ("1", "self")]
# Nothing can hide these from a program that asks the kernel.
def label(path):
    text = bytearray(256)
    try:
        with open(path, "rb") as file:
            fcntl.ioctl(file, 0x81009431, text)
    except OSError:
        return ""
    return text.split(b"\0")[0].decode("utf-8", "backslashreplace")
domain = ctypes.create_string_buffer(65)
ctypes.CDLL(None).getdomainname(domain, 65)
system = {"kernel": os.uname().release, "domain": domain.value.decode() or "(none)",
          "labels": [label(path) for path in ("/usr/bin/python3", *TOOLS)]}
# The log of the kernel, and the files that all programs on one processor run.
libc = ctypes.CDLL(None, use_errno=True)
def refused(call, *args):
    return call(*args) < 0 and errno.errorcode[ctypes.get_errno()]
event = ctypes.create_string_buffer(struct.pack("IIQ24xQ", 1, 128, 9, 0b101100001), 128)
calls = [refused(libc.klogctl, 10, None, 0), refused(libc.syscall, 298, event, -1, 0, -1, 0)]
RESULT = {"found": found, "mounts": mounts, "users": users, "proc": known, "calls": calls,
          "system": system}
"#;

/// A file on this computer, or nothing.
fn read(path: impl AsRef<Path>) -> String {
    let text = fs::read_to_string(path).unwrap_or_default();
    text.trim().to_owned()
}

/// Names of input devices, sticks and disks, and numbers that only they have.
fn devices() -> Vec<String> {
    let inputs = read("/proc/bus/input/devices");
    let lines = inputs.lines().filter_map(|line| {
        let name = line.strip_prefix("N: Name=");
        name.or(line.strip_prefix("U: Uniq="))
    });
    let mut names: Vec<_> = lines
        .map(|name| name.trim_matches('"').to_owned())
        .collect();
    for (folder, files) in [
        ("/sys/bus/usb/devices", ["product", "serial"]),
        ("/sys/block", ["device/model", "device/serial"]),
    ] {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            // `usb1` is a part of the computer and has the name of its driver.
            if !entry.file_name().to_string_lossy().starts_with("usb") {
                names.extend(files.map(|file| read(entry.path().join(file))));
            }
        }
    }
    names.retain(|name| name.len() > 3);
    names
}

/// Names of this computer that no other text should contain.
fn private() -> Vec<String> {
    let user = Command::new("/usr/bin/id").arg("-un").output().unwrap();
    let names = [
        String::from_utf8(user.stdout).unwrap().trim().to_owned(),
        std::env::var("HOME").unwrap_or_default(),
        read("/proc/sys/kernel/hostname"),
        read("/etc/machine-id"),
    ];
    let private = names.into_iter().chain(devices());
    private.filter(|name| !"root /".contains(&**name)).collect()
}

#[test]
#[ignore = "requires a dedicated Linux lab with user systemd, cgroups, Bubblewrap and Python 3"]
fn no_worker_finds_out_who_uses_this_computer() {
    let scratch = Scratch::new();
    let home = scratch.0.join("home").join(LOGIN);
    fs::create_dir_all(&home).unwrap();
    let files = [CARGO, RUSTDOC, DRIVER].map(|place| (place, home.join(place.replace('/', "_"))));
    for (place, file) in &files {
        executable(file, place.as_bytes());
    }
    let supply = || installation(files.clone());
    let mut request = request();
    request.expected.model_id = Some("gpt-5".to_owned().try_into().unwrap());
    let archives = super::prepared::archives();
    let mut project = Fixture::load();
    project.0["project"]["Cargo.lock"] = json!(cargo_lock(&archives));
    let tools = pins(supply());
    let plan = lock_packages(project, archives, tools, vec![CARGO.into()], request);

    let shown = visible().unwrap();
    let disks = &shown.disks;
    // Unlike `sda1`, a name in this list is not on every computer.
    let numbers = fs::read_to_string("/proc/partitions").unwrap();
    let own = |name: &&String| !numbers.contains(&***name) && *name != "root";
    let named: Vec<_> = disks.iter().filter(own).cloned().collect();
    // Workers can read the first of them, so the search works.
    let mut names = vec!["modernflowbench-1".to_owned()];
    names.extend(named.iter().cloned());
    let secret = names.len();
    names.push(LOGIN.into());
    names.extend(private());
    let tools = json!([CARGO, RUSTDOC, DRIVER]);
    let search = format!("NAMES = {}\nTOOLS = {tools}\n{SEARCH}", json!(names));

    let program = home.join("agent");
    let printed = "import json\nprint(json.dumps(RESULT))";
    let text = format!("#!/usr/bin/python3 -IS\n{search}\n{printed}\n");
    executable(&program, text.as_bytes());
    let script = worker(&format!("{search}\nanswer(RESULT)"));
    let arms: BTreeSet<_> = plan.schedule().iter().map(|cell| &cell.arm_id).collect();
    for installed in [false, true] {
        let agent =
            installed.then(|| Installed::labelled(&program, plan.expected(), None).unwrap());
        let dir = scratch.0.join(format!("run-{installed}"));
        let host = Box::new(In(scratch.0.clone()));
        let mut runner = start_on(host, &dir, &plan, (&script, agent), supply()).unwrap();
        let mut seen = BTreeSet::new();
        while seen.len() < arms.len() {
            let turn = runner.turn().unwrap().unwrap();
            let arm = turn.place().arm_id.clone();
            let trial = runner.run(turn, None, &never()).unwrap();
            let answer = answer(&trial);
            seen.insert(arm);

            let mut listed = false;
            for hit in answer["found"].as_array().unwrap() {
                let (place, n) = (hit[0].as_str().unwrap(), hit[1].as_u64().unwrap() as usize);
                // Do not print a private name in a public log.
                assert!(n < secret, "{place} shows name {}", n - secret);
                let table = ["/mountinfo", "/mounts", "/mountstats"];
                let expected = table.iter().any(|end| place.ends_with(end));
                // The arguments of Bubblewrap name the copies as well.
                let allowed = expected || (n == 0 && place.ends_with("/cmdline"));
                assert!(allowed, "{place} shows {}", names[n]);
                listed |= n == 0 && place.ends_with("/mountinfo");
            }
            assert!(listed, "{answer}");
            // Whatever else this computer has there says nothing.
            for (folder, known) in sandbox::KNOWN {
                let names = answer["proc"][format!("/proc/{folder}")].as_array();
                let mut names: Vec<_> = names.unwrap().iter().flat_map(Value::as_str).collect();
                assert!(!names.is_empty(), "{folder}");
                names.retain(|name| !known.contains(name));
                assert_eq!(names, Vec::<&str>::new(), "{folder}");
            }
            // Not even where a setting of the computer allows it. The kernel
            // itself refuses the second one with another error.
            assert_eq!(answer["calls"], json!(["EPERM", "EPERM"]));
            // Not the number that this user has outside.
            assert_eq!(
                answer["users"],
                json!([["1000", "0", "1"], ["1000", "0", "1"]])
            );

            // The user sees these names before anything leaves the computer.
            let mounts = answer["mounts"].as_str().unwrap();
            for name in disks {
                assert!(mounts.contains(&**name), "{name}: {mounts}");
            }
            // Do not print these in a public log either.
            let system = &answer["system"];
            let domain = shown.domain.as_deref().unwrap_or("(none)");
            assert!(system["kernel"] == *shown.kernel, "another kernel");
            assert!(system["domain"] == *domain, "another NIS domain");
            let labels = system["labels"].as_array().unwrap().iter();
            let labels = labels.map(|label| label.as_str().unwrap());
            let labels: BTreeSet<_> = labels.filter(|label| !label.is_empty()).collect();
            let listed = |label: &&str| shown.labels.iter().any(|known| known == label);
            assert!(labels.iter().all(listed), "a label that nobody sees");
            let memory = ["tmpfs", "devtmpfs", "proc", "devpts", "mqueue", "overlay"];
            for line in mounts.lines() {
                let disk = line.split_once(" - ").unwrap().1;
                let (kind, rest) = disk.split_once(' ').unwrap();
                let name = rest.split(' ').next().unwrap();
                let name = name
                    .trim_start_matches("/dev/")
                    .trim_start_matches("mapper/");
                let known = memory.contains(&kind) || disks.iter().any(|disk| disk == name);
                assert!(known, "{line}");
            }
        }
    }
}
