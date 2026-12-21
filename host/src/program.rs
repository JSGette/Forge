//! Runtime inputs belong to one invocation. Never write into a cached output.
use super::*;
use std::os::unix::fs::symlink;

fn relative(path: &str) -> &str {
    path.strip_prefix(analysis::BIN).unwrap_or(path)
}

fn runfiles(cfg: &Config, a: &J, results: &HashMap<String, PathBuf>, root: &Path) -> Result<()> {
    let mut generated = HashMap::new();
    for (id, value) in a["deps"].as_object().context("missing dependencies")? {
        let dir = &results[id];
        if let Some(path) = value.as_str() {
            generated.insert(path.to_owned(), dir.join(basename(path)));
        } else {
            for path in strings(value) {
                generated.insert(path.clone(), dir.join(relative(&path)));
            }
        }
    }
    fs::create_dir_all(root)?;
    for path in strings(&a["runfiles"]) {
        let rel = relative(&path);
        ensure!(
            rel.split('/').all(|c| !matches!(c, "" | "." | "..")),
            "invalid runfile {path}"
        );
        let dest = root.join(rel);
        let source = generated
            .remove(&path)
            .unwrap_or_else(|| cfg.resolved.path(&cfg.src, &path));
        ensure!(source.is_file(), "missing runfile {path}");
        execute::ensure_parent(&dest)?;
        symlink(source, dest).with_context(|| format!("linking runfile {rel}"))?;
    }
    Ok(())
}

fn expand(a: &J, text: &str, pattern: &regex::Regex) -> Result<String> {
    let mut value = String::new();
    let mut offset = 0;
    for m in pattern.captures_iter(text) {
        let token = m.get(0).unwrap();
        value.push_str(&text[offset..token.start()]);
        offset = token.end();
        if token.as_str() == "$$" {
            value.push('$');
            continue;
        }
        let mode = &m[1];
        let key = loader::label(loader::pkg(s(&a["label"])), m[2].trim());
        let files = &a["locations"][&key];
        ensure!(files.is_array(), "undeclared location {key}");
        let paths = strings(files);
        ensure!(
            mode.ends_with('s') || paths.len() == 1,
            "{mode} requires one file for {key}"
        );
        let paths = paths
            .iter()
            .map(|p| {
                let path = relative(p);
                if mode.starts_with("rlocationpath") {
                    format!("_main/{path}")
                } else {
                    path.to_owned()
                }
            })
            .collect::<Vec<_>>();
        value.push_str(&paths.join(" "));
    }
    value.push_str(&text[offset..]);
    Ok(value)
}

struct Program<'a> {
    cfg: &'a Config,
    exe: PathBuf,
    reads: BTreeSet<PathBuf>,
    args: Vec<String>,
    env: IndexMap<String, String>,
    files: Option<PathBuf>,
}

impl Program<'_> {
    fn attempt(&self, run_number: u32, shard: u32, count: u32) -> Result<()> {
        let cfg = self.cfg;
        let temp = tempfile::tempdir_in(&cfg.cache)?;
        let work = temp.path();
        let cwd = self
            .files
            .as_deref()
            .unwrap_or(if cfg.sandbox { work } else { &cfg.src });
        let mut cmd = if cfg.sandbox {
            fs::write(work.join("sandbox.json"), serde_json::to_vec(&self.reads)?)?;
            let mut cmd = Command::new(&cfg.host);
            cmd.current_dir(work)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("TMPDIR", work)
                .env("HOME", work)
                .env("SRC", &cfg.src)
                .arg("__program")
                .arg(cwd)
                .arg(&self.exe);
            cmd
        } else {
            let mut cmd = Command::new(&self.exe);
            cmd.current_dir(cwd);
            cmd
        };
        cmd.args(&self.args).args(&cfg.args).envs(&self.env);
        if cfg.test {
            cmd.envs(&cfg.test_env);
        }
        if let Some(root) = &self.files {
            cmd.env("RUNFILES_DIR", root.parent().unwrap())
                .env_remove("RUNFILES_MANIFEST_FILE")
                .env_remove("RUNFILES_MANIFEST_ONLY");
        }
        let status = work.join("shard-status");
        if cfg.test {
            let tmp = work.join("test-tmp");
            fs::create_dir(&tmp)?;
            cmd.env("TEST_TMPDIR", tmp)
                .env("TEST_TARGET", &cfg.target)
                .env(
                    "TEST_SRCDIR",
                    self.files
                        .as_ref()
                        .map(|p| p.parent().unwrap())
                        .unwrap_or(&cfg.src),
                )
                .env(
                    "TEST_WORKSPACE",
                    if self.files.is_some() { "_main" } else { "" },
                )
                .env("TEST_RUN_NUMBER", run_number.to_string())
                .env_remove("TEST_SHARD_INDEX")
                .env_remove("TEST_TOTAL_SHARDS")
                .env_remove("TEST_SHARD_STATUS_FILE");
            if count > 1 {
                cmd.env("TEST_SHARD_INDEX", shard.to_string())
                    .env("TEST_TOTAL_SHARDS", count.to_string())
                    .env("TEST_SHARD_STATUS_FILE", &status);
            }
        }
        run(&mut cmd)?;
        ensure!(
            count == 1 || status.is_file(),
            "test did not touch TEST_SHARD_STATUS_FILE"
        );
        Ok(())
    }
}

pub fn launch(cfg: &Config, a: &J, out: &Path, results: &HashMap<String, PathBuf>) -> Result<()> {
    let mut reads = BTreeSet::from([cfg.host.clone(), out.to_owned()]);
    reads.extend(
        strings(&a["sources"])
            .iter()
            .map(|p| cfg.resolved.path(&cfg.src, p)),
    );
    for (key, _) in a["deps"].as_object().into_iter().flatten() {
        reads.insert(results[key].clone());
    }
    let mut program = Program {
        cfg,
        reads,
        exe: out.join(basename(s(&a["out"]))),
        args: strings(if a["args"].is_array() {
            &a["args"]
        } else {
            &a["attrs"]["args"]
        }),
        env: IndexMap::new(),
        files: None,
    };
    let tree;
    if a["runfiles"].is_array() {
        tree = tempfile::tempdir_in(&cfg.cache)?;
        let root = tree.path().join("_main");
        runfiles(cfg, a, results, &root)?;
        program.reads.insert(tree.path().to_owned());
        program.files = Some(root);
        let pattern =
            regex::Regex::new(r"\$(?:\$|\((locations?|rootpaths?|rlocationpaths?)\s+([^)]+)\))")?;
        for arg in &mut program.args {
            *arg = expand(a, arg, &pattern)?;
        }
        for key in strings(&a["attrs"]["env_inherit"]) {
            if let Ok(value) = env::var(&key) {
                program.env.insert(key, value);
            }
        }
        for (key, value) in a["attrs"]["env"].as_object().into_iter().flatten() {
            let value = value.as_str().context("expected string in env")?;
            program.env.insert(key.clone(), expand(a, value, &pattern)?);
        }
    }
    if !cfg.test {
        return program.attempt(1, 0, 1);
    }
    let shards = match &a["attrs"]["shard_count"] {
        J::Null => 1,
        v => u32::try_from(v.as_i64().context("invalid shard_count")?)
            .context("invalid shard_count")?
            .max(1),
    };
    let flaky = &a["attrs"]["flaky"];
    let attempts = cfg
        .attempts
        .unwrap_or(if flaky == true || flaky == 1 { 3 } else { 1 });
    let mut failed = 0;
    for run_number in 1..=cfg.runs.unwrap_or(1) {
        for shard in 0..shards {
            for attempt in 1..=attempts {
                match program.attempt(run_number, shard, shards) {
                    Ok(()) => break,
                    Err(err) => {
                        eprintln!(
                            "{} run {run_number}, shard {shard}, attempt {attempt}: {err:#}",
                            cfg.target
                        );
                        if attempt == attempts {
                            failed += 1;
                        }
                    }
                }
            }
        }
    }
    ensure!(failed == 0, "{failed} test executions failed");
    Ok(())
}
