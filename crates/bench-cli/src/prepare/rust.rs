//! Rust defaults. Resolve a trusted installed toolchain explicitly, never
//! rustup proxies, project configuration or the caller's PATH.
pub(super) mod lock;
pub(super) mod offline;
use super::{Error, Installation, Recipe, Record, Result};
pub(super) use lock::packages;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) const TARGET: &str = "lib/rustlib/x86_64-unknown-linux-gnu";
const PLUGIN: &str = "liblto_plugin.so";
const LINKER: &str = "target.x86_64-unknown-linux-gnu.linker=";
/// Commands that many projects ask for, although some toolchains lack them.
/// Each needs both of its programs.
const OPTIONAL: [(&str, [&str; 2]); 2] = [
    ("cargo clippy", ["cargo-clippy", "clippy-driver"]),
    ("cargo fmt", ["cargo-fmt", "rustfmt"]),
];

/// The usual Cargo commands that a preparation does not supply to agents. The
/// system can still have its own in `/usr/bin`.
#[must_use]
pub fn unavailable(record: &Record) -> Vec<&'static str> {
    let has = |name: &str| record.tools.contains_key(&format!("/tools/bin/{name}"));
    let missing = OPTIONAL.iter().filter(|(_, pair)| !has(pair[0]));
    let missing = missing.map(|(command, _)| *command);
    missing.filter(|_| has("cargo")).collect()
}

/// Resolve the installed tools and fill in an editable recipe together.
/// The trusted controller supplies the absolute sysroot outside the checkout.
pub fn library(root: &Path, name: &str) -> Result<(Recipe, Installation)> {
    with_support(root, name, Path::new("/usr"), gcc_support)
}

/// Change the recipe of a library into the one for a program of its package.
pub(super) fn program(recipe: &mut Recipe, name: &str) {
    recipe.argv.splice(3..4, ["--bin".into(), name.into()]);
    recipe.artifact = format!("debug/{name}");
}

/// Whether `bench prepare` creates this recipe for a Rust library or program.
/// Only the working directory, the name, the packages and the linker are free,
/// and the linker has to be a pinned tool. With any other recipe an edit could
/// move the file to a place that the verifier does not know, or put another one
/// there.
pub(crate) fn proposed(record: &Record) -> bool {
    let recipe = &record.recipe;
    let linker = recipe.argv.iter().find_map(|arg| arg.strip_prefix(LINKER));
    let Some(Ok(linker)) = linker.map(serde_json::from_str::<String>) else {
        return false;
    };
    let name = recipe.artifact.strip_prefix("debug/lib");
    let name = name.and_then(|name| name.strip_suffix(".rlib"));
    let mut expected = self::recipe(name.unwrap_or_default(), &linker);
    if let Some([option, name]) = recipe.argv.get(3..5)
        && option == "--bin"
    {
        program(&mut expected, name);
    }
    expected.root.clone_from(&recipe.root);
    expected.packages_digest.clone_from(&recipe.packages_digest);
    *recipe == expected
        && record.tools.contains_key(&linker)
        && recipe.artifact.matches('/').count() == 1
}

pub(crate) fn recipe(name: &str, compiler: &str) -> Recipe {
    let linker = format!("{LINKER}{}", serde_json::json!(compiler));
    let argv = [
        "/tools/bin/cargo",
        "build",
        "--frozen",
        "--lib",
        "--config",
        "profile.dev.incremental=false",
        "--config",
        &linker,
        "--jobs",
        "1",
        "--target-dir",
        "/tmp/out",
        // A project can move this folder on its own, even into its source,
        // which is read-only.
        "--config",
        "build.build-dir=\"/tmp/out\"",
    ];
    Recipe {
        root: String::new(),
        argv: argv.map(str::to_owned).into(),
        artifact: format!("debug/lib{}.rlib", name.replace('-', "_")),
        packages_digest: None,
        services_digest: None,
    }
}

pub(super) fn with_support(
    root: &Path,
    library_name: &str,
    usr: &Path,
    locate: fn(&str, &str) -> Result<String>,
) -> Result<(Recipe, Installation)> {
    if !root.is_absolute() {
        return Err(Error::Tool("Rust sysroot".into()));
    }
    let mut tools = Installation::system()?;
    let bin = |name: &str| (format!("/tools/bin/{name}"), root.join("bin").join(name));
    // `cargo test` runs the examples in comments with rustdoc.
    tools.0.extend(["cargo", "rustc", "rustdoc"].map(bin));
    for (_, pair) in OPTIONAL {
        let pair = pair.map(bin);
        if pair.iter().all(|(_, path)| path.is_file()) {
            tools.0.extend(pair);
        }
    }
    for dir in [
        "lib",
        &format!("{TARGET}/lib"),
        &format!("{TARGET}/bin"),
        &format!("{TARGET}/bin/gcc-ld"),
    ] {
        // Distro compilers can use the system linker alone. Never copy
        // unrelated libraries from the whole system prefix.
        if root == usr && dir.contains("/bin") && !root.join(dir).exists() {
            continue;
        }
        let missing = |_| Error::Tool(format!("/tools/{dir}"));
        for file in fs::read_dir(root.join(dir)).map_err(missing)? {
            let file = file.map_err(missing)?;
            let name = file.file_name();
            let name = name.to_str().ok_or_else(|| Error::Tool(dir.to_owned()))?;
            if root == usr && dir == "lib" && !name.starts_with("librustc_driver") {
                continue;
            }
            if file.file_type().map_err(missing)?.is_dir() {
                continue;
            }
            if tools.0.len() >= 4096 {
                return Err(Error::Limit("tool files"));
            }
            tools.0.insert(format!("/tools/{dir}/{name}"), file.path());
        }
    }
    // rustc is only a small launcher. Some distributions keep the compiler
    // itself elsewhere, where an update would go unnoticed.
    let driver = "/tools/lib/librustc_driver";
    if root == usr && !tools.0.keys().any(|path| path.starts_with(driver)) {
        return Err(Error::Tool(driver.into()));
    }
    // cc may go through /etc/alternatives. Resolve the whole chain on
    // the host, then use the real file under the sandbox's read-only /usr.
    // Moving GCC to another prefix can hide its support files.
    let real = |name: &str| {
        let file = usr.join("bin").join(name).canonicalize().ok()?;
        let file = Path::new("/usr").join(file.strip_prefix(usr).ok()?);
        file.into_os_string().into_string().ok()
    };
    let compiler = &*real("cc").ok_or_else(|| Error::Tool("/usr/bin/cc".into()))?;
    // Many computers have no compiler for C++.
    if let Some(compiler) = real("c++") {
        tools.host(&compiler);
    }
    for path in [compiler, "/usr/bin/ld", "/usr/bin/as"] {
        tools.host(path);
    }
    for name in [
        "collect2",
        "crtbeginS.o",
        "crtendS.o",
        "libgcc.a",
        "libgcc_s.so",
        PLUGIN,
    ] {
        tools.host(&locate(compiler, name)?);
    }
    Ok((recipe(library_name, compiler), tools))
}

// GCC can load a non-executable plugin from its program search path.
// Neither -print-file-name nor -print-prog-name covers that case.
pub(super) fn linker_plugin(search: &str) -> Option<PathBuf> {
    let dirs = search
        .lines()
        .find_map(|line| line.strip_prefix("programs:"))?;
    std::env::split_paths(dirs.trim_start().trim_start_matches('='))
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(PLUGIN))
        .find(|file| file.is_file())
}

pub(super) fn gcc_support(compiler: &str, name: &str) -> Result<String> {
    let option = match name {
        PLUGIN => "-print-search-dirs".into(),
        "collect2" => format!("-print-prog-name={name}"),
        _ => format!("-print-file-name={name}"),
    };
    let missing = || Error::Tool(name.into());
    let found = Command::new(compiler)
        .arg(option)
        .env_clear()
        .current_dir("/")
        .output()
        .map_err(|_| missing())?;
    let report = std::str::from_utf8(&found.stdout).map_err(|_| missing())?;
    let file = if name == PLUGIN {
        linker_plugin(report).ok_or_else(missing)?
    } else {
        PathBuf::from(report.trim())
    };
    if !found.status.success() || !file.is_absolute() || !file.is_file() {
        return Err(missing());
    }
    // Search directories can contain "..". Keep the filename used by GCC.
    let dir = file
        .parent()
        .ok_or_else(missing)?
        .canonicalize()
        .map_err(|_| missing())?;
    if !dir.starts_with("/usr") {
        return Err(missing());
    }
    dir.join(file.file_name().ok_or_else(missing)?)
        .into_os_string()
        .into_string()
        .map_err(|_| missing())
}
