//! Rust defaults. Resolve a trusted installed toolchain explicitly, never
//! rustup proxies, project configuration or the caller's PATH.
use super::{Error, Installation, Recipe, Result};
use std::{fs, path::Path, process::Command};

const TARGET: &str = "lib/rustlib/x86_64-unknown-linux-gnu";
const GCC: &str = "/usr/bin/gcc";

/// Edit the returned arguments before proposing the build.
#[must_use]
pub fn library(name: &str) -> Recipe {
    // The default "cc" can point outside /usr through /etc/alternatives.
    // Keep GCC at its own path so it can find its support files.
    let linker = format!(r#"target.x86_64-unknown-linux-gnu.linker="{GCC}""#);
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

/// The trusted controller supplies the absolute sysroot outside the checkout.
pub fn installed(root: &Path) -> Result<Installation> {
    with_support(root, gcc_support)
}

pub(super) fn with_support(
    root: &Path,
    locate: fn(&str) -> Result<String>,
) -> Result<Installation> {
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
    for path in [GCC, "/usr/bin/ld", "/usr/bin/as"] {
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
        tools.host(&locate(name)?);
    }
    Ok(tools)
}

fn gcc_support(name: &str) -> Result<String> {
    let option = if name == "collect2" {
        "prog-name"
    } else {
        "file-name"
    };
    let found = Command::new(GCC)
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
