// Plan individual Go packages, generators and native prerequisites.
use super::*;
use loader::*;

fn id(k: &str) -> String {
    format!("g{}", &sha(k)[..24])
}
fn direct(l: &Loader, r: &Rule, field: &str) -> Vec<String> {
    r.edge(field)
        .iter()
        .filter(|k| l.nodes[*k].kind == "source")
        .map(|k| filename(k))
        .collect()
}
fn descriptor(r: &Rule) -> J {
    let import = s(&r.attrs["importpath"]);
    let path = r.attrs["importmap"].as_str().unwrap_or(import);
    json!({"kind":r.kind,"label":r.key,"import":import,"path":path,"aliases":r.attrs["importpath_aliases"]})
}
fn group_uses_python(l: &Loader) -> bool {
    l.nodes.values().any(|r| {
        r.kind == "cc_shared_library"
            && r.edge("dynamic_deps")
                .iter()
                .any(|k| k.starts_with("@cpython//"))
    })
}
fn tool_identity(cfg: &Config, index: &mut Index) -> Result<String> {
    let root = cfg.tools.join("go-tools");
    let paths = [
        "sdk/pkg/tool/linux_amd64",
        "sdk/VERSION",
        "stdlib/pkg/include",
        "stdlib/pkg/linux_amd64",
        "packages.txt",
        "builder",
        "pack.exe",
        "workspace.sha256",
    ]
    .map(|p| root.join(p));
    index.digest(&paths, "linux/amd64")
}

pub fn analyze(cfg: &Config, index: &mut Index, cache: &go_cache::Cache) -> Result<J> {
    let mut watches = watches::Watches::default();
    for p in [
        &cfg.host,
        &cfg.src.join("go.work"),
        &cfg.src.join("deps/go.MODULE.bazel"),
    ] {
        watches.path(p)?;
    }
    index.watches = Some(Default::default());
    let tools = cfg.tools.join("go-tools");
    ensure!(
        tools.join("builder").is_file(),
        "missing Go tools, run prepare-go.sh on the Agent checkout and use its printed directory"
    );
    // External BUILD files are resolved at preparation time. Reject a stale
    // dependency snapshot instead of silently linking the previous versions.
    if cfg.src.join("deps/go.MODULE.bazel").is_file() {
        for line in fs::read_to_string(tools.join("workspace.sha256"))?.lines() {
            let (expected, path) = line.split_once("  ").context("invalid workspace.sha256")?;
            ensure!(
                Path::new(path.strip_prefix("./").unwrap_or(path))
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_))),
                "invalid dependency manifest path"
            );
            watches.path(&cfg.src.join(path))?;
            ensure!(
                sha(&fs::read(cfg.src.join(path)).with_context(|| path.to_owned())?) == expected,
                "{path} differs from the prepared Go workspace, refresh the tool snapshot"
            );
        }
    }
    let toolchain = tool_identity(cfg, index)?;
    if !cfg.verify
        && !cfg.graph
        && cfg.dump.is_none()
        && let Some(graph) = cache.graph(index, &toolchain)
    {
        return Ok(graph);
    }
    let mut l = Loader::new(&cfg.src)?;
    l.resolution = cfg.resolved.clone();
    l.external_dir = Some(tools.join("external"));
    let root = if cfg.modules.native_agent {
        bzlmod::agent::discover(cfg, &tools, &mut l)?
    } else {
        l.visit(&cfg.target)?
    };
    let binary = &l.nodes[&root];
    ensure!(
        binary.kind == "go_binary"
            && binary.edge("embed").len() == 1
            && binary.edge("srcs").is_empty(),
        "expected a go_binary embedding one main library"
    );
    let main = &binary.edge("embed")[0];
    let tags = strings(&binary.attrs["gotags"]).join(",");
    watches.extend(std::mem::take(&mut l.go_inputs));
    let mut actions = json!({});
    let mut link = json!({});
    let mut defs = json!({});
    for analysis::Group {
        root: r,
        members: group,
        deps: direct_deps,
    } in analysis::groups(&l, true)?
    {
        let mut deps = json!({});
        for dep in &direct_deps {
            deps[id(&dep.key)] = descriptor(dep);
        }
        for proto in direct_deps.iter().filter(|d| d.kind == "go_proto_library") {
            for k in proto.edge("deps") {
                deps[id(k)] = descriptor(&l.nodes[k]);
            }
        }
        let mut files = vec![];
        let mut inputs = vec![];
        let mut tools = vec![];
        let mut includes = IndexSet::new();
        for m in &group {
            match m.kind.as_str() {
                "source" => {
                    let f = filename(&m.key);
                    if f.starts_with("gazelle++go_deps+") {
                        tools.push(format!("go-tools/external/{f}"));
                    } else {
                        inputs.push(f.clone());
                    }
                    files.push(f);
                }
                "cc_library" => {
                    for inc in strings(&m.attrs["includes"]) {
                        includes.insert(format!("{}/{}", pkg(&m.key), inc));
                    }
                }
                "external" => match m.key.as_str() {
                    "@systemd//:systemd_headers" => {
                        tools.push("go-tools/external/+http_archive+systemd/src/systemd".into())
                    }
                    "@libseccomp" => tools.extend([
                        "go-tools/libseccomp.a".into(),
                        "go-tools/external/+http_archive+libseccomp/include".into(),
                    ]),
                    "@cpython//:headers" | "@cpython//:python_pkg" => tools.extend([
                        "go-tools/external/+http_archive+cpython/Include".into(),
                        "go-tools/pyconfig.h".into(),
                        "go-tools/libpython3.13.so.1.0".into(),
                    ]),
                    "@py_dev_requirements//pyyaml" => {
                        tools.push("/usr/lib/python3/dist-packages/yaml".into())
                    }
                    key => bail!("unresolved external {key} in {}", r.key),
                },
                _ => {}
            }
        }
        let mut a = json!({"adapter":"go","kind":r.kind,"label":r.key,"attrs":r.attrs,"pkg":pkg(&r.key),"includes":includes.into_iter().collect::<Vec<_>>(),"files":files});
        match r.kind.as_str() {
            "go_library" => {
                a["srcs"] = json!(direct(&l, r, "srcs"));
                a["embedsrcs"] = json!(direct(&l, r, "embedsrcs"));
                a["main"] = json!(r.key == *main);
                a["tags"] = json!(tags);
                a["toolchain"] = json!(toolchain);
                for field in ["srcs", "embedsrcs", "embed"] {
                    a["generated"][field] = json!(
                        r.edge(field)
                            .iter()
                            .filter(|k| l.nodes[*k].kind != "source")
                            .map(|k| id(k))
                            .collect::<Vec<_>>()
                    );
                }
                if let Some(keys) = r.attrs["x_defs"].as_object() {
                    for (k, v) in keys {
                        defs[k] = v.clone();
                    }
                }
                link[id(&r.key)] = descriptor(r);
            }
            "go_binary" => {
                if let Some(keys) = r.attrs["x_defs"].as_object() {
                    for (k, v) in keys {
                        defs[k] = v.clone();
                    }
                }
                a["defs"] = defs.clone();
                a["main"] = json!(id(main));
                a["tags"] = json!(tags);
                a["toolchain"] = json!(toolchain);
                deps = link.take();
                if group_uses_python(&l) {
                    tools.push("go-tools/libpython3.13.so.1.0".into());
                    a["python"] = json!(true);
                }
            }
            "cc_shared_library" => {
                let lib = &l.nodes[r.edge("deps").first().context("cc library")?];
                a["srcs"] = json!(direct(&l, lib, "srcs"));
                a["cc"] = lib.attrs.clone();
                link[id(&r.key)] = descriptor(r);
            }
            "run_binary" => {
                let py = &l.nodes[r.edge("tool").first().context("run_binary.tool")?];
                ensure!(py.kind == "py_binary", "unsupported tool {}", py.key);
                let file = py.attrs["main"]
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(|| format!("{}.py", name(&py.key)));
                a["script"] = json!(format!("{}/{}", pkg(&py.key), file));
            }
            "go_proto_library" => {
                tools.extend(["go-tools/protoc".into(), "go-tools/protoc-gen-go".into()]);
            }
            "ebpf_prog" => {
                a["src"] = json!(direct(&l, r, "src"));
                tools.push("go-tools/clang-bpf".into());
            }
            "cc_binary" => {
                a["srcs"] = json!(direct(&l, r, "srcs"));
            }
            "copy_file" => {}
            _ if r.implementation.is_some() => {
                let ty = "@bazel_lib//lib:zstd_toolchain_type";
                ensure!(
                    r.attrs["toolchains"] == json!([ty]),
                    "unbound toolchains for {}",
                    r.key
                );
                let [dep] = direct_deps.as_slice() else {
                    bail!("expected one generated input on {}", r.key)
                };
                let input = format!("inputs/{}", id(&dep.key));
                r.attrs["out"].as_str().context("declared output")?;
                let selected =
                    json!({"types":{(ty):{"provider":{"zstdinfo":{"binary":"forge-tool:zstd"}}}}});
                // Interpret the project's rule. Only the toolchain provider is native.
                let commands = starlark::environment::Module::with_temp_heap(|module| {
                    let mut next_gc = crate::loader::GC_INTERVAL;
                    module.set("providers", module.heap().alloc(json!({})));
                    l.commands(
                        &module,
                        &mut next_gc,
                        r,
                        &json!({"src":[input]}),
                        "",
                        &json!({"src":[{"key":dep.key,"label":dep.key,"files":[input]}]}),
                        &HashMap::from([(input, pkg(&dep.key).to_owned())]),
                        &selected,
                        |_, _, _| bail!("aspects unsupported on adapter rules"),
                    )
                })?;
                a["commands"] = commands["commands"].clone();
                a["kind"] = json!("zstd_compress");
            }
            _ => bail!("unsupported rule {} {}", r.kind, r.key),
        }
        a["deps"] = deps;
        a["sources"] = json!(inputs);
        tools.sort();
        tools.dedup();
        a["tools"] = json!(tools);
        actions[id(&r.key)] = a;
    }
    telemetry::report(
        "analysis",
        format_args!(
            "Go: {} targets, {} actions",
            l.nodes.len(),
            actions.as_object().unwrap().len()
        ),
    );
    let mut graph = json!({"root":root,"actions":actions});
    if cfg.modules.native_agent {
        graph["go_repositories"] = bzlmod::agent::selected(&l, &tools)?;
    }
    ensure!(watches.valid(), "Go analysis inputs changed during loading");
    cache.save_graph(index, &toolchain, watches, &graph)?;
    Ok(graph)
}
