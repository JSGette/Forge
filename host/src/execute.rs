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
// Tree artifacts are real directories in the cache. Only regular files and
// directories are portable between private execroots.
fn check_tree(path: &Path) -> Result<()> {
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "expected directory output {}",
        path.display()
    );
    for entry in walkdir::WalkDir::new(path).follow_root_links(false) {
        let entry = entry?;
        ensure!(
            entry.file_type().is_dir() || entry.file_type().is_file(),
            "unsupported tree entry {}",
            entry.path().display()
        );
    }
    Ok(())
}
fn copy_output(src: &Path, dest: &Path) -> Result<()> {
    if !src.is_dir() {
        fs::copy(src, dest)?;
        return Ok(());
    }
    let root = src.canonicalize()?;
    check_tree(&root)?;
    for item in walkdir::WalkDir::new(&root) {
        let item = item?;
        let path = dest.join(item.path().strip_prefix(&root)?);
        if item.file_type().is_dir() {
            fs::create_dir_all(path)?;
        } else {
            fs::copy(item.path(), path)?;
        }
    }
    Ok(())
}
// Shared virtual includes can already occupy part of the repository's
// canonical path. Merge directories without following staged symlinks or
// shadowing a different declared file.
fn link_external_view(dest: &Path, staged: &Path) -> Result<()> {
    match dest.symlink_metadata() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => link(dest, staged),
        Err(err) => Err(err.into()),
        Ok(meta) => {
            ensure!(
                meta.is_dir() && staged.symlink_metadata()?.is_dir(),
                "conflicting external input {}",
                dest.display()
            );
            for item in fs::read_dir(staged)? {
                let item = item?;
                link_external_view(&dest.join(item.file_name()), &item.path())?;
            }
            Ok(())
        }
    }
}

fn action_env(cmd: &mut Command, a: &J) {
    for (name, value) in a["action_env"].as_object().into_iter().flatten() {
        cmd.env(name, s(value));
    }
}

fn shell(script: &str) -> Command {
    let mut cmd = Command::new("bash");
    cmd.args(["-euo", "pipefail", "-c", script]);
    cmd
}
impl Action {
    pub fn source(&self, p: &str) -> Result<()> {
        if let Some((repo, file)) = bzlmod::external_input(p)
            && self.a["repository_roots"][repo].is_string()
        {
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
            let dir = PathBuf::from(env::var(format!("DEP_{k}"))?);
            if v.is_array() {
                for p in strings(v) {
                    if let Some(src) = a["source_links"][&p].as_str() {
                        link(Path::new(&p), &env::current_dir()?.join(src))?;
                    } else {
                        link(Path::new(&p), &dir.join(output_relative(&p)?))?;
                    }
                }
            } else if let Some(src) = a["source_links"][s(v)].as_str() {
                link(Path::new(s(v)), &env::current_dir()?.join(src))?;
            } else {
                link(Path::new(s(v)), &dir.join(basename(s(v))))?;
            }
        }
        // A compiler can also be invoked indirectly, e.g. by configure.
        // Expose the same declared inputs under the canonical external/
        // paths used by toolchains, for both source and generated headers.
        if !list(&a["commands"]).is_empty() {
            for root in [Path::new(""), Path::new(analysis::BIN)] {
                let staged = root.join("_forge_external");
                if staged.is_dir() {
                    let external = root.join("external");
                    for repo in fs::read_dir(staged)? {
                        let repo = repo?;
                        if repo.file_type()?.is_dir() {
                            link_external_view(
                                &external.join(repo.file_name()),
                                &env::current_dir()?.join(repo.path()),
                            )?;
                        }
                    }
                }
            }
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
        for path in strings(&a["outputs"]) {
            ensure_parent(Path::new(&path))?;
        }
        ensure_parent(&self.out)
    }
    pub(crate) fn custom(&self) -> Result<()> {
        run_steps(&self.a)
    }
    fn genrule(&self) -> Result<()> {
        let mut staged = HashMap::new();
        stage_tool_runfiles(&self.a, &mut staged)?;
        let mut cmd = shell(&genrule_script(&self.a)?);
        action_env(&mut cmd, &self.a);
        if staged.len() == 1 {
            let exe = staged.keys().next().unwrap();
            cmd.env(
                "RUNFILES_DIR",
                env::current_dir()?.join(format!("{exe}.runfiles")),
            );
        } else if !staged.is_empty() {
            // Each launcher discovers its own adjacent tree.
            cmd.env_remove("RUNFILES_DIR");
        }
        run(&mut cmd)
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
    if a["collect"].is_array() {
        let destination = PathBuf::from(env::var("OUT")?);
        for (src, path) in strings(&a["collect"]).iter().zip(strings(&a["outputs"])) {
            let dest = destination.join(output_relative(&path)?);
            ensure_parent(&dest)?;
            copy_output(Path::new(src), &dest)?;
        }
        return Ok(());
    }
    match s(&a["kind"]) {
        _ if !a["commands"].is_null() && a["package"].is_null() => ctx.custom()?,
        "write_file" => fs::write(out, strings(&a["attrs"]["content"]).join("\n"))?,
        "copy_file" => {
            fs::copy(one(&a["inputs"]["src"])?, out)?;
        }
        "sh_binary" | "sh_test" => {
            fs::copy(one(&a["inputs"]["srcs"])?, out)?;
            fs::set_permissions(out, fs::Permissions::from_mode(0o755))?;
        }
        "genrule" => ctx.genrule()?,
        _ => {
            if bazel::execute_action(&ctx)? {
                return Ok(());
            }
        }
    }
    let destination = PathBuf::from(env::var("OUT")?);
    // The cache stores portable file contents. Snapshot declared links
    // before renaming their targets, and recreate source links for consumers.
    let mut links = std::collections::BTreeSet::new();
    for step in list(&a["commands"]) {
        if let Some(source) = step["link"].as_str() {
            let output = one(&step["outputs"])?;
            if output_paths(a).iter().any(|v| v == output) {
                let target = env::current_dir()?.join(source);
                ensure!(
                    fs::read_link(output)? == target && target.is_file(),
                    "changed symlink {output}"
                );
                let dest = destination.join(published_path(a, output)?);
                ensure_parent(&dest)?;
                fs::copy(target, dest)?;
                links.insert(output);
            }
        }
    }
    for path in output_paths(a) {
        if links.contains(path.as_str()) {
            continue;
        }
        if let Some(source) = a["copies"][&path].as_str() {
            let dest = destination.join(output_relative(&path)?);
            ensure_parent(&dest)?;
            copy_output(Path::new(source), &dest)?;
            continue;
        }
        let file = Path::new(&path);
        if list(&a["directories"]).iter().any(|v| v == &path) {
            check_tree(file)?;
            let dest = destination.join(published_path(a, &path)?);
            ensure_parent(&dest)?;
            fs::rename(file, dest)?;
            continue;
        }
        ensure!(
            file.is_file() && !file.is_symlink(),
            "missing regular file {path}"
        );
        if executable(a) || a["executable"] == path {
            fs::set_permissions(file, fs::Permissions::from_mode(0o755))?;
        }
        let dest = destination.join(published_path(a, &path)?);
        ensure_parent(&dest)?;
        fs::rename(file, dest)?;
    }
    Ok(())
}

fn output_relative(path: &str) -> Result<&str> {
    path.strip_prefix(analysis::BIN)
        .context("invalid generated file")
}
pub(crate) fn published_path<'a>(action: &J, path: &'a str) -> Result<&'a str> {
    if action["outputs"].is_array() {
        output_relative(path)
    } else {
        Ok(basename(path))
    }
}
pub(crate) fn output_paths(a: &J) -> Vec<String> {
    if a["outputs"].is_array() {
        strings(&a["outputs"])
    } else {
        vec![s(&a["out"]).into()]
    }
}

pub fn executable(a: &J) -> bool {
    let enabled = |value: &J| value == true || value == 1;
    enabled(&a["attrs"]["is_executable"])
        || (a["kind"] == "genrule" && enabled(&a["attrs"]["executable"]))
        || a["kind"] == "bazel_binary"
}

pub fn genrule_script(a: &J) -> Result<String> {
    let pkg = loader::pkg(s(&a["label"]));
    let script = a["attrs"]["cmd_bash"]
        .as_str()
        .or_else(|| a["attrs"]["cmd"].as_str())
        .context("genrule requires cmd or cmd_bash")?;
    let outputs = output_paths(a);
    let sources = strings(&a["inputs"]["srcs"]);
    let bin = analysis::BIN.trim_end_matches('/');
    let rule_dir = if pkg.is_empty() {
        PathBuf::from(bin)
    } else {
        PathBuf::from(analysis::exec_path(analysis::BIN, pkg))
    };
    let mut expanded = String::new();
    let mut offset = 0;
    // Scan once so an escaped dollar or a dollar in a filename isn't expanded twice.
    let re = regex::Regex::new(
        r"\$(?:[$@<]|\((?:[A-Za-z_][A-Za-z0-9_]*|@D|(?:locations?|execpaths?|rootpaths?)\s+[^)]+)\))",
    )?;
    for token in re.find_iter(script) {
        expanded.push_str(&script[offset..token.start()]);
        offset = token.end();
        let value = match token.as_str() {
            "$$" => "$".to_owned(),
            "$@" => {
                ensure!(outputs.len() == 1, "$@ requires one output");
                outputs[0].clone()
            }
            "$<" => {
                ensure!(sources.len() == 1, "$< requires one source");
                sources[0].clone()
            }
            "$(SRCS)" => shlex::try_join(sources.iter().map(String::as_str))?,
            "$(OUTS)" => shlex::try_join(outputs.iter().map(String::as_str))?,
            "$(@D)" if outputs.len() == 1 => Path::new(&outputs[0])
                .parent()
                .context("missing output directory")?
                .display()
                .to_string(),
            "$(@D)" | "$(RULEDIR)" => rule_dir.display().to_string(),
            "$(BINDIR)" | "$(GENDIR)" => bin.to_owned(),
            expression if !expression.contains(char::is_whitespace) => {
                let name = &expression[2..expression.len() - 1];
                a["make"][name].as_str().unwrap_or(expression).to_owned()
            }
            expression => {
                let (mode, spec) = expression[2..expression.len() - 1]
                    .split_once(char::is_whitespace)
                    .context("invalid location")?;
                let key = loader::label(pkg, spec.trim());
                let locations = &a["locations"][&key];
                ensure!(locations.is_array(), "undeclared location {key}");
                let paths = strings(locations);
                ensure!(
                    mode.ends_with('s') || paths.len() == 1,
                    "{mode} requires one file for {key}"
                );
                let mut value = shlex::try_join(paths.iter().map(|p| {
                    if mode.starts_with("rootpath") {
                        p.strip_prefix(analysis::BIN).unwrap_or(p)
                    } else {
                        p.as_str()
                    }
                }))?;
                if mode == "location" && a["python_locations"] == true && paths[0].ends_with(".py")
                {
                    value.insert_str(0, "python3 ");
                }
                value
            }
        };
        expanded.push_str(&value);
    }
    expanded.push_str(&script[offset..]);
    Ok(expanded)
}

fn stage_tool_runfiles<'a>(
    step: &'a J,
    staged: &mut HashMap<&'a String, (&'a J, &'a J)>,
) -> Result<()> {
    for (exe, inputs) in step["tool_runfiles"].as_object().into_iter().flatten() {
        let empty = &step["tool_empty_runfiles"][exe];
        if let Some(previous) = staged.insert(exe, (inputs, empty)) {
            ensure!(
                previous == (inputs, empty),
                "conflicting runfiles for {exe}"
            );
            continue;
        }
        ensure!(
            Path::new(exe)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
                && Path::new(exe).is_file(),
            "invalid runfiles executable {exe}"
        );
        let tree = PathBuf::from(format!("{exe}.runfiles"));
        ensure_parent(&tree)?;
        fs::create_dir(&tree)?;
        let cwd = env::current_dir()?;
        let mut files = IndexMap::new();
        for path in strings(inputs) {
            let name = analysis::runfile_name(&path)?;
            let target = cwd.join(&path);
            ensure!(target.is_file(), "missing runfile {path} for {exe}");
            ensure!(
                files.insert(name, target).is_none(),
                "conflicting runfile {path}"
            );
        }
        program::link_runfiles(&files, &tree, empty)?;
    }
    Ok(())
}

pub fn run_steps(a: &J) -> Result<()> {
    let mut staged = HashMap::new();
    // Unstamped builds have no workspace status entries. Provide the two
    // declared inputs only to actions that request them.
    for path in [
        "bazel-out/stable-status.txt",
        "bazel-out/volatile-status.txt",
    ] {
        if list(&a["commands"])
            .iter()
            .any(|step| list(&step["inputs"]).iter().any(|p| p == path))
        {
            ensure_parent(Path::new(path))?;
            fs::File::create_new(path)?;
        }
    }
    for step in list(&a["commands"]) {
        ensure!(
            step["missing_executable"] != true,
            "missing executable for {} on {}",
            s(&step["mnemonic"]),
            s(&a["label"])
        );
        stage_tool_runfiles(step, &mut staged)?;
        eprintln!("{} {}", s(&step["mnemonic"]), s(&a["label"]));
        for output in strings(&step["outputs"]) {
            ensure_parent(Path::new(&output))?;
            // A declared tree is an output directory that the tool can
            // populate directly. An empty tree is a valid result too.
            if list(&a["directories"]).iter().any(|v| v == &output) {
                fs::create_dir(&output)
                    .with_context(|| format!("creating output tree {output}"))?;
            }
        }
        if let Some(source) = step["link"].as_str() {
            let target = env::current_dir()?.join(source);
            ensure!(
                !Path::new(source).is_absolute()
                    && Path::new(source)
                        .components()
                        .all(|c| matches!(c, std::path::Component::Normal(_)))
                    && target.is_file(),
                "invalid symlink input {source}"
            );
            if step["executable"] == true {
                ensure!(
                    target.metadata()?.permissions().mode() & 0o111 != 0,
                    "symlink input is not executable: {source}"
                );
            }
            link(Path::new(one(&step["outputs"])?), &target)?;
        } else if step["text"].is_string() || step["template"].is_string() {
            let output = one(&step["outputs"])?;
            if let Some(template) = step["template"].as_str() {
                let mut text = fs::read_to_string(template)?;
                for (key, value) in step["substitutions"]
                    .as_object()
                    .context("template substitutions")?
                {
                    text =
                        text.replace(key, value.as_str().context("expected string substitution")?);
                }
                fs::write(output, text)?;
            } else {
                fs::write(output, s(&step["text"]))?;
            }
            if step["executable"] == true {
                fs::set_permissions(output, fs::Permissions::from_mode(0o755))?;
            }
        } else if let Some(script) = step["shell"].as_str() {
            let mut cmd = shell(script);
            action_env(&mut cmd, a);
            if step["arguments"].is_array() {
                cmd.arg("").args(strings(&step["arguments"]));
            }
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
            let mut cmd = if program.ends_with(".jar") {
                let mut cmd = Command::new("java");
                cmd.args(["-Xmx4g", "-jar"]).args(&argv);
                cmd
            } else {
                let mut cmd = Command::new(program);
                cmd.args(&argv[1..]);
                cmd
            };
            action_env(&mut cmd, a);
            if step["tool_runfiles"].get(program).is_some() {
                cmd.env(
                    "RUNFILES_DIR",
                    env::current_dir()?.join(format!("{program}.runfiles")),
                );
            }
            for (key, value) in step["env"].as_object().into_iter().flatten() {
                cmd.env(key, s(value));
            }
            run(&mut cmd)?
        }
        for p in strings(&step["outputs"]) {
            if list(&a["directories"]).iter().any(|v| v == &p) {
                check_tree(Path::new(&p))
                    .with_context(|| format!("invalid declared directory {p}"))?;
            } else {
                ensure!(Path::new(&p).is_file(), "missing declared output {p}");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_external_headers_without_overwriting_inputs() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let source = tmp.path().join("source");
        let view = tmp.path().join("view");
        fs::create_dir_all(source.join("include/sub"))?;
        fs::create_dir_all(view.join("include"))?;
        fs::write(view.join("include/virtual.h"), "virtual")?;
        fs::write(source.join("include/sub/real.h"), "generated")?;
        link_external_view(&view, &source)?;
        assert_eq!(
            fs::read_to_string(view.join("include/sub/real.h"))?,
            "generated"
        );
        assert_eq!(
            fs::read_to_string(view.join("include/virtual.h"))?,
            "virtual"
        );
        fs::write(source.join("include/virtual.h"), "conflict")?;
        assert!(link_external_view(&view, &source).is_err());
        assert_eq!(
            fs::read_to_string(view.join("include/virtual.h"))?,
            "virtual"
        );
        Ok(())
    }
}
