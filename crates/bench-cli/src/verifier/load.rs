//! Whether other programs keep this computer busy between two grades.
use std::process::{Command, Stdio};

/// The verifier judges this during a grade with the same functions, so there
/// is only one rule for it.
const COLLECT: &str = include_str!("collect.py");
const MEASURE: &str = r#"
own, caller = Path("/proc/self"), [Path("/proc") / sys.argv[1]]
start = processors(own, caller)
time.sleep(1)
programs, others, every = (now - then for now, then in zip(processors(own, caller), start))
print("busy" if crowded(programs, every) or crowded(others, every) else "quiet")
"#;

/// Look at all processors for a second. This program itself doesn't count.
/// `None` if nobody can tell.
#[must_use]
pub fn crowded() -> Option<bool> {
    measure("")
}

fn measure(change: &str) -> Option<bool> {
    let script = format!("__name__ = 'load'\n{COLLECT}\n{change}\n{MEASURE}");
    let output = Command::new("/usr/bin/python3")
        .args(["-I", "-S", "-c", &script])
        .arg(std::process::id().to_string())
        .env_clear()
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    match (output.status.success(), &*output.stdout) {
        (true, b"busy\n") => Some(true),
        (true, b"quiet\n") => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limits_of_the_verifier_decide_what_is_busy() {
        // A tenth of 24 processors, and half of one of two.
        for (cpus, programs, others, busy) in [
            (24, 2.3, 2.3, false),
            (24, 2.5, 0.0, true),
            (24, 0.0, 2.5, true),
            (2, 0.4, 0.4, false),
            (2, 0.6, 0.0, true),
        ] {
            let change = format!(
                r#"
os.cpu_count, slept = lambda: {cpus}, []
time.sleep = slept.append
def processors(own, caller):
    assert (str(own), [str(path) for path in caller]) == ("/proc/self", ["/proc/" + sys.argv[1]])
    assert slept in ([], [1])
    return [7 + n * sum(slept) for n in ({programs}, {others}, {cpus})]
"#
            );
            let row = (cpus, programs, others);
            assert_eq!(measure(&change), Some(busy), "{row:?}");
        }
        assert_eq!(measure("sys.exit(0)"), None);
        assert_eq!(measure("processors = None"), None);
    }

    /// Nobody can promise a quiet computer, but a busy one is easy to make.
    #[test]
    fn programs_on_a_fifth_of_all_processors_make_a_computer_busy() {
        let cpus = std::thread::available_parallelism().unwrap().get();
        let spin = || {
            let mut spin = Command::new("/usr/bin/python3");
            spin.args(["-I", "-S", "-c", "while True: pass"]);
            spin.spawn().unwrap()
        };
        let spinning: Vec<_> = (0..=cpus / 5).map(|_| spin()).collect();
        let busy = crowded();
        for mut child in spinning {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        assert_eq!(busy, Some(true));
    }
}
