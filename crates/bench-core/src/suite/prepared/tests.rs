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
    for (path, value) in [
        ("/format", json!("prepared-environment-2")),
        ("/platform", json!("other")),
        ("/unpinned", json!([])),
        ("/limits/tasks", json!(129)),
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
