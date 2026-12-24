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
mod bzlmod;
mod credentials;
mod isolate;
mod loader;
#[cfg(target_os = "linux")]
mod namespace;
mod platform;
mod program;
mod query;
mod rc;
mod remote;
mod targets;
mod telemetry;
mod toolchains;
fn list(v: &J) -> &[J] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn s(v: &J) -> &str {
    v.as_str().unwrap_or_default()
}
fn strings(v: &J) -> Vec<String> {
    list(v).iter().map(|x| s(x).to_string()).collect()
}
fn random_id() -> Result<String> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    bytes[6] = bytes[6] & 15 | 64;
    bytes[8] = bytes[8] & 63 | 128;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}
fn uuid() -> Result<String> {
    let id = random_id()?;
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &id[..8],
        &id[8..12],
        &id[12..16],
        &id[16..20],
        &id[20..]
    ))
}
fn sha(b: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(b))
}
mod adapters;
mod watches;
use adapters::{Adapters, bazel, datadog};

use datadog::{go_exec, go_link};
mod analysis;
mod execute;
mod rules_rs;
mod scheduler;
mod state;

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
    settings: loader::Settings,
    adapters: Adapters,
    telemetry: telemetry::Options,
    credentials: credentials::Options,
    modules: bzlmod::Options,
    resolved: bzlmod::Resolution,
    host: PathBuf,
    root: PathBuf,
    src: PathBuf,
    cache: PathBuf,
    output_cache: Option<PathBuf>,
    bootstrap: J,
    llvm: Option<PathBuf>,
    tools: PathBuf,
    plan: Option<PathBuf>,
    dump: Option<PathBuf>,
    target: String,
    worker: bool,
    sandbox: bool,
    remote_cache: Option<remote::Cache>,
    remote_executor: Option<String>,
    remote_instance: String,
    fast_link: bool,
    go_linker: go_link::Linker,
    verify: bool,
    graph: bool,
    inspect: bool,
    test: bool,
    test_options: program::Options,
    test_cache: program::CacheMode,
    test_output: program::Output,
    more_targets: Vec<String>,
    output_groups: Vec<String>,
    keep_going: Option<bool>,
    discard_intermediates: bool,
    deduplicate_intermediates: bool,
    test_tags: Vec<String>,
    runs: Option<u32>,
    attempts: Option<u32>,
    test_env: IndexMap<String, String>,
    action_env: std::collections::BTreeMap<String, String>,
    run: bool,
    args: Vec<String>,
    query: query::Query,
    stop: bool,
    jobs: usize,
}
// BazelRulesModule at 1d29529090d6, options marked both DEPRECATED and NO_OP.
// A trailing '=' denotes an option that consumes one value, even if it starts with '-'.
fn obsolete(arg: &str) -> Option<bool> {
    let key = arg.strip_prefix("--")?;
    for entry in include_str!("obsolete_flags.txt").lines() {
        if let Some(name) = entry.strip_suffix('=') {
            if name == key {
                return Some(true);
            }
        } else if key == entry || key.strip_prefix("no") == Some(entry) {
            return Some(false);
        }
    }
    None
}
impl Config {
    fn tool_bins(&self) -> [PathBuf; 3] {
        ["jdk/bin", "proto/bin", "rust/bin"].map(|p| self.tools.join(p))
    }
    fn action_path(&self) -> Result<std::ffi::OsString> {
        Ok(env::join_paths(
            self.llvm
                .iter()
                .map(|p| p.join("bin"))
                .chain(self.tool_bins())
                .chain([PathBuf::from("/usr/bin"), PathBuf::from("/bin")]),
        )?)
    }
    fn output(&self, path: &Path) -> PathBuf {
        match (&self.output_cache, path.strip_prefix(&self.cache)) {
            (Some(base), Ok(sub)) => base.join(sub),
            _ => path.to_owned(),
        }
    }
    fn parse() -> Result<Self> {
        let host = env::current_exe()?;
        let root = host.parent().unwrap().to_owned();
        let mut cfg = Self {
            host,
            tools: root.join("../scratch"),
            src: root.join("../scratch/bazel"),
            cache: root.join(".cache"),
            root,
            jobs: 3,
            ..Default::default()
        };
        #[cfg(feature = "standalone")]
        bzlmod::bootstrap::defaults(&mut cfg);
        let mut cache_endpoint = None;
        let mut explicit_src = false;
        let mut explicit_cache = false;
        let mut sandbox = None;
        let (options, mut tail) = rc::arguments()?;
        for option in options {
            let arg = option.name.as_str();
            let mut parameter = option.value;
            let mut value = || {
                parameter
                    .take()
                    .with_context(|| format!("missing value for {arg}"))
            };
            if let Some(takes_value) = obsolete(arg) {
                if takes_value {
                    value()?;
                }
                continue;
            }
            match arg {
                "build" if cfg.target.is_empty() => {}
                "test" if cfg.target.is_empty() => cfg.test = true,
                "run" if cfg.target.is_empty() => cfg.run = true,
                "query" | "cquery" | "aquery" if cfg.target.is_empty() => {
                    cfg.inspect = arg == "query";
                    cfg.query.command = arg.to_owned();
                }
                "-k" | "--keep_going" => cfg.keep_going = Some(true),
                "--nokeep_going" => cfg.keep_going = Some(false),
                "--deduplicate_intermediates" => cfg.deduplicate_intermediates = true,
                "--discard_intermediates" => cfg.discard_intermediates = true,
                "--define" => {
                    let pair = value()?;
                    let (name, v) = pair
                        .split_once('=')
                        .context("--define requires NAME=VALUE")?;
                    ensure!(!name.is_empty(), "missing define name");
                    cfg.settings.defines.insert(name.to_owned(), v.to_owned());
                }
                "-c" | "--compilation_mode" => {
                    let mode = value()?;
                    ensure!(
                        matches!(mode.as_str(), "dbg" | "opt" | "fastbuild"),
                        "expected dbg, opt or fastbuild"
                    );
                    cfg.settings.mode = Some(mode);
                }
                "--strip" => {
                    let strip = value()?;
                    ensure!(
                        matches!(strip.as_str(), "always" | "sometimes" | "never"),
                        "expected --strip=always, sometimes or never"
                    );
                    cfg.settings.strip = (strip != "sometimes").then_some(strip);
                }
                "--output" => cfg.query.output = value()?,
                "--output_groups" => {
                    let groups = value()?;
                    for group in groups.split(',') {
                        ensure!(
                            !group.trim_start_matches(['+', '-']).is_empty(),
                            "empty output group"
                        );
                        cfg.output_groups.push(group.to_owned());
                    }
                }
                "--test_tag_filters" => {
                    cfg.test_tags = value()?
                        .split(',')
                        .filter(|v| !v.is_empty())
                        .map(str::to_owned)
                        .collect()
                }
                "--cache_test_results" | "-t" => {
                    cfg.test_cache =
                        program::CacheMode::parse(parameter.take().as_deref().unwrap_or("yes"))?;
                }
                "--nocache_test_results" | "-t-" => cfg.test_cache = program::CacheMode::No,
                "--test_size_filters" | "--test_timeout_filters" | "--test_lang_filters" => {
                    cfg.test_options.filter(arg, &value()?)?;
                }
                "--test_timeout" => cfg.test_options.timeout(&value()?)?,
                "--test_sharding_strategy" => cfg.test_options.sharding(&value()?)?,
                "--test_output" => cfg.test_output = program::Output::parse(&value()?)?,
                "--runs_per_test" => {
                    let runs = value()?.parse()?;
                    ensure!(runs > 0, "--runs_per_test requires a positive count");
                    cfg.runs = Some(runs);
                }
                "--flaky_test_attempts" => {
                    let v = value()?;
                    cfg.attempts = if v == "default" {
                        None
                    } else {
                        let count = v.parse()?;
                        ensure!(
                            (1..=10).contains(&count),
                            "--flaky_test_attempts requires 1..10 or default"
                        );
                        Some(count)
                    };
                }
                "--test_env" => {
                    let spec = value()?;
                    let (key, v) = spec
                        .split_once('=')
                        .map(|(k, v)| (k, v.to_owned()))
                        .unwrap_or_else(|| (&spec, env::var(&spec).unwrap_or_default()));
                    ensure!(!key.is_empty(), "missing test environment variable name");
                    cfg.test_env.insert(key.into(), v);
                }
                "--test_arg" | "--test_filter" => cfg.args.push(value()?),
                "inspect" if cfg.target.is_empty() => cfg.inspect = true,
                "mod" => {
                    let sub = value()?;
                    ensure!(
                        matches!(sub.as_str(), "graph" | "resolve" | "show_repo"),
                        "expected mod graph, resolve or show_repo"
                    );
                    cfg.modules.command = Some(sub)
                }
                "toolchains" => cfg.modules.command = Some(arg.to_owned()),
                "--credential_helper" | "--experimental_credential_helper" => {
                    cfg.credentials.helpers.push(value()?)
                }
                "--credential_helper_timeout" | "--experimental_credential_helper_timeout" => {
                    cfg.credentials.timeout = Some(credentials::duration(&value()?)?)
                }
                "--credential_helper_cache_duration"
                | "--experimental_credential_helper_cache_duration" => {
                    cfg.credentials.ttl = Some(credentials::duration(&value()?)?)
                }
                "--repo_env" | "--action_env" => {
                    let spec = value()?;
                    let (key, val) = match spec.split_once('=') {
                        Some((k, v)) => (k, Some(v.to_owned())),
                        None => (spec.as_str(), env::var(&spec).ok()),
                    };
                    ensure!(
                        !key.is_empty(),
                        "missing environment variable name for {arg}"
                    );
                    if arg == "--action_env" {
                        if let Some(val) = val {
                            cfg.action_env.insert(key.into(), val);
                        } else {
                            cfg.action_env.remove(key);
                        }
                    } else if let Some(val) = val {
                        cfg.modules.repo_env.insert(key.into(), val);
                    } else {
                        cfg.modules.repo_env.remove(key);
                    }
                }
                "--download_sha256" => {
                    let pair = value()?;
                    let (url, digest) = pair.rsplit_once('=').context("expected URL=SHA256")?;
                    ensure!(
                        !url.is_empty()
                            && digest.len() == 64
                            && digest.bytes().all(|b| b.is_ascii_hexdigit()),
                        "expected URL=SHA256"
                    );
                    let hash = digest.to_ascii_lowercase();
                    let previous = cfg
                        .modules
                        .download_pins
                        .entry(url.to_owned())
                        .or_insert_with(|| hash.clone());
                    ensure!(previous == &hash, "conflicting download pins for {url}");
                }
                "--registry" => cfg.modules.registry.push(value()?),
                "--override_module" | "--override_repository" => {
                    let pair = value()?;
                    let (name, path) = pair.split_once('=').context("expected name=path")?;
                    let map = if arg == "--override_module" {
                        &mut cfg.modules.overrides
                    } else {
                        &mut cfg.modules.repos
                    };
                    map.insert(
                        name.trim_start_matches('@').into(),
                        Path::new(path).canonicalize()?,
                    );
                }
                "--extra_toolchains" => cfg
                    .modules
                    .extra
                    .extend(value()?.split(',').map(str::to_owned)),
                "--extra_execution_platforms" => cfg
                    .modules
                    .exec
                    .extend(value()?.split(',').map(str::to_owned)),
                "--platforms" => cfg.modules.target = Some(value()?),
                "--ignore_dev_dependency" => cfg.modules.nodev = true,
                "--adapters" => cfg.adapters = Adapters::parse(&value()?)?,
                "--prepared-go" => cfg.modules.prepared_go = true,
                "--offline" => cfg.modules.offline = true,
                "--lockfile_mode" => {
                    cfg.modules.lock = value()?;
                    ensure!(
                        matches!(cfg.modules.lock.as_str(), "error" | "off" | "read"),
                        "expected read, error or off"
                    )
                }
                "--trace" | "--otel-trace" => cfg.telemetry.trace = Some(value()?.into()),
                "--profile" => cfg.telemetry.profile = Some(value()?.into()),
                "--log-json" => cfg.telemetry.logs = Some(value()?.into()),
                "--otel-endpoint" => cfg.telemetry.endpoint = Some(value()?),
                "--bes-backend" | "--bes_backend" => cfg.telemetry.backend = Some(value()?),
                "--bes-project-id" | "--bes_project_id" => cfg.telemetry.project = value()?,
                "--build-event-json-file" | "--build_event_json_file" => {
                    cfg.telemetry.bep = Some(value()?.into())
                }
                "--build-event-binary-file" | "--build_event_binary_file" => {
                    cfg.telemetry.binary = Some(value()?.into())
                }
                "--src" => {
                    cfg.src = value()?.into();
                    explicit_src = true;
                }
                "--cache" => {
                    cfg.cache = value()?.into();
                    explicit_cache = true;
                }
                "--tools" => cfg.tools = value()?.into(),
                "--plan" => cfg.plan = Some(value()?.into()),
                "--dump" => cfg.dump = Some(value()?.into()),
                "--go-linker" => cfg.go_linker = go_link::Linker::parse(&value()?)?,
                "--fast-link" => cfg.fast_link = true,
                "--remote_cache" => cache_endpoint = Some(value()?),
                "--remote_executor" => {
                    let url = value()?;
                    ensure!(
                        url.starts_with("grpc://") || url.starts_with("grpcs://"),
                        "expected grpc:// or grpcs:// remote executor"
                    );
                    cfg.remote_executor = Some(url);
                }
                "--remote_instance_name" => cfg.remote_instance = value()?,
                "--sandbox" => sandbox = Some(true),
                "--no-sandbox" => sandbox = Some(false),
                "--worker" => cfg.worker = true,
                "--stop-worker" => cfg.stop = true,
                "--verify" => cfg.verify = true,
                "--graph" => cfg.graph = true,
                "-j" | "--jobs" => cfg.jobs = value()?.parse()?,
                a if a.starts_with("-j") => cfg.jobs = a[2..].parse()?,
                "-h" | "--help" => {
                    println!(
                        "forge query|cquery|aquery EXPR [--output label|label_kind|json]\nforge run LABEL [-- ARGS...]\nforge test LABEL... [--test_tag_filters=LIST] [--test_size_filters=LIST] [--test_lang_filters=LIST] [--test_timeout_filters=LIST] [--test_timeout=SECONDS] [--test_sharding_strategy=explicit|disabled|forced=N] [--test_env=NAME=VALUE] [--cache_test_results=auto|yes|no] [--test_output=all|errors|summary|streamed] [--runs_per_test=N] [--flaky_test_attempts=N] [-- ARGS...]\nforge build LABEL_OR_PATTERN... [--output_groups=LIST] [-k] [-c fastbuild|dbg|opt] [--define NAME=VALUE]\nConfiguration: --workspace_rc --bazelrc=FILE --config=NAME --ignore_all_rc_files\nProject adapters: --adapters=bazel,datadog (default) or --adapters=none\nUse --sandbox for per-action filesystem and network isolation.\nRemote services: --remote_cache URL (http, https, grpc, grpcs), --remote_executor URL, --remote_instance_name NAME\nAuthentication: --credential_helper [DOMAIN=]PATH (repeatable), --credential_helper_timeout 10s, --credential_helper_cache_duration 30m"
                    );
                    if cfg!(feature = "standalone") {
                        println!(
                            "Forge standalone for {}\nforge build //:forge [-j N] [--src DIR] [--offline]\nforge test //:forge-tests [--offline]\nforge mod resolve //:forge [--offline]\nWithout --src, Forge uses its embedded sources. Defaults to .forge/tools and .forge/cache.\nUse --dump FILE, --trace FILE, --profile FILE, --graph, --verify or --offline.",
                            platform::TRIPLE
                        );
                        if platform::AGENT {
                            println!(
                                "forge build //cmd/agent:agent [-j N] [--src DIR] [--tools DIR] [--cache DIR]\nOmit --src to fetch the pinned Agent checkout."
                            );
                        }
                        std::process::exit(0)
                    }
                    println!(
                        "forge build //:forge | //:forge-standalone | //:forge-tests (from the Forge checkout)\nforge test //pkg:rust_test [--src DIR] [--offline]\nforge mod graph|resolve|show_repo [@name] --src DIR [--registry URL] [--lockfile_mode read|error|off] [--offline]\nforge toolchains --src DIR [--extra_toolchains LABELS] [--extra_execution_platforms LABELS] [--platforms LABEL]\nforge inspect //pkg:target --src DIR > targets.json\nforge [build] [//pkg:target] [-j N] [--src DIR] [--tools DIR] [--prepared-go] [--cache DIR] [--graph] [--fast-link] [--go-linker auto|system|lld] [--dump FILE] [--verify] [--discard_intermediates [--deduplicate_intermediates]] [--action_env NAME[=VALUE]] [--strip always|sometimes|never] [--worker | --stop-worker] [--plan FILE]\nTelemetry: [--trace FILE] [--log-json FILE] [--profile FILE] [--otel-endpoint URL]\n           [--build_event_json_file FILE] [--build_event_binary_file FILE] [--bes_backend URL] [--bes_project_id ID]"
                    );
                    std::process::exit(0)
                }
                a if !a.starts_with('-') && cfg.target.is_empty() => cfg.target = a.into(),
                a if !cfg.target.is_empty()
                    && (a.starts_with("//")
                        || a.starts_with('@')
                        || a.starts_with("-//")
                        || a.starts_with("-@")) =>
                {
                    cfg.more_targets.push(a.into())
                }
                _ => bail!("unexpected argument {arg}"),
            }
            ensure!(parameter.is_none(), "unexpected value for {arg}");
        }
        // A test target before -- means the remainder is program arguments.
        if !cfg.run
            && (!cfg.test || cfg.target.is_empty())
            && !cfg.inspect
            && cfg.query.command.is_empty()
            && cfg.modules.command.is_none()
            && cfg.plan.is_none()
        {
            for arg in tail.drain(..) {
                let spec = arg.strip_prefix('-').unwrap_or(&arg);
                ensure!(
                    spec.starts_with("//") || spec.starts_with('@'),
                    "expected target after --"
                );
                if cfg.target.is_empty() {
                    ensure!(!arg.starts_with('-'), "first target cannot be negative");
                    cfg.target = arg;
                } else {
                    cfg.more_targets.push(arg);
                }
            }
        }
        ensure!(
            cfg.more_targets.is_empty()
                || (!cfg.run
                    && !cfg.inspect
                    && cfg.query.command.is_empty()
                    && cfg.plan.is_none()
                    && cfg.modules.command.is_none()
                    && !cfg.stop),
            "multiple targets require build or test"
        );
        if !cfg.query.command.is_empty() {
            ensure!(
                !cfg.test && !cfg.run && cfg.plan.is_none() && cfg.modules.command.is_none(),
                "query needs a BUILD expression"
            );
            cfg.target = cfg.query.parse(&cfg.target)?;
        }
        ensure!(
            !(cfg.test && cfg.run)
                && (cfg.test || cfg.run || (tail.is_empty() && cfg.args.is_empty())),
            "arguments require test or run"
        );
        ensure!(
            cfg.test
                || (cfg.test_tags.is_empty()
                    && cfg.test_env.is_empty()
                    && cfg.runs.is_none()
                    && cfg.attempts.is_none()),
            "test options require test"
        );
        cfg.args.extend(tail);
        if !cfg!(feature = "standalone")
            && !explicit_src
            && ((cfg.target.starts_with("//:") && Path::new("BUILD.bazel").is_file())
                || (!cfg.adapters.bazel && !cfg.adapters.datadog))
        {
            cfg.src = env::current_dir()?;
        }
        if !cfg!(feature = "standalone")
            && !explicit_cache
            && matches!(
                cfg.target.as_str(),
                "//:forge" | "//:forge-dev" | "//:forge-standalone" | "//:forge-tests"
            )
            && cfg.src.join("host/Cargo.toml").is_file()
        {
            cfg.cache = cfg.src.join(".self/cache");
        }
        ensure!(
            !(cfg.test || cfg.run)
                || (!cfg.target.is_empty()
                    && !cfg.inspect
                    && !cfg.stop
                    && cfg.modules.command.is_none()
                    && cfg.plan.is_none()),
            "test or run expects a BUILD target"
        );
        cfg.remote_cache = cache_endpoint
            .as_deref()
            .map(|url| remote::Cache::new(url, &cfg.remote_instance))
            .transpose()?;
        cfg.sandbox = sandbox.unwrap_or(false);
        ensure!(
            !cfg.sandbox || (!cfg.worker && cfg.plan.is_none()),
            "--sandbox requires BUILD actions without a persistent worker"
        );
        ensure!(
            (cfg.remote_cache.is_none() && cfg.remote_executor.is_none())
                || (!cfg.modules.offline && cfg.plan.is_none()),
            "remote services require an online BUILD invocation"
        );
        ensure!(
            cfg.remote_executor.is_none() || !cfg.sandbox,
            "the remote worker owns its sandbox policy"
        );
        ensure!(cfg.jobs > 0, "jobs must be positive");
        ensure!(
            cfg.action_env.is_empty()
                || (!cfg.adapters.datadog
                    && !cfg.adapters.bazel
                    && cfg.plan.is_none()
                    && cfg.remote_executor.is_none()
                    && cfg.remote_cache.is_none()),
            "--action_env requires local BUILD actions with --adapters=none"
        );
        ensure!(
            !cfg.deduplicate_intermediates
                || (cfg.discard_intermediates && cfg!(target_os = "linux")),
            "--deduplicate_intermediates requires --discard_intermediates on Linux"
        );
        ensure!(
            !cfg.discard_intermediates
                || (!cfg.adapters.datadog
                    && !cfg.adapters.bazel
                    && !cfg.test
                    && !cfg.run
                    && cfg.plan.is_none()
                    && cfg.remote_executor.is_none()
                    && cfg.remote_cache.is_none()),
            "--discard_intermediates requires local BUILD actions with --adapters=none"
        );
        ensure!(
            cfg.adapters.datadog
                || (!cfg.modules.prepared_go
                    && !cfg.fast_link
                    && cfg.go_linker == go_link::Linker::Auto),
            "Go options require the datadog adapter"
        );
        ensure!(
            cfg.adapters.bazel || (!cfg.worker && !cfg.stop),
            "Java worker requires the bazel adapter"
        );
        let default_target = cfg.target.is_empty();
        if default_target {
            cfg.target = if cfg!(feature = "standalone") {
                if !cfg.adapters.datadog
                    || !platform::AGENT
                    || (explicit_src && !datadog::workspace(&cfg.src))
                {
                    "//:forge"
                } else {
                    datadog::TARGET
                }
                .into()
            } else if cfg.plan.is_some() {
                "bazel"
            } else {
                ensure!(cfg.adapters.bazel, "specify a BUILD target");
                bazel::TARGET
            }
            .into()
        }
        ensure!(
            cfg.plan.is_some() != (cfg.target.starts_with("//") || cfg.target.starts_with("@"))
                && !(cfg.plan.is_some() && cfg.dump.is_some()),
            "expected a BUILD label or separate --plan"
        );
        #[cfg(feature = "standalone")]
        {
            bzlmod::bootstrap::paths(&mut cfg)?;
            if cfg!(target_os = "linux")
                && sandbox.is_none()
                && cfg.remote_executor.is_none()
                && !datadog::bootstrap(&cfg)
            {
                cfg.sandbox = true;
            }
            return Ok(cfg);
        }
        #[cfg(not(feature = "standalone"))]
        {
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
                cfg.modules.native_agent = cfg.plan.is_none()
                    && matches!(cfg.modules.command.as_deref(), None | Some("resolve"))
                    && !cfg.modules.prepared_go
                    && cfg.adapters.datadog
                    && datadog::workspace(&cfg.src);
                if cfg.modules.native_agent {
                    if cfg.modules.command.as_deref() == Some("resolve") && default_target {
                        cfg.target = datadog::TARGET.into();
                    }
                    fs::create_dir_all(&cfg.tools)?;
                    if cfg.modules.lock.is_empty() {
                        cfg.modules.lock = "error".into();
                    }
                }
                if !cfg.adapters.bazel
                    && !cfg.adapters.datadog
                    && cfg.tools == cfg.root.join("../scratch")
                    && !cfg.tools.exists()
                {
                    cfg.tools = cfg.cache.join("tools");
                    fs::create_dir_all(&cfg.tools)?;
                }
                cfg.tools = cfg.tools.canonicalize()?;
                if let Some(p) = cfg.plan.as_mut() {
                    *p = p.canonicalize()?
                }
            }
            Ok(cfg)
        }
    }
}
struct Job {
    key: String,
    paths: Vec<PathBuf>,
    record: String,
    action_start: usize,
    deps: IndexMap<String, String>,
    package: Option<bazel::history::Package>,
    system: String,
}
struct Running {
    job: Job,
    started: Instant,
    work: tempfile::TempDir,
    history: bazel::Incremental,
}
// Only newly built intermediates are temporary. A cache hit may be a
// previously requested target, so never take ownership of its directory.
#[derive(Default)]
struct Intermediate {
    consumers: usize,
    directory: Option<tempfile::TempDir>,
}
// Local builds with --discard_intermediates need each action only while
// it runs. Keep waiting actions compressed instead of retaining the entire
// JSON tree alongside the compilers. The scheduler already owns the edges.
fn pack_actions(actions: &mut J, jobs: usize) -> Result<HashMap<String, Vec<u8>>> {
    let mut work: Vec<_> = actions
        .as_object_mut()
        .context("missing actions")?
        .iter_mut()
        .collect();
    let workers = jobs.min(std::thread::available_parallelism().map_or(1, usize::from));
    let chunk = work.len().div_ceil(workers).max(1);
    std::thread::scope(|scope| {
        let handles: Vec<_> = work
            .chunks_mut(chunk)
            .map(|batch| {
                scope.spawn(move || -> Result<Vec<_>> {
                    let mut packed = Vec::with_capacity(batch.len());
                    for (key, action) in batch {
                        let bytes = serde_json::to_vec(action)?;
                        let mut encoder = flate2::write::ZlibEncoder::new(
                            Vec::new(),
                            flate2::Compression::fast(),
                        );
                        encoder.write_all(&bytes)?;
                        packed.push((key.to_string(), encoder.finish()?));
                        action.take();
                    }
                    Ok(packed)
                })
            })
            .collect();
        let mut packed = HashMap::new();
        for handle in handles {
            packed.extend(handle.join().expect("action compression worker panicked")?);
        }
        Ok(packed)
    })
}

struct Store<'a> {
    shared: state::IntermediateFiles,
    packed: HashMap<String, Vec<u8>>,
    intermediates: HashMap<String, Intermediate>,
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
    fn release_inputs(&mut self, name: &str, task: &scheduler::Task) {
        if self.cfg.discard_intermediates {
            self.actions[name].take();
        }
        if self.intermediates.is_empty() {
            return;
        }
        for dep in &task.deps {
            if let Some(input) = self.intermediates.get_mut(dep) {
                input.consumers -= 1;
                if input.consumers == 0 {
                    self.intermediates.remove(dep);
                }
            }
        }
    }

    fn probe(
        &mut self,
        name: &str,
        deps: IndexMap<String, String>,
        extra: &[String],
    ) -> Result<Option<String>> {
        let cfg = self.cfg;
        ensure!(
            name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric()),
            "invalid action {name}"
        );
        let mut record = format!("{} {name}", self.system);
        for (dep, digest) in &deps {
            record += &format!(" {dep}={digest}");
        }
        record += " |";
        for input in extra {
            record.push(' ');
            record += input;
        }
        let mut unpacked = String::new();
        if let Some(bytes) = self.packed.remove(name) {
            use std::io::Read;
            flate2::read::ZlibDecoder::new(bytes.as_slice()).read_to_string(&mut unpacked)?;
            self.actions[name] = serde_json::from_str(&unpacked)?;
        }
        let mut paths = if self.actions[name]["adapter"] == "rules_rs" {
            // Cache rustc actions across bootstrap generations by executor implementation.
            record += &sha(include_str!("rules_rs/rustc.rs"));
            vec![]
        } else {
            vec![cfg.host.clone()]
        };
        let mut package = None;
        let mut action_start = 0;
        if let Some(plan) = &cfg.plan {
            let dir = plan.parent().unwrap();
            paths.push(dir.join("rules").join(name));
            for x in extra {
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
            paths.extend(
                strings(&a["sources"])
                    .iter()
                    .map(|p| cfg.resolved.path(&cfg.src, p)),
            );
            paths.extend(strings(&a["tools"]).iter().map(|p| cfg.tools.join(p)));
            if a["adapter"] == "go" && a["kind"] == "go_library" {
                record = self.go_inputs(name, &deps, &mut paths);
            }
            if cfg.adapters.bazel {
                package = bazel::inputs(cfg, a, &self.actions, &mut paths);
            }
            action_start = record.len();
            if unpacked.is_empty() {
                record += &a.to_string();
            } else {
                record += &unpacked;
            }
        }
        let key = self.index.digest(&paths, &record)?;
        let entry = cfg.cache.join(&key);
        self.pending.insert(
            name.into(),
            Job {
                key,
                paths,
                record,
                action_start,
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
        if !entry.exists()
            && !self.actions[name]["outputs"].is_array()
            && let Some(cache) = &cfg.remote_cache
        {
            cache.restore(
                &entry,
                &self.pending[name].key,
                &self.actions[name],
                &mut self.index,
            )?;
        }
        if !out.is_dir() {
            return Ok(None);
        }
        if let Some(w) = &mut self.index.watches {
            w.path(&entry.join("digest"))?;
        }
        let actual = self.index.digest(std::slice::from_ref(&out), "")?;
        if fs::read_to_string(entry.join("digest")).ok().as_deref() != Some(&actual) {
            eprintln!("corrupt {name}");
            return Ok(None);
        }
        self.pending.remove(name);
        telemetry::action(name, &self.actions[name], true);
        self.results.insert(name.into(), out);
        eprintln!("hit {name}");
        Ok(Some(actual))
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
        let mut history = bazel::Incremental::default();
        let mut cmd = if let Some(plan) = &cfg.plan {
            telemetry::report("scheduler", format_args!("run {name} {}", &job.key[..12]));
            let mut cmd = Command::new("bash");
            cmd.args(["-euo", "pipefail"])
                .arg(&job.paths[1])
                .env("PLAN", plan.parent().unwrap());
            cmd
        } else {
            let a = &self.actions[name];
            telemetry::report(
                "scheduler",
                format_args!("run {} {}", s(&a["label"]), &job.key[..12]),
            );
            let path = tmp.join("action.json");
            if cfg.adapters.bazel {
                let mut a = a.clone();
                history =
                    bazel::Incremental::prepare(cfg, &mut self.index, &job, &self.results, &mut a)?;
                fs::write(path, serde_json::to_vec(&a)?)?;
            } else {
                // Execute exactly the bytes already serialized for the cache key.
                fs::write(path, &job.record.as_bytes()[job.action_start..])?;
            }
            let mut cmd = Command::new(&cfg.host);
            cmd.arg(if cfg.remote_executor.is_some() {
                "__remote"
            } else {
                "__execute"
            });
            cmd
        };
        cmd.current_dir(tmp)
            .env_clear()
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
        if let Some(url) = &cfg.remote_executor {
            credentials::attach(&mut cmd, url)?;
            cmd.env("FORGE_EXECUTOR", url)
                .env("FORGE_INSTANCE", &cfg.remote_instance)
                .env("FORGE_REMOTE_KEY", &job.key);
        }
        bzlmod::llvm::action(&mut cmd, cfg)?;
        for dep in job.deps.keys() {
            cmd.env(format!("DEP_{dep}"), &self.results[dep]);
        }
        if cfg.sandbox {
            let mut reads: BTreeSet<_> = job.paths.iter().cloned().collect();
            reads.extend(job.deps.keys().map(|k| self.results[k].clone()));
            reads.extend(history.previous.iter().cloned());
            reads.extend(cfg.llvm.iter().cloned());
            reads.insert(cfg.host.clone());
            let a = &self.actions[name];
            if a["adapter"] == "rules_rs" {
                reads.insert(cfg.tools.join("rust"));
                if a["local"] != true {
                    reads.insert(PathBuf::from(s(&a["dir"])));
                }
            } else if a["adapter"] == "go" {
                reads.insert(cfg.tools.join("go-tools"));
            }
            fs::write(tmp.join("sandbox.json"), serde_json::to_vec(&reads)?)?;
            cmd.arg("--sandbox");
        }
        self.running.insert(
            name.into(),
            Running {
                job,
                started,
                work,
                history,
            },
        );
        Ok(cmd)
    }
    fn finish(&mut self, name: &str) -> Result<String> {
        let Running {
            job,
            started,
            work,
            history,
        } = self.running.remove(name).unwrap();
        let tmp = work.path();
        let entry = if let Some(output) = self.intermediates.get_mut(name) {
            let dir = tempfile::tempdir_in(&self.cfg.cache)?;
            let entry = dir.path().join("entry");
            output.directory = Some(dir);
            entry
        } else {
            self.cfg.cache.join(&job.key)
        };
        let stage = tmp.join("stage");
        let reuse = history.reuse(&mut self.index, tmp, &stage)?;
        let out = reuse.as_ref().unwrap_or(&stage).join("out");
        ensure!(
            fs::read_dir(&out)?.next().is_some()
                || self.actions[name]["outputs"]
                    .as_array()
                    .is_some_and(Vec::is_empty),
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
        if self.cfg.deduplicate_intermediates && self.intermediates.contains_key(name) {
            self.shared
                .share(&out, &entry.join("out"), &tmp.join("shared-file"))?;
        }
        let result = if self.index.watches.is_some() || self.intermediates.contains_key(name) {
            self.index.output(&out, &entry)?
        } else {
            self.index.digest(&[out], "")?
        };
        fs::write(stage.join("digest"), &result)?;
        history.delta(&mut self.index, tmp, &stage, &result)?;
        if let Some(cache) = &self.cfg.remote_cache
            && reuse.is_none()
            && !self.actions[name]["outputs"].is_array()
        {
            cache.upload(&stage.join("out"), &job.key, &self.actions[name])?;
        }
        fs::rename(&stage, &entry)?;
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
        let producer = reuse.unwrap_or(entry);
        history.remember(&mut self.index, tmp, &producer, &job.key, &result)?;
        self.results.insert(name.into(), producer.join("out"));
        if !self.actions.is_null() {
            telemetry::report(
                "scheduler",
                format_args!(
                    "elapsed {:.3}s {}",
                    started.elapsed().as_secs_f64(),
                    s(&self.actions[name]["label"])
                ),
            )
        }
        Ok(result)
    }
}
fn build(mut cfg: Config) -> Result<()> {
    #[cfg(feature = "standalone")]
    bzlmod::bootstrap::enter(&mut cfg)?;
    ensure!(
        (!cfg.fast_link && cfg.go_linker == go_link::Linker::Auto)
            || (!cfg.inspect && !cfg.stop && cfg.plan.is_none() && datadog::active(&cfg)),
        "--fast-link and --go-linker require a Go BUILD target"
    );
    if cfg.plan.is_none() && !cfg.stop {
        telemetry::phase("forge.bzlmod");
        cfg.resolved = bzlmod::resolve(&cfg)?;
        cfg.resolved.settings = cfg.settings.clone();
        if !cfg.settings.defines.is_empty()
            || cfg.settings.mode.is_some()
            || cfg.settings.strip.is_some()
        {
            cfg.resolved.key = sha(serde_json::to_vec(&(&cfg.resolved.key, &cfg.settings))?);
            cfg.resolved.data["digest"] = json!(cfg.resolved.key);
        }
        #[cfg(not(feature = "standalone"))]
        if cfg.modules.native_agent {
            // Pin the compiler in the cache key before the adapter installs it.
            cfg.bootstrap["llvm"] = bzlmod::llvm::development_info()?;
        } else if cfg.resolved.rust.is_some()
            || (cfg.resolved.prepared && !cfg.inspect && cfg.modules.command.is_none())
        {
            bzlmod::llvm::development(&mut cfg)?;
        }
        if !cfg.bootstrap["llvm"].is_null() {
            cfg.resolved.data["bootstrap"] = cfg.bootstrap.clone();
            cfg.resolved.key = sha(serde_json::to_vec(&(&cfg.resolved.key, &cfg.bootstrap))?);
            cfg.resolved.data["digest"] = json!(cfg.resolved.key);
        }
        if cfg.modules.native_agent && cfg.modules.command.as_deref() == Some("resolve") {
            return datadog::resolve(&mut cfg);
        }
        if let Some(sub) = &cfg.modules.command {
            let data = &cfg.resolved.data;
            let out = if sub == "toolchains" {
                toolchains::describe(&cfg)?
            } else if sub == "show_repo" && cfg.target.starts_with('@') {
                let name = cfg.target.trim_start_matches('@');
                if let Some(hub) = data["hubs"].get(name) {
                    println!("{}", serde_json::to_string_pretty(hub)?);
                    return Ok(());
                }
                let key = s(&data["mappings"][""][name]);
                ensure!(!key.is_empty(), "unknown repo {name}");
                json!({"canonical":key,"path":data["repositories"][key],"module":data["modules"][key]})
            } else {
                data.clone()
            };
            println!("{}", serde_json::to_string_pretty(&out)?);
            return Ok(());
        }
        telemetry::info("bzlmod", &cfg.resolved.key);
        telemetry::phase("forge.analysis");
        // Expand patterns before remapping individual labels. Remapping
        // @repo//pkg/... as a label would append a literal ":..." target.
        if !query::pattern(&cfg.target) {
            if cfg.target.starts_with("//") {
                cfg.target = loader::label("", &cfg.target);
            }
            cfg.target =
                bzlmod::with_repositories(&mut cfg, |cfg| cfg.resolved.remap("", &cfg.target))?;
        }
    }
    if cfg.query.command == "query"
        || (cfg.query.command == "cquery" && cfg.resolved.rust.is_none() && !datadog::active(&cfg))
    {
        let mut loader = loader::Loader::new(&cfg.src)?;
        loader.resolution = cfg.resolved.clone();
        return cfg.query.loaded(&mut loader);
    }
    if cfg.test || !cfg.more_targets.is_empty() || query::pattern(&cfg.target) {
        ensure!(
            !cfg.run && !cfg.inspect && cfg.query.command.is_empty(),
            "expected an individual target"
        );
        ensure!(
            !cfg.modules.native_agent || cfg.more_targets.is_empty(),
            "native Agent builds require one root"
        );
        // Loading a single test or suite can itself require external
        // definitions. Resolve only the repositories requested by expansion.
        let targets = bzlmod::with_repositories(&mut cfg, |cfg| {
            let mut loader = loader::Loader::new(&cfg.src)?;
            loader.resolution = cfg.resolved.clone();
            targets::expand(&mut loader, cfg)
        })?;
        ensure!(
            !cfg.modules.native_agent || targets.len() == 1,
            "native Agent builds require one root"
        );
        ensure!(
            cfg.dump.is_none() || targets.len() == 1,
            "--dump requires an individual target"
        );
        let mut failed = vec![];
        for target in targets {
            cfg.target = target;
            if let Err(e) = build_target(&mut cfg) {
                if !cfg.keep_going.unwrap_or(cfg.test) {
                    return Err(e.context(cfg.target));
                }
                eprintln!("{} failed: {e:#}", cfg.target);
                failed.push(cfg.target.clone());
            }
        }
        ensure!(failed.is_empty(), "failed targets: {}", failed.join(", "));
        return Ok(());
    }
    build_target(&mut cfg)
}
fn build_target(cfg: &mut Config) -> Result<()> {
    if cfg.inspect {
        let mut loader = loader::Loader::new(&cfg.src)?;
        loader.resolution = cfg.resolved.clone();
        loader.visit(&cfg.target)?;
        let order = analysis::inspect(&loader)?;
        let mut graph = IndexMap::new();
        for index in order {
            let (key, rule) = loader.nodes.get_index(index).context("invalid node ID")?;
            graph.insert(
                key,
                json!({"kind":rule.kind,"attrs":rule.attrs,"edges":rule.edges}),
            );
        }
        ensure!(graph.len() == loader.nodes.len(), "incomplete traversal");
        eprintln!(
            "Loaded {} nodes. Unmaterialized external dependencies are leaves. No action analysis or execution.",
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
        return bazel::java::stop(&cfg.cache);
    }
    let (tool_lock, go) = datadog::prepare(cfg)?;
    if let Some(cache) = &go
        && !cfg.verify
        && !cfg.sandbox
        && cfg.remote_executor.is_none()
        && cfg.query.command.is_empty()
        && !cfg.run
        && !cfg.test
        && cfg.output_groups.is_empty()
        && !cfg.graph
        && cfg.dump.is_none()
        && let Some(out) = cache.hit()
    {
        println!("{}", cfg.output(&out).display());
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
    let mut tasks = scheduler::Tasks::new();
    if let Some(plan) = &cfg.plan {
        tasks = scheduler::parse_plan(&fs::read_to_string(plan)?)?;
    } else {
        let mut graph = if cfg.resolved.rust.is_some() {
            rules_rs::graph(cfg, &mut index)?
        } else if let Some(cache) = &go {
            datadog::graph(cfg, &mut index, cache)?
        } else {
            bzlmod::with_repositories(cfg, state::graph)?
        };
        analysis::select_groups(&mut graph, cfg)?;
        if cfg.dump.is_some() || !cfg.query.command.is_empty() {
            graph["bzlmod"] = cfg.resolved.data.clone();
        }
        if !cfg.resolved.roots.is_empty() {
            for a in graph["actions"].as_object_mut().unwrap().values_mut() {
                // Only stage the repositories used by this action. Copying the
                // entire resolution into each action scales quadratically.
                let mut roots = std::collections::BTreeMap::new();
                for source in list(&a["sources"]) {
                    if let Some((repo, _)) = bzlmod::external_input(s(source))
                        && let Some(root) = cfg.resolved.roots.get(repo)
                    {
                        roots.insert(repo, root);
                    }
                }
                if !roots.is_empty() {
                    a["repository_roots"] = json!(roots);
                }
            }
        }
        if !cfg.query.command.is_empty() {
            return cfg.query.analyzed(&graph);
        }
        if cfg.test {
            ensure!(
                graph["actions"]
                    .as_object()
                    .unwrap()
                    .values()
                    .any(|a| a["label"] == graph["root"]
                        && (matches!(s(&a["kind"]), "rust_test" | "sh_test")
                            || a["attrs"]["_forge_test"] == true)),
                "test requires a rust_test, sh_test or Starlark test target"
            );
        }
        if let Some(p) = &cfg.dump {
            fs::write(p, serde_json::to_vec_pretty(&graph)?)?
        }
        actions = graph["actions"].take();
        for (k, a) in actions.as_object_mut().unwrap() {
            // Apply after analysis and dumping. Store::probe hashes the action,
            // so changing an inherited value invalidates the execution cache.
            if !cfg.action_env.is_empty()
                && (a["kind"] == "genrule"
                    || list(&a["commands"])
                        .iter()
                        .any(|c| c["shell"].is_string() || c["argv"].is_array()))
            {
                a["action_env"] = json!(cfg.action_env);
            }
            if a["outputs"].is_array() {
                ensure!(
                    cfg.remote_executor.is_none(),
                    "remote execution requires single-output actions"
                );
                ensure!(
                    !cfg.run || a["label"] != graph["root"] || a["executable"].is_string(),
                    "run requires a single output"
                );
            }
            if a["label"] == graph["root"] {
                target = k.clone()
            }
            tasks.insert(
                k.clone(),
                scheduler::Task {
                    deps: a["deps"]
                        .as_object()
                        .context("missing action deps")?
                        .keys()
                        .cloned()
                        .collect(),
                    inputs: Vec::new(),
                    cost: if timed {
                        costs[k].as_u64().unwrap_or(1).min(86_400_000)
                    } else {
                        0
                    },
                },
            );
        }
    }
    let mut queue = scheduler::Scheduler::new(tasks, &target)?;
    if cfg.graph {
        for &i in &queue.order {
            let task = &queue.tasks[i];
            let name = queue.name(i);
            let keys = std::iter::once(name).chain(task.deps.iter().map(String::as_str));
            if cfg.plan.is_some() {
                print!("{} |", keys.collect::<Vec<_>>().join(" "));
                for p in &task.inputs {
                    print!(" {p}");
                }
                println!();
            } else {
                println!(
                    "{}",
                    keys.map(|k| s(&actions[k]["label"]))
                        .collect::<Vec<_>>()
                        .join(" ")
                );
            }
        }
        return Ok(());
    }
    let packed = if cfg.discard_intermediates {
        pack_actions(&mut actions, cfg.jobs)?
    } else {
        HashMap::new()
    };
    // Large analyses can leave gigabytes of free pages in the allocator
    // while compilers compete for the same memory limit.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if cfg.discard_intermediates {
        // SAFETY: malloc_trim is thread-safe and takes only a padding size.
        unsafe {
            libc::malloc_trim(0);
        }
    }
    telemetry::phase("forge.execution");
    let system = if cfg!(target_os = "linux") && Path::new("/var/lib/dpkg/status").is_file() {
        index.digest(&[PathBuf::from("/var/lib/dpkg/status")], "")?
    } else {
        sha(platform::TRIPLE)
    };
    // PATH tools can be used without explicit labels. Keep missing slots so
    // inserting a higher-priority tool invalidates local and remote cache hits.
    let system = if cfg.remote_executor.is_none() {
        let mut bins = Vec::new();
        for dir in cfg.tool_bins() {
            if let Some(watches) = &mut index.watches {
                watches.path(&dir)?;
            }
            bins.push(if dir.try_exists()? {
                Some(index.digest(&[dir], "")?)
            } else {
                None
            });
        }
        sha(serde_json::to_vec(&(system, bins))?)
    } else {
        system
    };
    let system = if cfg.llvm.is_some() {
        sha(serde_json::to_vec(&(system, &cfg.bootstrap["llvm"]))?)
    } else {
        system
    };
    let system = if cfg.sandbox {
        sha(format!("sandbox-v1:{system}"))
    } else {
        system
    };
    let system = if let Some(url) = &cfg.remote_executor {
        sha(serde_json::to_vec(&(&system, url, &cfg.remote_instance))?)
    } else {
        system
    };
    let mut intermediates = HashMap::<String, Intermediate>::new();
    if cfg.discard_intermediates {
        for &i in &queue.order {
            for dep in &queue.tasks[i].deps {
                intermediates.entry(dep.clone()).or_default().consumers += 1;
            }
        }
    }
    let mut store = Store {
        shared: Default::default(),
        packed,
        intermediates,
        cfg,
        index,
        system,
        actions,
        costs,
        changed_costs: false,
        results: HashMap::new(),
        pending: HashMap::new(),
        running: HashMap::new(),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let mut failed = Vec::new();
    std::thread::scope(|scope| -> Result<()> {
        loop {
            while store.running.len() < cfg.jobs {
                let Some(i) = queue.pop() else {
                    break;
                };
                let name = queue.name(i);
                if let Some(hash) = store.probe(name, queue.inputs(i), &queue.tasks[i].inputs)? {
                    store.release_inputs(name, &queue.tasks[i]);
                    queue.complete(i, hash);
                    continue;
                }
                telemetry::action(name, &store.actions[name], false);
                let mut cmd = store.start(name)?;
                let name = name.to_owned();
                let tx = tx.clone();
                scope.spawn(move || {
                    let result = telemetry::execute(&name, &mut cmd);
                    let _ = tx.send((i, result));
                });
            }
            if store.running.is_empty() {
                break;
            }
            let (i, outcome) = rx.recv()?;
            let name = queue.name(i);
            // Leave failed actions incomplete so none of their consumers
            // become ready. Independent branches can still publish results.
            if cfg.keep_going == Some(true)
                && let Err(error) = &outcome
            {
                telemetry::complete(name, Some(format!("{error:#}")));
                store.running.remove(name);
                store.release_inputs(name, &queue.tasks[i]);
                eprintln!("failed {name}: {error:#}");
                failed.push(name.to_owned());
                continue;
            }
            let status = outcome.and_then(|_| store.finish(name));
            store.release_inputs(name, &queue.tasks[i]);
            telemetry::complete(name, status.as_ref().err().map(|e| format!("{e:#}")));
            queue.complete(i, status.with_context(|| format!("failed {name}"))?);
        }
        Ok(())
    })?;
    if cfg.deduplicate_intermediates {
        telemetry::report(
            "cache",
            format_args!(
                "shared {} bytes of intermediate outputs",
                store.shared.saved
            ),
        );
    }
    store.index.save()?;
    ensure!(failed.is_empty(), "failed actions: {}", failed.join(", "));
    if let Some(cache) = &go
        && !cfg.sandbox
        && cfg.remote_executor.is_none()
    {
        if store.changed_costs {
            publish(&cache.costs, &store.costs)?;
        }
        if let Some(watches) = store.index.watches.take() {
            cache.remember(watches, &store.results, &target, &store.actions)?;
        }
    }
    let out = store.results.get(&target).context("incomplete schedule")?;
    if cfg.test || cfg.run {
        telemetry::phase(if cfg.test {
            "forge.test.run"
        } else {
            "forge.run.target"
        });
        // A program or test can call Forge recursively.
        drop(tool_lock);
        drop(lock);
        return program::launch(
            cfg,
            &store.actions,
            &target,
            &store.results,
            &mut store.index,
        );
    }
    println!("{}", cfg.output(out).display());
    Ok(())
}
fn dispatch() -> Result<()> {
    match env::args().nth(1).as_deref() {
        Some("__repo") | Some("__repo_inner") => isolate::repository(),
        Some(mode @ ("__program" | "__program_inner")) => {
            use std::os::unix::process::CommandExt;
            if mode == "__program" {
                isolate::enter()?;
            }
            let mut args = env::args_os().skip(2);
            env::set_current_dir(args.next().context("missing program directory")?)?;
            Err(Command::new(args.next().context("missing program")?)
                .args(args)
                .exec()
                .into())
        }
        Some("__remote") => remote::execute(),
        Some("__replay") => scheduler::replay(),
        Some("__execute") => {
            if env::args().nth(2).as_deref() == Some("--sandbox") {
                isolate::enter().context("isolating build action")?;
            }
            execute::execute()
        }
        Some("__seed") => {
            bazel::archives::seed(Path::new(&env::args().nth(2).context("missing ZIP")?))?;
            Ok(())
        }
        _ => {
            let cfg = Config::parse()?;
            credentials::init(&cfg.credentials, &cfg.src)?;
            #[cfg(feature = "standalone")]
            bzlmod::bootstrap::sandbox::start(cfg.modules.offline, cfg.sandbox)?;
            telemetry::start(&cfg)?;
            let result = build(cfg);
            if let Err(e) = telemetry::finish(&result) {
                if result.is_ok() {
                    return Err(e);
                }
                eprintln!("forge: {e:#}")
            }
            result
        }
    }
}
fn main() {
    if let Err(e) = dispatch() {
        eprintln!("forge: {e:#}");
        std::process::exit(1)
    }
}
