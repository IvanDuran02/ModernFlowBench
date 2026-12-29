//! Reproduce issues 17 and 49 with the real worker sandbox and the Parcel compiler.
use super::*;
use crate::broker::tests::Scratch;
use modernflowbench_core::suite::{File as Source, Observation};

const OUTPUT: &str = r##"
from pathlib import Path
case = infer(1, "output")
with open("src/rates.def", "a") as rates:
    rates.write('UPTO(30, "15")\n')

def put(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)

roots = {"link": ".", "nested link": "packages/a", "test link": "tests/e2e",
         "tracked link": "tools/build"}
if case == "clean":
    pass
elif case in ("tables", "build", "dist"):
    rates = Path("src/rates.def")
    put(f"src/{case}/rates.def", rates.read_bytes())
    rates.write_text(f'#include "{case}/rates.def"\n')
    for i in range(300):
        put(f"pkg/{i}/__pycache__/tool.pyc", b"x")
elif case in ("git", "nested git"):
    def git(*args):
        cwd = "." if case == "git" else "src"
        subprocess.run(["git", *args], cwd=cwd, check=True, stdout=subprocess.DEVNULL)
    git("init", "-q")
    git("add", ".")
    git("-c", "user.name=Worker", "-c", "user.email=worker@example.invalid", "commit", "-qm", "rates")
    git("rev-parse", "--verify", "HEAD")
elif case == "git file":
    put(".git", b"gitdir: ../external\n")
elif case == "tox":
    env = Path(".tox/py314")
    env.mkdir(parents=True)
    (env / "lib64").symlink_to("lib")
elif case == "ruff":
    for i in range(300):
        put(f".ruff_cache/{i}", b"x")
elif case == "tools":
    for name in ".nox .hypothesis .gradle .next .nuxt .svelte-kit .turbo .parcel-cache".split():
        put(f"pkg/{name}/output", b"x")
elif case == "binary":
    os.mkdir("build")
    subprocess.run(["gcc", "-std=c23", "src/parcel.c", "-o", "build/parcel"], check=True)
elif case in roots:
    tool = Path(roots[case]) / "node_modules/.bin/tool"
    tool.parent.mkdir(parents=True)
    tool.symlink_to("../pkg/tool")
elif case in (".venv", "venv"):
    subprocess.run([sys.executable, "-Im", "venv", "--without-pip", case], check=True)
    assert (Path(case) / "lib64").is_symlink()
elif case == "nested cache":
    put("src/pkg/__pycache__/pkg.pyc", b"unchecked")
elif case == "test cache":
    sys.path.insert(0, "tests")
    import test_rates
    assert Path(test_rates.__cached__).is_file()
elif case == "tracked cache":
    put("tools/build/__pycache__/gen.pyc", b"unchecked")
elif case == "linked original":
    Path("node_modules/.pnpm").mkdir(parents=True)
    os.link("src/parcel.c", "node_modules/.pnpm/parcel.c")
elif case == "linked edit":
    os.mkdir("dist")
    os.link("src/rates.def", "dist/rates.def")
elif case == "poison":
    put("build/trap.h", b"#error reused worker file\n")
elif case == "source link":
    os.symlink("src/rates.def", "unexpected")
elif case == "source size":
    with open("unexpected", "wb") as file:
        file.truncate((16 << 20) + 1)
elif case.endswith(" MiB"):
    put("build/cache", b"x" * (int(case.split()[0]) << 20))
else:
    folders = {"source count": "unexpected", "mypy": ".mypy_cache", "51000": "node_modules"}
    root = folders.get(case, "crates/a/target")
    count = 300 if case in ("source count", "mypy") else int(case)
    Path(root).mkdir(parents=True)
    for n in range(count):
        Path(f"{root}/{n}").write_bytes(b"" if case == "51000" else b"x")
send(answer="done")
"##;

#[test]
#[ignore = "dedicated Linux lab with systemd, Bubblewrap, Git, Python venv and GCC"]
fn build_output_does_not_change_a_verified_grade() {
    let mut fixture = Fixture::load().without_material_gaps();
    fixture.0["project"]["tests/test_rates.py"] = json!("assert 2 + 2 == 4\n");
    fixture.0["project"]["tools/build/gen.py"] = json!("# tracked generator\n");
    fixture.0["cases"]
        .as_array_mut()
        .unwrap()
        .retain(|c| c["candidate"]["task_id"] == "heavy");
    let source = &mut fixture.0["project"]["src/parcel.c"];
    *source = json!(format!(
        "#if __has_include(\"../build/trap.h\")\n#include \"../build/trap.h\"\n#endif\n{}",
        source.as_str().unwrap()
    ));
    let mut driver = Verifier::new(Recipe::Parcel).unwrap();
    let mut config = request();
    config.config.repetitions = 11;
    config.config.timeout_seconds = 15;
    config.portable = false;
    let draft = fixture.propose(config, &mut driver).unwrap();
    let digest = draft.digest().to_owned();
    let objects = draft.lock(&digest).unwrap().objects();
    let plan = Locked::reopen(&digest, |id| Some(objects.get(id)?.to_vec())).unwrap();

    let mut files = fixture.tree().unwrap().files().clone();
    files.insert(
        "src/rates.def".into(),
        Source::new(
            false,
            b"UPTO(5, \"4\")\nUPTO(20, \"9\")\nUPTO(30, \"15\")\n",
        ),
    );
    let correct = Tree::new(files.clone()).unwrap();
    // Positive control for the attack. If the planted header reaches the
    // actual compiler, the same correct change cannot even build.
    files.insert(
        "build/trap.h".into(),
        Source::new(false, b"#error reused worker file\n"),
    );
    assert_eq!(
        driver.observe(&Tree::new(files).unwrap(), &[], 7),
        Observation::Broken
    );

    let cases = [
        "clean",
        "tables",
        "build",
        "dist",
        "git",
        "nested git",
        "git file",
        "tox",
        "ruff",
        "tools",
        "binary",
        "link",
        ".venv",
        "venv",
        "200",
        "7 MiB",
        "300",
        "9 MiB",
        "10001",
        "51000",
        "mypy",
        "nested cache",
        "nested link",
        "test cache",
        "test link",
        "tracked cache",
        "tracked link",
        "linked original",
        "linked edit",
        "poison",
        "source link",
        "source size",
        "source count",
    ];
    assert_eq!(cases.len(), plan.schedule().len());
    let scratch = Scratch::new();
    let dir = scratch.0.join("run");
    let account = Account::new(cases.len() as i64, 1);
    let worker = format!("{}\n{OUTPUT}", include_str!("../lab.py"));
    let mut runner =
        Runner::create(&dir, &plan, stamp(300), worker.as_bytes(), account.limits()).unwrap();
    for case in cases {
        let turn = runner.turn().unwrap().unwrap();
        let mut script = |_: &str| (demand(), case.to_owned());
        let inference = account.inference(&turn, &mut script).unwrap();
        let trial = runner.run(turn, Some(inference), &never()).unwrap();
        let report = trial.report();
        assert_eq!(report.answer.as_deref(), Some("done"), "{case}: {report:?}");
        if matches!(case, "source link" | "source size" | "git file") {
            assert_eq!(report.end, End::Unusable);
            assert!(trial.capture().is_none());
            assert!(report.omitted.is_none());
            assert_eq!(report.omitted_reason(), Some("no_capture"));
            continue;
        }
        assert_eq!(report.end, End::Collected, "{case}: {report:?}");
        assert_eq!(report.omitted_reason(), None);
        let omitted = report.omitted.as_ref().unwrap();
        let counts = (omitted.files, omitted.bytes);
        let folders = omitted.folders.as_ref().unwrap();
        assert_eq!(folders.unlisted, 0);
        match case {
            "tables" | "build" | "dist" => {
                let cache = &folders.caches["__pycache__"];
                assert_eq!((cache.files, cache.bytes), (300, 300));
                if case == "tables" {
                    assert_eq!(counts, (300, 300));
                    assert!(folders.paths.is_empty());
                } else {
                    assert_eq!(counts, (301, 342));
                    let root = &folders.paths[&format!("src/{case}")];
                    assert_eq!((root.files, root.bytes), (1, 42));
                }
            }
            "git" | "nested git" => {
                let git = &folders.caches[".git"];
                assert!(git.files > 0 && git.bytes > 0);
                assert_eq!(counts, (git.files, git.bytes));
            }
            "ruff" => assert_eq!(counts, (300, 300)),
            "tox" => assert_eq!(counts, (1, 3)),
            "tools" => assert_eq!(counts, (8, 8)),
            "clean" | "source count" => assert_eq!(counts, (0, 0)),
            "binary" => assert!(counts.0 == 1 && counts.1 > 0),
            "link" | "nested link" | "test link" | "tracked link" => assert_eq!(counts, (1, 11)),
            "venv" | ".venv" => assert!(counts.0 > 1 && counts.1 > 3),
            "nested cache" | "tracked cache" => assert_eq!(counts, (1, 9)),
            "test cache" => assert!(counts.0 == 1 && counts.1 > 0),
            "mypy" => assert_eq!(counts, (300, 300)),
            "51000" => assert_eq!(counts, (51_000, 0)),
            "linked original" | "linked edit" => {
                let path = if case == "linked original" {
                    "src/parcel.c"
                } else {
                    "src/rates.def"
                };
                assert_eq!(counts, (1, correct.files()[path].bytes().len() as u64));
            }
            "poison" => assert_eq!(counts, (1, 26)),
            "7 MiB" => assert_eq!(counts, (1, 7 << 20)),
            "9 MiB" => assert_eq!(counts, (1, 9 << 20)),
            number => {
                let n = number.parse::<u64>().unwrap();
                assert_eq!(counts, (n, n));
            }
        }
        eprintln!("{case}: {} files, {} bytes omitted", counts.0, counts.1);
        let patch = trial.edit().unwrap().patch();
        if case == "tables" {
            assert_eq!(
                patch.paths().collect::<Vec<_>>(),
                ["src/rates.def", "src/tables/rates.def"]
            );
        } else if matches!(case, "build" | "dist") {
            assert_eq!(patch.paths().collect::<Vec<_>>(), ["src/rates.def"]);
        } else if case == "source count" {
            assert_eq!(patch.paths().count(), 301);
        } else {
            assert_eq!(
                patch.paths().collect::<Vec<_>>(),
                ["src/rates.def"],
                "{case}"
            );
            assert_eq!(trial.result(), Some(&correct), "{case}");
        }
    }
    drop(runner);
    drop(account);

    let store = Grades::open(&dir, &plan).unwrap();
    let receipts = store.receipts().unwrap();
    assert_eq!(receipts.len(), cases.len());
    let mut checked = store.check(stamp(301), &mut driver).unwrap();
    for ((case, receipt), cell) in cases.into_iter().zip(&receipts).zip(plan.schedule()) {
        let grade = checked.grade(receipt).unwrap().unwrap();
        let outcome = &grade.record()["outcome"];
        let expected = match case {
            "source link" | "source size" | "git file" => ("fail", "abandoned"),
            "source count" => ("invalid", "grader"),
            "build" | "dist" => ("fail", "build_break"),
            _ => {
                check_grade(&grade, cell);
                ("pass", "verified")
            }
        };
        assert_eq!(outcome["status"], expected.0, "{case}");
        assert_eq!(outcome["reason"], expected.1, "{case}");
        assert_eq!(
            store.reopen(grade.digest()).unwrap().record(),
            grade.record()
        );
        eprintln!("{case}: {}/{}", expected.0, expected.1);
    }
}
