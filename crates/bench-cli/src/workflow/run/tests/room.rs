//! Too little space is never a changed tool or a damaged run.
use super::*;
use crate::trial::Error::Tools;
use answer::{detail, halted, reason, refused};
use prepare::Error;

const MIB: u64 = 1 << 20;

/// Everything that keeps the tools and packages from an agent, what is said,
/// and whether that goes away without help.
fn short() -> Vec<(Error, Halt, &'static str, bool)> {
    let lack = Lack {
        pool: Pool::RamBytes,
        needs: 7 * MIB,
        free: 6 * MIB,
    };
    let (file, why) = ("rate-1.0.0.crate".into(), "is cut off");
    let refused = Error::Archive(prepare::Unusable { file, why });
    let unpacked = [Error::Sandbox, refused, Error::Limit("packages")].map(|error| {
        (
            error,
            Halt::Supply("the packages cannot be unpacked"),
            "The reason: the packages cannot be unpacked.",
            false,
        )
    });
    let mut all = vec![
        (
            Error::Capacity(Short::Insufficient(lack)),
            Halt::Room(Some(lack)),
            "This needs 7 MiB of free memory, and only 6 MiB are free.",
            true,
        ),
        (
            Error::Space(3 * MIB + 1),
            Halt::Space(Some(3 * MIB + 1)),
            "At least 4 MiB more have to be free on the disk with /var/tmp.",
            true,
        ),
        (
            Error::Space(0),
            Halt::Space(Some(0)),
            "The disk with /var/tmp is full, or a quota is used up.",
            true,
        ),
        (
            Error::Copies("nobody may write there"),
            Halt::Supply("nobody may write there"),
            "The reason: nobody may write there.",
            false,
        ),
        (
            Error::Storage,
            Halt::Supply("the folder for them cannot be read or written"),
            "The reason: the folder for them cannot be read or written.",
            false,
        ),
    ];
    all.extend(unpacked);
    all
}

#[test]
fn a_run_that_cannot_get_its_packages_says_what_is_missing() {
    let Some(bench) = Bench::new() else { return };
    let grants = bench.desk.lab.grants();
    for (error, halt, text, passes) in short() {
        bench.missing.replace(Some(Tools(error)));
        // Each of them needs its own yes, because none of them makes a run.
        let mut visit = Visit::saying(true);
        let stop = bench.go(How::First, &mut visit).err().unwrap();
        assert!(
            matches!(&stop, Stop::Early(early) if *early == halt),
            "{stop:?}"
        );
        assert_eq!(reason(&stop).as_deref(), Some(text));
        let (code, reason, said) = refused(&stop);
        let expected = if passes {
            (3, "incomplete")
        } else {
            (2, "missing_dependency")
        };
        assert_eq!((code, reason), expected, "{said}");
        assert!(missing(&bench.dir()) && visit.model.connected == 0);
    }
    assert_eq!(bench.desk.lab.grants(), grants + short().len());

    let Some(bench) = Bench::new() else { return };
    let mut visit = Visit::saying(true);
    bench.stop_before_grade(1, &visit);
    bench.go(How::First, &mut visit).unwrap();
    for (error, halt, text, passes) in short() {
        bench.missing.replace(Some(Tools(error)));
        let mut visit = Visit::alone();
        let shown = bench.go(How::Again, &mut visit).unwrap();
        assert_eq!(shown.halt.as_ref(), Some(&halt));
        assert_eq!((places(shown.progress), visit.log.len()), ((1, 0), 0));
        assert_eq!(detail(&halt).as_deref(), Some(text));
        let (code, reason, said) = halted(&halt);
        let expected = if passes {
            "incomplete"
        } else {
            "missing_dependency"
        };
        assert_eq!((code, reason), (3, expected), "{said}");
    }
    let shown = bench.go(How::Again, &mut Visit::alone()).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
}

#[test]
fn a_first_run_that_cannot_measure_says_so() {
    let Some(bench) = Bench::new() else { return };
    let unknown = Error::Capacity(Short::Unsupported);
    bench.missing.replace(Some(Tools(unknown)));
    let stop = bench.go(How::First, &mut Visit::saying(true)).err();
    let stop = stop.unwrap();
    assert!(
        matches!(stop, Stop::Suite(suite::Stop::Unmeasured)),
        "{stop:?}"
    );
    let (code, _, said) = refused(&stop);
    assert_eq!(code, 2);
    assert!(said.contains("Cannot measure"), "{said}");
    assert!(missing(&bench.dir()));
}

#[test]
fn nobody_types_a_key_and_then_waits() {
    // Too little for the agent, or for its grade.
    for few in [0, 1] {
        let Some(bench) = Bench::new() else { return };
        let mut looks = vec![MUCH; 2 + few];
        looks.push(LITTLE);
        bench.room(&looks);
        let mut visit = Visit::saying(true);
        let cancel = visit.cancel.clone();
        let stop = move || cancel.store(true, Ordering::Relaxed);
        bench.waited.replace(Some(Box::new(stop)));
        let shown = bench.go(How::First, &mut visit).unwrap();
        assert_eq!(shown.halt, Some(Halt::Cancelled));
        assert_eq!(visit.events(), ["RamBytes"]);
        assert_eq!(visit.model.connected, 0);
    }
}

#[test]
fn a_verifier_without_room_is_neither_a_failed_measurement_nor_damage() {
    let Some(bench) = Bench::new() else { return };
    let mut visit = Visit::saying(true);
    bench.stop_before_grade(1, &visit);
    bench.go(How::First, &mut visit).unwrap();
    for (stop, halt, word) in [
        (
            suite::Stop::Room(None),
            Halt::Room(None),
            "disk space to go on",
        ),
        (suite::Stop::Lost(vec![]), Halt::Verifier, "did not start"),
        (suite::Stop::Unmeasured, Halt::Unmeasured, "Cannot measure"),
    ] {
        bench.unjudged.replace(Some(stop));
        let mut visit = Visit::alone();
        let shown = bench.go(How::Again, &mut visit).unwrap();
        assert_eq!(shown.halt.as_ref(), Some(&halt));
        assert_eq!((places(shown.progress), visit.log.len()), ((1, 0), 0));
        assert_eq!(visit.model.connected, 0, "nobody is asked for a key");
        let (code, reason, said) = halted(&halt);
        assert_eq!((code, reason), (3, "incomplete"));
        assert!(said.contains(word), "{said}");
    }

    // The verifier only starts once there is room for it.
    bench.room(&[MUCH, LITTLE, LITTLE]);
    let mut visit = Visit::alone();
    let shown = bench.go(How::Again, &mut visit).unwrap();
    assert_eq!((shown.halt, shown.code), (None, Some(0)));
    assert_eq!(visit.events()[..2], ["RamBytes", "controls"]);
}
