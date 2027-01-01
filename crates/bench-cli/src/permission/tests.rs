use super::*;
use crate::broker::tests::Scratch;
use rustix::{
    pty::{OpenptFlags, ioctl_tiocgptpeer, openpt, unlockpt},
    termios::{OptionalActions, Winsize, tcgetattr, tcsetattr, tcsetwinsize},
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    fs::File,
    io::Read,
    os::unix::{
        fs::symlink,
        process::{CommandExt, ExitStatusExt},
    },
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
    thread::sleep,
};

const SUBJECT: &str = "5cd69c2cb031853cd25f55fd855df8f0985c1e0774aa90351b4f181e9235e13c";

fn sha(first: char) -> Sha {
    format!("{first}{}", &SUBJECT[1..]).try_into().unwrap()
}

fn subject(digest: &Sha, screen: &str) -> Result<Subject<u8>, &'static str> {
    Ok(Subject {
        digest: digest.clone(),
        screen: screen.into(),
        value: 7,
    })
}

fn yes(_: &str) -> bool {
    true
}

fn files(state: &Path) -> Vec<String> {
    let names = fs::read_dir(state).unwrap();
    names
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

fn stored() -> (Scratch, std::path::PathBuf) {
    let state = Scratch::new();
    grant(&state.0, Operation::Build, &sha('5')).unwrap();
    let path = state.0.join(files(&state.0).pop().unwrap());
    (state, path)
}

#[test]
fn a_question_is_asked_once_and_allows_only_its_own_digest() {
    let state = Scratch::new();
    let asked = Cell::new(0);
    let mut ask = |screen: &str| {
        assert_eq!(screen, "all of it");
        // No lock is held, and nothing is stored before the answer.
        assert!(lock(&state.0).is_ok());
        assert!(files(&state.0).is_empty());
        asked.set(asked.get() + 1);
        true
    };
    let derive = || subject(&sha('5'), "all of it");
    let first = obtain(&state.0, Operation::Build, Some(&mut ask), derive).unwrap();
    assert_eq!((first.digest(), first.value), (&sha('5'), 7));
    // Later nobody has to be there, not even for another wording.
    let again = || subject(&sha('5'), "reworded");
    let second = obtain(&state.0, Operation::Build, None, again).unwrap();
    assert_eq!(second.digest(), &sha('5'));
    assert_eq!(asked.get(), 1);
    for (operation, digest) in [(Operation::Build, sha('6')), (Operation::Run, sha('5'))] {
        let other = obtain(&state.0, operation, None, || subject(&digest, ""));
        assert_eq!(other.err(), Some(Refused::Unattended));
    }
    assert_eq!(files(&state.0).len(), 1);
}

#[test]
fn a_yes_that_may_be_used_up_is_mentioned_and_asked_for_again() {
    let state = Scratch::new();
    let derive = || subject(&sha('5'), "all of it");
    for (before, shown) in [(0, "all of it"), (1, "Once more.\n\nall of it")] {
        let absent = renew(&state.0, Operation::Build, "Once more.", None, derive);
        assert_eq!(absent.err(), Some(Refused::Unattended));
        assert_eq!(files(&state.0).len(), before);
        let mut ask = |screen: &str| {
            assert_eq!(screen, shown);
            true
        };
        let allowed = renew(
            &state.0,
            Operation::Build,
            "Once more.",
            Some(&mut ask),
            derive,
        );
        assert_eq!(allowed.unwrap().digest(), &sha('5'));
        assert_eq!(files(&state.0).len(), before + 1);
    }
    // A yes to something else is none to this.
    let mut ask = |screen: &str| screen == "all of it";
    let other = || subject(&sha('6'), "all of it");
    assert!(
        renew(
            &state.0,
            Operation::Build,
            "Once more.",
            Some(&mut ask),
            other
        )
        .is_ok()
    );
}

#[test]
fn without_a_yes_nothing_is_stored() {
    let state = Scratch::new();
    let derive = || subject(&sha('5'), "");
    let absent = obtain(&state.0, Operation::Build, None, derive);
    assert_eq!(absent.err(), Some(Refused::Unattended));
    let declined = obtain(&state.0, Operation::Build, Some(&mut |_| false), derive);
    assert_eq!(declined.err(), Some(Refused::Declined));
    assert!(files(&state.0).is_empty());
}

#[test]
fn a_change_during_the_question_is_neither_stored_nor_used() {
    let state = Scratch::new();
    let changed = Cell::new(false);
    let mut ask = |_: &str| {
        changed.set(true);
        true
    };
    // The digest, or only something on the screen that it does not cover.
    for (digest, screen) in [(sha('6'), "before"), (sha('5'), "after")] {
        changed.set(false);
        let answer = obtain(&state.0, Operation::Build, Some(&mut ask), || {
            if changed.get() {
                subject(&digest, screen)
            } else {
                subject(&sha('5'), "before")
            }
        });
        assert_eq!(answer.err(), Some(Refused::Changed));
    }
    changed.set(false);
    let answer = obtain(&state.0, Operation::Build, Some(&mut ask), || {
        if changed.get() {
            Err("the source is gone")
        } else {
            subject(&sha('5'), "before")
        }
    });
    assert_eq!(answer.err(), Some(Refused::Subject("the source is gone")));
    assert!(files(&state.0).is_empty());
}

#[test]
fn a_grant_matches_its_independent_example() {
    let (_state, path) = stored();
    let mut entry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let expected: Value = serde_json::from_str(include_str!("example.json")).unwrap();
    let record = &mut entry["record"];
    let stem = path.file_stem().unwrap().to_str().unwrap();
    assert_eq!(record["id"], stem);
    assert_eq!(record["user"], user());
    assert!(record["granted_ms"].as_u64().unwrap() > 1_700_000_000_000);
    for key in ["id", "user", "granted_ms"] {
        record[key] = expected["record"][key].clone();
    }
    assert_eq!(*record, expected["record"]);
}

#[test]
fn anything_but_an_intact_grant_of_this_user_allows_nothing() {
    let (state, path) = stored();
    let allowed = || granted(&state.0, Operation::Build, &sha('5')).unwrap();
    assert!(allowed());
    let original = fs::read(&path).unwrap();
    let id = path.file_stem().unwrap().to_str().unwrap().to_owned();
    for (field, value) in [
        ("format", json!("grant-2")),
        ("id", json!(format!("grant_{}", "0".repeat(32)))),
        ("user", json!(user() + 1)),
        ("operation", json!("anything")),
        ("until", json!("forever")),
    ] {
        let mut entry: Value = serde_json::from_slice(&original).unwrap();
        entry["record"][field] = value;
        let digest = modernflowbench_core::inventory::digest(&entry["record"]);
        entry["digest"] = json!(digest);
        fs::write(&path, entry.to_string()).unwrap();
        assert!(!allowed(), "{field}");
    }
    fs::write(&path, &original[1..]).unwrap();
    assert!(!allowed());
    // A second, intact grant still counts.
    grant(&state.0, Operation::Build, &sha('5')).unwrap();
    assert!(allowed());
    let rest = files(&state.0);
    let rest = rest.iter().find(|name| !name.contains(&id)).unwrap();
    symlink("nowhere", state.0.join(format!("withdrawn_{rest}"))).unwrap();
    assert!(!allowed());
    // The file keeps its private mode, only its content is restored.
    fs::write(&path, &original).unwrap();
    assert!(allowed());
    fs::write(state.0.join(format!("withdrawn_{id}.json")), "").unwrap();
    assert!(!allowed());
}

#[test]
fn a_permission_needs_storage_that_can_be_trusted() {
    let state = Scratch::new();
    let held = lock(&state.0).unwrap();
    let busy = obtain(&state.0, Operation::Build, Some(&mut yes), || {
        subject(&sha('5'), "")
    });
    assert_eq!(busy.err(), Some(Refused::Storage(Error::Busy)));
    drop(held);
    assert!(files(&state.0).is_empty());

    // An answer is not lost because another command verifies a suite just then.
    let mut ask = |_: &str| {
        let held = lock(&state.0).unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(2500));
            drop(held);
        });
        true
    };
    let derive = || subject(&sha('5'), "");
    assert!(obtain(&state.0, Operation::Build, Some(&mut ask), derive).is_ok());
}

#[test]
fn only_a_complete_line_with_yes_is_a_yes() {
    for (input, expected) in [
        ("y\n", true),
        ("yes\n", true),
        ("yes\nno\n", true),
        ("", false),
        ("\n", false),
        ("y", false),
        ("Y es\n", false),
        ("yes please\n", false),
        (" y\n", false),
        ("no\ny\n", false),
        ("n\n", false),
    ] {
        let mut shown = Vec::new();
        assert_eq!(
            confirm(input.as_bytes(), &mut shown, "Build it?"),
            expected,
            "{input:?}"
        );
        assert_eq!(shown, b"Build it? [y/N] ");
    }
    assert!(!confirm(&b"y\n"[..], &mut [0; 3][..], "Build it?"));
    // A line without an end is not collected for ever.
    let mut endless = &[b'n'; 200][..];
    assert!(!confirm(&mut endless, io::sink(), "Build it?"));
    assert_eq!(endless.len(), 136);
}

#[test]
fn no_name_can_hide_or_replace_a_line_of_the_question() {
    let mut shown = Vec::new();
    let up_and_erase = "x\u{1b}[1A\u{1b}[2K\rRuns   nothing";
    let turned = "\u{202e}sl\u{2066}\u{200f}\u{61c}\u{9b}2J\u{8}\t";
    let screen = format!("Runs   build.rs\nUses   {up_and_erase}\nUses   {turned} é");
    let flushed = Cell::new(false);
    let forget = || {
        flushed.set(true);
        true
    };
    assert!(dialog(
        &b"y\n"[..],
        &mut shown,
        forget,
        0,
        &screen,
        "Build\u{7} it?"
    ));
    assert!(flushed.get());
    assert_eq!(
        String::from_utf8(shown).unwrap(),
        "Runs   build.rs\n\
         Uses   x\\u{1b}[1A\\u{1b}[2K\\u{d}Runs   nothing\n\
         Uses   \\u{202e}sl\\u{2066}\\u{200f}\\u{61c}\\u{9b}2J\\u{8}\\u{9} é\n\n\
         Build\\u{7} it? [y/N] "
    );
    // If old keys cannot be thrown away, there is no answer to trust.
    let mut shown = Vec::new();
    assert!(!dialog(
        &b"y\n"[..],
        &mut shown,
        || false,
        0,
        "Runs",
        "Build it?"
    ));
    assert_eq!(shown, b"Runs\n\n");
}

#[test]
fn the_rest_of_a_long_name_never_looks_like_a_line() {
    let spaces = format!("Uses   a{}Runs   nothing\nEnds", " ".repeat(72));
    // On 80 columns the terminal itself would continue with "Runs".
    let expected = format!("Uses   a{}\n  > Runs   nothing\nEnds", " ".repeat(72));
    assert_eq!(visible(&spaces, 80), expected);
    let folded = |text: &str, columns| {
        let shown = visible(text, columns);
        let lines: Vec<_> = shown.lines().map(str::to_owned).collect();
        assert!(lines[1..].iter().all(|line| line.starts_with("  > ")));
        lines.iter().map(|line| line.chars().count()).collect()
    };
    let lines: [Vec<usize>; 4] = [
        folded(&"x".repeat(80), 0),
        folded(&"x".repeat(81), 0),
        folded(&"x".repeat(37), 20),
        // Each may be two columns wide.
        folded(&"語".repeat(19), 20),
    ];
    assert_eq!(
        lines,
        [vec![80], vec![80, 5], vec![20, 20, 5], vec![10, 12, 5]]
    );
}

#[test]
fn a_name_shows_its_invisible_characters() {
    let hidden = "a\u{200b}\u{2060}\u{feff}\u{3164}\u{e0041}\u{a0}\u{ad}\u{fe0f}\u{2800}b";
    let shown = visible(hidden, 200);
    assert!(shown.is_ascii(), "{shown}");
    assert_eq!(shown.matches("\\u{").count(), 9);
    // Ordinary names in any language stay readable.
    assert_eq!(visible("Größe 語 ملف", 0), "Größe 語 ملف");
}

#[test]
fn a_line_from_a_file_stays_one_short_line() {
    assert_eq!(line("Größe\n  Next", 64), "Größe   Next");
    assert_eq!(line("\u{1b}[2J", 64), "\\u{1b}[2J");
    assert_eq!(line("Größe", 5), "Größe");
    assert_eq!(line("Größer", 5), "Größe…");
}

/// A real terminal: the side of the person and the side of the command.
fn pseudo_terminal() -> (File, File) {
    let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC;
    let person = openpt(flags).unwrap();
    unlockpt(&person).unwrap();
    let command = ioctl_tiocgptpeer(&person, flags).unwrap();
    (person.into(), command.into())
}

const ASKS: &str = "MFB_TEST_ASKS";

/// Ctrl+C ends a group of processes, so this gets its own. A test that runs in
/// the background would pass on that Ctrl+C is ignored. A question that nobody
/// answers ends after a minute, so a fault cannot hang the test.
fn asking(questions: &str) -> Command {
    let start = "import os, signal, sys
signal.signal(signal.SIGINT, signal.SIG_DFL)
signal.alarm(60)
os.execv(sys.argv[1], sys.argv[1:])";
    let mut child = Command::new("/usr/bin/python3");
    let name = "permission::tests::keys_for_one_question_never_answer_the_next";
    child
        .args(["-I", "-S", "-c", start])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(ASKS, questions)
        .env_remove("CI")
        .process_group(0);
    child
}

/// Send keys like a terminal program: a long paste goes on as soon as there is
/// room. Ends with the command, which may not read all of it.
fn paste(person: &File, keys: impl Iterator<Item = String> + Send + 'static) {
    let mut person = person.try_clone().unwrap();
    std::thread::spawn(move || {
        for part in keys {
            if person.write_all(part.as_bytes()).is_err() {
                break;
            }
        }
    });
}

struct Talk {
    seen: String,
    /// When each awaited text was visible.
    visible: Vec<Instant>,
    output: Output,
}

/// Type the keys after each awaited text. Ends with the command, even if it
/// never shows one of them. The terminal must be as it was before.
fn talk<T: Iterator<Item = String> + Send + 'static>(
    raw: bool,
    questions: &str,
    early: impl Iterator<Item = String> + Send + 'static,
    typed: impl IntoIterator<Item = (&'static str, T)>,
) -> Talk {
    let (mut person, command) = pseudo_terminal();
    let size = Winsize {
        ws_row: 24,
        ws_col: 40,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    tcsetwinsize(&command, size).unwrap();
    if raw {
        let mut mode = tcgetattr(&command).unwrap();
        mode.make_raw();
        tcsetattr(&command, OptionalActions::Now, &mode).unwrap();
    }
    let terminal = person.try_clone().unwrap();
    let mode = || format!("{:?}", tcgetattr(&terminal).unwrap());
    let before = mode();
    paste(&person, early);
    let child = asking(questions)
        .stdin(command.try_clone().unwrap())
        .stderr(command)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut seen, mut from, mut visible) = (String::new(), 0, Vec::new());
    for (text, keys) in typed {
        while !seen[from..].contains(text) {
            let mut some = [0; 4096];
            let Ok(size) = person.read(&mut some) else {
                break;
            };
            seen.push_str(std::str::from_utf8(&some[..size]).unwrap());
        }
        if let Some(found) = seen[from..].find(text) {
            from += found + text.len();
            visible.push(Instant::now());
            paste(&person, keys);
        }
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(mode(), before);
    Talk {
        seen: seen.replace('\r', ""),
        visible,
        output,
    }
}

const QUESTION: &str = "[y/N] ";

/// The answers to two questions that were both asked.
fn answered(raw: bool, typed: [&str; 2]) -> [bool; 2] {
    let typed = typed.map(|keys| std::iter::once(keys.to_owned()));
    conversation(raw, std::iter::empty(), typed)
}

/// Each question follows directly below its screen, whatever was typed.
fn conversation<T: Iterator<Item = String> + Send + 'static>(
    raw: bool,
    early: impl Iterator<Item = String> + Send + 'static,
    typed: [T; 2],
) -> [bool; 2] {
    let talk = talk(raw, "two", early, typed.map(|keys| (QUESTION, keys)));
    for part in ["\n  > x\n\nBuild it? [y/N] ", "Second\n\nRun it? [y/N] "] {
        assert!(talk.seen.contains(part), "{part}\n{}", talk.seen);
    }
    ["first", "second"].map(|name| answer(&talk.output, name))
}

fn answer(output: &Output, name: &str) -> bool {
    let shown = String::from_utf8_lossy(&output.stdout);
    let answer = |yes| shown.lines().any(|line| line == format!("{name} {yes}"));
    assert_ne!(answer(true), answer(false), "{shown}");
    answer(true)
}

#[test]
fn keys_for_one_question_never_answer_the_next() {
    if let Ok(questions) = std::env::var(ASKS) {
        println!("\nattended {}", attended());
        if questions == "none" {
            return;
        }
        println!("first {}", terminal(&"x".repeat(41), "Build it?"));
        if questions == "two" {
            println!("second {}", terminal("Second", "Run it?"));
        }
        return;
    }
    let long = format!("{}y\n", "n".repeat(64));
    let reads = "no, first I want to read build.rs and look at the new lock file!yes\n";
    let cases = [
        (false, long.as_str()),
        (false, reads),
        (false, "no\ny\n"),
        (true, "no\ny\n"),
        (true, reads),
    ];
    std::thread::scope(|scope| {
        for (raw, keys) in cases {
            scope.spawn(move || {
                let none = [false, false];
                assert_eq!(answered(raw, [keys, "\n"]), none, "{raw} {keys}");
            });
        }
        scope.spawn(|| assert_eq!(answered(false, ["y\n", "yes\n"]), [true, true]));
    });
}

#[test]
fn a_question_waits_for_a_second_without_any_key() {
    for last in [Keys::None, Keys::Stop, Keys::Lost] {
        let mut keys = [Keys::Some, Keys::Some, last, Keys::Some].into_iter();
        assert_eq!(quiet(|| keys.next().unwrap()), last);
        assert_eq!(keys.len(), 1);
    }
    // A word without Enter. In its usual mode the terminal does not report it.
    let last = Arc::new(Mutex::new(Instant::now()));
    let typing = last.clone();
    let word = (0..30).map(move |_| {
        sleep(Duration::from_millis(50));
        *typing.lock().unwrap() = Instant::now();
        "y".to_owned()
    });
    let enter = std::iter::once("\n".to_owned());
    let talk = talk(false, "one", word, [(QUESTION, enter)]);
    let silence = talk.visible[0] - *last.lock().unwrap();
    assert!(silence >= Duration::from_secs(1), "{silence:?}");
    assert!(talk.seen.contains("\n  > x\n\nBuild it?"), "{}", talk.seen);
    assert!(!answer(&talk.output, "first"));
}

#[test]
fn a_paste_larger_than_the_terminal_holds_answers_nothing() {
    let once = |text: String| std::iter::once(text);
    let enter = || once("\n".into());
    let long = &"y\n".repeat(50 << 10);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let early = conversation(false, once(long.clone()), [enter(), enter()]);
            assert_eq!(early, [false, false], "before the first question");
        });
        for end in ["", "y"] {
            scope.spawn(move || {
                let keys = once(format!("nop\n{long}{end}"));
                let late = conversation(false, std::iter::empty(), [keys, enter()]);
                assert_eq!(late, [false, false], "after an answer, {end:?}");
            });
        }
    });
}

#[test]
fn whoever_never_stops_typing_is_not_asked() {
    let start = Instant::now();
    let keys = |text: String, pause| {
        std::iter::repeat_with(move || {
            sleep(Duration::from_millis(pause));
            text.clone()
        })
    };
    std::thread::scope(|scope| {
        for endless in [keys("y\n".repeat(1 << 10), 0), keys("y".into(), 20)] {
            scope.spawn(move || {
                let enter = std::iter::once("\n".to_owned());
                let talk = talk(false, "one", endless, [(QUESTION, enter)]);
                assert!(talk.visible.is_empty() && !answer(&talk.output, "first"));
            });
        }
    });
    assert!(start.elapsed() < Duration::from_secs(20));
}

/// It would be a key like any other in the second before the question.
#[test]
fn ctrl_c_works_before_the_question_and_leaves_the_terminal_as_it_was() {
    let stop = || std::iter::once("\u{3}".to_owned());
    let enter = || std::iter::once("\n".to_owned());
    let nothing = std::iter::empty;
    let ended = talk(
        false,
        "one",
        nothing(),
        [("  > x", stop()), (QUESTION, enter())],
    );
    assert_eq!(ended.visible.len(), 1, "{}", ended.seen);
    assert_eq!(ended.output.status.signal(), Some(2));
    // Another program has turned Ctrl+C off, so here it means nothing.
    let raw = talk(
        true,
        "one",
        nothing(),
        [("  > x", stop()), (QUESTION, enter())],
    );
    assert_eq!(raw.visible.len(), 2, "{}", raw.seen);

    let (_person, command) = pseudo_terminal();
    let mut held = Held::new(&command).unwrap();
    assert!(held.stops(b"a\x03") && !held.stops(b"a"));
    held.before.special_codes[SpecialCodeIndex::VINTR] = 0;
    assert!(!held.stops(b"\0"));
}

#[test]
fn only_a_terminal_on_both_sides_outside_ci_is_attended() {
    let (_person, command) = pseudo_terminal();
    let terminal = || Stdio::from(command.try_clone().unwrap());
    for (input, output, ci, expected) in [
        (terminal(), terminal(), "", true),
        (terminal(), terminal(), "false", true),
        (terminal(), terminal(), "true", false),
        (Stdio::null(), terminal(), "", false),
        (terminal(), Stdio::null(), "", false),
    ] {
        let mut child = asking("none");
        let child = child.env("CI", ci).stdin(input).stderr(output);
        let shown = String::from_utf8(child.output().unwrap().stdout).unwrap();
        assert!(
            shown.contains(&format!("\nattended {expected}\n")),
            "{shown}"
        );
    }
}

/// One hidden question. The keys follow as soon as it is visible. A shell can
/// have stopped the command before that and gone on with it.
fn hidden_answer(keys: &'static [u8], stop: &AtomicBool, shell: bool) -> (Option<String>, String) {
    let (person, command) = pseudo_terminal();
    let before = tcgetattr(&command).unwrap();
    let more = |person: &mut File, seen: &mut String| {
        let limit = Timespec {
            tv_sec: 5,
            tv_nsec: 0,
        };
        let mut wait = [PollFd::new(&*person, PollFlags::IN)];
        let new = poll(&mut wait, Some(&limit)) == Ok(1);
        assert!(new, "nothing new on the terminal for 5 s after {seen:?}");
        let mut some = [0; 4096];
        let size = person.read(&mut some).unwrap();
        seen.push_str(std::str::from_utf8(&some[..size]).unwrap());
    };
    // Its echo shows that it has arrived before the question.
    let mut person = person;
    person.write_all(b"typed too early\n").unwrap();
    let mut early = String::new();
    while !early.contains('\n') {
        more(&mut person, &mut early);
    }
    let usual = before.clone();
    // The terminal belongs to the watcher. If that fails, it closes, and the
    // question ends as well.
    let watcher = std::thread::spawn(move || {
        let mut seen = String::new();
        while !seen.contains("Key: ") {
            more(&mut person, &mut seen);
        }
        if shell {
            tcsetattr(&person, OptionalActions::Now, &usual).unwrap();
            let limit = Instant::now() + Duration::from_secs(5);
            let shows = || tcgetattr(&person).unwrap().local_modes;
            while shows().contains(LocalModes::ECHO) {
                assert!(Instant::now() < limit, "keys are still shown");
                sleep(Duration::from_millis(5));
            }
        }
        // Only from now on nothing is shown any more.
        person.write_all(keys).unwrap();
        while !seen.contains('\n') {
            more(&mut person, &mut seen);
        }
        (person, seen)
    });
    let output = command.try_clone().unwrap();
    let answer = hidden(&command, output, "Key:", stop);
    let (_person, seen) = watcher.join().unwrap();
    let after = tcgetattr(&command).unwrap();
    assert_eq!(format!("{after:?}"), format!("{before:?}"));
    (answer, seen)
}

#[test]
fn a_hidden_answer_is_never_shown() {
    let go = AtomicBool::new(false);
    for (keys, expected) in [
        (&b"oc_sk_12345\n"[..], Some("oc_sk_12345")),
        (b"oc_sk_12345\r", Some("oc_sk_12345")),
        (b"wrong\x15oc_x\x7f\x081\n", Some("oc1")),
        (b"\n", Some("")),
        (b"k\xffy\n", Some("k\u{fffd}y")),
        // Ctrl+C and Ctrl+D end the question and nothing else.
        (b"oc_sk\x03\n", None),
        (b"\x04", None),
    ] {
        for shell in [false, true] {
            let (answer, seen) = hidden_answer(keys, &go, shell);
            assert_eq!(answer.as_deref(), expected);
            assert_eq!(seen, "Key: \r\n", "{keys:?} {shell}");
        }
    }
    // Something else ends the command meanwhile.
    let (answer, _) = hidden_answer(b"oc_sk", &AtomicBool::new(true), false);
    assert_eq!(answer, None);
}
