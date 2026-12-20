//! Single-platform rules_rs adapter. Cargo supplies locked metadata, never build results.
use super::*;
mod rustc;
pub use rustc::execute;

const TRIPLE: &str = "x86_64-unknown-linux-gnu";
const CRATES: &str = "@rules_rs//rs:extensions.bzl%crate";
const TOOLCHAIN: &str = "@rules_rs//rs/toolchains:module_extension.bzl%toolchains";

pub fn applies(events: &[J]) -> bool {
    events
        .iter()
        .any(|e| e["ext"] == CRATES && e["tag"] == "from_cargo")
        && events
            .iter()
            .filter(|e| e["op"] == "bazel_dep")
            .all(|e| e["attrs"]["name"] == "rules_rs")
}

fn tag<'a>(events: &'a [J], ext: &str, tag: &str, default: &str) -> Result<(&'a J, String)> {
    let mut matching = events
        .iter()
        .filter(|e| e["op"] == "tag" && e["ext"] == ext && e["tag"] == tag);
    let attrs = &matching
        .next()
        .with_context(|| format!("missing {ext}.{tag}"))?["attrs"];
    ensure!(matching.next().is_none(), "multiple {tag} declarations");
    let name = attrs["name"].as_str().unwrap_or(default);
    ensure!(
        events.iter().any(|e| e["op"] == "use_repo"
            && e["ext"] == ext
            && list(&e["args"]).iter().any(|v| v == name)),
        "missing use_repo for {name}"
    );
    Ok((attrs, name.into()))
}

pub fn resolve(cfg: &Config, events: &[J]) -> Result<bzlmod::Resolution> {
    ensure!(
        events.iter().any(|e| e["op"] == "bazel_dep"
            && e["attrs"]["name"] == "rules_rs"
            && e["attrs"]["version"] == "0.2.7"),
        "supported rules_rs version is 0.2.7"
    );
    ensure!(
        cfg.modules.overrides.is_empty()
            && cfg.modules.repos.is_empty()
            && cfg.modules.extra.is_empty()
            && cfg.modules.exec.is_empty()
            && cfg.modules.target.is_none()
            && cfg.modules.registry.is_empty()
            && cfg.modules.lock != "error",
        "rules_rs currently supports only the registered local Linux toolchain and Cargo lockfile"
    );
    let (tc, repo) = tag(events, TOOLCHAIN, "toolchain", "default_rust_toolchains")?;
    let registration = format!("@{repo}//...");
    ensure!(
        events.iter().any(|e| e["op"] == "register_toolchains"
            && list(&e["args"]).iter().any(|r| r == &registration)),
        "missing toolchain registration {registration}"
    );
    let (crates, hub) = tag(events, CRATES, "from_cargo", "crates")?;
    ensure!(
        crates["platform_triples"] == json!([TRIPLE]),
        "expected Linux x86_64 Rust target"
    );
    let manifest = cfg.src.join(bzlmod::file_label(s(&crates["cargo_toml"]))?);
    let lock = cfg.src.join(bzlmod::file_label(s(&crates["cargo_lock"]))?);
    ensure!(
        manifest.file_name().unwrap() == "Cargo.toml"
            && lock == manifest.with_file_name("Cargo.lock"),
        "expected sibling Cargo.toml and Cargo.lock"
    );
    let bin = cfg.tools.join("rust/bin");
    let version = Command::new(bin.join("rustc"))
        .arg("-Vv")
        .output()
        .context("missing Rust toolchain, run setup.sh")?;
    let version = String::from_utf8(version.stdout)?;
    ensure!(
        version
            .lines()
            .any(|l| l == format!("release: {}", s(&tc["version"])))
            && version.lines().any(|l| l == format!("host: {TRIPLE}")),
        "registered Rust version or platform differs from rustc: {version}"
    );
    let mut cmd = Command::new(bin.join("cargo"));
    cmd.current_dir(&cfg.src)
        .env("CARGO_HOME", cfg.tools.join("cargo"))
        .env("RUSTC", bin.join("rustc"))
        .args([
            "metadata",
            "--format-version=1",
            "--locked",
            "--all-features",
            "--filter-platform",
            TRIPLE,
            "--manifest-path",
        ])
        .arg(&manifest);
    if cfg.modules.offline {
        cmd.arg("--offline");
    }
    let out = cmd.output()?;
    ensure!(
        out.status.success(),
        "crate.from_cargo failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: J = serde_json::from_slice(&out.stdout)?;
    let root = &meta["resolve"]["root"];
    let package = list(&meta["packages"])
        .iter()
        .find(|p| &p["id"] == root)
        .context("expected one root package")?;
    let node = list(&meta["resolve"]["nodes"])
        .iter()
        .find(|p| &p["id"] == root)
        .context("missing Cargo resolve node")?;
    let deps = list(&node["deps"])
        .iter()
        .filter(|d| has_kind(d, false))
        .map(|d| format!("@{hub}//{}", s(&d["name"])))
        .collect::<Vec<_>>();
    // The target filter has already merged all Linux dependencies. There are no conditional select branches.
    let data_label = format!("@{hub}//{}:data.bzl", s(&package["name"]));
    let data = json!({"mode":"rules_rs","directives":events,"toolchains":[registration],"rust":tc,"rustc":version,
        "hub":hub,"data_label":data_label,"deps":deps,"manifest_sha256":sha(fs::read(&manifest)?),"lock_sha256":sha(fs::read(&lock)?)});
    let key = sha(serde_json::to_vec(&data)?);
    Ok(bzlmod::Resolution {
        prepared: true,
        registrations: vec![registration],
        data,
        key,
        rust: Some(std::sync::Arc::new(meta)),
        ..Default::default()
    })
}

pub fn modules(res: &bzlmod::Resolution) -> Vec<(&str, String)> {
    let data = &res.data;
    let member = include_str!("upstream/data.bzl.in")
        .replace(
            "{crate_data}",
            &json!({"deps":data["deps"],"platforms":[],"aliases":{}}).to_string(),
        )
        .replace("{this_repo}", &format!("\"@{}//\"", s(&data["hub"])));
    vec![
        (
            "@rules_rust//rust:defs.bzl",
            "rust_binary = builtin('rust_binary')\nrust_test = builtin('rust_test')".into(),
        ),
        (
            "@rules_rs//rs:rust_test.bzl",
            include_str!("upstream/rust_test.bzl").into(),
        ),
        (
            "@rules_rs//rs:rust_binary.bzl",
            include_str!("upstream/rust_binary.bzl").into(),
        ),
        (
            ":select_utils.bzl",
            include_str!("upstream/select_utils.bzl").into(),
        ),
        (
            "@rules_rs//rs/private:all_crate_deps.bzl",
            include_str!("upstream/all_crate_deps.bzl").into(),
        ),
        (s(&data["data_label"]), member),
    ]
}

fn has_kind(dep: &J, build: bool) -> bool {
    list(&dep["dep_kinds"]).iter().any(|k| {
        if build {
            k["kind"] == "build"
        } else {
            k["kind"].is_null()
        }
    })
}

pub fn graph(cfg: &Config, index: &mut Index) -> Result<J> {
    let mut loader = loader::Loader::new(&cfg.src)?;
    loader.resolution = cfg.resolved.clone();
    let root = loader.visit(&cfg.target)?;
    let rule = &loader.nodes[&root];
    ensure!(
        matches!(rule.kind.as_str(), "rust_binary" | "rust_test"),
        "expected a rules_rs rust_binary or rust_test"
    );
    let data = &cfg.resolved.data;
    let meta = cfg.resolved.rust.as_deref().unwrap();
    let toolchain = index.digest(
        &[cfg.tools.join("rust/bin/rustc"), cfg.tools.join("rust/lib")],
        s(&data["rustc"]),
    )?;
    let packages: HashMap<_, _> = list(&meta["packages"])
        .iter()
        .map(|p| (s(&p["id"]), p))
        .collect();
    let nodes: HashMap<_, _> = list(&meta["resolve"]["nodes"])
        .iter()
        .map(|p| (s(&p["id"]), p))
        .collect();
    let workspace = s(&meta["resolve"]["root"]);
    let mut actions = json!({});
    let mut todo = vec![workspace];
    let id = |k: &str| format!("rs_{}", &sha(k)[..20]);
    while let Some(k) = todo.pop() {
        let local = k == workspace;
        let key = id(k);
        if actions.get(&key).is_some() {
            continue;
        }
        let p = packages[k];
        let n = nodes[k];
        let dir = Path::new(s(&p["manifest_path"])).parent().unwrap();
        let mut deps = json!({});
        let mut regular = json!({});
        let mut build = json!({});
        let mut requested = if local {
            rule.edge("deps").iter().cloned().collect::<HashSet<_>>()
        } else {
            HashSet::new()
        };
        for dep in list(&n["deps"]) {
            let name = s(&dep["name"]);
            if local && !requested.remove(&format!("@{}//{name}", s(&data["hub"]))) {
                continue;
            }
            let normal = has_kind(dep, false);
            let script = has_kind(dep, true);
            if !normal && !script {
                continue;
            }
            let other = s(&dep["pkg"]);
            let dep_key = id(other);
            if normal {
                regular[name] = json!(dep_key);
            }
            if script {
                build[name] = json!(dep_key);
            }
            deps[&dep_key] = json!(true);
            todo.push(other);
        }
        let mut sources = vec![];
        let (kind, crate_name, entry, features, label, edition, flags) = if local {
            ensure!(requested.is_empty(), "unknown direct crates: {requested:?}");
            let entry = loader::filename(&loader::label(
                loader::pkg(&root),
                s(&rule.attrs["crate_root"]),
            ));
            for attr in ["srcs", "compile_data"] {
                for file in rule.edge(attr) {
                    ensure!(
                        loader.nodes[file].kind == "source",
                        "expected a source file {file}"
                    );
                    sources.push(loader::filename(file));
                }
            }
            ensure!(
                sources.contains(&entry),
                "crate_root must be declared in srcs"
            );
            (
                rule.kind.as_str(),
                s(&rule.attrs["crate_name"]),
                entry,
                rule.attrs["crate_features"].clone(),
                root.clone(),
                rule.attrs["edition"]
                    .as_str()
                    .unwrap_or(s(&data["rust"]["edition"])),
                rule.attrs["rustc_flags"].clone(),
            )
        } else {
            ensure!(
                s(&p["source"]).starts_with("registry+"),
                "unsupported crate source {k}"
            );
            let target = list(&p["targets"])
                .iter()
                .find(|t| {
                    list(&t["kind"])
                        .iter()
                        .any(|v| v == "lib" || v == "proc-macro" || v == "rlib")
                })
                .with_context(|| format!("missing library {k}"))?;
            let kind = if target["kind"][0] == "proc-macro" {
                "rust_proc_macro"
            } else {
                "rust_library"
            };
            sources.push(dir.to_str().context("non-UTF8 crate")?.to_owned());
            (
                kind,
                s(&target["name"]),
                s(&target["src_path"]).into(),
                n["features"].clone(),
                format!(
                    "@{}//{}-{}:{}",
                    s(&data["hub"]),
                    s(&p["name"]),
                    s(&p["version"]),
                    s(&target["name"])
                ),
                s(&target["edition"]),
                J::Null,
            )
        };
        let script = list(&p["targets"])
            .iter()
            .find(|t| t["kind"][0] == "custom-build")
            .map(|t| s(&t["src_path"]));
        let suffix = if kind == "rust_proc_macro" {
            "so"
        } else {
            "rlib"
        };
        let filename = if local {
            loader::name(&root).to_owned()
        } else {
            format!("lib{crate_name}-{}.{suffix}", &key[3..])
        };
        let package = json!({"links":p["links"],"name":p["name"],"version":p["version"],"authors":p["authors"],"description":p["description"],
            "homepage":p["homepage"],"license":p["license"],"repository":p["repository"],"rust_version":p["rust_version"]});
        actions[&key] = json!({"kind":kind,"label":label,"adapter":"rules_rs","dir":dir,"entry":entry,"script":script,
            "deps":deps,"externs":regular,"build_deps":build,"sources":sources,"out":filename,"crate":crate_name,
            "features":features,"edition":edition,"flags":flags,"pkg":package,"metadata":&key[3..],"toolchain":toolchain});
    }
    // rustc needs the entire transitive library search path, including native dependencies.
    let keys = actions
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    for key in &keys {
        let mut seen = IndexSet::new();
        let mut stack = vec![key.clone()];
        while let Some(dep) = stack.pop() {
            for name in actions[&dep]["deps"].as_object().unwrap().keys() {
                if seen.insert(name.clone()) {
                    stack.push(name.clone());
                }
            }
        }
        let mut paths = json!({});
        for dep in seen {
            paths[&dep] = actions[&dep]["out"].clone();
        }
        actions[key]["deps"] = paths;
    }
    Ok(
        json!({"root":root,"actions":actions,"toolchains":data["toolchains"],"packages":loader.packages}),
    )
}
