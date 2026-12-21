// One action per process, with a private working directory and an explicit environment.
use super::*;
use analysis::BIN;
use std::os::unix::fs::{PermissionsExt, symlink};
pub struct Action {
    pub a: J,
    pub t: PathBuf,
    pub work: PathBuf,
    pub src: PathBuf,
    pub out: PathBuf,
}
pub fn files(dir: &Path, suffix: &str) -> Result<Vec<String>> {
    let mut files = vec![];
    for item in walkdir::WalkDir::new(dir) {
        let f = item?;
        if f.path().is_file() && f.file_name().to_string_lossy().ends_with(suffix) {
            files.push(f.path().display().to_string())
        }
    }
    files.sort();
    Ok(files)
}
pub fn one(v: &J) -> Result<&str> {
    let [p] = list(v) else {
        bail!("expected one path, found {v}")
    };
    p.as_str().context("expected path")
}
pub fn ensure_parent(p: &Path) -> Result<()> {
    if let Some(d) = p.parent() {
        fs::create_dir_all(d)?;
    }
    Ok(())
}
fn link(p: &Path, to: &Path) -> Result<()> {
    ensure_parent(p)?;
    symlink(to, p).with_context(|| format!("linking {}", p.display()))?;
    Ok(())
}
fn shell(script: &str) -> Command {
    let mut cmd = Command::new("bash");
    cmd.args(["-euo", "pipefail", "-c", script]);
    cmd
}
impl Action {
    pub fn source(&self, p: &str) -> Result<()> {
        if let Some((repo, file)) = bzlmod::external_path(p) {
            let root = self.a["repository_roots"][repo]
                .as_str()
                .context("missing repository root")?;
            return link(Path::new(p), &Path::new(root).join(file));
        }
        link(Path::new(p), &self.src.join(p))
    }
    fn setup(&self) -> Result<()> {
        let a = &self.a;
        fs::create_dir("execroot")?;
        env::set_current_dir("execroot")?;
        for p in strings(if a["delta"].is_null() {
            &a["sources"]
        } else {
            &a["delta"]["selected"]
        }) {
            self.source(&p)?
        }
        for (k, v) in a["deps"].as_object().unwrap() {
            let p = s(v);
            link(
                Path::new(p),
                &PathBuf::from(env::var(format!("DEP_{k}"))?).join(basename(p)),
            )?
        }
        for p in strings(&a["tools"]) {
            link(&Path::new("external").join(&p), &self.t.join(&p))?;
            if p == "runfiles.bash" {
                link(
                    Path::new("runfiles/bazel_tools/tools/bash/runfiles/runfiles.bash"),
                    &self.t.join(p),
                )?
            }
        }
        ensure_parent(&self.out)
    }
    fn custom(&self) -> Result<()> {
        run_steps(&self.a)
    }
    fn genrule(&self) -> Result<()> {
        run(&mut shell(&genrule_script(&self.a)?))
    }
    fn package(&self) -> Result<()> {
        let opts = &self.a["package"];
        let now = Instant::now();
        if opts["previous"].is_string() {
            match archives::patch_package(&self.out, &self.a) {
                Ok(blocks) => {
                    fs::write(self.work.join("blocks"), serde_json::to_vec(&blocks)?)?;
                    eprintln!("package delta: {:.3}s", now.elapsed().as_secs_f64());
                    return Ok(());
                }
                Err(e) => {
                    eprintln!("package fallback: {e:#}");
                    let _ = fs::remove_file(&self.out);
                }
            }
        }
        self.custom()?;
        eprintln!("package upstream: {:.3}s", now.elapsed().as_secs_f64());
        let start = Instant::now();
        match archives::seed(&self.out) {
            Ok(blocks) => {
                fs::write(self.work.join("blocks"), serde_json::to_vec(&blocks)?)?;
                eprintln!("package index: {:.3}s", start.elapsed().as_secs_f64())
            }
            Err(e) => eprintln!("package indexing skipped: {e:#}"),
        }
        Ok(())
    }
    fn rust(&self, shared: bool) -> Result<()> {
        let a = &self.a;
        let mut libs = IndexMap::<String, PathBuf>::new();
        let mut flags = vec![
            "--edition=2024".into(),
            "-O".into(),
            "-L".into(),
            self.work.display().to_string(),
        ];
        if shared {
            let protos: Vec<_> = strings(&a["sources"])
                .into_iter()
                .filter(|x| x.ends_with(".proto"))
                .collect();
            let [proto] = protos.as_slice() else {
                bail!("expected one proto source")
            };
            let dir = self.work.join("proto");
            fs::create_dir(&dir)?;
            let ffi = env::current_exe()?.with_file_name("ffi");
            fs::copy(ffi.join("Cargo.lock"), dir.join("Cargo.lock"))?;
            fs::write(
                dir.join("Cargo.toml"),
                fs::read_to_string(ffi.join("Cargo.toml"))?.replace("[\"cdylib\"]", "[\"rlib\"]"),
            )?;
            fs::copy(proto, dir.join(basename(proto)))?;
            fs::write(
                dir.join("lib.rs"),
                r#"include!(concat!(env!("OUT_DIR"), "/protobuf_generated/generated.rs"));"#,
            )?;
            fs::write(
                dir.join("build.rs"),
                format!(
                    r#"fn main(){{protobuf_codegen::CodeGen::new().include(".").input({:?}).input("google/protobuf/descriptor.proto").include(std::env::var("PROTO_INCLUDE").unwrap()).generate_and_compile().unwrap();}}"#,
                    basename(proto)
                ),
            )?;
            run(Command::new("cargo")
                .args([
                    "--config",
                    "source.crates-io.replace-with=\"vendor\"",
                    "--config",
                ])
                .arg(format!(
                    "source.vendor.directory=\"{}/vendor\"",
                    self.t.display()
                ))
                .args(["build", "--release", "--frozen", "--quiet"])
                .current_dir(&dir)
                .env("PROTO_INCLUDE", self.t.join("proto/include")))?;
            let release = dir.join("target/release");
            libs.insert(
                s(&a["proto_crate"]).to_owned(),
                release.join("librust_ffi.rlib"),
            );
            let mut dirs = BTreeSet::new();
            for file in files(&release, ".rlib")?
                .into_iter()
                .chain(files(&release, ".so")?)
            {
                if basename(&file).starts_with("libprotobuf-") && file.ends_with(".rlib") {
                    flags.extend(["--extern".into(), format!("protobuf={file}")])
                }
                dirs.insert(Path::new(&file).parent().unwrap().display().to_string());
            }
            for d in dirs {
                flags.extend(["-L".into(), d])
            }
        }
        let mut used = HashSet::new();
        for entry in list(&a["rust"]) {
            let name = s(&entry["name"]);
            let mut cmd = Command::new("rustc");
            cmd.args(&flags)
                .args(["--crate-name", name, "--crate-type=rlib"]);
            for dep in strings(&entry["deps"]) {
                cmd.arg(format!(
                    "--extern={dep}={}",
                    libs.get(&dep).with_context(|| dep.clone())?.display()
                ));
                used.insert(dep);
            }
            let dest = self.work.join(format!("lib{name}.rlib"));
            run(cmd.arg(s(&entry["src"])).arg("-o").arg(&dest))?;
            libs.insert(name.into(), dest);
        }
        if shared {
            run(Command::new("rustc")
                .args(&flags)
                .args(["--crate-type=cdylib", one(&a["inputs"]["srcs"])?, "-o"])
                .arg(&self.out))
        } else {
            let mut roots = libs
                .keys()
                .filter(|k| !used.contains(*k))
                .collect::<Vec<_>>();
            roots.sort();
            let wrapper = self.work.join("link.rs");
            fs::write(
                &wrapper,
                roots
                    .iter()
                    .map(|k| format!("extern crate {k} as _;\n"))
                    .collect::<String>(),
            )?;
            run(Command::new("rustc")
                .args(&flags)
                .arg("--crate-type=staticlib")
                .arg(&wrapper)
                .arg("-o")
                .arg(self.work.join("rust.a")))
        }
    }
    fn cc(&self) -> Result<()> {
        let a = &self.a;
        let root = self.t.join("sysroot/usr");
        let lib = root.join("lib/x86_64-linux-gnu");
        let mut includes = vec![
            "-I.".to_owned(),
            format!("-I{BIN}"),
            format!("-I{}/include", root.display()),
            format!("-I{}/jdk/include", self.t.display()),
            format!("-I{}/jdk/include/linux", self.t.display()),
        ];
        let mut units = IndexMap::new();
        let mut ld = vec![];
        for group in list(&a["cc"]) {
            let attr = &group["attrs"];
            let mut flags = vec![];
            for opt in strings(&attr["copts"]) {
                flags.extend(shlex::split(&opt).context("invalid compiler flags")?)
            }
            for p in strings(&group["srcs"]) {
                if [".cc", ".c", ".cpp"].iter().any(|e| p.ends_with(e)) {
                    units.insert(p, flags.clone());
                }
            }
            for p in strings(&attr["includes"]) {
                includes.push(format!(
                    "-I{}",
                    Path::new(s(&group["pkg"])).join(p).display()
                ))
            }
            includes.extend(strings(&attr["defines"]).iter().map(|d| format!("-D{d}")));
            ld.extend(strings(&attr["linkopts"]));
        }
        let protos: Vec<_> = strings(&a["sources"])
            .into_iter()
            .filter(|x| x.ends_with(".proto"))
            .collect();
        let grpc = strings(&a["grpc"]);
        if !protos.is_empty() {
            let protoc = || {
                let mut cmd = Command::new(root.join("bin/protoc"));
                cmd.arg("-I.")
                    .arg(format!("-I{}/include", root.display()))
                    .env("LD_LIBRARY_PATH", &lib);
                cmd
            };
            run(protoc().arg("--cpp_out=.").args(&protos))?;
            if !grpc.is_empty() {
                run(protoc()
                    .arg(format!(
                        "--plugin=protoc-gen-grpc={}/bin/grpc_cpp_plugin",
                        root.display()
                    ))
                    .arg("--grpc_out=.")
                    .args(&grpc))?
            }
            for p in files(Path::new("."), ".pb.cc")? {
                units.insert(p, vec![]);
            }
        }
        let ext = strings(&a["externals"]);
        if ext.iter().any(|k| k == "@blake3") {
            includes.push(format!("-I{}/BLAKE3-1.8.2", self.t.display()));
            for stem in ["blake3", "blake3_dispatch", "blake3_portable"] {
                units.insert(
                    format!("{}/BLAKE3-1.8.2/c/{stem}.c", self.t.display()),
                    ["AVX512", "AVX2", "SSE41", "SSE2"]
                        .map(|x| format!("-DBLAKE3_NO_{x}"))
                        .to_vec(),
                );
            }
        }
        let mut objs: Vec<_> = (0..units.len())
            .map(|i| self.work.join(format!("{i}.o")))
            .collect();
        let build = |slot| -> Result<()> {
            for (i, (src, flags)) in units.iter().enumerate().skip(slot).step_by(2) {
                let (compiler, std) = if src.ends_with(".c") {
                    ("cc", "-std=c99")
                } else {
                    ("c++", "-std=c++20")
                };
                run(Command::new(compiler)
                    .arg(std)
                    .args(&includes)
                    .args(flags)
                    .args(["-fPIC", "-c", src, "-o"])
                    .arg(&objs[i]))?
            }
            Ok(())
        };
        std::thread::scope(|scope| {
            let second = scope.spawn(|| build(1));
            build(0)?;
            second.join().unwrap()
        })?;
        if !list(&a["rust"]).is_empty() {
            self.rust(false)?;
            objs.push(self.work.join("rust.a"))
        }
        if a["attrs"]["linkshared"] == true || a["attrs"]["linkshared"] == 1 {
            ld.push("-shared".into())
        }
        let mut cmd = Command::new("c++");
        cmd.args(objs).arg("-Wl,--start-group");
        if !grpc.is_empty() {
            for n in [
                "grpc++",
                "grpc",
                "gpr",
                "re2",
                "cares",
                "upb",
                "address_sorting",
            ] {
                cmd.arg(lib.join(format!("lib{n}.a")));
            }
        }
        if !protos.is_empty() {
            cmd.arg(lib.join("libprotobuf.a"));
        }
        if !grpc.is_empty() || ext.iter().any(|k| k.starts_with("@abseil-cpp")) {
            cmd.args(
                files(&lib, ".a")?
                    .iter()
                    .filter(|p| basename(p).starts_with("libabsl_")),
            );
        }
        run(cmd
            .arg("-Wl,--end-group")
            .args(ld)
            .args(["-lz", "-pthread", "-lssl", "-lcrypto", "-ldl", "-o"])
            .arg(&self.out))
    }
}
pub fn execute() -> Result<()> {
    let a: J = serde_json::from_slice(&fs::read("action.json")?)?;
    if a["adapter"] == "rules_rs" {
        return rules_rs::execute(&a).with_context(|| s(&a["label"]).to_owned());
    }
    if a["adapter"] == "go" {
        return go_exec::execute(&a).with_context(|| s(&a["label"]).to_owned());
    }
    let ctx = Action {
        t: env::var("TOOLS")?.into(),
        src: env::var("SRC")?.into(),
        work: env::current_dir()?,
        out: s(&a["out"]).into(),
        a,
    };
    ctx.setup()?;
    let a = &ctx.a;
    let out = &ctx.out;
    match s(&a["kind"]) {
        _ if !a["package"].is_null() => ctx.package()?,
        _ if !a["commands"].is_null() => ctx.custom()?,
        "cc_binary" => ctx.cc()?,
        "java_plugin" | "java_binary" => {
            if java::compile(&ctx)? {
                fs::write(ctx.work.join("unchanged"), "")?;
                return Ok(());
            }
        }
        "rust_shared_library" => ctx.rust(true)?,
        "write_file" => fs::write(out, strings(&a["attrs"]["content"]).join("\n"))?,
        "copy_file" => {
            fs::copy(one(&a["inputs"]["src"])?, out)?;
        }
        "sh_binary" | "sh_test" => {
            fs::copy(one(&a["inputs"]["srcs"])?, out)?;
            fs::set_permissions(out, fs::Permissions::from_mode(0o755))?;
        }
        "genrule" => ctx.genrule()?,
        "pkg_tar" => run(Command::new("tar")
            .args([
                "--sort=name",
                "--mtime=@1577836800",
                "--owner=0",
                "--group=0",
                "-cf",
            ])
            .arg(env::current_dir()?.join(out))
            .arg("-C")
            .arg(&ctx.t)
            .arg("platforms"))?,
        k => bail!("unhandled rule {k}"),
    }
    ensure!(
        out.is_file() && !out.is_symlink(),
        "missing regular file {}",
        out.display()
    );
    if executable(a) {
        fs::set_permissions(out, fs::Permissions::from_mode(0o755))?
    }
    fs::rename(
        out,
        PathBuf::from(env::var("OUT")?).join(out.file_name().unwrap()),
    )?;
    Ok(())
}

pub fn executable(a: &J) -> bool {
    let enabled = |value: &J| value == true || value == 1;
    enabled(&a["attrs"]["is_executable"])
        || (a["kind"] == "genrule" && enabled(&a["attrs"]["executable"]))
        || a["kind"] == "bazel_binary"
}

pub fn genrule_script(a: &J) -> Result<String> {
    let pkg = loader::pkg(s(&a["label"]));
    let mut script = s(&a["attrs"]["cmd"]).to_string();
    let re = regex::Regex::new(r"\$\(location ([^)]+)\)")?;
    for cap in re.captures_iter(s(&a["attrs"]["cmd"])) {
        let key = loader::label(pkg, &cap[1]);
        let path = one(&a["locations"][&key]).with_context(|| key.clone())?;
        let prefix = if path.ends_with(".py") {
            "python3 "
        } else {
            ""
        };
        script = script.replace(&cap[0], &format!("{prefix}{}", shlex::try_quote(path)?));
    }
    let out = s(&a["out"]);
    let srcs = strings(&a["inputs"]["srcs"]);
    let args = shlex::try_join(srcs.iter().map(String::as_str))?;
    script = script
        .replace("$(OUTS)", out)
        .replace("$@", out)
        .replace("$(SRCS)", &args);
    Ok(script)
}

pub fn run_steps(a: &J) -> Result<()> {
    for step in list(&a["commands"]) {
        eprintln!("{} {}", s(&step["mnemonic"]), s(&a["label"]));
        if let Some(text) = step["text"].as_str() {
            fs::write(one(&step["outputs"])?, text)?
        } else if let Some(script) = step["shell"].as_str() {
            let mut cmd = shell(script);
            for (k, v) in step["env"].as_object().context("command environment")? {
                cmd.env(k, s(v));
            }
            run(&mut cmd)?
        } else {
            let argv = strings(&step["argv"]);
            let program = argv.first().context("command")?;
            let program = if let Some(tool) = program.strip_prefix("forge-tool:") {
                a["executables"][tool]
                    .as_str()
                    .context("unbound action tool")?
            } else {
                program.as_str()
            };
            if program.ends_with(".jar") {
                run(Command::new("java").args(["-Xmx4g", "-jar"]).args(argv))?
            } else {
                run(Command::new(program).args(&argv[1..]))?
            }
        }
        for p in strings(&step["outputs"]) {
            ensure!(Path::new(&p).is_file(), "missing declared output {p}");
        }
    }
    Ok(())
}
