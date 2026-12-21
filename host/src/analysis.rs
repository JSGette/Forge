use super::*;
use loader::*;
pub const BIN: &str = "bazel-out/forge/bin/";
fn external(k: &str) -> Option<&'static str> {
    Some(match k {
        "@rules_java//toolchains:jni_header" => "jdk/include/jni.h",
        "@rules_java//toolchains:jni_md_header-linux" => "jdk/include/linux/jni_md.h",
        "@openjdk_linux_vanilla//file" => "jdk.tgz",
        "@bazel_tools//tools/bash/runfiles" => "runfiles.bash",
        _ => return None,
    })
}
fn output(n: &Rule) -> Result<String> {
    let base = name(&n.key);
    let a = &n.attrs;
    let out = match n.kind.as_str() {
        "java_binary" => format!("{base}_deploy.jar"),
        "java_plugin" => format!("{base}.jar"),
        "rust_shared_library" => format!("lib{base}.so"),
        "pkg_tar" => format!("{base}.tar"),
        _ if a["out"].is_string() => s(&a["out"]).into(),
        _ if a["outs"].is_array() => {
            ensure!(
                list(&a["outs"]).len() == 1,
                "expected one output for {}",
                n.key
            );
            s(&a["outs"][0]).into()
        }
        _ => base.to_owned(),
    };
    Ok(format!("{BIN}{}", filename(&label(pkg(&n.key), &out))))
}
fn id(r: &Rule) -> String {
    let stem: String = name(&r.key)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("a_{stem}_{}", &sha(&r.key)[..10])
}
struct Mapping<'a> {
    loader: &'a Loader,
    outputs: HashMap<String, String>,
}
impl Mapping<'_> {
    fn files(&self, k: &str) -> Vec<String> {
        if let Some(o) = self.outputs.get(k) {
            return vec![o.clone()];
        }
        let n = &self.loader.nodes[k];
        match n.kind.as_str() {
            "source" => vec![filename(k)],
            "external" => external(k)
                .into_iter()
                .map(|x| format!("external/{x}"))
                .collect(),
            "alias" => self.files(&n.edge("actual")[0]),
            _ => self.expand(n, "srcs"),
        }
    }
    fn expand(&self, r: &Rule, e: &str) -> Vec<String> {
        r.edge(e).iter().flat_map(|x| self.files(x)).collect()
    }
}
pub(super) fn topology(l: &Loader) -> Result<(Vec<Vec<usize>>, Vec<usize>)> {
    let graph = l
        .nodes
        .values()
        .map(|r| {
            r.edges
                .values()
                .flatten()
                .map(|dep| {
                    l.nodes
                        .get_index_of(dep)
                        .with_context(|| format!("unknown target {dep}"))
                })
                .collect::<Result<Vec<_>>>()
        })
        .collect::<Result<Vec<_>>>()?;
    let labels = l.nodes.keys().map(String::as_str).collect::<Vec<_>>();
    ensure!(!labels.is_empty(), "expected a buildable target");
    let order = scheduler::postorder(0, &graph, &labels)?;
    Ok((graph, order))
}
pub fn inspect(l: &Loader) -> Result<Vec<usize>> {
    Ok(topology(l)?.1)
}

pub struct Group<'a> {
    pub root: &'a Rule,
    pub deps: Vec<&'a Rule>,
    pub members: Vec<&'a Rule>,
}

pub fn groups(l: &Loader, go: bool) -> Result<Vec<Group<'_>>> {
    let (graph, order) = topology(l)?;
    let mut material = vec![];
    for r in l.nodes.values() {
        let kind = if r.implementation.is_some() {
            "custom"
        } else {
            r.kind.as_str()
        };
        let action = if material.is_empty() && matches!(kind, "sh_binary" | "sh_test") {
            true
        } else if go {
            match kind {
                "go_binary" | "go_library" | "go_proto_library" | "run_binary" | "custom"
                | "copy_file" | "ebpf_prog" | "cc_binary" | "cc_shared_library" => true,
                "alias" | "source" | "external" | "filegroup" | "pkg_files" | "pkg_filegroup"
                | "py_binary" | "py_library" | "proto_library" | "cc_library" | "cc_import"
                | "dd_cc_packaged" => false,
                _ => bail!("unsupported Go dependency {kind}"),
            }
        } else {
            match kind {
                "alias" | "source" | "filegroup" | "external" | "sh_binary" | "go_library"
                | "pkg_filegroup" | "pkg_files" | "py_binary" | "py_library" | "proto_library"
                | "java_library" | "java_grpc_library" | "java_proto_library" | "java_import"
                | "proguard_jar" | "cc_library" | "cc_grpc_library" | "cc_proto_library"
                | "rust_library" | "rust_proto_library" => false,
                "go_binary"
                | "custom"
                | "genrule"
                | "pkg_tar"
                | "copy_file"
                | "write_file"
                | "cc_binary"
                | "java_binary"
                | "java_plugin"
                | "rust_shared_library" => true,
                _ => bail!("unsupported rule {kind}"),
            }
        };

        material.push(action);
    }
    ensure!(material[0], "expected a buildable target");
    let mut seen = vec![usize::MAX; graph.len()];
    let mut groups = Vec::new();
    for root in order.into_iter().filter(|&i| material[i]) {
        let mut group = Group {
            root: &l.nodes[root],
            deps: vec![],
            members: vec![],
        };
        let mut stack = vec![(root, false)];
        while let Some((i, done)) = stack.pop() {
            if done {
                group.members.push(&l.nodes[i]);
                continue;
            }
            if seen[i] == root {
                continue;
            }
            seen[i] = root;
            if i != root && material[i] {
                group.deps.push(&l.nodes[i]);
                continue;
            }
            stack.push((i, true));
            stack.extend(graph[i].iter().rev().map(|&j| (j, false)));
        }
        groups.push(group);
    }
    Ok(groups)
}
pub fn analyze(
    resolved: &bzlmod::Resolution,
    src: &Path,
    target: &str,
    version: &str,
) -> Result<(J, BTreeSet<String>, Vec<String>)> {
    let mut l = Loader::new(src)?;
    l.resolution = resolved.clone();
    let root = l.visit(target)?;
    let bindings = toolchains::bind(&mut l)?;
    let mut owners = json!({});
    let mut targets = json!({});
    let mut sources = vec![];
    for (k, r) in &l.nodes {
        let kind = r.kind.as_str();
        targets[k] = json!({"kind":r.kind,"edges":r.edges});
        if kind == "source" {
            owners[filename(k)] = pkg(k).into();
            sources.push(filename(k));
        }
    }
    let mut actions = json!({});
    let mut map = Mapping {
        loader: &l,
        outputs: HashMap::new(),
    };
    // Keep provider objects on the same heap across the topological traversal.
    starlark::environment::Module::with_temp_heap(|module| -> Result<()> {
        let providers = module.heap().alloc(json!({}));
        for Group {
            root: n,
            deps,
            members: group,
        } in groups(&l, false)?
        {
            let out = output(n)?;
            map.outputs.insert(n.key.clone(), out.clone());
            owners[&out] = pkg(&n.key).into();
            let mut depmap = json!({});
            for dep in &deps {
                depmap[id(dep)] = map.outputs[&dep.key].clone().into();
            }
            let mut inputs = json!({});
            for field in n.edges.keys() {
                inputs[field] = json!(map.expand(n, field).into_iter().collect::<IndexSet<_>>());
            }
            let mut srcs: Vec<_> = group
                .iter()
                .filter(|x| x.kind == "source")
                .map(|x| filename(&x.key))
                .collect();
            let mut ext: Vec<_> = group
                .iter()
                .filter(|x| x.kind == "external")
                .map(|x| x.key.as_str())
                .collect();
            ext.sort();
            let mut tools: BTreeSet<_> = ext.iter().filter_map(|x| external(x)).collect();
            let mut a = json!({"label":n.key,"kind":n.kind,"out":out,"deps":depmap,"inputs":inputs,"attrs":n.attrs,"externals":ext});
            if n.implementation.is_some() {
                a["commands"] = l
                    .commands(
                        &module,
                        providers,
                        n,
                        &inputs,
                        &out,
                        &owners,
                        &bindings[&n.key],
                    )
                    .with_context(|| n.key.clone())?;
            }
            match n.kind.as_str() {
                "genrule" => {
                    let mut loc = json!({});
                    for k in n.refs().values().flatten() {
                        let key = l.resolution.remap(pkg(&n.key), k)?;
                        loc[k] = json!(map.files(l.outputs.get(&key).unwrap_or(&key)))
                    }
                    a["locations"] = loc;
                }
                "pkg_tar" => {
                    ensure!(
                        ext == ["@platforms//:srcs"],
                        "unbound pkg_tar inputs: {ext:?}"
                    );
                    tools.insert("platforms");
                }
                "java_binary" | "java_plugin" => {
                    tools.extend([
                        "jdk",
                        "deps/derived/jars",
                        "deps/derived/maven",
                        "grpc-core.jar",
                    ]);
                    let mut plugins = json!({});
                    for x in deps.iter().filter(|x| x.kind == "java_plugin") {
                        plugins[&map.outputs[&x.key]] = x.attrs["processor_class"].clone()
                    }
                    a["plugins"] = plugins;
                    a["resources"] = json!(
                        group
                            .iter()
                            .flat_map(|x| map.expand(x, "resources"))
                            .collect::<Vec<_>>()
                    );
                    a["version"] = version.into();
                    if n.kind == "java_binary" {
                        let mut libs = json!({});
                        for x in group
                            .iter()
                            .filter(|x| matches!(x.kind.as_str(), "java_binary" | "java_library"))
                        {
                            libs[&x.key] = json!(
                            x.edge("srcs")
                                .iter()
                                .filter(|y| y.ends_with(".java") && l.nodes[*y].kind == "source")
                                .map(|y| filename(y))
                                .collect::<Vec<_>>()
                        );
                        }
                        a["libraries"] = libs;
                    }
                    if srcs.iter().any(|x| x.ends_with(".proto")) {
                        tools.extend(["api", "proto"]);
                        if ext.contains(&"@googleapis//google/devtools/build/v1:build_java_proto") {
                            srcs.push("third_party/googleapis.patch".into())
                        }
                    }
                }
                "cc_binary" => {
                    tools.extend(["sysroot", "jdk/include"]);
                    if ext.contains(&"@blake3") {
                        tools.insert("BLAKE3-1.8.2/c");
                    }
                    a["cc"]=json!(group.iter().filter(|x|matches!(x.kind.as_str(),"cc_binary"|"cc_library")).map(|x|json!({"srcs":map.expand(x,"srcs"),"pkg":pkg(&x.key),"attrs":x.attrs})).collect::<Vec<_>>());
                }
                "rust_shared_library" => {
                    tools.extend(["proto", "vendor"]);
                    let schemas: Vec<_> = group
                        .iter()
                        .filter(|x| x.kind == "rust_proto_library")
                        .collect();
                    ensure!(schemas.len() == 1, "expected one proto crate");
                    a["proto_crate"] = name(&schemas[0].key).into();
                }
                _ => {}
            }
            if matches!(n.kind.as_str(), "cc_binary" | "java_binary" | "java_plugin") {
                a["grpc"] = json!(
                    group
                        .iter()
                        .filter(|x| matches!(
                            x.kind.as_str(),
                            "cc_grpc_library" | "java_grpc_library"
                        ))
                        .flat_map(|x| map.expand(x, "srcs"))
                        .collect::<Vec<_>>()
                );
            }
            let mut rust = vec![];
            for x in group.iter().filter(|x| x.kind == "rust_library") {
                let src = x.attrs["crate_root"]
                    .as_str()
                    .unwrap_or(s(&x.attrs["srcs"][0]));
                let deps: Vec<_> = x
                    .edge("deps")
                    .iter()
                    .filter(|y| {
                        matches!(
                            l.nodes[*y].kind.as_str(),
                            "rust_library" | "rust_proto_library"
                        )
                    })
                    .map(|y| name(y))
                    .collect();
                rust.push(
                json!({"name":name(&x.key),"src":filename(&label(pkg(&x.key),src)),"deps":deps}),
            );
            }
            if !rust.is_empty() {
                tools.extend(["rust/bin", "rust/lib"]);
                a["rust"] = rust.into()
            }
            a["tools"] = json!(tools);
            if let Some(selected) = bindings.get(&n.key) {
                a["toolchains"] = selected.clone();
                srcs.extend(strings(&selected["files"]));
                srcs.sort();
                srcs.dedup();
            }
            a["sources"] = json!(srcs);
            actions[id(n)] = a;
        }
        Ok(())
    })?;
    Ok((
        json!({"root":root,"toolchains":bindings,"packages":l.packages,"modules":l.modules.keys().collect::<Vec<_>>(),"targets":targets,"actions":actions}),
        l.watches,
        sources,
    ))
}
