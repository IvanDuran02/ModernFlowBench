//! The private copy of the archives between `prepare` and `freeze`.
use super::*;
use crate::{prepare::Unusable, workflow::packages::Problem};
use modernflowbench_core::suite::fixture::archives;

impl Lab {
    /// The private copies of all archives.
    pub fn copies(&self) -> PathBuf {
        self.state().join("packages")
    }
}

/// The refusal names the files and the inventory for a new `prepare`.
fn gone(lab: &Lab, stop: Option<Stop>) {
    let Some(Stop::Packages(Problem::Unknown(names), id)) = stop else {
        panic!("{stop:?}");
    };
    assert_eq!(names, ["rate-1.0.0.crate", "zone-0.2.1.crate"]);
    let environment = stages::environment(lab.state(), &lab.environment).unwrap();
    assert_eq!(id, environment.inventory_id);
}

#[test]
fn a_full_disk_while_packages_are_unpacked_is_no_lost_answer() {
    let short = crate::supervisor::Error::Insufficient(crate::supervisor::Pool::Files, 1);
    assert!(matches!(Stop::from(Error::Storage), Stop::Work));
    assert!(matches!(Stop::from(Error::Capacity(short)), Stop::Room));
    assert!(matches!(Stop::from(Error::Sandbox), Stop::Lost(_)));
    // Another version of this program may refuse what `prepare` has unpacked.
    let (file, why) = ("rate-1.0.0.crate".into(), "is cut off");
    for (error, start) in [
        (
            Error::Archive(Unusable { file, why }),
            "This version cannot",
        ),
        (Error::Limit("packages"), "All registry packages together"),
    ] {
        let stop = Stop::from(error);
        let Stop::Unsupported(text) = stop else {
            panic!("{stop:?}");
        };
        assert!(text.starts_with(start), "{text}");
    }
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
