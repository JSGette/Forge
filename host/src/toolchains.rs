//! Resolve registered types together, on one execution platform per rule.
use super::*;
use loader::{Loader, Rule, filename, label, pkg};
use std::collections::BTreeMap;

const HOST: &str = "@local_config_platform//:host";
const BPF: &str = "//bazel/toolchains/llvm_bpf:llvm_bpf_toolchain_type";
fn key(l: &Loader, from: &str, spec: &str) -> Result<String> {
    l.resolution.remap(pkg(from), &label(pkg(from), spec))
}
fn get(l: &mut Loader, label: &str) -> Result<Rule> {
    l.package(label)?;
    l.rules
        .get(label)
        .or_else(|| l.nodes.get(label))
        .cloned()
        .with_context(|| format!("no declaration for {label}"))
}
pub(crate) fn expand(l: &mut Loader, pattern: &str, kind: &str) -> Result<Vec<Rule>> {
    if let Some(prefix) = pattern.strip_suffix("/...") {
        let suffix = if prefix.ends_with('/') {
            "/:all"
        } else {
            ":all"
        };
        let root = key(l, "", &format!("{prefix}{suffix}"))?;
        let root = pkg(&root);
        ensure!(
            !root.split('/').any(|p| p == "..") && !root.starts_with('/'),
            "invalid recursive target pattern"
        );
        let mut found = BTreeSet::new();
        let base = l.path(root);
        for entry in walkdir::WalkDir::new(&base)
            .into_iter()
            .filter_entry(|e| !e.file_name().to_string_lossy().starts_with('.'))
        {
            let entry = entry?;
            if entry.file_type().is_dir() {
                l.watches.insert(entry.path().display().to_string());
                if entry.path().join("BUILD.bazel").is_file()
                    || entry.path().join("BUILD").is_file()
                {
                    let p = Path::new(root).join(entry.path().strip_prefix(&base)?);
                    found.insert(format!(
                        "//{}:all",
                        p.display().to_string().trim_end_matches('/')
                    ));
                }
            }
        }
        let mut rules = vec![];
        for p in found {
            rules.extend(expand(l, &p, kind)?)
        }
        return Ok(rules);
    }
    let k = key(l, "", pattern)?;
    if !matches!(loader::name(&k), "all" | "*") {
        let rule = get(l, &k)?;
        ensure!(rule.kind == kind, "{pattern} is not a {kind}");
        return Ok(vec![rule]);
    }
    l.package(&k)?;
    let mut rules: Vec<_> = l
        .rules
        .values()
        .chain(l.nodes.values())
        .filter(|v| pkg(&v.key) == pkg(&k) && (kind == "*" || v.kind == kind))
        .cloned()
        .collect();
    rules.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(rules)
}

type Constraints = BTreeMap<String, String>;

fn constraint_label(label: &str) -> &str {
    match label {
        "@platforms//cpu:arm64" => "@platforms//cpu:aarch64",
        "@platforms//os:macos" => "@platforms//os:osx",
        _ => label,
    }
}

fn platform(l: &mut Loader, id: &str, seen: &mut HashSet<String>) -> Result<Constraints> {
    if id == HOST {
        return Ok(Constraints::from([
            ("@platforms//cpu".into(), platform::CPU.into()),
            ("@platforms//os".into(), platform::OS.into()),
        ]));
    }
    ensure!(seen.insert(id.to_owned()), "platform cycle at {id}");
    let rule = get(l, id)?;
    ensure!(rule.kind == "platform", "{id} is not a platform");
    let parents = strings(&rule.attrs["parents"]);
    ensure!(parents.len() <= 1, "multiple parents of platform {id}");
    let mut values = if let Some(p) = parents.first() {
        platform(l, &key(l, id, p)?, seen)?
    } else {
        Constraints::new()
    };
    let mut own = HashSet::new();
    for spec in strings(&rule.attrs["constraint_values"]) {
        let k = key(l, id, &spec)?;
        let setting = if k.starts_with("@platforms//") {
            k.split(':').next().unwrap().into()
        } else {
            let value = get(l, &k)?;
            key(
                l,
                &k,
                value.attrs["constraint_setting"]
                    .as_str()
                    .context("missing constraint_setting")?,
            )?
        };
        ensure!(
            own.insert(setting.clone()),
            "conflicting constraints on {id}"
        );
        values.insert(setting, constraint_label(&k).to_owned());
    }
    Ok(values)
}
fn matches(l: &Loader, r: &Rule, field: &str, values: &Constraints) -> Result<bool> {
    for v in strings(&r.attrs[field]) {
        let k = key(l, &r.key, &v)?;
        if !values.values().any(|x| x == constraint_label(&k)) {
            return Ok(false);
        }
    }
    Ok(true)
}
fn select(l: &mut Loader, from: &str, types: &[String]) -> Result<J> {
    let target = l
        .nodes
        .get(from)
        .and_then(|r| r.attrs["_forge_platform"].as_str())
        .map(str::to_owned)
        .or_else(|| l.resolution.target.clone())
        .unwrap_or_else(|| HOST.into());
    let t = if target == HOST {
        target.clone()
    } else {
        key(l, "", &target)?
    };
    let constraints = platform(l, &t, &mut HashSet::new())?;
    let mut executions = vec![];
    for pattern in l.resolution.platforms.clone() {
        executions.extend(expand(l, &pattern, "platform")?.into_iter().map(|r| r.key))
    }
    executions.push(HOST.into());
    let mut candidates = vec![];
    for pattern in l.resolution.registrations.clone() {
        if l.resolution.prepared
            && !pattern.starts_with("//bazel/toolchains/llvm_bpf:")
            && !l.resolution.extra.contains(&pattern)
        {
            continue;
        }
        for r in expand(l, &pattern, "toolchain")? {
            if !matches(l, &r, "target_compatible_with", &constraints)? {
                continue;
            }
            let mut compatible = true;
            for setting in strings(&r.attrs["target_settings"]) {
                let setting = key(l, &r.key, &setting)?;
                let config = get(l, &setting)?;
                ensure!(
                    config.kind == "config_setting"
                        && ["values", "define_values", "flag_values"]
                            .iter()
                            .all(|k| config.attrs[*k].as_object().is_none_or(|v| v.is_empty())),
                    "unsupported target setting {setting}"
                );
                compatible &= matches(l, &config, "constraint_values", &constraints)?;
            }
            if !compatible {
                continue;
            }
            let ty = key(l, &r.key, s(&r.attrs["toolchain_type"]))?;
            candidates.push((ty, r));
        }
    }
    for execution in executions {
        let exec = platform(l, &execution, &mut HashSet::new())?;
        let mut chosen = json!({});
        for ty in types {
            let requested = key(l, from, ty)?;
            for (candidate, rule) in &candidates {
                if *candidate == requested && matches(l, rule, "exec_compatible_with", &exec)? {
                    let implementation = key(
                        l,
                        &rule.key,
                        rule.attrs["toolchain"]
                            .as_str()
                            .context("missing toolchain")?,
                    )?;
                    chosen[ty] = json!({"registration":rule.key,"implementation":implementation});
                    break;
                }
            }
        }
        if types.iter().all(|ty| !chosen[ty].is_null()) {
            telemetry::info("toolchains", &format!("{execution} {chosen}"));
            return Ok(
                json!({"execution_platform":execution,"target_platform":target,"types":chosen}),
            );
        }
    }
    bail!("no compatible toolchains for {types:?} on {target} (required by {from})")
}
pub fn bind(l: &mut Loader) -> Result<J> {
    let mut result = json!({});
    let requests: Vec<_> = l
        .nodes
        .values()
        .filter(|n| n.implementation.is_some() && !list(&n.attrs["toolchains"]).is_empty())
        .map(|n| (n.key.clone(), strings(&n.attrs["toolchains"])))
        .collect();
    for (from, types) in requests {
        let mut selected = select(l, &from, &types)?;
        let mut files = BTreeSet::new();
        for ty in types {
            let info = &mut selected["types"][&ty];
            let implementation = get(l, s(&info["implementation"]))?;
            let mut paths = json!({});
            for (attr, labels) in implementation.refs() {
                for label in labels {
                    let resolved = l.resolution.remap(pkg(&implementation.key), &label)?;
                    let file = filename(&resolved);
                    ensure!(
                        l.path(&file).is_file(),
                        "toolchain requires source file {label}"
                    );
                    files.insert(file.clone());
                    paths[&attr] = json!(file);
                }
            }
            info["provider"] = l.provider(&implementation, &paths)?;
        }
        selected["files"] = json!(files);
        result[&from] = selected;
    }
    Ok(result)
}
pub fn describe(cfg: &Config) -> Result<J> {
    if cfg.resolved.rust.is_some() {
        let data = &cfg.resolved.data;
        return Ok(
            json!({"registrations":cfg.resolved.registrations,"rust":data["rust"],"rustc":data["rustc"]}),
        );
    }
    let mut l = Loader::new(&cfg.src)?;
    l.resolution = cfg.resolved.clone();
    if l.resolution.prepared && cfg.src.join("go.work").exists() {
        return select(&mut l, "", &[BPF.into()]);
    }
    if l.resolution.prepared {
        return Ok(json!({"registrations":l.resolution.registrations}));
    }
    let mut types = BTreeSet::new();
    for pattern in l.resolution.registrations.clone() {
        for r in expand(&mut l, &pattern, "toolchain")? {
            types.insert(key(&l, &r.key, s(&r.attrs["toolchain_type"]))?);
        }
    }
    let mut out = json!({});
    for ty in types {
        out[&ty] = select(&mut l, "", std::slice::from_ref(&ty))?
    }
    Ok(out)
}

// The Linux Agent kit materializes external registrations as host executables.
// Bind each action only to the executables it can invoke.
pub fn go(cfg: &Config, graph: &mut J, index: &mut Index) -> Result<()> {
    let kit = cfg.tools.join("go-tools");
    let mut profiles = BTreeMap::from([
        ("cc", PathBuf::from("/usr/bin/gcc")),
        ("cxx", "/usr/bin/g++".into()),
        ("python", "/usr/bin/python3".into()),
        ("zstd", "/usr/bin/zstd".into()),
        ("protoc", kit.join("protoc")),
        ("protoc-gen-go", kit.join("protoc-gen-go")),
        ("clang-bpf", kit.join("clang-bpf")),
        ("builder", kit.join("builder")),
        ("pack", kit.join("pack.exe")),
    ]);
    if let Some(llvm) = &cfg.llvm {
        profiles.insert("cc", llvm.join("bin/cc"));
        profiles.insert("cxx", llvm.join("bin/c++"));
    }
    let mut selection = json!({});
    let mut l = Loader::new(&cfg.src)?;
    l.resolution = cfg.resolved.clone();
    if cfg.resolved.prepared {
        ensure!(
            cfg.modules.target.is_none() && cfg.modules.exec.is_empty(),
            "the prepared Agent SDK supports only the Linux x86_64 host"
        );
        ensure!(
            cfg.resolved
                .registrations
                .iter()
                .any(|x| x == "@go_toolchains//:all"),
            "missing go_sdk registration"
        );
        let go = list(&cfg.resolved.data["directives"])
            .iter()
            .find(|e| {
                e["tag"] == "from_file"
                    && e["attrs"]["name"] == "go_work_sdk"
                    && e["attrs"]["go_work"] == "//:go.work"
            })
            .context("missing go_sdk.from_file for go.work")?;
        selection["go"] = json!({"registration":"@go_toolchains//:all","sdk":go["attrs"],"version":fs::read_to_string(kit.join("sdk/VERSION"))?.lines().next()});
    }
    if graph["actions"]
        .as_object()
        .unwrap()
        .values()
        .any(|a| a["kind"] == "ebpf_prog")
    {
        let chosen = select(&mut l, "", &[BPF.into()])?;
        let implementation = s(&chosen["types"][BPF]["implementation"]);
        if implementation == "@llvm_bpf_amd64//:llvm_bpf" {
            let hash = list(&cfg.resolved.data["directives"])
                .iter()
                .find_map(|e| e["attrs"]["sha256s"]["clang.amd64"].as_str())
                .context("missing clang.amd64 integrity")?;
            ensure!(
                sha(fs::read(&profiles["clang-bpf"])?) == hash,
                "clang-bpf checksum mismatch"
            );
        } else {
            let impl_rule = get(&mut l, implementation)?;
            let executable = impl_rule.attrs["clang_bpf"]
                .as_str()
                .context("expected clang_bpf attribute")?;
            profiles.insert(
                "clang-bpf",
                l.path(&filename(&key(&l, implementation, executable)?)),
            );
        }
        selection["ebpf"] = chosen;
    }
    // Explicit registrations can replace any tool with a source executable.
    let mut types = BTreeSet::new();
    let mut bound = BTreeSet::new();
    let patterns = if cfg.resolved.prepared {
        &cfg.resolved.extra
    } else {
        &cfg.resolved.registrations
    };
    for pattern in patterns {
        for rule in expand(&mut l, pattern, "toolchain")? {
            let ty = key(&l, &rule.key, s(&rule.attrs["toolchain_type"]))?;
            if ty != BPF {
                types.insert(ty);
            }
        }
    }
    if !types.is_empty() {
        let chosen = select(&mut l, "", &types.into_iter().collect::<Vec<_>>())?;
        for entry in chosen["types"].as_object().unwrap().values() {
            let implementation = get(&mut l, s(&entry["implementation"]))?;
            ensure!(
                implementation.kind == "forge_toolchain",
                "expected forge_toolchain for {}",
                implementation.key
            );
            for (tool, file) in implementation.attrs["executables"]
                .as_object()
                .context("missing executables")?
            {
                let Some(slot) = profiles.get_mut(tool.as_str()) else {
                    bail!("unknown adapter executable {tool}")
                };
                ensure!(
                    bound.insert(tool.clone()),
                    "multiple toolchains supply {tool}"
                );
                let label = key(&l, &implementation.key, s(file))?;
                *slot = l.path(&filename(&label));
            }
        }
        selection["overrides"] = chosen;
    }
    if let Some(w) = &mut index.watches {
        w.extend(l.go_inputs)
    }
    selection["executables"] = json!(profiles);
    graph["toolchains"] = selection;
    for a in graph["actions"].as_object_mut().unwrap().values_mut() {
        let keys: &[&str] = match s(&a["kind"]) {
            "go_library" => &["builder", "pack", "cc", "cxx"],
            "go_binary" => &["builder", "cc", "cxx"],
            "run_binary" => &["python"],
            "go_proto_library" => &["protoc", "protoc-gen-go"],
            "cc_binary" => &["cc"],
            "cc_shared_library" => &["cc", "cxx"],
            "zstd_compress" => &["zstd"],
            "ebpf_prog" => &["clang-bpf"],
            _ => &[],
        };
        for &name in keys {
            let path = &profiles[name];
            ensure!(
                path.is_file(),
                "missing {name} executable at {}",
                path.display()
            );
            a["executables"][name] = json!(path);
            if bound.contains(name)
                || !matches!(name, "pack" | "builder" | "protoc" | "protoc-gen-go")
            {
                let tools = a["tools"].as_array_mut().unwrap();
                if !tools.contains(&json!(path)) {
                    tools.push(json!(path))
                }
            }
        }
    }
    Ok(())
}
