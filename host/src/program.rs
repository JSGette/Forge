//! Runtime inputs belong to one invocation. Never write into a cached output.
use super::*;
mod options;
mod results;
pub use options::Options;
pub use results::{CacheMode, Output};
use std::os::unix::fs::symlink;

// Resolve the declared tree once, before looking up a test result. A file
// forwarded through providers can belong to any producer in the build graph.
fn resolve_runfiles(
    cfg: &Config,
    a: &J,
    actions: &J,
    results: &HashMap<String, PathBuf>,
) -> Result<IndexMap<String, PathBuf>> {
    let paths: IndexSet<_> = list(&a["runfiles"]).iter().map(s).collect();
    let mut generated = HashMap::new();
    for (id, dir) in results {
        let producer = &actions[id];
        for path in execute::output_paths(producer) {
            if paths.contains(path.as_str()) {
                let source = dir.join(execute::published_path(producer, &path)?);
                ensure!(
                    generated.insert(path.clone(), source).is_none(),
                    "multiple producers of runfile {path}"
                );
            }
        }
    }
    let mut files = IndexMap::new();
    for path in paths {
        let rel = analysis::runfile_name(path)?;
        let source = if path.starts_with(analysis::BIN) {
            generated
                .remove(path)
                .with_context(|| format!("missing generated runfile {path}"))?
        } else {
            cfg.resolved.path(&cfg.src, path)
        };
        ensure!(source.is_file(), "missing runfile {path}");
        ensure!(
            files.insert(rel.to_owned(), source).is_none(),
            "conflicting runfiles at {rel}"
        );
    }
    // Relative targets have already been checked against the rule's
    // declared runfiles. Keep their spelling inside the invocation tree.
    for id in results.keys() {
        for step in list(&actions[id]["commands"]) {
            if let Some(target) = step["relative_link"].as_str() {
                let name = analysis::runfile_name(s(&step["outputs"][0]))?;
                if files.contains_key(&name) {
                    let source = analysis::runfile_name(s(&step["link"]))?;
                    ensure!(
                        files.contains_key(&source),
                        "missing runfile link target {source}"
                    );
                    files.insert(name, target.into());
                }
            }
        }
    }
    Ok(files)
}

pub(crate) fn link_runfiles(
    files: &IndexMap<String, PathBuf>,
    root: &Path,
    empty: &J,
) -> Result<()> {
    fs::create_dir_all(root)?;
    for (rel, source) in files {
        for parent in Path::new(rel).ancestors().skip(1) {
            ensure!(
                !files.contains_key(parent.to_str().context("invalid runfile")?),
                "runfile shadowed by a file: {rel}"
            );
        }
        let dest = root.join(rel);
        execute::ensure_parent(&dest)?;
        symlink(source, dest).with_context(|| format!("linking runfile {rel}"))?;
    }
    for name in strings(empty) {
        let rel = if let Some(external) = name.strip_prefix("../") {
            analysis::runfile_name(&format!("_forge_external/{external}"))?
        } else {
            analysis::runfile_name(&name)?
        };
        // A later merge can supply a real initializer. Never follow a
        // runfile symlink while creating virtual files in the private tree.
        if files.contains_key(&rel) {
            continue;
        }
        for parent in Path::new(&rel).ancestors().skip(1) {
            ensure!(
                !files.contains_key(parent.to_str().context("invalid empty runfile")?),
                "runfile shadowed by a file: {rel}"
            );
        }
        let dest = root.join(rel);
        execute::ensure_parent(&dest)?;
        fs::File::create_new(dest)?;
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
                let name = analysis::runfile_name(p)?;
                Ok(if mode.starts_with("rlocationpath") {
                    name
                } else if let Some(path) = name.strip_prefix("_main/") {
                    path.to_owned()
                } else {
                    format!("../{name}")
                })
            })
            .collect::<Result<Vec<_>>>()?;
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
    files: Option<IndexMap<String, PathBuf>>,
    empty_runfiles: J,
    settings: options::Settings,
}

impl Program<'_> {
    fn attempt(&self, run_number: u32, shard: u32, count: u32) -> Result<results::Outcome> {
        let cfg = self.cfg;
        let temp = tempfile::tempdir_in(&cfg.cache)?;
        let work = temp.path();
        let tree = work.join("runfiles");
        let workspace = tree.join("_main");
        let cwd = if let Some(files) = &self.files {
            fs::create_dir_all(&workspace)?;
            link_runfiles(files, &tree, &self.empty_runfiles)?;
            &workspace
        } else if cfg.sandbox {
            work
        } else {
            &cfg.src
        };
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
            cmd.stdin(Stdio::null()).envs(&cfg.test_env);
        }
        if self.files.is_some() {
            cmd.env("RUNFILES_DIR", &tree)
                .env_remove("RUNFILES_MANIFEST_FILE")
                .env_remove("RUNFILES_MANIFEST_ONLY");
        }
        let status = work.join("shard-status");
        if cfg.test {
            let tmp = work.join("test-tmp");
            fs::create_dir(&tmp)?;
            cmd.env("TEST_TMPDIR", tmp)
                .env("TEST_SIZE", &self.settings.size)
                .env("TEST_TIMEOUT", self.settings.timeout.to_string())
                .env("TEST_TARGET", &cfg.target)
                .env(
                    "TEST_SRCDIR",
                    if self.files.is_some() {
                        &tree
                    } else {
                        &cfg.src
                    },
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
        let mut outcome = results::execute(&mut cmd, cfg, self.settings.timeout)?;
        if count > 1 && !status.is_file() {
            // A process may fail before its sharding setup. Let the retry loop
            // handle that failure, but never cache an unacknowledged shard.
            ensure!(!outcome.passed, "test did not touch TEST_SHARD_STATUS_FILE");
            eprintln!("{}: test did not touch TEST_SHARD_STATUS_FILE", cfg.target);
            outcome.record = None;
        }
        Ok(outcome)
    }
}

pub fn launch(
    cfg: &Config,
    actions: &J,
    target: &str,
    results: &HashMap<String, PathBuf>,
    index: &mut Index,
) -> Result<()> {
    let a = &actions[target];
    let out = &results[target];
    let mut reads = BTreeSet::from([cfg.host.clone(), out.to_owned()]);
    reads.extend(
        strings(&a["sources"])
            .iter()
            .map(|p| cfg.resolved.path(&cfg.src, p)),
    );
    for (key, _) in a["deps"].as_object().into_iter().flatten() {
        reads.insert(results[key].clone());
    }
    let executable = if a["outputs"].is_array() {
        a["executable"]
            .as_str()
            .context("missing executable output")?
    } else {
        s(&a["out"])
    };
    let mut program = Program {
        cfg,
        reads,
        exe: out.join(execute::published_path(a, executable)?),
        args: strings(if a["args"].is_array() {
            &a["args"]
        } else {
            &a["attrs"]["args"]
        }),
        env: IndexMap::new(),
        files: None,
        empty_runfiles: a["empty_runfiles"].clone(),
        settings: cfg
            .test_options
            .settings(if cfg.test { &a["attrs"] } else { &J::Null })?,
    };
    if a["runfiles"].is_array() {
        let files = resolve_runfiles(cfg, a, actions, results)?;
        for source in files.values() {
            // Direct output directories are already mounted and hashed.
            if source.is_absolute() && !source.ancestors().any(|p| program.reads.contains(p)) {
                program.reads.insert(source.clone());
            }
        }
        program.files = Some(files);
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
        ensure!(program.attempt(1, 0, 1)?.passed, "program failed");
        return Ok(());
    }
    let shards = program.settings.shards;
    let flaky = &a["attrs"]["flaky"];
    let attempts = cfg
        .attempts
        .unwrap_or(if flaky == true || flaky == 1 { 3 } else { 1 });
    let mut cache = results::Cache::new(&program, a, index, attempts)?;
    let mut failed = 0u64;
    for run_number in 1..=cfg.runs.unwrap_or(1) {
        for shard in 0..shards {
            if let Some(passed) = cache.lookup(cfg, run_number, shard)? {
                failed += u64::from(!passed);
                continue;
            }
            for attempt in 1..=attempts {
                let outcome = program
                    .attempt(run_number, shard, shards)
                    .with_context(|| {
                        format!(
                            "{} run {run_number}, shard {shard}, attempt {attempt}",
                            cfg.target
                        )
                    })?;
                if !outcome.passed {
                    eprintln!(
                        "{} run {run_number}, shard {shard}, attempt {attempt}: FAILED",
                        cfg.target
                    );
                    if attempt < attempts {
                        continue;
                    }
                    failed += 1;
                } else if cfg.test_output == Output::Summary {
                    eprintln!("{} run {run_number}, shard {shard}: PASSED", cfg.target);
                }
                cache.store(cfg, run_number, shard, outcome)?;
                break;
            }
        }
    }
    ensure!(failed == 0, "{failed} test executions failed");
    Ok(())
}
