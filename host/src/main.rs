use anyhow::{Context, Result, anyhow, bail, ensure};
use indexmap::{IndexMap, IndexSet};
use serde_json::{Value as J, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
mod go;
mod go_cache;
mod go_exec;
mod go_link;
mod loader;
fn list(v: &J) -> &[J] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn s(v: &J) -> &str {
    v.as_str().unwrap_or_default()
}
fn strings(v: &J) -> Vec<String> {
    list(v).iter().map(|x| s(x).to_string()).collect()
}
fn sha(b: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn engine(path: &Path, input: &str) -> Result<String> {
    let mut child = Command::new(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let write = child.stdin.take().unwrap().write_all(input.as_bytes());
    let out = child.wait_with_output()?;
    ensure!(out.status.success(), "Rattle failed");
    write?;
    Ok(String::from_utf8(out.stdout)?)
}
mod analysis;
mod archives;
mod execute;
mod history;
mod java;
mod state;
use history::{Java, Package};
use state::{Index, publish, read};
use std::env;
use std::io::{BufRead, BufReader};
use std::time::Instant;

fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap()
}
fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd
        .status()
        .with_context(|| format!("starting {:?}", cmd.get_program()))?;
    ensure!(
        status.success(),
        "{:?} exited with {status}",
        cmd.get_program()
    );
    Ok(())
}
#[derive(Default)]
struct Config {
    host: PathBuf,
    engine: PathBuf,
    root: PathBuf,
    src: PathBuf,
    cache: PathBuf,
    tools: PathBuf,
    plan: Option<PathBuf>,
    dump: Option<PathBuf>,
    target: String,
    worker: bool,
    fast_link: bool,
    go_linker: go_link::Linker,
    verify: bool,
    graph: bool,
    inspect: bool,
    stop: bool,
    jobs: usize,
}
impl Config {
    fn parse() -> Result<Self> {
        let host = env::current_exe()?;
        let root = host.parent().unwrap().to_owned();
        let mut cfg = Self {
            host,
            engine: root.join("engine"),
            tools: root.join("../scratch"),
            src: root.join("../scratch/bazel"),
            cache: root.join(".cache"),
            root,
            jobs: 3,
            ..Default::default()
        };
        let mut args = env::args().skip(1);
        while let Some(arg) = args.next() {
            let mut value = || {
                args.next()
                    .with_context(|| format!("missing value for {arg}"))
            };
            match arg.as_str() {
                "build" if cfg.target.is_empty() => {}
                "inspect" if cfg.target.is_empty() => cfg.inspect = true,
                "--src" => cfg.src = value()?.into(),
                "--cache" => cfg.cache = value()?.into(),
                "--tools" => cfg.tools = value()?.into(),
                "--plan" => cfg.plan = Some(value()?.into()),
                "--dump" => cfg.dump = Some(value()?.into()),
                "--go-linker" => cfg.go_linker = go_link::Linker::parse(&value()?)?,
                a if a.starts_with("--go-linker=") => {
                    cfg.go_linker = go_link::Linker::parse(&a["--go-linker=".len()..])?
                }
                "--fast-link" => cfg.fast_link = true,
                "--worker" => cfg.worker = true,
                "--stop-worker" => cfg.stop = true,
                "--verify" => cfg.verify = true,
                "--graph" => cfg.graph = true,
                "-j" | "--jobs" => cfg.jobs = value()?.parse()?,
                a if a.starts_with("-j") => cfg.jobs = a[2..].parse()?,
                "-h" | "--help" => {
                    println!(
                        "forge inspect //pkg:target --src DIR > targets.json\nforge [build] [//pkg:target] [-j N] [--src DIR] [--tools DIR] [--cache DIR] [--graph] [--fast-link] [--go-linker auto|system|lld] [--dump FILE] [--verify] [--worker | --stop-worker] [--plan FILE]"
                    );
                    std::process::exit(0)
                }
                a if !a.starts_with('-') && cfg.target.is_empty() => cfg.target = a.into(),
                _ => bail!("unexpected argument {arg}"),
            }
        }
        ensure!(cfg.jobs > 0, "jobs must be positive");
        if cfg.target.is_empty() {
            cfg.target = if cfg.plan.is_some() {
                "bazel"
            } else {
                "//src:bazel"
            }
            .into()
        }
        ensure!(
            cfg.plan.is_some() != cfg.target.starts_with("//")
                && !(cfg.plan.is_some() && cfg.dump.is_some()),
            "expected a BUILD label or separate --plan"
        );
        if cfg.inspect {
            ensure!(
                !(cfg.stop
                    || cfg.graph
                    || cfg.worker
                    || cfg.verify
                    || cfg.plan.is_some()
                    || cfg.dump.is_some()),
                "inspect only accepts a BUILD target and --src"
            );
            cfg.src = cfg.src.canonicalize()?;
            return Ok(cfg);
        }
        fs::create_dir_all(&cfg.cache)?;
        cfg.cache = cfg.cache.canonicalize()?;
        if !cfg.stop {
            cfg.src = cfg.src.canonicalize()?;
            cfg.tools = cfg.tools.canonicalize()?;
            if let Some(p) = cfg.plan.as_mut() {
                *p = p.canonicalize()?
            }
        }
        Ok(cfg)
    }
}
struct Job {
    key: String,
    paths: Vec<PathBuf>,
    record: String,
    deps: IndexMap<String, String>,
    package: Option<Package>,
    system: String,
}
struct Running {
    job: Job,
    started: Instant,
    work: tempfile::TempDir,
    java: Option<Java>,
    pointer: Option<PathBuf>,
    prev: Option<PathBuf>,
}
struct Store<'a> {
    cfg: &'a Config,
    index: Index,
    system: String,
    actions: J,
    costs: J,
    changed_costs: bool,
    results: HashMap<String, PathBuf>,
    pending: HashMap<String, Job>,
    running: HashMap<String, Running>,
}
impl Store<'_> {
    fn probe(&mut self, query: &str) -> Result<(String, String)> {
        let cfg = self.cfg;
        let (action, extra) = query.split_once(" |").context("probe")?;
        let mut parts = action.split_whitespace();
        let name = parts.next().unwrap();
        ensure!(
            name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric()),
            "invalid action {name}"
        );
        let deps: IndexMap<String, String> = parts
            .map(|t| {
                let (k, v) = t.split_once('=').unwrap();
                (k.to_string(), v.to_string())
            })
            .collect();
        let mut record = format!("{} {query}", self.system);
        let mut paths = vec![cfg.host.clone(), cfg.engine.clone()];
        let mut package = None;
        if let Some(plan) = &cfg.plan {
            let dir = plan.parent().unwrap();
            paths.push(dir.join("rules").join(name));
            for x in extra.split_whitespace() {
                paths.push(if let Some(p) = x.strip_prefix('@') {
                    cfg.tools.join(p)
                } else if let Some(p) = x.strip_prefix('+') {
                    dir.join(p)
                } else {
                    cfg.src.join(x)
                })
            }
        } else {
            let a = &self.actions[name];
            paths.extend(strings(&a["sources"]).iter().map(|p| cfg.src.join(p)));
            paths.extend(strings(&a["tools"]).iter().map(|p| cfg.tools.join(p)));
            // rules_go passes only pkg.x to -arc. Keep implementation
            // archives in the link key and whole outputs for generated inputs.
            if a["adapter"] == "go" && a["kind"] == "go_library" {
                record = format!("{} {name}", self.system);
                for (id, digest) in &deps {
                    let generated = ["srcs", "embedsrcs", "embed"]
                        .iter()
                        .any(|field| list(&a["generated"][*field]).iter().any(|v| s(v) == id));
                    if a["deps"][id]["kind"] == "go_library" && !generated {
                        record += &format!(" {id}=export");
                        paths.push(self.results[id].join("pkg.x"));
                    } else {
                        record += &format!(" {id}={digest}");
                    }
                }
                record += " |";
            }
            if a["kind"] == "rust_shared_library" {
                paths.extend([
                    cfg.root.join("ffi/Cargo.toml"),
                    cfg.root.join("ffi/Cargo.lock"),
                ])
            }
            if a["kind"] == "package_zip" {
                package = Package::profile(a, &self.actions);
                if let Some(p) = &package {
                    paths.push(cfg.src.join(&p.source))
                }
            }
            record += &a.to_string();
        }
        let key = self.index.digest(&paths, &record)?;
        let entry = cfg.cache.join(&key);
        self.pending.insert(
            name.into(),
            Job {
                key,
                paths,
                record,
                deps,
                package,
                system: self.system.clone(),
            },
        );
        let mut out = entry.join("out");
        if !out.is_dir() {
            let reference = read(entry.join("reuse"));
            let id = s(&reference["key"]);
            if id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
                out = cfg.cache.join(id).join("out")
            }
        }
        if !out.is_dir() {
            return Ok(("-".into(), "-".into()));
        }
        if let Some(w) = &mut self.index.watches {
            w.path(&entry.join("digest"))?;
        }
        let expected = fs::read_to_string(entry.join("digest"))
            .ok()
            .filter(|v| v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit()))
            .unwrap_or_else(|| "-".into());
        let actual = self.index.digest(std::slice::from_ref(&out), "")?;
        if expected == actual {
            self.pending.remove(name);
        }
        self.results.insert(name.into(), out);
        Ok((expected, actual))
    }
    fn start(&mut self, name: &str) -> Result<Command> {
        let job = self.pending.remove(name).context("unknown action")?;
        let cfg = self.cfg;
        let started = Instant::now();
        let dir = cfg.cache.join(&job.key);
        if dir.exists() {
            fs::remove_dir_all(dir)?
        }
        let work = tempfile::tempdir_in(&cfg.cache)?;
        let tmp = work.path();
        let out = tmp.join("stage/out");
        fs::create_dir_all(&out)?;
        let mut java = None;
        let mut prev = None;
        let mut pointer = None;
        let mut cmd = if let Some(plan) = &cfg.plan {
            eprintln!("run {name} {}", &job.key[..12]);
            let mut cmd = Command::new("bash");
            cmd.args(["-euo", "pipefail"])
                .arg(&job.paths[2])
                .env("PLAN", plan.parent().unwrap());
            cmd
        } else {
            let mut a = self.actions[name].clone();
            eprintln!("run {} {}", s(&a["label"]), &job.key[..12]);
            if a["kind"] == "java_binary" {
                java = Some(Java::prepare(
                    cfg,
                    &mut self.index,
                    &mut a,
                    &job.paths,
                    &job.record,
                )?);
                prev = a["delta"]["previous"].as_str().map(PathBuf::from)
            }
            if let Some(p) = &job.package {
                pointer = p.prepare(cfg, &mut self.index, &job, &self.results, &mut a)?
            }
            fs::write(tmp.join("action.json"), serde_json::to_vec(&a)?)?;
            let mut cmd = Command::new(&cfg.host);
            cmd.arg("__execute");
            cmd
        };
        let t = cfg.tools.display();
        cmd.current_dir(tmp)
            .env_clear()
            .env(
                "PATH",
                format!("{t}/jdk/bin:{t}/proto/bin:{t}/rust/bin:/usr/bin:/bin"),
            )
            .env("JAVA_HOME", cfg.tools.join("jdk"))
            .env("HOME", tmp)
            .env("TMPDIR", tmp)
            .env("WORK", tmp)
            .env("OUT", &out)
            .env("PYTHONPATH", tmp.join("execroot"))
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("RUNFILES_DIR", tmp.join("execroot/runfiles"))
            .env("SRC", &cfg.src)
            .env(
                "PLAN",
                cfg.plan
                    .as_ref()
                    .map(|p| p.parent().unwrap())
                    .unwrap_or(&cfg.root),
            )
            .env("TOOLS", &cfg.tools)
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .env("SOURCE_DATE_EPOCH", "1577836800")
            .stdout(std::io::stderr())
            .stdin(Stdio::null());
        for dep in job.deps.keys() {
            cmd.env(format!("DEP_{dep}"), &self.results[dep]);
        }
        self.running.insert(
            name.into(),
            Running {
                job,
                started,
                work,
                java,
                pointer,
                prev,
            },
        );
        Ok(cmd)
    }
    fn finish(&mut self, name: &str) -> Result<String> {
        let Running {
            job,
            started,
            work,
            java,
            pointer,
            prev,
        } = self.running.remove(name).unwrap();
        let tmp = work.path();
        let entry = self.cfg.cache.join(&job.key);
        let stage = tmp.join("stage");
        let mut out = stage.join("out");
        let reuse = prev.is_some() && tmp.join("unchanged").is_file();
        if let Some(p) = &prev {
            java.as_ref().unwrap().validate(&mut self.index, p)?;
            if reuse {
                fs::remove_dir(&out)?;
                out = p.join("out");
                publish(
                    stage.join("reuse"),
                    &json!({"key":p.file_name().unwrap().to_string_lossy()}),
                )?
            }
        }
        ensure!(
            fs::read_dir(&out)?.next().is_some(),
            "{name} produced nothing"
        );
        ensure!(
            self.index.digest(&job.paths, &job.record)? == job.key,
            "inputs changed during {name}"
        );
        for (k, v) in job.deps {
            ensure!(
                self.index
                    .digest(std::slice::from_ref(&self.results[&k]), "")?
                    == v,
                "{k} changed during {name}"
            )
        }
        let result = if self.index.watches.is_some() {
            self.index.output(&out, &entry)?
        } else {
            self.index.digest(&[out], "")?
        };
        fs::write(stage.join("digest"), &result)?;
        if tmp.join("patched").is_file() {
            let from = self
                .index
                .digest(&[prev.as_ref().unwrap().join("out")], "")?;
            let members: J = serde_json::from_slice(&fs::read(tmp.join("patched"))?)?;
            publish(
                stage.join("class-delta"),
                &json!({"from":from,"to":result,"members":members}),
            )?;
        }
        fs::rename(&stage, &entry)?;
        if let Some(p) = pointer
            && tmp.join("blocks").is_file()
        {
            let blocks: J = serde_json::from_slice(&fs::read(tmp.join("blocks"))?)?;
            publish(p, &json!({"key":job.key,"digest":result,"blocks":blocks}))?;
        }
        if let Some(w) = &mut self.index.watches {
            // A probe may have observed a missing or corrupt digest before
            // this action repaired it. Record the newly published file.
            let marker = entry.join("digest");
            w.node(&marker, &marker.symlink_metadata()?)?;
            let ms = started.elapsed().as_millis().clamp(1, 86_400_000) as u64;
            let old = self.costs[name].as_u64().unwrap_or(ms).min(86_400_000);
            self.costs[name] = json!((3 * old + ms + 2) / 4);
            self.changed_costs = true;
        }
        let producer = if reuse { prev.unwrap() } else { entry };
        if let Some(j) = java {
            j.remember(&mut self.index, &producer)?
        }
        self.results.insert(name.into(), producer.join("out"));
        if !self.actions.is_null() {
            eprintln!(
                "elapsed {:.3}s {}",
                started.elapsed().as_secs_f64(),
                s(&self.actions[name]["label"])
            )
        }
        Ok(result)
    }
}
fn build(mut cfg: Config) -> Result<()> {
    ensure!(
        (!cfg.fast_link && cfg.go_linker == go_link::Linker::Auto)
            || (!cfg.inspect
                && !cfg.stop
                && cfg.plan.is_none()
                && cfg.src.join("go.work").is_file()),
        "--fast-link and --go-linker require a Go BUILD target"
    );
    if cfg.inspect {
        let mut loader = loader::Loader::new(&cfg.src)?;
        loader.visit(&cfg.target)?;
        let order = engine(&cfg.engine, &analysis::records(&loader, "@inspect"))?;
        let mut graph = IndexMap::new();
        for index in order.lines() {
            let (key, rule) = loader
                .nodes
                .get_index(index.parse()?)
                .context("invalid node ID")?;
            graph.insert(
                key,
                json!({"kind":rule.kind,"attrs":rule.attrs,"edges":rule.edges}),
            );
        }
        ensure!(graph.len() == loader.nodes.len(), "incomplete traversal");
        eprintln!(
            "Loaded {} nodes. External dependencies are leaves. No action analysis or execution.",
            graph.len()
        );
        serde_json::to_writer_pretty(std::io::stdout().lock(), &graph)?;
        return Ok(());
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(cfg.cache.join(".lock"))?;
    lock.lock()?;
    if cfg.stop {
        return java::stop(&cfg.cache);
    }
    let go = if cfg.plan.is_none() && cfg.src.join("go.work").is_file() {
        cfg.go_linker = cfg.go_linker.resolve(&cfg.root)?;
        Some(go_cache::Cache::new(&cfg))
    } else {
        None
    };
    if let Some(cache) = &go
        && !cfg.verify
        && !cfg.graph
        && cfg.dump.is_none()
        && let Some(out) = cache.hit()
    {
        println!("{}", out.display());
        return Ok(());
    }
    let mut index = Index::new(&cfg.cache, cfg.verify);
    let costs = go
        .as_ref()
        .map(|cache| read(&cache.costs))
        .filter(J::is_object)
        .unwrap_or_else(|| json!({}));
    let timed = go.is_some() && !cfg.graph && !costs.as_object().unwrap().is_empty();
    let mut target = cfg.target.clone();
    let mut actions = J::Null;
    let mut lines = String::new();
    if let Some(plan) = &cfg.plan {
        for line in fs::read_to_string(plan)?.lines() {
            let l = line.split('#').next().unwrap().trim();
            if !l.is_empty() {
                lines += l;
                lines.push('\n')
            }
        }
    } else {
        let mut graph = if let Some(cache) = &go {
            let mut graph = go::analyze(&cfg, &mut index, cache)?;
            go_link::configure(&cfg, &mut graph);
            graph
        } else {
            state::graph(&cfg)?
        };
        if let Some(p) = &cfg.dump {
            fs::write(p, serde_json::to_vec_pretty(&graph)?)?
        }
        actions = graph["actions"].take();
        for (k, a) in actions.as_object().unwrap() {
            if a["label"] == graph["root"] {
                target = k.clone()
            }
            if timed {
                let ms = costs[k].as_u64().unwrap_or(1).min(86_400_000);
                lines += &format!("{ms} ");
            }
            lines += &format!(
                "{k} {} |\n",
                a["deps"]
                    .as_object()
                    .unwrap()
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
    }
    let input = format!(
        "{target}\n{}\n{}\n{lines}.\n",
        cfg.jobs,
        if cfg.graph {
            "plan"
        } else if timed {
            "timed"
        } else {
            "build"
        }
    );
    if cfg.graph {
        let output = engine(&cfg.engine, &input)?;
        if cfg.plan.is_some() {
            print!("{output}")
        } else {
            for line in output.lines() {
                println!(
                    "{}",
                    line.split('|')
                        .next()
                        .unwrap()
                        .split_whitespace()
                        .map(|k| s(&actions[k]["label"]))
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            }
        }
        return Ok(());
    }
    let system = index.digest(&[PathBuf::from("/var/lib/dpkg/status")], "")?;
    let mut store = Store {
        cfg: &cfg,
        index,
        system,
        actions,
        costs,
        changed_costs: false,
        results: HashMap::new(),
        pending: HashMap::new(),
        running: HashMap::new(),
    };
    let mut child = Command::new(&cfg.engine)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdin.take().unwrap();
    pipe.write_all(input.as_bytes())?;
    let reader = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    let result = std::thread::scope(|scope| -> Result<()> {
        for line in reader.lines() {
            let line = line?;
            let (op, data) = line.split_once(' ').unwrap_or((&line, ""));
            match op {
                "probe" => {
                    let (x, y) = store.probe(data)?;
                    writeln!(pipe, "{x}\n{y}")?;
                }
                "start" => {
                    let mut cmd = store.start(data)?;
                    let name = data.to_owned();
                    let tx = tx.clone();
                    scope.spawn(move || {
                        let _ = tx.send((name, run(&mut cmd)));
                    });
                }
                "wait" => {
                    let (name, status) = rx.recv()?;
                    let digest = status
                        .and_then(|_| store.finish(&name))
                        .unwrap_or_else(|e| {
                            eprintln!("forge: failed {name}: {e:#}");
                            "-".into()
                        });
                    writeln!(pipe, "{name}\n{digest}")?;
                }
                "done" => {
                    ensure!(child.wait()?.success(), "planner failed");
                    store.index.save()?;
                    if let Some(cache) = &go {
                        if store.changed_costs {
                            publish(&cache.costs, &store.costs)?;
                        }
                        if let Some(watches) = store.index.watches.take() {
                            cache.remember(watches, &store.results, data)?;
                        }
                    }
                    println!("{}", store.results[data].display());
                    return Ok(());
                }
                _ => bail!("unknown planner command {line}"),
            }
        }
        bail!("planner failed")
    });
    drop(pipe);
    let _ = child.wait();
    result
}
fn dispatch() -> Result<()> {
    match env::args().nth(1).as_deref() {
        Some("__execute") => execute::execute(),
        Some("__seed") => {
            archives::seed(
                Path::new(&env::args().nth(2).context("missing ZIP")?),
                &env::current_exe()?.with_file_name("engine"),
            )?;
            Ok(())
        }
        _ => build(Config::parse()?),
    }
}
fn main() {
    if let Err(e) = dispatch() {
        eprintln!("forge: {e:#}");
        std::process::exit(1)
    }
}
