//! Native rules_rs analysis and execution for a registered native Rust toolchain.
use super::*;
mod cargo;
mod graph;
mod rustc;
pub use graph::graph;
pub use rustc::execute;

pub(crate) use platform::TRIPLE;
const CRATES: &str = "@rules_rs//rs:extensions.bzl%crate";
const TOOLCHAIN: &str = "@rules_rs//rs/toolchains:module_extension.bzl%toolchains";

pub fn applies(events: &[J]) -> bool {
    let deps = events.iter().filter(|e| e["op"] == "bazel_dep");
    deps.clone().any(|e| e["attrs"]["name"] == "rules_rs")
        && (deps.clone().all(|e| e["attrs"]["name"] == "rules_rs")
            || (deps
                .clone()
                .any(|e| e["attrs"]["name"] == "rules_rs" && e["attrs"]["version"] == "0.2.7")
                && events.iter().any(|e| e["ext"] == TOOLCHAIN)))
}

fn imported(events: &[J], ext: &str, name: &str) -> Result<String> {
    for e in events
        .iter()
        .filter(|e| e["op"] == "use_repo" && e["ext"] == ext)
    {
        if list(&e["args"]).iter().any(|a| a == name) {
            return Ok(name.into());
        }
        if let Some((alias, _)) = e["attrs"]
            .as_object()
            .and_then(|a| a.iter().find(|(_, v)| *v == name))
        {
            return Ok(alias.clone());
        }
    }
    bail!("missing use_repo for {name}")
}

pub(crate) fn select(cfg: &Config, events: &[J]) -> Result<(String, J)> {
    ensure!(
        events.iter().any(|e| e["op"] == "bazel_dep"
            && e["attrs"]["name"] == "rules_rs"
            && e["attrs"]["version"] == "0.2.7"),
        "supported rules_rs version is 0.2.7"
    );
    ensure!(
        cfg.modules.overrides.is_empty()
            && cfg.modules.repos.is_empty()
            && cfg.modules.exec.is_empty()
            && cfg.modules.target.is_none()
            && cfg.modules.registry.is_empty()
            && cfg.modules.lock != "error",
        "rules_rs requires a registered native toolchain and Cargo lockfile"
    );
    let mut registered = cfg.modules.extra.clone();
    for e in events.iter().filter(|e| e["op"] == "register_toolchains") {
        registered.extend(strings(&e["args"]));
    }
    let mut configs = HashMap::new();
    for e in events
        .iter()
        .filter(|e| e["ext"] == TOOLCHAIN && e["tag"] == "toolchain")
    {
        let mut tc = e["attrs"].clone();
        let name = tc["name"].as_str().unwrap_or("default_rust_toolchains");
        let repo = imported(events, TOOLCHAIN, name)?;
        if tc["edition"].is_null() {
            tc["edition"] = json!("2021");
        }
        if tc["version"].is_null() {
            tc["version"] = json!("1.92.0");
        }
        ensure!(
            configs.insert(format!("@{repo}//..."), tc).is_none(),
            "duplicate toolchain {repo}"
        );
    }
    let (registration, tc) = registered
        .iter()
        .find_map(|r| configs.get(r).map(|tc| (r, tc)))
        .with_context(|| format!("missing toolchain registration for {:?}", configs.keys()))?;
    Ok((registration.clone(), tc.clone()))
}

pub fn resolve(cfg: &Config, events: &[J]) -> Result<bzlmod::Resolution> {
    let (registration, tc) = select(cfg, events)?;
    let compiler = Command::new(cfg.tools.join("rust/bin/rustc"))
        .arg("-Vv")
        .output()
        .context("missing Rust toolchain, run setup.sh")?;
    let version = String::from_utf8(compiler.stdout)?;
    ensure!(
        compiler.status.success()
            && version
                .lines()
                .any(|l| l == format!("release: {}", s(&tc["version"])))
            && version.lines().any(|l| l == format!("host: {TRIPLE}")),
        "registered Rust version or platform differs from rustc: {version}"
    );
    let mut data = json!({"mode":"rules_rs","directives":events,"toolchains":[registration],"rust":tc,"rustc":version,"hubs":{}});
    let mut metadata = json!({});
    for e in events
        .iter()
        .filter(|e| e["ext"] == CRATES && e["tag"] == "from_cargo")
    {
        let attrs = &e["attrs"];
        let name = attrs["name"].as_str().unwrap_or("crates");
        let hub = imported(events, CRATES, name)?;
        bzlmod::valid_name(&hub)?;
        ensure!(metadata.get(&hub).is_none(), "duplicate Cargo hub {hub}");
        let (meta, info) = cargo::resolve(cfg, attrs, &hub, events)?;
        data["hubs"][&hub] = info;
        metadata[&hub] = meta;
    }
    let key = sha(serde_json::to_vec(&(&data, cfg.adapters))?);
    Ok(bzlmod::Resolution {
        adapters: cfg.adapters,
        prepared: true,
        registrations: vec![registration.clone()],
        data,
        key,
        rust: Some(std::sync::Arc::new(metadata)),
        ..Default::default()
    })
}

pub fn is_module(res: &bzlmod::Resolution, k: &str) -> bool {
    k.starts_with("@rules_rs//rs:")
        || k.strip_prefix('@')
            .and_then(|k| k.split_once("//"))
            .is_some_and(|(hub, _)| res.data["hubs"].get(hub).is_some())
}

pub fn modules(res: &bzlmod::Resolution, k: &str) -> Result<Vec<(String, String)>> {
    const WRAPPERS: &[(&str, &str)] = &[
        ("rust_binary", include_str!("upstream/rust_binary.bzl")),
        ("rust_test", include_str!("upstream/rust_test.bzl")),
        ("rust_library", include_str!("upstream/rust_library.bzl")),
        (
            "rust_proc_macro",
            include_str!("upstream/rust_proc_macro.bzl"),
        ),
        (
            "rust_static_library",
            include_str!("upstream/rust_static_library.bzl"),
        ),
        (
            "rust_shared_library",
            include_str!("upstream/rust_shared_library.bzl"),
        ),
        (
            "cargo_build_script",
            include_str!("upstream/cargo_build_script.bzl"),
        ),
    ];
    if let Some((name, source)) = WRAPPERS
        .iter()
        .find(|(name, _)| k == format!("@rules_rs//rs:{name}.bzl"))
    {
        let backend = if *name == "cargo_build_script" {
            "@rules_rust//cargo/private:cargo_build_script_wrapper.bzl"
        } else {
            "@rules_rust//rust:defs.bzl"
        };
        return Ok(vec![
            (backend.into(), format!("{name} = builtin('{name}')\n")),
            (k.into(), (*source).into()),
        ]);
    }
    let (hub, path) = k[1..].split_once("//").context("invalid rules_rs module")?;
    let info = &res.data["hubs"][hub];
    let members = &info["members"];
    let mut modules = vec![
        (
            ":select_utils.bzl".into(),
            include_str!("upstream/select_utils.bzl").into(),
        ),
        (
            "@rules_rs//rs/private:all_crate_deps.bzl".into(),
            include_str!("upstream/all_crate_deps.bzl").into(),
        ),
    ];
    let prefix = json!(format!("@{hub}//")).to_string();
    let source = match path {
        ":platforms.bzl" => "RESOLVED_PLATFORMS = []\n".into(),
        ":packages.bzl" => format!("PACKAGES = {}\n", info["packages"]),
        ":data.bzl" | ":defs.bzl" if info["root_data"] == true => {
            let data = format!("DEP_DATA = {members}\n");
            if path == ":data.bzl" {
                data
            } else {
                modules.push((":data.bzl".into(), data));
                include_str!("upstream/defs.bzl.in")
                    .replace("{platforms}", "")
                    .replace("{this_repo}", &prefix)
            }
        }
        _ => {
            let member = path
                .strip_suffix(":data.bzl")
                .and_then(|n| {
                    members
                        .as_object()?
                        .values()
                        .find(|m| m["package_name"] == n)
                })
                .with_context(|| format!("unsupported rules_rs module {k}"))?;
            include_str!("upstream/data.bzl.in")
                .replace("{crate_data}", &member.to_string())
                .replace("{this_repo}", &prefix)
        }
    };
    modules.push((k.into(), source));
    Ok(modules)
}
