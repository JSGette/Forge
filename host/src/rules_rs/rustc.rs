//! Execute one registry crate or workspace binary. Registry sources are immutable.
use super::*;

fn package(cmd: &mut Command, a: &J, dir: &Path, out: &Path) {
    let p = &a["pkg"];
    let version = s(&p["version"]);
    let (release, pre) = version.split_once('-').unwrap_or((version, ""));
    let mut nums = release.split('.');
    for k in [
        "name",
        "version",
        "description",
        "homepage",
        "license",
        "repository",
        "rust_version",
        "readme",
        "license_file",
    ] {
        cmd.env(format!("CARGO_PKG_{}", k.to_uppercase()), s(&p[k]));
    }
    for k in ["MAJOR", "MINOR", "PATCH"] {
        cmd.env(format!("CARGO_PKG_VERSION_{k}"), nums.next().unwrap_or("0"));
    }
    cmd.env("CARGO_PKG_VERSION_PRE", pre)
        .env("CARGO_PKG_AUTHORS", strings(&p["authors"]).join(":"))
        .env("CARGO_MANIFEST_DIR", dir)
        .env("CARGO_MANIFEST_PATH", dir.join("Cargo.toml"))
        .env("CARGO_CRATE_NAME", s(&a["crate"]))
        .env("CARGO", "cargo")
        .env("OUT_DIR", out);
}

fn compiler(a: &J, dir: &Path, out: &Path, script: bool) -> Result<Command> {
    let mut cmd = Command::new("rustc");
    package(&mut cmd, a, dir, out);
    cmd.args([
        "--edition",
        s(&a["edition"]),
        "--cap-lints",
        "allow",
        "-Cdebuginfo=0",
    ])
    .arg(format!("-Cmetadata={}", s(&a["metadata"])))
    .arg(format!(
        "--remap-path-prefix={}=/forge/work",
        env::current_dir()?.display()
    ))
    .arg(format!(
        "--remap-path-prefix={}=/forge/{}",
        dir.display(),
        s(&a["pkg"]["name"])
    ));
    for feature in strings(&a["features"]) {
        cmd.arg("--cfg").arg(format!("feature={feature:?}"));
    }
    for key in a["deps"].as_object().unwrap().keys() {
        cmd.arg("-L")
            .arg(format!("dependency={}", env::var(format!("DEP_{key}"))?));
    }
    let field = if script { "build_deps" } else { "externs" };
    for (name, key) in a[field].as_object().unwrap() {
        let path = PathBuf::from(env::var(format!("DEP_{}", s(key)))?).join(s(&a["deps"][s(key)]));
        cmd.arg("--extern")
            .arg(format!("{name}={}", path.display()));
    }
    Ok(cmd)
}

fn build_script(a: &J, dir: &Path, out: &Path, cmd: &mut Command) -> Result<()> {
    let bin = env::current_dir()?.join("build_script");
    run(compiler(a, dir, out, true)?
        .args([
            "--crate-name",
            "build_script_build",
            "--crate-type=bin",
            s(&a["script"]),
            "-o",
        ])
        .arg(&bin))?;
    let mut build = Command::new(&bin);
    package(&mut build, a, dir, out);
    if let Some(links) = a["pkg"]["links"].as_str() {
        build.env("CARGO_MANIFEST_LINKS", links);
    }
    build
        .current_dir(dir)
        .env("HOST", TRIPLE)
        .env("TARGET", TRIPLE)
        .env("RUSTC", "rustc")
        .env("RUSTDOC", "rustdoc")
        .env("PROFILE", "release")
        .env("DEBUG", "false")
        .env("OPT_LEVEL", "2")
        .env("NUM_JOBS", "1")
        .env("CARGO_ENCODED_RUSTFLAGS", "")
        .env("ZLIB_STATIC", "1");
    for feature in strings(&a["features"]) {
        build.env(
            format!("CARGO_FEATURE_{}", feature.replace('-', "_").to_uppercase()),
            "1",
        );
    }
    let cfg = Command::new("rustc")
        .args(["--print", "cfg", "-Copt-level=2"])
        .output()?;
    ensure!(cfg.status.success(), "rustc --print cfg failed");
    let mut vars = IndexMap::<String, Vec<String>>::new();
    for line in std::str::from_utf8(&cfg.stdout)?.lines() {
        let (key, value) = line.split_once('=').unwrap_or((line, ""));
        vars.entry(key.to_ascii_uppercase())
            .or_default()
            .push(value.trim_matches('"').into());
    }
    for (k, v) in vars {
        build.env(format!("CARGO_CFG_{k}"), v.join(","));
    }
    let output = build.stderr(Stdio::inherit()).output()?;
    ensure!(
        output.status.success(),
        "build script failed for {}: {}",
        s(&a["label"]),
        String::from_utf8_lossy(&output.stdout)
    );
    for line in std::str::from_utf8(&output.stdout)?.lines() {
        let Some((key, value)) = line
            .strip_prefix("cargo:")
            .and_then(|v| v.trim_start_matches(':').split_once('='))
        else {
            continue;
        };
        match key {
            "rustc-cfg" => {
                cmd.arg("--cfg").arg(value);
            }
            "rustc-env" => {
                let (k, v) = value.split_once('=').context("invalid rustc-env")?;
                cmd.env(k, v);
            }
            "rustc-link-lib" => {
                cmd.arg("-l").arg(value);
            }
            "rustc-link-search" => {
                cmd.arg("-L").arg(value);
            }
            "rustc-link-arg" => {
                cmd.arg(format!("-Clink-arg={value}"));
            }
            "error" => bail!("{value}"),
            _ => {}
        }
    }
    Ok(())
}

pub fn execute(a: &J) -> Result<()> {
    let output = PathBuf::from(env::var("OUT")?);
    let work = env::current_dir()?;
    let generated = work.join("generated");
    fs::create_dir(&generated)?;
    let dir = Path::new(s(&a["dir"]));
    let mut cmd = compiler(a, dir, &generated, false)?;
    if a["script"].is_string() {
        build_script(a, dir, &generated, &mut cmd)?;
    }
    let kind = match s(&a["kind"]) {
        "rust_binary" | "rust_test" => {
            if a["kind"] == "rust_test" {
                cmd.arg("--test");
            }
            let src = PathBuf::from(env::var("SRC")?);
            for name in strings(&a["sources"]) {
                let dst = work.join(&name);
                execute::ensure_parent(&dst)?;
                std::os::unix::fs::symlink(src.join(&name), dst)?;
            }
            cmd.env("CARGO_BIN_NAME", s(&a["out"]));
            "bin"
        }
        "rust_proc_macro" => {
            cmd.args(["--extern", "proc_macro"]);
            "proc-macro"
        }
        "rust_library" => "rlib",
        other => bail!("unexpected Rust action {other}"),
    };
    cmd.args([
        "--crate-name",
        s(&a["crate"]),
        "--crate-type",
        kind,
        "-Copt-level=2",
    ])
    .args(strings(&a["flags"]))
    .arg(s(&a["entry"]))
    .arg("-o")
    .arg(output.join(s(&a["out"])));
    run(&mut cmd)
}
