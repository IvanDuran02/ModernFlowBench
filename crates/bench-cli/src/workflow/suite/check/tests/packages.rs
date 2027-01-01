//! The private copy of the archives between `prepare` and `freeze`.
use super::*;
use crate::{
    prepare::Unusable,
    workflow::packages::{Again, Problem, listed},
};
use modernflowbench_core::suite::fixture::archives;
use modernflowbench_core::suite::prepared::{LIMITS, Limits};

impl Lab {
    /// The private copies of all archives.
    pub fn copies(&self) -> PathBuf {
        self.state().join("packages")
    }
}

/// The refusal names the files and the inventory for a new `prepare`.
fn gone(lab: &Lab, stop: Option<Stop>) {
    let Some(Stop::Packages(Problem::Unknown(names), again)) = stop else {
        panic!("{stop:?}");
    };
    assert_eq!(names, ["rate-1.0.0.crate", "zone-0.2.1.crate"]);
    let environment = stages::environment(lab.state(), &lab.environment).unwrap();
    let expected = Again {
        inventory: environment.inventory_id,
        toolchain: environment.toolchain,
        limits: LIMITS,
    };
    assert_eq!(*again, expected);
}

#[test]
fn a_full_disk_while_packages_are_unpacked_is_no_lost_answer() {
    let short = crate::supervisor::Error::Insufficient(crate::supervisor::Pool::Files, 1);
    assert!(matches!(Stop::from(Error::Storage), Stop::Work));
    assert!(matches!(Stop::from(Error::Capacity(short)), Stop::Room));
    assert!(matches!(Stop::from(Error::Sandbox), Stop::Lost(_)));
    // Another version of this program may refuse what `prepare` has unpacked.
    let (file, why) = ("rate-1.0.0.crate".into(), "is cut off");
    for (error, start, names) in [
        (
            Error::Archive(Unusable { file, why }),
            "This version cannot",
            vec!["rate-1.0.0.crate   is cut off"],
        ),
        (
            Error::Limit("packages"),
            "All registry packages together",
            vec![],
        ),
    ] {
        let stop = Stop::from(error);
        let (code, reason, text) = suite::answer::failed(&stop).unwrap();
        assert_eq!((code, reason), (2, "unsupported"));
        assert!(text.starts_with(start), "{text}");
        let Stop::Archives(problem) = stop else {
            panic!("{stop:?}");
        };
        assert_eq!(listed(&problem, true), names);
        assert!(listed(&problem, false).is_empty());
    }
}

#[test]
fn the_printed_command_makes_the_saved_ids_work_again() {
    let Some(mut lab) = Lab::needing(&[], &archives()) else {
        return;
    };
    lab.case.selection.limits = Limits {
        memory_bytes: 256 << 20,
        scratch_bytes: 128 << 20,
        timeout_seconds: 600,
        ..LIMITS
    };
    lab.environment = lab.case.build();
    let selection = lab.save(&example(), &[1, 2]);
    fs::remove_dir_all(lab.copies()).unwrap();
    let stop = lab.review(&selection, None).err();
    let Some(Stop::Packages(Problem::Unknown(_), again)) = stop else {
        panic!("{stop:?}");
    };
    let old = lab.case.selection.clone();
    let (id, tools) = (&old.inventory, lab.file("../rust").canonicalize().unwrap());
    let line = |tools: &str| {
        format!(
            "bench prepare --inventory {id} --toolchain {tools} --packages DIR --memory-mib 256 --timeout-seconds 600"
        )
    };
    assert_eq!(again.command(false), line("DIR"));
    let command = again.command(true);
    assert_eq!(command, line(tools.to_str().unwrap()));

    // Somebody types exactly that, with the folder of the archives.
    let words: Vec<_> = command.split(' ').skip(2).collect();
    let option = |name: &str| words[words.iter().position(|word| *word == name).unwrap() + 1];
    let memory_bytes = option("--memory-mib").parse::<u64>().unwrap() << 20;
    lab.case.selection = crate::workflow::prepare::Selection {
        inventory: option("--inventory").into(),
        entry: None,
        target: None,
        toolchain: Some(option("--toolchain").into()),
        packages: old.packages,
        limits: Limits {
            memory_bytes,
            scratch_bytes: memory_bytes / 2,
            timeout_seconds: option("--timeout-seconds").parse().unwrap(),
            ..LIMITS
        },
    };
    lab.case.build();
    assert!(lab.review(&selection, Some(&mut |_| true)).is_ok());

    // Nothing that the defaults say already, and no folder that nobody chose.
    let again = Again {
        inventory: id.clone(),
        toolchain: None,
        limits: LIMITS,
    };
    let command = format!("bench prepare --inventory {id} --packages DIR");
    assert_eq!(again.command(true), command);
}

#[test]
fn a_suite_needs_the_private_copy_only_until_it_is_tried() {
    let Some(mut lab) = Lab::needing(&[], &archives()) else {
        return;
    };
    let selection = lab.save(&example(), &[1, 2]);
    let never = |_: &str| -> bool { panic!("asked without the packages") };
    let import = suite::Selection {
        environment: lab.environment.clone(),
        cases: lab.case.dir.0.join("cases.json"),
    };
    fs::remove_dir_all(lab.copies()).unwrap();
    gone(&lab, suite::build(lab.state(), &import).err());
    gone(&lab, lab.review(&selection, Some(&mut never.clone())).err());
    // Whoever changed a tool needs more than the same archives again.
    let cargo = lab.file("../rust/bin/cargo");
    let original = fs::read(&cargo).unwrap();
    fs::write(&cargo, "#!/bin/sh\n# newer\n").unwrap();
    let refused = lab.review(&selection, Some(&mut never.clone())).err();
    assert!(matches!(refused, Some(Stop::Tool(Some(_)))), "{refused:?}");
    fs::write(&cargo, original).unwrap();
    assert!(!lab.copies().exists());

    // The same archives make every saved ID work again.
    let before = lab.environment.clone();
    lab.environment = lab.case.build();
    assert!(suite::build(lab.state(), &import).is_ok());
    let mut seen = String::new();
    let copies = lab.copies();
    let mut ask = |screen: &str| {
        seen = screen.to_owned();
        fs::remove_dir_all(&copies).unwrap();
        true
    };
    let check = lab.review(&selection, Some(&mut ask)).unwrap();
    let line = "\nPackages   The 2 registry packages of the prepared project, read-only.\nRuns ";
    assert!(seen.contains(line), "{seen}");
    let mut driver = Fake {
        pin: Some(check.value.pin.clone()),
        ..Fake::default()
    };
    let driver = Cell::new(Some(&mut driver));
    let shown = validate_with(lab.state(), check, |_, _, attempt| {
        attempt(driver.take().unwrap())
    });
    let shown = shown.unwrap();
    assert_eq!(shown.environment_id, before);
    let (id, _) = lab.freeze(&ids(&shown)).unwrap();
    let suite = stages::suite(lab.state(), &id).unwrap();
    let kept = &suite.preparation().unwrap().packages;
    assert_eq!(*kept, Tree::new(archives()).unwrap());
    assert!(!lab.copies().exists());
    // Another trial needs them again, although nobody has to be asked.
    gone(&lab, lab.review(&selection, None).err());
}
