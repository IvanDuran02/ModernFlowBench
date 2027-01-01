use super::*;
use crate::suite::File;
use serde_json::Value;

fn example() -> Value {
    serde_json::from_str(include_str!("example.json")).unwrap()
}

#[test]
fn a_prepared_record_matches_the_independent_example() {
    let case = example();
    let files = case["source"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, value)| {
            (
                name.clone(),
                File::new(false, value.as_str().unwrap().as_bytes()),
            )
        });
    let tree = Tree::new(files.collect()).unwrap();
    let tool = case["tool"].as_str().unwrap();
    let sha = |s: &str| hash(s.as_bytes()).try_into().unwrap();
    let pin = Tool {
        sha256: sha(tool),
        bytes: tool.len() as u64,
        executable: true,
    };
    let make = |name: &str| {
        Record::new(
            sha("manifest"),
            &tree,
            &[name.into()],
            strict::typed(&case["record"]["recipe"], "recipe").unwrap(),
            [("/tools/bin/cargo".to_owned(), pin.clone())].into(),
            sha("driver"),
        )
    };
    let record = make("Cargo.lock").unwrap();
    // New records get more processes. This one is older and stays valid.
    assert_eq!(record.limits.tasks, 1024);
    let older = Limits {
        tasks: 48,
        ..LIMITS
    };
    let record = record.with_limits(older).unwrap();
    assert_eq!(json!(record), case["record"]);
    assert_eq!(record.digest(), case["digest"]);
    assert_eq!(
        Record::read(&record.bytes(), &record.digest()).unwrap(),
        record
    );
    assert_eq!(make("other.lock"), Err(Refusal::Blob("other.lock".into())));
    assert_eq!(
        Record::read(&record.bytes(), &"0".repeat(64)),
        Err(Refusal::Mismatch)
    );
}

#[test]
fn prepared_inputs_must_be_canonical_and_bounded() {
    let original = example()["record"].clone();
    let refuse = |bytes: &[u8]| assert!(Record::read(bytes, &hash(bytes)).is_err());
    for tasks in [8, 1024] {
        let mut good = original.clone();
        good["limits"]["tasks"] = json!(tasks);
        let good = good.to_string();
        assert!(Record::read(good.as_bytes(), &hash(good.as_bytes())).is_ok());
    }
    for (path, value) in [
        ("/format", json!("prepared-environment-2")),
        ("/platform", json!("other")),
        ("/unpinned", json!([])),
        ("/limits/tasks", json!(1025)),
        ("/limits/tasks", json!(7)),
        ("/limits/memory_bytes", json!(67104768)),
        ("/limits/memory_bytes", json!(68719480832_u64)),
        ("/limits/memory_bytes", json!(536870913)),
        ("/limits/scratch_bytes", json!(1044480)),
        ("/limits/scratch_bytes", json!(536875008)),
        ("/limits/scratch_bytes", json!(1048577)),
        ("/limits/cpu_percent", json!(99)),
        ("/limits/cpu_percent", json!(6401)),
        ("/limits/timeout_seconds", json!(0)),
        ("/limits/timeout_seconds", json!(3601)),
        ("/recipe/root", json!("../")),
        ("/recipe/artifact", json!("/etc/issue")),
        ("/recipe/argv", json!([])),
        ("/recipe/argv", json!(vec!["/tools/bin/cargo"; 129])),
        ("/recipe/argv/1", json!("x".repeat(4097))),
        ("/recipe/argv/1", json!("build\0")),
        ("/recipe/argv/0", json!("/usr/bin/unlisted")),
        ("/tools/~1tools~1bin~1cargo/executable", json!(false)),
        ("/tools/~1tools~1bin~1cargo/bytes", json!(0)),
        ("/driver_digest", json!("x".repeat(64))),
        ("/lockfiles", json!({"../lock":hash(b"lock")})),
    ] {
        let mut bad = original.clone();
        if path == "/limits/memory_bytes" {
            bad["limits"]["scratch_bytes"] = json!(1 << 20);
        }
        *bad.pointer_mut(path).unwrap() = value;
        refuse(bad.to_string().as_bytes());
    }
    for key in ["/etc/program", "/tools/../program"] {
        let mut bad = original.clone();
        bad["tools"][key] = original["tools"]["/tools/bin/cargo"].clone();
        refuse(bad.to_string().as_bytes());
    }
    let text = original.to_string();
    refuse(format!("{text}\n").as_bytes());
    refuse(
        text.replace("\"root\":\"\"", "\"root\":\"\",\"root\":\"\"")
            .as_bytes(),
    );
    refuse(
        text.replace("\"services_digest\":null", "\"other\":0")
            .as_bytes(),
    );
    refuse(text.replace(",\"services_digest\":null", "").as_bytes());
    assert_eq!(
        Record::read(&vec![b' '; MAX_RECORD + 1], ""),
        Err(Refusal::Limit("prepared environment"))
    );
}

#[test]
fn prepared_limits_apply_before_writing_a_record() {
    let record: Record = strict::typed(&example()["record"], "fixture").unwrap();
    let limit = Err(Refusal::Limit("prepared environment"));
    for (memory_bytes, scratch_bytes, tasks, cpu_percent, timeout_seconds) in [
        (64 << 20, 1 << 20, 8, 100, 1),
        (64 << 30, 64 << 30, 128, 6400, 3600),
    ] {
        let mut changed = record.clone();
        changed.limits = Limits {
            memory_bytes,
            scratch_bytes,
            tasks,
            cpu_percent,
            timeout_seconds,
        };
        assert_ne!(record.digest(), changed.digest());
        assert_eq!(
            Record::read(&changed.bytes(), &changed.digest()),
            Ok(changed)
        );
    }
    let mut many = record.clone();
    for i in 0..4096 {
        many.tools.insert(
            format!("/tools/{i}"),
            record.tools["/tools/bin/cargo"].clone(),
        );
    }
    assert_eq!(many.check(), limit);
    let mut many = record.clone();
    for i in 0..1024 {
        many.lockfiles
            .insert(i.to_string(), record.lockfiles["Cargo.lock"].clone());
    }
    assert_eq!(many.check(), limit);
    // Each argument fits, but its JSON escaping puts the document over 1 MiB.
    let mut large = record;
    large.recipe.argv.extend(vec!["\u{1}".repeat(4096); 50]);
    assert_eq!(large.check(), limit);
}

#[test]
fn lock_requires_complete_registry_checksums() {
    use crate::suite::fixture::{archives, cargo_lock};
    let parse = |text: &str| lock::packages(&File::new(false, text.as_bytes()));
    let own =
        "\n[[package]]\nname = \"units\"\nversion = \"0.1.0\"\ndependencies = [\n \"rate\",\n]\n";
    let text = cargo_lock(&archives()) + own;
    let found = parse(&text).unwrap();
    let names: Vec<_> = found.iter().map(lock::Locked::filename).collect();
    assert_eq!(names, ["rate-1.0.0.crate", "zone-0.2.1.crate"]);
    // Known before anybody has read an archive.
    let tree = Tree::new(archives()).unwrap();
    assert_eq!(&*lock::digest(&found), tree.digest());
    for row in found {
        assert_eq!(&*row.sha256, archives()[&row.filename()].digest());
    }
    assert!(parse(&text.replace("version = 4", "version = 3")).is_ok());
    assert!(parse(own).is_err());
    assert_eq!(
        parse(&format!("version = 4\n{own}")).map(|p| p.len()),
        Ok(0)
    );
    let start = text.find("[[package]]").unwrap();
    for changed in [
        text.replace("version = 4", "version = 5"),
        text.replacen("registry+", "git+", 1),
        text.replacen("checksum = ", "unknown = ", 1),
        text.replacen("rate", "../foreign", 1),
        text.replace(archives()["rate-1.0.0.crate"].digest(), "bad"),
        text.replace("name = \"rate\"", "name = \"rate\"\nsource = \"unknown\""),
        text.replace("dependencies = [", "unknown = ["),
        format!("{text}{}", &text[start..]),
        format!("{text}[[patch.unused]]"),
    ] {
        assert!(parse(&changed).is_err(), "{changed}");
    }

    // Names up to 100 bytes, 1,024 packages and 1 MiB.
    let name = |n| text.replacen("rate", &"r".repeat(n), 1);
    assert!(parse(&name(100)).is_ok() && parse(&name(101)).is_err());
    let many = |n| {
        let file = |i| (format!("p{i}-1.0.0.crate"), File::new(false, b"data"));
        cargo_lock(&(0..n).map(file).collect())
    };
    assert_eq!(parse(&many(1024)).map(|p| p.len()), Ok(1024));
    assert!(parse(&many(1025)).is_err());
    let long = |n| "#".repeat(n - text.len() - 1) + "\n" + &text;
    assert!(parse(&long(1 << 20)).is_ok() && parse(&long((1 << 20) + 1)).is_err());
    assert!(lock::packages(&File::link(&text)).is_err());
}
