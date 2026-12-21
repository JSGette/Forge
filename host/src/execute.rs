// One action per process, with a private working directory and an explicit environment.
use super::*;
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
    pub(crate) fn custom(&self) -> Result<()> {
        run_steps(&self.a)
    }
    fn genrule(&self) -> Result<()> {
        run(&mut shell(&genrule_script(&self.a)?))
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
