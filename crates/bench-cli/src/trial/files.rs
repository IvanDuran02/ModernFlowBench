//! Descriptor walk for final capture and read-only live samples.
pub(super) mod sampling;
use modernflowbench_core::suite::{self, Locked, MAX_FILE, Omitted, Tree};
use rustix::fs::{Dir, Mode, OFlags, ResolveFlags, openat2};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::CString,
    fs::{self, File, Metadata, Permissions},
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, PermissionsExt},
    },
    path::PathBuf,
};

/// Files and folders that a worker can add. Empty folders are no part of an
/// edit, but there can be more of them than files.
const MAX_ENTRIES: usize = 50_000;
/// Paths of a tree cannot be deeper.
const MAX_DEPTH: usize = 65;

/// Why there is no edit. The text is for people.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Problem {
    /// The worker left something that is not allowed.
    Rule(String),
    /// This computer could not read it. The worker is not to blame.
    Host(String),
}
use Problem::{Host, Rule};

/// A path that leads to an open file or folder, whatever its name is now.
pub(super) fn path(file: &File) -> PathBuf {
    format!("/proc/self/fd/{}", file.as_raw_fd()).into()
}

/// How many files and folders a tree becomes on disk.
pub(super) fn entries(tree: &Tree) -> usize {
    let mut folders = BTreeSet::new();
    for mut path in tree.files().keys().map(String::as_str) {
        while let Some((folder, _)) = path.rsplit_once('/') {
            if !folders.insert(folder) {
                break;
            }
            path = folder;
        }
    }
    folders.len() + tree.files().len()
}

struct Folder {
    stamp: Option<sampling::Stamp>,
    handle: File,
    /// Path from the root, empty or with a final `/`.
    path: String,
    names: Vec<CString>,
    generated: bool,
}

/// Inspect an entire sandbox in tests, including files outside the project.
#[cfg(test)]
pub(super) fn read(root: &File, start: &Tree) -> Result<Tree, Problem> {
    let (files, _) = capture(root, start, None)?;
    Tree::new(files).map_err(|refusal| Rule(format!("{refusal:?}")))
}

pub(super) type Source = BTreeMap<String, suite::File>;

// Stop before the first unsafe component, even when it is a directory.
fn invalid_name(place: &str) -> Problem {
    let parent = place
        .rmatch_indices('/')
        .map(|(i, _)| &place[..i])
        .find(|path| suite::valid_path(path));
    let reason = "a source name is not UTF-8";
    Rule(match parent {
        Some(dir) => format!("{dir}: {reason}"),
        None => reason.to_owned(),
    })
}

/// Read the source and account for output separately. Both walks are
/// bounded and use the same descriptor checks, even inside a cache.
pub(super) fn capture(
    root: &File,
    start: &Tree,
    plan: Option<&Locked>,
) -> Result<(Source, Omitted), Problem> {
    walk(
        root,
        start,
        plan,
        plan.and_then(Locked::generated_dirs),
        None,
    )
}

fn walk(
    root: &File,
    start: &Tree,
    plan: Option<&Locked>,
    policy: Option<&suite::GeneratedDirs>,
    mut sample: Option<&mut sampling::Scan<'_>>,
) -> Result<(Source, Omitted), Problem> {
    let live = sample.is_some();
    let owner = rustix::process::geteuid().as_raw();
    let mut free = if live {
        2 * MAX_ENTRIES
    } else {
        entries(start) + MAX_ENTRIES
    };
    let mut output_free = Omitted::MAX_ENTRIES;
    let (mut files, mut bytes) = (BTreeMap::new(), 0);
    let mut roots = suite::OutputRoots::default();
    let mut omitted = Omitted::for_policy(policy);
    let mut before = (0, 0);
    let mut open = |handle: File, path: String, generated, stamp| {
        let remaining = if generated {
            &mut output_free
        } else {
            &mut free
        };
        let names = names(&handle, &path, remaining)?;
        let folder = Folder {
            stamp,
            handle,
            path,
            names,
            generated,
        };
        Ok::<_, Problem>(folder)
    };
    let stamp = if live {
        Some(sampling::Stamp::new(
            &root.metadata().map_err(|e| Host(e.to_string()))?,
        ))
    } else {
        None
    };
    let top = if live {
        sampling::open(root)
    } else {
        root.metadata().and_then(|meta| readable(root, &meta))
    };
    let top = top.map_err(|error| Host(error.to_string()))?;
    let mut folders = vec![open(top, String::new(), false, stamp)?];
    while let Some(folder) = folders.last_mut() {
        if let Some(reader) = sample.as_deref_mut() {
            reader.check()?
        }
        let Some(name) = folder.names.pop() else {
            if let Some(stamp) = &folder.stamp {
                stamp.verify(&folder.handle)?;
            }
            let done = folders.pop().expect("current folder");
            if done.generated && folders.last().is_some_and(|p| !p.generated) {
                roots.finish_root(&mut omitted, done.path.trim_end_matches('/'), before);
                before = (omitted.files, omitted.bytes);
            }
            continue;
        };
        let text = match name.to_str() {
            Ok(text) => text,
            // Only used for diagnostics. Lookup always uses the exact bytes.
            Err(_) if folder.generated => "<non-UTF-8>",
            // A directory with an undecodable name may contain only output.
            // NUL cannot alias a real name. Neither a source file nor a
            // diagnostic path with this component can pass path validation.
            Err(_) if !folder.generated && omitted.folders.is_some() => "\0",
            Err(_) => return Err(invalid_name(&folder.path)),
        };
        let place = format!("{}{text}", folder.path);
        let failed = |error: io::Error| Host(format!("{place}: {error}"));
        // Look at it without opening it. A FIFO would wait for ever.
        let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let inside = ResolveFlags::BENEATH | ResolveFlags::NO_XDEV;
        let handle = openat2(&folder.handle, &*name, flags, Mode::empty(), inside);
        let handle = File::from(handle.map_err(|error| failed(error.into()))?);
        let meta = handle.metadata().map_err(failed)?;
        if meta.uid() != owner {
            return Err(Rule(format!("{place}: belongs to another user")));
        }
        let (kind, mode) = (meta.file_type(), meta.mode());
        if folder.generated && !kind.is_dir() {
            // Do not open output, follow a link or wait on a FIFO.
            omitted
                .add(meta.len())
                .map_err(|_| Rule("too many omitted bytes".into()))?;
            continue;
        }
        let generated = folder.generated;
        if kind.is_dir() {
            if folders.len() >= MAX_DEPTH {
                return Err(Rule(format!("{place}: nested too deeply")));
            }
            let generated = generated || policy.is_some_and(|dirs| dirs.matches(&place));
            if live && generated {
                continue;
            }
            let file = if live {
                sampling::open(&handle)
            } else {
                readable(&handle, &meta)
            }
            .map_err(failed)?;
            let stamp = live.then(|| sampling::Stamp::new(&meta));
            folders.push(open(file, format!("{place}/"), generated, stamp)?);
            continue;
        }
        if place.contains('\0') {
            return Err(invalid_name(&place));
        }
        // A sparse file can claim to be larger than any memory.
        if meta.len() > MAX_FILE as u64 {
            return Err(Rule(format!(
                "{place}: split files above 16 MiB or move build output to scratch space."
            )));
        }
        bytes += meta.len();
        if let Some(reader) = sample.as_deref_mut() {
            reader.file(place, &handle, &meta, bytes)?;
            continue;
        }
        if let Some(reason) = Tree::size_limit(files.len() + 1, bytes) {
            return Err(Rule(format!(
                "{place}: {reason} Move build output to scratch space."
            )));
        }
        if !kind.is_file() {
            // Never pass a link to readable. A cache may hold another
            // hard link to this entry, so read the text at each source name.
            if !kind.is_symlink() {
                return Err(Rule(format!("{place}: neither a file nor a folder")));
            }
            let target = rustix::fs::readlinkat(handle, "", Vec::new())
                .map_err(|error| failed(error.into()))?;
            let target = target
                .to_str()
                .map_err(|_| Rule(format!("{place}: link target is not UTF-8")))?;
            if !start.is_link(&place) && !plan.is_some_and(|p| p.is_managed(&place)) {
                return Err(Rule(format!("{place}: new project links are not allowed")));
            }
            files.insert(place, suite::File::link(target));
            continue;
        }
        let file = readable(&handle, &meta).map_err(failed)?;
        let mut contents = Vec::new();
        let read = file.take(MAX_FILE as u64).read_to_end(&mut contents);
        read.map_err(failed)?;
        files.insert(place, suite::File::new(mode & 0o100 != 0, &contents));
    }
    // Only the plan can tell whether a dangling link is managed evidence.
    // Run::record_files validates these entries before storing the edit.
    Ok((files, roots.finish(omitted)))
}

/// Open what a handle leads to, even if the worker has taken away its own
/// permission. A file can have two names, so everything else has to stay.
fn readable(handle: &File, meta: &Metadata) -> io::Result<File> {
    let needed = if meta.is_dir() { 0o500 } else { 0o400 };
    let mode = meta.mode() & 0o7777;
    if mode & needed != needed {
        fs::set_permissions(path(handle), Permissions::from_mode(mode | needed))?;
    }
    File::open(path(handle))
}

fn names(folder: &File, place: &str, free: &mut usize) -> Result<Vec<CString>, Problem> {
    let mut found = Vec::new();
    let failed = |error| Host(format!("{place}: {error}"));
    for entry in Dir::read_from(folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        if [c".", c".."].contains(&entry.file_name()) {
            continue;
        }
        let left = free.checked_sub(1);
        *free = left.ok_or_else(|| Rule(format!("{place}: too many files and folders")))?;
        found.push(entry.file_name().to_owned());
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{broker::tests::Scratch, suite::write};
    use rustix::fs::{CWD, FileType, mknodat};
    use std::os::unix::{ffi::OsStrExt, fs::symlink};
    use suite::{MAX_BYTES, MAX_FILES};

    #[test]
    fn only_generated_directories_are_counted_without_opening_files() {
        let plan = suite::fixture::locked();
        let scratch = Scratch::new();
        let root = File::open(&scratch.0).unwrap();
        let collect = || capture(&root, &Tree::default(), Some(&plan));
        let output = scratch.0.join("pkg/node_modules/.bin");
        fs::create_dir_all(&output).unwrap();
        symlink("/etc/passwd", output.join("tool")).unwrap();
        symlink("loop", output.join("loop")).unwrap();
        mknodat(CWD, output.join("fifo"), FileType::Fifo, Mode::RUSR, 0).unwrap();
        let weird = std::ffi::OsStr::from_bytes(b"\xff");
        fs::write(output.join(weird), b"ab").unwrap();
        let sparse = File::create(output.join("large")).unwrap();
        sparse.set_len(1 << 40).unwrap();
        let left = ["build", ".gitignore", "pkg/node_modules.bak/change"];
        fs::create_dir(scratch.0.join("pkg/node_modules.bak")).unwrap();
        for name in left {
            fs::write(scratch.0.join(name), "*").unwrap();
        }
        let (source, omitted) = collect().unwrap();
        assert_eq!(source.len(), left.len());
        assert!(left.iter().all(|name| source.contains_key(*name)));
        assert_eq!((omitted.files, omitted.bytes), (5, (1 << 40) + 11 + 4 + 2));
        // An old plan never skipped the link, even below a known name.
        assert!(matches!(read(&root, &Tree::default()), Err(Rule(_))));
        // A workspace package can be hard-linked into node_modules.
        // Each source name is still read and checked as a regular file.
        fs::hard_link(scratch.0.join("build"), output.join("copy")).unwrap();
        let (linked, skipped) = collect().unwrap();
        assert_eq!(linked, source);
        assert_eq!(skipped.files, omitted.files + 1);
        assert_eq!(skipped.bytes, omitted.bytes + 1);
        for name in ["dist", "pkg/target", "pkg/node_modules.bak/tool", "tests"] {
            let link = scratch.0.join(name);
            symlink("node_modules", &link).unwrap();
            assert!(matches!(collect(), Err(Rule(s)) if s.contains(name)));
            fs::remove_file(link).unwrap();
        }
        fs::create_dir_all(output.join("d/".repeat(MAX_DEPTH))).unwrap();
        assert!(matches!(collect(), Err(Rule(s)) if s.contains("nested too deeply")));
    }

    #[test]
    fn read_original_links_only_after_omitting_output() {
        let scratch = Scratch::new();
        let root = File::open(&scratch.0).unwrap();
        let plan = suite::fixture::locked();
        let start = Tree::new(BTreeMap::from([
            ("source".into(), suite::File::new(false, b"text")),
            ("alias".into(), suite::File::link("./source")),
            ("bin/tool".into(), suite::File::link("../alias")),
        ]))
        .unwrap();
        write(&scratch.0, &start).unwrap();
        let collect = || capture(&root, &start, Some(&plan));
        let cache = scratch.0.join("target");
        fs::create_dir(&cache).unwrap();
        symlink("/outside", cache.join("tool")).unwrap();
        let (same, omitted) = collect().unwrap();
        assert_eq!(&same, start.files());
        assert_eq!((omitted.files, omitted.bytes), (1, 8));
        let alias = scratch.0.join("alias");
        fs::hard_link(&alias, cache.join("alias")).unwrap();
        let (same, copies) = collect().unwrap();
        assert_eq!(&same, start.files());
        assert_eq!((copies.files, copies.bytes), (2, 16));
        fs::remove_file(cache.join("alias")).unwrap();

        for target in [
            "/source",
            "../source",
            "bin/tool",
            "missing",
            "target/tool",
            "bin",
        ] {
            fs::remove_file(&alias).unwrap();
            symlink(target, &alias).unwrap();
            assert!(
                matches!(
                    Tree::new(collect().unwrap().0),
                    Err(suite::Refusal::Link(..))
                ),
                "{target}"
            );
        }
        fs::remove_file(&alias).unwrap();
        symlink(std::ffi::OsStr::from_bytes(b"\xff"), &alias).unwrap();
        assert!(matches!(collect(),Err(Rule(s)) if s.contains("UTF-8")));
        fs::remove_file(&alias).unwrap();
        symlink("source", &alias).unwrap();
        assert_eq!(collect().unwrap().0["alias"].target(), Some("source"));
        fs::remove_file(&alias).unwrap();
        fs::write(&alias, "source").unwrap();
        assert!(collect().unwrap().0["alias"].target().is_none());
        fs::remove_file(scratch.0.join("bin/tool")).unwrap();
        assert!(!collect().unwrap().0.contains_key("bin/tool"));
    }

    #[test]
    fn only_outermost_output_roots_get_private_rows() {
        let plan = suite::fixture::locked();
        let scratch = Scratch::new();
        let root = File::open(&scratch.0).unwrap();
        let collect = || capture(&root, &Tree::default(), Some(&plan));
        let write = |path: &str, text: &str| {
            let file = scratch.0.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        };
        for i in 0..300 {
            write(&format!("{i}/__pycache__/x"), "xy");
        }
        write("src/build/node_modules/one", "abc");
        write("src/build/two", "d");
        write("src/.git/config", "data");
        write("src/kept", "source");
        write("bad\nname/target/x", "a");
        write("very \"odd\"/dist/out", "ef");
        let odd = scratch.0.join(std::ffi::OsStr::from_bytes(b"\xff"));
        fs::create_dir_all(odd.join("build")).unwrap();
        fs::write(odd.join("build/x"), "b").unwrap();
        let (source, total) = collect().unwrap();
        assert_eq!(source.keys().collect::<Vec<_>>(), ["src/kept"]);
        assert_eq!(
            serde_json::json!(total),
            serde_json::json!({
                "files":306, "bytes":612,
                "folders":{"unlisted":2,
                    "paths":{"src/build":{"files":2,"bytes":4},"very \"odd\"/dist":{"files":1,"bytes":2}},
                    "caches":{"__pycache__":{"files":300,"bytes":600},".git":{"files":1,"bytes":4}}}
            })
        );
        fs::write(odd.join("source"), "c").unwrap();
        assert!(matches!(collect(), Err(Rule(s)) if s.contains("not UTF-8")));
        fs::remove_file(odd.join("source")).unwrap();
        symlink("../src/kept", odd.join("link")).unwrap();
        assert!(matches!(collect(), Err(Rule(s)) if s.contains("source name is not UTF-8")));
        fs::remove_file(odd.join("link")).unwrap();
        symlink(
            std::ffi::OsStr::from_bytes(b"\xff/build/x"),
            scratch.0.join("alias"),
        )
        .unwrap();
        assert!(matches!(collect(), Err(Rule(s)) if s.contains("link target is not UTF-8")));
        fs::remove_file(scratch.0.join("alias")).unwrap();
        write(".git", "gitdir: ../other");
        assert!(matches!(
            Tree::new(collect().unwrap().0),
            Err(suite::Refusal::Path(path)) if path == ".git"
        ));
    }

    #[test]
    fn repeated_dependency_folders_leave_room_for_source_builds() {
        let plan = suite::fixture::locked();
        let scratch = Scratch::new();
        let root = File::open(&scratch.0).unwrap();
        let package = |i| scratch.0.join(format!("packages/{i:02}/node_modules"));
        for i in 0..16 {
            fs::create_dir_all(package(i)).unwrap();
        }
        fs::create_dir_all(scratch.0.join("src/build")).unwrap();
        fs::write(scratch.0.join("src/build/new"), "").unwrap();
        for populated in [false, true] {
            if populated {
                for i in 0..16 {
                    fs::write(package(i).join("lib"), "xy").unwrap();
                }
                fs::create_dir_all(scratch.0.join("a/target")).unwrap();
            }
            let (source, total) = capture(&root, &Tree::default(), Some(&plan)).unwrap();
            assert!(source.is_empty());
            let rows = total.folders.unwrap();
            assert_eq!(
                (total.files, total.bytes, rows.unlisted),
                if populated { (17, 32, 2) } else { (1, 0, 1) }
            );
            assert_eq!(rows.paths.len(), 16);
            assert_eq!(rows.paths["src/build"].files, 1);
            for i in 0..15 {
                assert!(
                    rows.paths
                        .contains_key(&format!("packages/{i:02}/node_modules"))
                );
            }
        }
    }

    #[test]
    fn a_bad_source_name_keeps_only_its_safe_parent() {
        let plan = suite::fixture::locked();
        for (path, reason) in [
            (b"\xff".as_slice(), "a source name is not UTF-8"),
            (b"src/lib/\xff", "src/lib: a source name is not UTF-8"),
            (b"src/\xff/private/item", "src: a source name is not UTF-8"),
            (b"src/bad\nname/\xff", "src: a source name is not UTF-8"),
        ] {
            let scratch = Scratch::new();
            let file = scratch.0.join(std::ffi::OsStr::from_bytes(path));
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "text").unwrap();
            let root = File::open(&scratch.0).unwrap();
            for locked in [Some(&plan), None] {
                assert_eq!(
                    capture(&root, &Tree::default(), locked).unwrap_err(),
                    Rule(reason.to_owned())
                );
            }
        }
    }

    #[test]
    fn caches_share_one_limit_apart_from_source() {
        let plan = suite::fixture::locked();
        let scratch = Scratch::new();
        let root = File::open(&scratch.0).unwrap();
        let collect = || capture(&root, &Tree::default(), Some(&plan));
        let dirs = ["target", "node_modules"].map(|dir| scratch.0.join(dir));
        for dir in &dirs {
            fs::create_dir(dir).unwrap();
        }
        for n in 0..Omitted::MAX_ENTRIES {
            File::create(dirs[n % 2].join(n.to_string())).unwrap();
        }
        let (source, omitted) = collect().unwrap();
        assert!(source.is_empty());
        assert_eq!(omitted.files, 100_000);
        assert_eq!(omitted.bytes, 0);
        File::create(dirs[0].join("extra")).unwrap();
        assert!(matches!(collect(), Err(Rule(s)) if s.contains("too many files and folders")));
    }

    #[test]
    fn a_folder_is_read_completely_or_not_at_all() {
        let start = |change: &dyn Fn(&std::path::Path)| {
            let scratch = Scratch::new();
            let files = [("a", true), ("b/c", false), ("b/d/e", false)];
            let files = files.map(|(path, exec)| (path.to_owned(), suite::File::new(exec, b"x")));
            let tree = Tree::new(files.into()).unwrap();
            write(&scratch.0, &tree).unwrap();
            assert_eq!(entries(&tree), 5);
            let root = File::open(&scratch.0).unwrap();
            // The worker works in the folder after the coordinator opened it.
            change(&scratch.0);
            let found = read(&root, &tree);
            for folder in ["", "b", "b/d"] {
                let _ = fs::set_permissions(scratch.0.join(folder), Permissions::from_mode(0o700));
            }
            (tree, found)
        };
        let mode = |root: &std::path::Path, path: &str, mode| {
            fs::set_permissions(root.join(path), Permissions::from_mode(mode)).unwrap();
        };
        // None of this changes any file.
        for same in [
            &(|_: &std::path::Path| ()) as &dyn Fn(&std::path::Path),
            &|root| fs::create_dir_all(root.join("empty/folder")).unwrap(),
            &|root| {
                mode(root, "b/d/e", 0);
                mode(root, "b/d", 0);
                mode(root, "b", 0);
                mode(root, "", 0);
            },
            &|root| mode(root, "a", 0o111),
        ] {
            let (tree, found) = start(same);
            assert_eq!(found, Ok(tree));
        }
        let (_, found) = start(&|root| mode(root, "b/c", 0o700));
        assert!(found.unwrap().files()["b/c"].exec());
        let (_, found) = start(&|root| fs::hard_link(root.join("a"), root.join("f")).unwrap());
        assert_eq!(found.unwrap().files().len(), 4);
        // Reading a file under one name does not change it under the other.
        for exec in [false, true] {
            let (_, found) = start(&|root| {
                fs::hard_link(root.join("a"), root.join("f")).unwrap();
                mode(root, "a", if exec { 0o100 } else { 0 });
            });
            let found = found.unwrap();
            assert_eq!(["a", "f"].map(|name| found.files()[name].exec()), [exec; 2]);
        }
        let folders = |root: &std::path::Path, count| {
            for n in 0..count {
                fs::create_dir(root.join(format!("n{n}"))).unwrap();
            }
        };
        // What was there before does not count.
        let (tree, found) = start(&|root| folders(root, MAX_ENTRIES));
        assert_eq!(found, Ok(tree));

        let sparse = |root: &std::path::Path, name: &str, len: usize| {
            let file = File::create(root.join(name)).unwrap();
            file.set_len(len as u64).unwrap();
        };
        let kind = "neither a file nor a folder";
        type Row<'a> = (&'a dyn Fn(&std::path::Path), &'a str);
        let table: [Row; 13] = [
            (
                &|root| symlink("a", root.join("link")).unwrap(),
                "new project links",
            ),
            (
                &|root| symlink("/usr", root.join("link")).unwrap(),
                "new project links",
            ),
            (
                &|root| {
                    let mode = Mode::RUSR | Mode::WUSR;
                    mknodat(CWD, root.join("fifo"), FileType::Fifo, mode, 0).unwrap();
                },
                kind,
            ),
            (
                &|root| {
                    // Only the node matters. Even the name alone is too long to bind.
                    let socket = root.join("s".repeat(108));
                    mknodat(CWD, socket, FileType::Socket, Mode::RUSR, 0).unwrap();
                },
                kind,
            ),
            (
                &|root| {
                    let name = std::ffi::OsStr::from_bytes(b"b/\xff");
                    fs::write(root.join(name), "").unwrap();
                },
                "not UTF-8",
            ),
            (&|root| fs::write(root.join("a\nb"), "").unwrap(), "Path"),
            (
                &|root| {
                    fs::create_dir(root.join(".git")).unwrap();
                    fs::write(root.join(".git/config"), "").unwrap();
                },
                "Path",
            ),
            (&|root| sparse(root, "huge", MAX_FILE + 1), "16 MiB"),
            (&|root| sparse(root, "huge", 1 << 40), "16 MiB"),
            (
                &|root| {
                    (0..MAX_BYTES / MAX_FILE)
                        .for_each(|n| sparse(root, &format!("large{n}"), MAX_FILE))
                },
                "96 MiB",
            ),
            (
                &|root| fs::create_dir_all(root.join("d/".repeat(MAX_DEPTH))).unwrap(),
                "nested too deeply",
            ),
            (
                &|root| (0..MAX_FILES).for_each(|n| sparse(root, &format!("n{n}"), 0)),
                "20,000 files and links",
            ),
            (
                &|root| folders(root, MAX_ENTRIES + 1),
                "too many files and folders",
            ),
        ];
        for (n, (change, problem)) in table.into_iter().enumerate() {
            let found = start(change).1.unwrap_err();
            if problem.ends_with("MiB") || problem.starts_with("20,000") {
                assert!(
                    matches!(&found, Rule(text) if text.contains("scratch space")),
                    "{n}: {found:?}"
                );
            }
            assert!(
                matches!(&found, Rule(text) if text.contains(problem)),
                "{n}: {found:?}"
            );
        }
    }
}
