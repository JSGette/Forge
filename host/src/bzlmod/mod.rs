//! Module file evaluation and the repository mapping shared by both loaders.
use super::*;
use starlark::{
    environment::{GlobalsBuilder, LibraryExtension, Module},
    eval::Evaluator,
    syntax::{AstModule, Dialect},
};
use std::collections::{BTreeMap, VecDeque};
#[path = "../adapters/datadog/agent.rs"]
pub mod agent;
#[cfg(feature = "standalone")]
#[path = "linux/mod.rs"]
pub mod bootstrap;
mod extension;
pub(crate) mod label;
pub use extension::with_repositories;
mod fetch;
pub mod llvm;
mod registry;
mod repository;
mod resolve;

#[derive(Default)]
pub struct Options {
    pub repo_env: BTreeMap<String, String>,
    pub download_pins: BTreeMap<String, String>,
    pub registry: Vec<String>,
    pub overrides: BTreeMap<String, PathBuf>,
    pub repos: BTreeMap<String, PathBuf>,
    pub nodev: bool,
    pub offline: bool,
    pub native_agent: bool,
    pub prepared_go: bool,
    pub lock: String,
    pub command: Option<String>,
    pub extra: Vec<String>,
    pub exec: Vec<String>,
    pub target: Option<String>,
}

// All repositories emitted by an extension see the same aliases. Cloning
// the entire map for every package and callback can be quadratic.
pub type RepoMapping = std::sync::Arc<BTreeMap<String, String>>;

#[derive(Default, Clone)]
pub struct Resolution {
    pub(crate) pending: BTreeMap<String, std::sync::Arc<extension::Recipe>>,
    // The initial digest and ordered top-level requests for lazy resolution.
    pub(crate) discovery: Option<(String, Vec<String>)>,
    pub settings: loader::Settings,
    pub adapters: Adapters,
    pub rust: Option<std::sync::Arc<J>>,
    pub data: J,
    pub key: String,
    pub roots: BTreeMap<String, PathBuf>,
    pub maps: BTreeMap<String, RepoMapping>,
    pub registrations: Vec<String>,
    pub platforms: Vec<String>,
    pub prepared: bool,
    pub target: Option<String>,
    pub extra: Vec<String>,
}
impl Options {
    // A file URL alone must never expose an arbitrary host directory. The
    // caller must also declare the mirror as an explicit repository override.
    pub fn mirrors(&self) -> impl Iterator<Item = &PathBuf> {
        self.repos.values().filter(|root| {
            root.parent().is_some()
                && self.repo_env.values().any(|v| {
                    v.strip_prefix("file://")
                        .is_some_and(|p| Path::new(p) == root.as_path())
                })
        })
    }
}
// Older C++ tools use the legacy include and namespace. Forward them to
// the workspace's actual rules_cc library, including its runtime behavior.
pub(crate) const CC_RUNFILES: &str = "forge+cc_runfiles";
pub(crate) fn legacy_runfiles(request: &str) -> Option<&'static str> {
    match request.trim_start_matches('@') {
        "bazel_tools//tools/cpp/runfiles" | "bazel_tools//tools/cpp/runfiles:runfiles"
            if request.starts_with('@') =>
        {
            Some("@@forge+cc_runfiles//tools/cpp/runfiles:runfiles")
        }
        _ => None,
    }
}

fn install_cc_runfiles(cfg: &Config, r: &mut Resolution) -> Result<()> {
    let Some(cc) = r
        .maps
        .get("")
        .and_then(|m| m.get("rules_cc"))
        .cloned()
        .or_else(|| {
            r.roots
                .contains_key("rules_cc+")
                .then(|| "rules_cc+".to_owned())
        })
    else {
        return Ok(());
    };
    if r.prepared || r.roots.contains_key("bazel_tools") {
        return Ok(());
    }
    let build = r#"load("@rules_cc//cc:cc_library.bzl", "cc_library")
cc_library(
    name = "runfiles",
    hdrs = ["runfiles.h"],
    deps = ["@rules_cc//cc/runfiles:runfiles"],
    visibility = ["//visibility:public"],
)
"#;
    let header = r#"#pragma once
#include "rules_cc/cc/runfiles/runfiles.h"
namespace bazel { namespace tools { namespace cpp {
namespace runfiles = ::rules_cc::cc::runfiles;
}}}
"#;
    let dir = cfg
        .cache
        .join("bzlmod/builtins")
        .join(sha(format!("{build}{header}")));
    let package = dir.join("tools/cpp/runfiles");
    fs::create_dir_all(&package)?;
    for (name, contents) in [("BUILD.bazel", build), ("runfiles.h", header)] {
        let path = package.join(name);
        if fs::read_to_string(&path).as_deref().ok() != Some(contents) {
            let mut tmp = tempfile::NamedTempFile::new_in(&package)?;
            std::io::Write::write_all(&mut tmp, contents.as_bytes())?;
            tmp.persist(&path)?;
        }
    }
    ensure!(
        !r.roots.contains_key(CC_RUNFILES),
        "reserved repository {CC_RUNFILES}"
    );
    r.roots.insert(CC_RUNFILES.into(), dir);
    r.maps.insert(
        CC_RUNFILES.into(),
        BTreeMap::from([("rules_cc".into(), cc)]).into(),
    );
    Ok(())
}

impl Resolution {
    pub fn path(&self, src: &Path, p: &str) -> PathBuf {
        if let Some((repo, rest)) = external_input(p)
            && let Some(base) = self.roots.get(repo)
        {
            return base.join(rest);
        }
        src.join(p)
    }
    // Resolve the legacy module paths consistently in repository and BUILD loads.
    pub(crate) fn legacy_cc_load(&self, from: &str, request: &str) -> Option<&'static str> {
        let target = match request {
            "@bazel_tools//tools/build_defs/cc:action_names.bzl" => {
                "@rules_cc//cc:action_names.bzl"
            }
            "@bazel_tools//tools/cpp:cc_toolchain_config_lib.bzl" => {
                "@rules_cc//cc:cc_toolchain_config_lib.bzl"
            }
            _ => return None,
        };
        let owner = external_path(from).map_or("", |v| v.0);
        (!self.adapters.bazel && self.maps.get(owner)?.get("rules_cc")? != owner).then_some(target)
    }
    pub fn remap(&self, from: &str, request: &str) -> Result<String> {
        if self.roots.contains_key(CC_RUNFILES)
            && let Some(alias) = legacy_runfiles(request)
        {
            return self.remap(from, alias);
        }
        if self.adapters.bazel
            && let Some(local) = bazel::remap(request)
        {
            return Ok(loader::label("", &local));
        }
        if request.starts_with('@') && !request.contains("//") && !self.prepared {
            let name = request.trim_start_matches('@');
            valid_name(name)?;
            return self.remap(from, &format!("{request}//:{name}"));
        }
        let owner = external_path(from).map(|p| p.0).unwrap_or("");
        let (repo, rest) = if let Some((apparent, rest)) =
            request.strip_prefix('@').and_then(|k| k.split_once("//"))
        {
            let canonical = if let Some(k) = apparent.strip_prefix('@') {
                k
            } else if apparent.is_empty() {
                ""
            } else if let Some(k) = self.maps.get(owner).and_then(|m| m.get(apparent)) {
                k
            } else if !matches!(apparent, "bazel_tools" | "platforms")
                && (!owner.is_empty() || (!self.prepared && !self.maps.is_empty()))
            {
                bail!("repository @{apparent} is not visible from @{owner}");
            } else {
                return Ok(request.into());
            };
            if !canonical.is_empty() && !self.roots.contains_key(canonical) {
                if self.prepared && canonical.starts_with("gazelle++go_deps+") {
                    return Ok(format!(
                        "@{}//{rest}",
                        canonical.trim_start_matches("gazelle++go_deps+")
                    ));
                }
                if self.prepared || matches!(apparent, "bazel_tools" | "platforms") {
                    return Ok(request.into());
                }
                if self.pending.contains_key(canonical) {
                    return Err(extension::Required(canonical.to_string()).into());
                }
                bail!("repository @{apparent} ({canonical}) was not materialized")
            }
            (canonical, rest)
        } else if let Some(rest) = request.strip_prefix("//") {
            if rest.starts_with("_forge_external/") || owner.is_empty() {
                return Ok(request.into());
            }
            (owner, rest)
        } else {
            return Ok(request.into());
        };
        let suffix = loader::label("", &format!("//{rest}"));
        if repo.is_empty() {
            return Ok(suffix);
        }
        Ok(format!(
            "//_forge_external/{repo}{}{}",
            if rest.starts_with(':') { "" } else { "/" },
            &suffix[2..]
        ))
    }
}
// Internal labels and BUILD watches retain the reserved package prefix.
// File paths exposed to Starlark and staged in an execroot use external/.
pub fn external_input(p: &str) -> Option<(&str, &str)> {
    external_path(p).or_else(|| p.strip_prefix("external/")?.split_once('/'))
}
pub fn external_path(p: &str) -> Option<(&str, &str)> {
    let p = p.strip_prefix("_forge_external/")?;
    Some(p.split_once('/').unwrap_or((p, "")))
}
pub fn valid_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name != "."
            && name != ".."
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".+_-~".contains(&c)),
        "invalid repository name {name:?}"
    );
    Ok(())
}
fn relative(s: &str) -> Result<PathBuf> {
    let p = Path::new(s);
    ensure!(
        !s.is_empty()
            && p.components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
        "invalid relative path {s:?}"
    );
    Ok(p.into())
}
pub(super) fn file_label(s: &str) -> Result<PathBuf> {
    let (pkg, file) = s
        .strip_prefix("//")
        .and_then(|s| s.split_once(':'))
        .with_context(|| format!("expected //pkg:file, got {s:?}"))?;
    let f = relative(file)?;
    if pkg.is_empty() {
        Ok(f)
    } else {
        Ok(relative(pkg)?.join(f))
    }
}
fn eval(path: &str, source: String) -> Result<Vec<J>> {
    // Discover the method names only. Starlark resolves actual receiver,
    // positional and keyword arguments, constants, expressions and control flow.
    let re = regex::Regex::new(r"\.([a-zA-Z_]\w*)\s*\(")?;
    let names: BTreeSet<_> = re.captures_iter(&source).map(|m| m[1].to_owned()).collect();
    let globals = GlobalsBuilder::extended_by(&[
        LibraryExtension::StructType,
        LibraryExtension::Print,
        LibraryExtension::Json,
        LibraryExtension::SetType,
    ])
    .build();
    let prelude = format!(
        "_methods = {}\n{}",
        json!(names),
        include_str!("module.star")
    );
    Module::with_temp_heap(|m| {
        let mut ev = Evaluator::new(&m);
        for (file, src) in [("<module builtins>", prelude), (path, source)] {
            let ast =
                AstModule::parse(file, src, &Dialect::Extended).map_err(|e| anyhow!("{e}"))?;
            ensure!(ast.loads().is_empty(), "load() is invalid in MODULE.bazel");
            ev.eval_module(ast, &globals).map_err(|e| anyhow!("{e}"))?;
        }
        let v = m
            .get("forge_events")
            .context("missing module events")?
            .to_json_value()?;
        Ok(v.as_array().unwrap().clone())
    })
}

fn read_module(
    dir: &Path,
    file: &Path,
    inputs: &mut BTreeMap<PathBuf, String>,
    seen: &mut HashSet<PathBuf>,
) -> Result<Vec<J>> {
    ensure!(
        seen.insert(file.into()),
        "duplicate or cyclic module include {}",
        file.display()
    );
    let path = dir.join(file);
    let source = fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    inputs.insert(path.clone(), sha(&source));
    let mut out = vec![];
    for mut d in eval(&path.to_string_lossy(), source)? {
        if d["op"] == "include" {
            let sub = file_label(s(&d["args"][0]))?;
            ensure!(
                sub.to_string_lossy().ends_with(".MODULE.bazel"),
                "invalid module include"
            );
            out.extend(read_module(dir, &sub, inputs, seen)?);
        } else {
            if let Some(id) = d["ext"].as_str()
                && id.contains('#')
            {
                d["ext"] = json!(format!("{id}:{}", file.display()))
            }
            d["source"] = json!(file);
            out.push(d);
        }
    }
    Ok(out)
}

fn active(events: Vec<J>, no_dev: bool) -> Vec<J> {
    let mut suppressed = HashSet::new();
    events
        .into_iter()
        .filter(|e| {
            if no_dev && e["attrs"]["dev_dependency"] == true {
                if e["op"] == "extension" {
                    suppressed.insert(s(&e["ext"]).to_owned());
                }
                return false;
            }
            if e["op"] == "extension" {
                suppressed.remove(s(&e["ext"]));
            }
            !suppressed.contains(s(&e["ext"]))
        })
        .collect()
}
fn root(cfg: &Config, inputs: &mut BTreeMap<PathBuf, String>) -> Result<Vec<J>> {
    let r = active(
        read_module(
            &cfg.src,
            Path::new("MODULE.bazel"),
            inputs,
            &mut HashSet::new(),
        )?,
        cfg.modules.nodev,
    );
    ensure!(
        r.iter().filter(|v| v["op"] == "module").count() <= 1,
        "multiple module() calls"
    );
    Ok(r)
}

pub fn resolve(cfg: &Config) -> Result<Resolution> {
    let opts = &cfg.modules;
    let mut inputs = BTreeMap::new();
    let exists = cfg.src.join("MODULE.bazel").is_file();
    ensure!(exists || opts.command.is_none(), "MODULE.bazel not found");
    let events = if exists {
        root(cfg, &mut inputs)?
    } else {
        vec![]
    };
    if rules_rs::applies(&events) {
        return rules_rs::resolve(cfg, &events);
    }
    let mut result = Resolution::default();
    let prepared = (opts.native_agent || opts.command.as_deref() != Some("resolve"))
        && cfg.adapters.prepared(&cfg.src, &events);
    ensure!(
        !prepared || opts.overrides.is_empty() || opts.command.as_deref() == Some("graph"),
        "module overrides require native repositories, cannot substitute a prepared tool snapshot"
    );
    result.prepared = prepared;
    result.adapters = cfg.adapters;
    result.target = opts.target.clone();
    result.extra = opts.extra.clone();
    let lock = cfg.src.join("MODULE.bazel.lock");
    let locked = if lock.exists() && opts.lock != "off" {
        let bytes = fs::read(&lock)?;
        inputs.insert(lock, sha(&bytes));
        serde_json::from_slice::<J>(&bytes).context("invalid MODULE.bazel.lock")?
    } else {
        J::Null
    };
    for mirror in opts.mirrors() {
        let dir = cfg
            .cache
            .join("bzlmod/mirror-index")
            .join(sha(mirror.as_os_str().as_encoded_bytes()));
        fs::create_dir_all(&dir)?;
        let mut index = crate::state::Index::new(&dir, cfg.verify);
        let digest = index.digest(std::slice::from_ref(mirror), "repository mirror")?;
        index.save()?;
        inputs.insert(mirror.clone(), digest);
    }
    let graph = resolve::select(cfg, &events, &locked, &mut inputs, &mut result)?;
    result.registrations.splice(..0, opts.extra.clone());
    result.platforms.splice(..0, opts.exec.clone());
    for (name, path) in &opts.repos {
        valid_name(name)?;
        let canonical = std::sync::Arc::make_mut(result.maps.entry(String::new()).or_default())
            .entry(name.clone())
            .or_insert_with(|| name.clone())
            .clone();
        // An overridden use_repo_rule skips materialization, but still sees
        // repositories by the names used in its declaring module.
        if let Some(extension::Recipe::Direct { owner, .. }) =
            result.pending.get(&canonical).map(|recipe| recipe.as_ref())
        {
            result
                .maps
                .insert(canonical.clone(), result.maps[owner].clone());
        }
        result.roots.insert(canonical, path.clone());
    }
    install_cc_runfiles(cfg, &mut result)?;
    result.key = sha(serde_json::to_vec(&(
        cfg.adapters,
        &inputs,
        &graph,
        &result.maps,
        &result.roots,
        &result.registrations,
        &result.platforms,
        &opts.target,
    ))?);
    result.data = json!({"mode":if opts.native_agent{"native-agent"}else if prepared{"prepared"}else{"native"},"discovery":if prepared && !opts.native_agent && opts.registry.is_empty() && opts.command.as_deref()!=Some("graph") && opts.lock!="error" {"root"}else{"transitive"},"modules":graph,
        "repositories":result.roots,"toolchains":result.registrations,
        "execution_platforms":result.platforms,"directives":events,"digest":result.key,
        "lock_file_version":locked["lockFileVersion"],"inputs":inputs});
    // Mappings may be shared across thousands of sibling repositories.
    // Materialize the expanded JSON only for callers that expose it.
    if opts.command.is_some() || cfg.dump.is_some() || !cfg.query.command.is_empty() {
        result.data["mappings"] = json!(result.maps);
    }
    Ok(result)
}
