//! Rust defaults. Resolve a trusted installed toolchain explicitly, never
//! rustup proxies, project configuration or the caller's PATH.
use super::{Error, Installation, Recipe, Result};
use std::{fs, path::Path, process::Command};

const TARGET: &str = "lib/rustlib/x86_64-unknown-linux-gnu";

/// Resolve the installed tools and fill in an editable recipe together.
/// The trusted controller supplies the absolute sysroot outside the checkout.
pub fn library(root: &Path, name: &str) -> Result<(Recipe, Installation)> {
    with_support(root, name, Path::new("/usr"), gcc_support)
}

pub(super) fn recipe(name: &str, compiler: &str) -> Recipe {
    let linker = format!(
        "target.x86_64-unknown-linux-gnu.linker={}",
        serde_json::json!(compiler)
    );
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
    for name in ["bin/cargo", "bin/rustc"] {
        tools.0.insert(format!("/tools/{name}"), root.join(name));
    }
    for dir in [
        "lib",
        &format!("{TARGET}/lib"),
        &format!("{TARGET}/bin"),
        &format!("{TARGET}/bin/gcc-ld"),
    ] {
        let missing = |_| Error::Tool(format!("/tools/{dir}"));
        for file in fs::read_dir(root.join(dir)).map_err(missing)? {
            let file = file.map_err(missing)?;
            let name = file.file_name();
            let name = name.to_str().ok_or_else(|| Error::Tool(dir.to_owned()))?;
            if file.file_type().map_err(missing)?.is_dir() {
                continue;
            }
            if tools.0.len() >= 4096 {
                return Err(Error::Limit("tool files"));
            }
            tools.0.insert(format!("/tools/{dir}/{name}"), file.path());
        }
    }
    // cc may go through /etc/alternatives. Resolve the whole chain on
    // the host, then use the real file under the sandbox's read-only /usr.
    // Moving GCC to another prefix can hide its support files.
    let missing = || Error::Tool("/usr/bin/cc".into());
    let file = usr.join("bin/cc").canonicalize().map_err(|_| missing())?;
    let relative = file.strip_prefix(usr).map_err(|_| missing())?;
    let compiler = Path::new("/usr").join(relative);
    let compiler = compiler.to_str().ok_or_else(missing)?;
    for path in [compiler, "/usr/bin/ld", "/usr/bin/as"] {
        tools.host(path);
    }
    for name in [
        "collect2",
        "crtbeginS.o",
        "crtendS.o",
        "libgcc.a",
        "libgcc_s.so",
        "liblto_plugin.so",
    ] {
        tools.host(&locate(compiler, name)?);
    }
    Ok((recipe(library_name, compiler), tools))
}

fn gcc_support(compiler: &str, name: &str) -> Result<String> {
    let option = if name == "collect2" {
        "prog-name"
    } else {
        "file-name"
    };
    let found = Command::new(compiler)
        .arg(format!("-print-{option}={name}"))
        .env_clear()
        .current_dir("/")
        .output()
        .map_err(|_| Error::Tool(name.into()))?;
    let path = String::from_utf8_lossy(&found.stdout);
    let path = path.trim();
    if !found.status.success() || !path.starts_with("/usr/") {
        return Err(Error::Tool(name.into()));
    }
    Ok(path.to_owned())
}
