use super::*;
use loader::{Loader, Rule, filename, label, name, pkg};

pub fn id(k: &str) -> String {
    format!("rs_{}", &sha(k)[..20])
}

// Loader topology validation runs before any alias or filegroup expansion.
fn actual<'a>(l: &'a Loader, k: &str) -> Result<&'a Rule> {
    let mut r = &l.nodes[k];
    while r.kind == "alias" {
        r = &l.nodes[r.edge("actual").first().context("missing alias target")?];
    }
    Ok(r)
}

fn files(l: &Loader, r: &Rule, attr: &str) -> Result<Vec<String>> {
    let mut paths = IndexSet::new();
    for k in r.edge(attr) {
        let dep = actual(l, k)?;
        match dep.kind.as_str() {
            "source" => {
                paths.insert(filename(&dep.key));
            }
            "filegroup" => paths.extend(files(l, dep, "srcs")?),
            other => bail!("{}.{attr}: expected file, found {other} {k}", r.key),
        }
    }
    Ok(paths.into_iter().collect())
}

fn entry(r: &Rule, srcs: &[String]) -> Result<String> {
    if let Some(path) = r.attrs["crate_root"].as_str() {
        let path = filename(&label(pkg(&r.key), path));
        ensure!(srcs.contains(&path), "crate_root must be declared in srcs");
        return Ok(path);
    }
    let rs = srcs
        .iter()
        .filter(|s| s.ends_with(".rs"))
        .collect::<Vec<_>>();
    if let [only] = rs.as_slice() {
        return Ok((*only).clone());
    }
    let default = match r.kind.as_str() {
        "rust_binary" => "main.rs",
        "cargo_build_script" => "build.rs",
        _ => "lib.rs",
    };
    let roots = rs
        .into_iter()
        .filter(|p| Path::new(p).ends_with(default))
        .collect::<Vec<_>>();
    ensure!(
        roots.len() == 1,
        "{} requires an unambiguous crate_root",
        r.key
    );
    Ok(roots[0].clone())
}

fn merge(a: &mut J, field: &str, values: Vec<String>) {
    let mut items = strings(&a[field]);
    items.extend(values);
    a[field] = json!(items);
}

fn local(cfg: &Config, l: &Loader, r: &Rule, actions: &mut J) -> Result<J> {
    let attrs = &r.attrs;
    let mut a = if let Some(base) = r.edge("crate").first() {
        ensure!(
            r.kind == "rust_test" && r.edge("srcs").is_empty(),
            "only rust_test without srcs may inherit a crate"
        );
        let target = actual(l, base)?;
        ensure!(
            matches!(
                target.kind.as_str(),
                "rust_library"
                    | "rust_binary"
                    | "rust_proc_macro"
                    | "rust_shared_library"
                    | "rust_static_library"
            ),
            "invalid rust_test crate {base}"
        );
        let mut a = actions[id(&target.key)].clone();
        if target.kind == "rust_proc_macro" {
            a["test_proc_macro"] = json!(true);
        }
        a
    } else {
        let sources = files(l, r, "srcs")?;
        let entry = entry(r, &sources)?;
        let p = cargo::manifest(cfg, &entry);
        let dir = p
            .map(|p| {
                Path::new(s(&p["manifest_path"]))
                    .parent()
                    .unwrap()
                    .to_owned()
            })
            .unwrap_or_else(|| cfg.src.join(pkg(&r.key)));
        let crate_name = name(&r.key).replace('-', "_");
        let package = p
            .map(cargo::package)
            .unwrap_or_else(|| json!({"name":name(&r.key),"version":"0.0.0"}));
        json!({"local":true,"entry":entry,"sources":sources,"dir":dir,"pkg":package,"crate":crate_name,
            "deps":{},"externs":{},"build_deps":{},"script":null,"edition":cfg.resolved.data["rust"]["edition"]})
    };
    if r.kind == "rust_test" {
        for field in ["tags", "size", "timeout", "flaky", "shard_count"] {
            if !attrs[field].is_null() {
                a["attrs"][field] = attrs[field].clone();
            }
        }
    }
    a["kind"] = json!(r.kind);
    a["label"] = json!(r.key);
    for (field, key) in [
        ("crate_name", "crate"),
        ("edition", "edition"),
        ("use_libtest_harness", "harness"),
        ("args", "args"),
    ] {
        if !attrs[field].is_null() {
            a[key] = attrs[field].clone();
        }
    }
    for field in ["version", "links"] {
        if !attrs[field].is_null() {
            a["pkg"][field] = attrs[field].clone();
        }
    }
    for field in [
        "compile_data",
        "data",
        "rustc_env_files",
        "build_script_env_files",
    ] {
        let paths = files(l, r, field)?;
        if field.ends_with("_files") {
            merge(&mut a, field, paths.clone());
        }
        merge(&mut a, "sources", paths);
    }
    for field in ["rustc_env", "build_script_env"] {
        if let Some(values) = attrs[field].as_object() {
            for (k, v) in values {
                a[field][k] = v.clone();
            }
        }
    }
    merge(&mut a, "flags", strings(&attrs["rustc_flags"]));
    merge(&mut a, "features", strings(&attrs["crate_features"]));
    let mut aliases = HashMap::new();
    if let Some(items) = attrs["aliases"].as_object() {
        for (k, v) in items {
            aliases.insert(label(pkg(&r.key), k), s(v));
        }
    }
    for field in ["deps", "proc_macro_deps"] {
        for k in r.edge(field) {
            let dep = actual(l, k)?;
            let key = if dep.kind == "external" {
                cargo::dependency(cfg, &dep.key, actions)?
            } else {
                id(&dep.key)
            };
            let other = &actions[&key];
            ensure!(
                field != "proc_macro_deps" || other["kind"] == "rust_proc_macro",
                "{k} is not a proc macro"
            );
            if other["kind"] == "cargo_build_script" {
                ensure!(
                    a["build_script"].is_null(),
                    "multiple build scripts on {}",
                    r.key
                );
                a["build_script"] = json!(key);
            } else {
                ensure!(
                    matches!(s(&other["kind"]), "rust_proc_macro" | "rust_library"),
                    "{} cannot use {k} as a Rust dependency",
                    r.key
                );
                let alias = aliases.get(k).copied().unwrap_or(s(&other["crate"]));
                ensure!(
                    a["externs"][alias].is_null() || a["externs"][alias] == key,
                    "conflicting extern {alias} on {}",
                    r.key
                );
                a["externs"][alias] = json!(key);
            }
            a["deps"][&key] = json!(true);
        }
    }
    Ok(a)
}

fn finalize(cfg: &Config, actions: &mut J, toolchain: &str) -> Result<()> {
    let tc = &cfg.resolved.data["rust"];
    for (key, a) in actions.as_object_mut().unwrap() {
        let suffix = &key[3..];
        let crate_name = s(&a["crate"]);
        ensure!(
            !crate_name.is_empty() && crate_name.chars().all(|c| c == '_' || c.is_alphanumeric()),
            "invalid crate name {crate_name}"
        );
        let kind = s(&a["kind"]);
        let output = match kind {
            "rust_library" => format!("lib{crate_name}-{suffix}.rlib"),
            "rust_proc_macro" => format!("lib{crate_name}-{suffix}.{}", platform::DYLIB),
            "rust_static_library" => format!("lib{crate_name}.a"),
            "rust_shared_library" => format!("lib{crate_name}.{}", platform::DYLIB),
            "cargo_build_script" => "directives".to_owned(),
            "rust_binary" | "rust_test" => name(s(&a["label"])).to_owned(),
            _ => bail!("unsupported Rust action {kind}"),
        };
        let flags = if matches!(kind, "cargo_build_script" | "rust_proc_macro") {
            "extra_exec_rustc_flags"
        } else {
            "extra_rustc_flags"
        };
        merge(a, "flags", strings(&tc[flags][TRIPLE]));
        a["adapter"] = json!("rules_rs");
        a["toolchain"] = json!(toolchain);
        a["out"] = json!(output);
        a["metadata"] = json!(suffix);
    }
    // Compute closures from direct edges only. Keep --extern limited to direct deps.
    let mut paths = HashMap::new();
    for (key, a) in actions.as_object().unwrap() {
        let mut deps = json!({});
        let mut stack = vec![a];
        while let Some(node) = stack.pop() {
            for dep in node["deps"]
                .as_object()
                .context("missing Rust dependency")?
                .keys()
            {
                ensure!(
                    dep != key,
                    "Rust dependency cycle through {}",
                    s(&a["label"])
                );
                if deps.get(dep).is_none() {
                    deps[dep] = actions[dep]["out"].clone();
                    stack.push(&actions[dep]);
                }
            }
        }
        paths.insert(key.clone(), deps);
    }
    for (key, deps) in paths {
        actions[key]["deps"] = deps;
    }
    Ok(())
}

pub fn graph(cfg: &Config, index: &mut Index) -> Result<J> {
    let mut loader = Loader::new(&cfg.src)?;
    loader.resolution = cfg.resolved.clone();
    let target = loader.visit(&cfg.target)?;
    let order = analysis::inspect(&loader)?;
    let root = actual(&loader, &target)?;
    let mut actions = json!({});
    for i in order {
        let r = &loader.nodes[i];
        match r.kind.as_str() {
            "source" | "alias" | "external" | "filegroup" => continue,
            k if k.starts_with("rust_") || k == "cargo_build_script" => {}
            k => bail!("unsupported rules_rs dependency {} ({k})", r.key),
        }
        let a = local(cfg, &loader, r, &mut actions).with_context(|| r.key.clone())?;
        actions[id(&r.key)] = a;
    }
    let key = if root.kind == "external" {
        cargo::dependency(cfg, &root.key, &mut actions)?
    } else {
        id(&root.key)
    };
    let root_label = actions
        .get(&key)
        .context("expected rules_rs build target")?["label"]
        .clone();
    let toolchain = index.digest(
        &[cfg.tools.join("rust/bin/rustc"), cfg.tools.join("rust/lib")],
        s(&cfg.resolved.data["rustc"]),
    )?;
    finalize(cfg, &mut actions, &toolchain)?;
    // rust_test(crate = ...) uses the original compilation inputs, not its artifact.
    let mut reachable = actions[&key]["deps"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect::<HashSet<_>>();
    reachable.insert(key);
    actions
        .as_object_mut()
        .unwrap()
        .retain(|k, _| reachable.contains(k));
    Ok(
        json!({"root":root_label,"actions":actions,"toolchains":cfg.resolved.data["toolchains"],"packages":loader.packages}),
    )
}
