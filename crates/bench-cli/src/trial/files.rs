//! Read what a worker left, after everything that could write there has ended.
use modernflowbench_core::suite::{self, MAX_BYTES, MAX_FILE, MAX_FILES, Tree};
use rustix::fs::{Dir, Mode, OFlags, ResolveFlags, openat2};
use std::{
    collections::BTreeMap,
    ffi::CString,
    fs::{self, File, Permissions},
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, PermissionsExt},
    },
    path::PathBuf,
};

/// Files and folders together. Empty folders are no part of an edit, but a
/// worker can make more of them than files.
const MAX_ENTRIES: usize = 50_000;
/// Paths of a tree cannot be deeper.
const MAX_DEPTH: usize = 65;

/// Why the files are not an edit. The text is for people.
type Problem = String;

/// A path that leads to an open file or folder, whatever its name is now.
pub(super) fn path(file: &File) -> PathBuf {
    format!("/proc/self/fd/{}", file.as_raw_fd()).into()
}

struct Folder {
    handle: File,
    /// Path from the root, empty or with a final `/`.
    path: String,
    names: Vec<CString>,
}

/// Read every file below `root`. This fails for anything that a [`Tree`]
/// cannot hold, such as a link, instead of leaving it out.
pub(super) fn read(root: &File) -> Result<Tree, Problem> {
    let owner = rustix::process::geteuid().as_raw();
    let (mut files, mut bytes, mut entries) = (BTreeMap::new(), 0, 0);
    let mut open = |handle: File, path: String| {
        let names = names(&handle, &mut entries).map_err(|e| format!("{path}: {e}"))?;
        let folder = Folder {
            handle,
            path,
            names,
        };
        Ok::<_, Problem>(folder)
    };
    let top = File::open(path(root)).map_err(|error| error.to_string())?;
    let mut folders = vec![open(top, String::new())?];
    while let Some(folder) = folders.last_mut() {
        let Some(name) = folder.names.pop() else {
            folders.pop();
            continue;
        };
        let Ok(text) = name.to_str() else {
            let folder = &folder.path;
            return Err(format!("{folder}: a name is not UTF-8"));
        };
        let place = format!("{}{text}", folder.path);
        let failed = |error: io::Error| format!("{place}: {error}");
        // Look at it without opening it. A FIFO would wait for ever.
        let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let inside = ResolveFlags::BENEATH | ResolveFlags::NO_XDEV;
        let handle = openat2(&folder.handle, &*name, flags, Mode::empty(), inside);
        let handle = File::from(handle.map_err(|error| failed(error.into()))?);
        let meta = handle.metadata().map_err(failed)?;
        if meta.uid() != owner {
            return Err(format!("{place}: belongs to another user"));
        }
        let (kind, mode) = (meta.file_type(), meta.mode());
        if !kind.is_dir() && !kind.is_file() {
            return Err(format!("{place}: neither a file nor a folder"));
        }
        // The worker may have taken away its own permissions.
        let needed = if kind.is_dir() { 0o500 } else { 0o400 };
        if mode & needed != needed {
            let open = Permissions::from_mode(0o700);
            fs::set_permissions(path(&handle), open).map_err(failed)?;
        }
        let file = File::open(path(&handle)).map_err(failed)?;
        if kind.is_dir() {
            if folders.len() >= MAX_DEPTH {
                return Err(format!("{place}: nested too deeply"));
            }
            folders.push(open(file, format!("{place}/"))?);
            continue;
        }
        // A sparse file can claim to be larger than any memory.
        bytes += usize::try_from(meta.len())
            .unwrap_or(usize::MAX)
            .min(MAX_FILE + 1);
        if meta.len() > MAX_FILE as u64 || bytes > MAX_BYTES || files.len() >= MAX_FILES {
            return Err(format!("{place}: too many files or bytes"));
        }
        let mut contents = Vec::new();
        let read = file.take(MAX_FILE as u64).read_to_end(&mut contents);
        read.map_err(failed)?;
        files.insert(place, suite::File::new(mode & 0o100 != 0, &contents));
    }
    Tree::new(files).map_err(|refusal| format!("{refusal:?}"))
}

fn names(folder: &File, entries: &mut usize) -> Result<Vec<CString>, Problem> {
    let mut found = Vec::new();
    for entry in Dir::read_from(folder).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        if [c".", c".."].contains(&entry.file_name()) {
            continue;
        }
        *entries += 1;
        if *entries > MAX_ENTRIES {
            return Err("too many files and folders".into());
        }
        found.push(entry.file_name().to_owned());
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{broker::tests::Scratch, suite::write};
    use rustix::fs::{CWD, FileType, mknodat};
    use std::os::unix::{ffi::OsStrExt, fs::symlink, net::UnixListener};

    #[test]
    fn a_folder_is_read_completely_or_not_at_all() {
        let start = |change: &dyn Fn(&std::path::Path)| {
            let scratch = Scratch::new();
            let files = [("a", true), ("b/c", false), ("b/d/e", false)];
            let files = files.map(|(path, exec)| (path.to_owned(), suite::File::new(exec, b"x")));
            let tree = Tree::new(files.into()).unwrap();
            write(&scratch.0, &tree).unwrap();
            change(&scratch.0);
            let found = read(&File::open(&scratch.0).unwrap());
            let _ = fs::set_permissions(scratch.0.join("b"), Permissions::from_mode(0o700));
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

        let sparse = |root: &std::path::Path, name: &str, len: usize| {
            let file = File::create(root.join(name)).unwrap();
            file.set_len(len as u64).unwrap();
        };
        let kind = "neither a file nor a folder";
        type Row<'a> = (&'a dyn Fn(&std::path::Path), &'a str);
        let table: [Row; 13] = [
            (&|root| symlink("a", root.join("link")).unwrap(), kind),
            (&|root| symlink("/usr", root.join("link")).unwrap(), kind),
            (
                &|root| {
                    let mode = Mode::RUSR | Mode::WUSR;
                    mknodat(CWD, root.join("fifo"), FileType::Fifo, mode, 0).unwrap();
                },
                kind,
            ),
            (
                &|root| drop(UnixListener::bind(root.join("s")).unwrap()),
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
            (&|root| sparse(root, "huge", MAX_FILE + 1), "too many"),
            (&|root| sparse(root, "huge", 1 << 40), "too many"),
            (
                &|root| (0..4).for_each(|n| sparse(root, &format!("large{n}"), MAX_FILE)),
                "too many",
            ),
            (
                &|root| fs::create_dir_all(root.join("d/".repeat(MAX_DEPTH))).unwrap(),
                "nested too deeply",
            ),
            (
                &|root| (0..MAX_FILES).for_each(|n| sparse(root, &format!("n{n}"), 0)),
                "too many files or bytes",
            ),
            (
                &|root| {
                    for n in 0..MAX_ENTRIES {
                        fs::create_dir(root.join(format!("n{n}"))).unwrap();
                    }
                },
                "too many files and folders",
            ),
        ];
        for (n, (change, problem)) in table.into_iter().enumerate() {
            let found = start(change).1.unwrap_err();
            assert!(found.contains(problem), "{n}: {found}");
        }
    }
}
