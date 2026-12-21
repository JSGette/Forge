//! Materialize generated hub modules from a locked, platform-filtered Cargo resolution.
//! Only packages reachable from a requested BUILD dependency become actions.
use super::*;

fn package_dir(p: &J) -> &Path {
    Path::new(s(&p["manifest_path"]))
        .parent()
        .expect("Cargo manifest path")
}

fn library(p: &J) -> Option<&J> {
    list(&p["targets"]).iter().find(|t| {
        list(&t["kind"])
            .iter()
            .any(|k| k == "lib" || k == "rlib" || k == "proc-macro")
    })
}

fn qualified(p: &J) -> String {
    format!("{}-{}", s(&p["name"]), s(&p["version"]))
}

pub fn resolve(cfg: &Config, attrs: &J, hub: &str, events: &[J]) -> Result<(J, J)> {
    ensure!(
        list(&attrs["platform_triples"]).iter().any(|p| p == TRIPLE),
        "crate.from_cargo platform_triples must include {TRIPLE}"
    );
    let manifest = cfg.src.join(bzlmod::file_label(s(&attrs["cargo_toml"]))?);
    let lock = cfg.src.join(bzlmod::file_label(s(&attrs["cargo_lock"]))?);
    ensure!(
        manifest.ends_with("Cargo.toml") && lock == manifest.with_file_name("Cargo.lock"),
        "expected sibling Cargo.toml and Cargo.lock"
    );
    let bin = cfg.tools.join("rust/bin");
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
    #[cfg(feature = "standalone")]
    let registry = if attrs["cargo_config"].is_null() {
        bzlmod::bootstrap::rust::registry(cfg, &lock, &mut cmd)?
    } else {
        json!({"mode":"cargo"})
    };
    #[cfg(not(feature = "standalone"))]
    let registry = json!({"mode":"cargo"});
    if cfg.modules.offline && registry["mode"] == "cargo" {
        cmd.arg("--offline");
    }
    if let Some(config) = attrs["cargo_config"].as_str() {
        cmd.arg("--config")
            .arg(cfg.src.join(bzlmod::file_label(config)?));
    }
    let out = cmd.output().context("running cargo metadata")?;
    ensure!(
        out.status.success(),
        "crate.from_cargo failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw: J = serde_json::from_slice(&out.stdout)?;
    ensure!(
        Path::new(s(&raw["workspace_root"])).join("Cargo.lock") == lock.canonicalize()?,
        "expected workspace-level Cargo.lock"
    );
    let mut meta = json!({"name":attrs["name"].as_str().unwrap_or("crates"),"packages":{},"nodes":{},"labels":{},"members":{}});
    let mut info = json!({"registry":registry,"members":{},"packages":{},"root_data":attrs["incompatible_no_root_crate_data"]!=true,
        "manifest_sha256":sha(fs::read(&manifest)?),"lock_sha256":sha(fs::read(&lock)?),"manifests":{}});
    let mut counts = HashMap::new();
    for p in list(&raw["packages"]) {
        *counts.entry(s(&p["name"])).or_insert(0usize) += 1;
        meta["packages"][s(&p["id"])] = p.clone();
    }
    for n in list(&raw["resolve"]["nodes"]) {
        meta["nodes"][s(&n["id"])] = n.clone();
    }
    for p in list(&raw["packages"]) {
        let name = s(&p["name"]);
        let mut aliases = vec![qualified(p)];
        if counts[name] == 1 {
            aliases.push(name.to_owned());
        }
        for a in aliases {
            for label in [format!("@{hub}//{a}"), format!("@{hub}//{a}:{a}")] {
                meta["labels"][label] = p["id"].clone();
            }
            if attrs["incompatible_no_root_alias_targets"] != true {
                meta["labels"][format!("@{hub}//:{a}")] = p["id"].clone();
            }
        }
    }
    for id in strings(&raw["workspace_members"]) {
        let p = &meta["packages"][&id];
        let n = &meta["nodes"][&id];
        let dir = package_dir(p);
        let pkg = dir
            .strip_prefix(&cfg.src)?
            .to_str()
            .context("non-UTF8 package")?;
        let name = s(&p["name"]);
        let ann = annotations(events, &meta, p)?;
        let mut features = strings(&n["features"]);
        features.extend(strings(&ann["crate_features"]));
        features.sort();
        features.dedup();
        let mut m = json!({"package_name":name,"crate_name":name.replace('-',"_"),"edition":p["edition"],
            "crate_features":features,"crate_features_by_platform":{},"platforms":[],"aliases":{},"binaries":{},"shared_libraries":{},
            "deps":[],"dev_deps":[],"build_deps":[],"deps_by_platform":{},"build_deps_by_platform":{},"dev_deps_by_platform":{}});
        for t in list(&p["targets"]) {
            let field = match s(&t["kind"][0]) {
                "bin" => "binaries",
                "cdylib" => "shared_libraries",
                _ => continue,
            };
            let src = Path::new(s(&t["src_path"]));
            m[field][s(&t["name"])] = json!(src.strip_prefix(dir).unwrap_or(src));
        }
        for dep in list(&n["deps"]) {
            if dep["pkg"] == id {
                continue;
            }
            let other = &meta["packages"][s(&dep["pkg"])];
            let dep_dir = package_dir(other);
            let mut label = format!("@{hub}//{}", qualified(other));
            if let Ok(path) = dep_dir.strip_prefix(&cfg.src)
                && path != Path::new("")
                && (dep_dir.join("BUILD.bazel").is_file() || dep_dir.join("BUILD").is_file())
            {
                label = format!("//{}", path.display());
            }
            if label.starts_with("//") || library(other).is_some_and(|t| t["name"] != dep["name"]) {
                m["aliases"][&label] = dep["name"].clone();
            }
            for kind in list(&dep["dep_kinds"]) {
                let key = match s(&kind["kind"]) {
                    "dev" => "dev_deps",
                    "build" => "build_deps",
                    _ => "deps",
                };
                let values = m[key].as_array_mut().unwrap();
                if !values.iter().any(|v| v == &label) {
                    values.push(json!(label));
                }
            }
        }
        info["members"][pkg] = m;
        info["packages"][pkg] = json!(name);
        info["manifests"][pkg] = json!(sha(fs::read(dir.join("Cargo.toml"))?));
        let member = pkg.to_owned();
        meta["members"][member] = json!(id);
    }
    Ok((meta, info))
}

pub fn manifest<'a>(cfg: &'a Config, entry: &str) -> Option<&'a J> {
    let entry = cfg.src.join(entry);
    cfg.resolved
        .rust
        .as_ref()?
        .as_object()?
        .values()
        .flat_map(|m| {
            m["members"]
                .as_object()
                .unwrap()
                .values()
                .map(move |id| &m["packages"][s(id)])
        })
        .filter(|p| entry.starts_with(package_dir(p)))
        .max_by_key(|p| package_dir(p).components().count())
}

pub fn package(p: &J) -> J {
    let mut result = json!({});
    for key in [
        "name",
        "version",
        "links",
        "authors",
        "description",
        "homepage",
        "license",
        "repository",
        "rust_version",
        "readme",
        "license_file",
    ] {
        result[key] = p[key].clone();
    }
    result
}

fn annotations(events: &[J], meta: &J, p: &J) -> Result<J> {
    let mut result = json!({});
    for tag in events.iter().filter(|e| {
        e["ext"] == CRATES && (e["tag"] == "annotation" || e["tag"] == "annotation_select")
    }) {
        let a = &tag["attrs"];
        let repos = list(&a["repositories"]);
        let triples = list(&a["triples"]);
        if (a["crate"] != p["name"] && a["crate"] != "*")
            || (!repos.is_empty() && !repos.contains(&meta["name"]))
            || (!triples.is_empty() && !triples.iter().any(|v| v == TRIPLE))
            || (!matches!(s(&a["version"]), "" | "*") && a["version"] != p["version"])
        {
            continue;
        }
        for (k, v) in a.as_object().unwrap() {
            match k.as_str() {
                "crate" | "repositories" | "version" | "triples" => {}
                "crate_features" | "rustc_flags" | "gen_binaries" | "build_script_env_files" => {
                    let mut items = strings(&result[k]);
                    items.extend(strings(v));
                    result[k] = json!(items);
                }
                "rustc_env" | "build_script_env" => {
                    for (key, value) in v.as_object().context("expected environment dictionary")? {
                        result[k][key] = value.clone();
                    }
                }
                "gen_build_script" => {
                    ensure!(
                        matches!(s(v), "on" | "off" | "auto"),
                        "bad gen_build_script"
                    );
                    result[k] = v.clone();
                }
                _ => bail!("unsupported crate annotation {k} for {}", s(&p["name"])),
            }
        }
    }
    Ok(result)
}

// Avoid hashing a workspace's target and cache trees into a path dependency.
fn path_sources(cfg: &Config, dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path == cfg.cache
            || matches!(
                entry.file_name().to_str(),
                Some("target" | ".git" | ".self" | ".forge")
            )
        {
            continue;
        }
        if entry.file_type()?.is_dir() {
            path_sources(cfg, &path, files)?;
        } else if path.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

pub fn dependency(cfg: &Config, label: &str, actions: &mut J) -> Result<String> {
    let (hub, path) = label[1..]
        .split_once("//")
        .context("expected Cargo repository")?;
    let meta = &cfg.resolved.rust.as_ref().unwrap()[hub];
    if let Some(id) = meta["labels"][label].as_str() {
        return import(cfg, hub, meta, id, None, actions);
    }
    // Generated executables are exposed as @hub//pkg-version__binary and,
    // where an unversioned package alias exists, @hub//pkg__binary.
    if let Some((prefix, bin)) = path.split_once("__") {
        let bin = bin.split(':').next().unwrap();
        let base = format!("@{hub}//{prefix}");
        if let Some(id) = meta["labels"][&base].as_str() {
            let p = &meta["packages"][id];
            ensure!(
                list(
                    &annotations(list(&cfg.resolved.data["directives"]), meta, p)?["gen_binaries"]
                )
                .iter()
                .any(|b| b == bin),
                "undeclared crate binary {label}"
            );
            return import(cfg, hub, meta, id, Some(bin), actions);
        }
    }
    bail!("unknown crate {label}")
}

fn import(
    cfg: &Config,
    hub: &str,
    meta: &J,
    id: &str,
    binary: Option<&str>,
    actions: &mut J,
) -> Result<String> {
    let identity = format!("@{hub}:{id}");
    let key =
        graph::id(&binary.map_or_else(|| identity.clone(), |bin| format!("{identity}__{bin}")));
    if actions.get(&key).is_some() {
        return Ok(key);
    }
    let p = &meta["packages"][id];
    let n = &meta["nodes"][id];
    let target = if let Some(bin) = binary {
        list(&p["targets"])
            .iter()
            .find(|t| t["kind"][0] == "bin" && t["name"] == bin)
            .with_context(|| format!("missing binary {bin} in {id}"))?
    } else {
        library(p).with_context(|| format!("missing library {id}"))?
    };
    let name = s(&target["name"]);
    let kind = if binary.is_some() {
        "rust_binary"
    } else if target["kind"][0] == "proc-macro" {
        "rust_proc_macro"
    } else {
        "rust_library"
    };
    let dir = package_dir(p);
    let attrs = annotations(list(&cfg.resolved.data["directives"]), meta, p)?;
    let mut features = strings(&n["features"]);
    features.extend(strings(&attrs["crate_features"]));
    let mut sources = vec![];
    if p["source"].is_null() {
        path_sources(cfg, dir, &mut sources)?;
        sources.sort();
    } else {
        sources.push(dir.to_owned())
    }
    let env_files = strings(&attrs["build_script_env_files"])
        .into_iter()
        .map(|label| bzlmod::file_label(&label))
        .collect::<Result<Vec<_>>>()?;
    sources.extend(env_files.iter().cloned());
    let script = list(&p["targets"])
        .iter()
        .find(|t| t["kind"][0] == "custom-build" && attrs["gen_build_script"] != "off")
        .map(|t| s(&t["src_path"]));
    ensure!(
        script.is_some() || attrs["gen_build_script"] != "on",
        "missing build script for {id}"
    );
    let mut a = json!({"kind":kind,"label":format!("@{hub}//{}:{name}",qualified(p)),"dir":dir,"entry":target["src_path"],
        "script":script,"deps":{},"externs":{},"build_deps":{},"sources":sources,"crate":name,"features":features,
        "edition":target["edition"],"flags":attrs["rustc_flags"],"rustc_env":attrs["rustc_env"],"build_script_env":attrs["build_script_env"],"pkg":package(p)});
    if !env_files.is_empty() {
        a["build_script_env_files"] = json!(env_files);
    }
    if binary.is_some() {
        a["crate"] = json!(name.replace('-', "_"));
        if let Some(lib) = library(p) {
            let other = import(cfg, hub, meta, id, None, actions)?;
            a["externs"][s(&lib["name"])] = json!(other);
            a["deps"][&other] = json!(true);
        }
    }
    actions[&key] = J::Null;
    for dep in list(&n["deps"]) {
        for k in list(&dep["dep_kinds"]) {
            let field = match s(&k["kind"]) {
                "build" if script.is_some() => "build_deps",
                "" => "externs",
                _ => continue,
            };
            let other = import(cfg, hub, meta, s(&dep["pkg"]), None, actions)?;
            a[field][s(&dep["name"])] = json!(other);
            a["deps"][&other] = json!(true);
        }
    }
    actions[&key] = a;
    Ok(key)
}
