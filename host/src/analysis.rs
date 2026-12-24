use super::*;
use loader::*;
mod custom;
pub use custom::select_groups;
pub const BIN: &str = "bazel-out/forge/bin/";

// Keep configured outputs under BIN for staging and publication. Only
// the execution path carries the configuration, never the logical label.
pub(crate) fn bin_for(rule: &Rule) -> std::borrow::Cow<'static, str> {
    if rule.attrs["_forge_original_label"].is_string()
        && let Some((_, id)) = rule.key.rsplit_once("~cfg-")
    {
        return format!("{BIN}_forge_cfg/{id}/").into();
    }
    BIN.into()
}

// Source and generated paths must agree with File.root + Label.workspace_root:
// compilers use that prefix to remove the execution root from import names.
pub(crate) fn exec_path(bin: &str, relative: &str) -> String {
    if let Some(external) = relative.strip_prefix("_forge_external/") {
        format!("{bin}external/{external}")
    } else {
        format!("{bin}{relative}")
    }
}

fn source_path(key: &str) -> String {
    exec_path("", &filename(key))
}

pub(crate) fn runfile_name(path: &str) -> Result<String> {
    let relative = path.strip_prefix(BIN).unwrap_or(path);
    let relative = relative
        .strip_prefix("_forge_cfg/")
        .and_then(|suffix| suffix.split_once('/'))
        .filter(|(id, _)| {
            path.starts_with(BIN) && id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .map_or(relative, |(_, file)| file);
    ensure!(
        relative.split('/').all(|c| !matches!(c, "" | "." | "..")),
        "invalid runfile {path}"
    );
    if let Some(file) = relative.strip_prefix("external/") {
        Ok(file.to_owned())
    } else if let Some((repo, file)) = bzlmod::external_path(relative) {
        Ok(format!("{repo}/{file}"))
    } else {
        Ok(format!("_main/{relative}"))
    }
}
#[path = "adapters/bazel/analysis.rs"]
mod project;
fn external(l: &Loader, k: &str) -> Option<&'static str> {
    if l.resolution.adapters.bazel {
        project::external(k)
    } else {
        None
    }
}
fn output(n: &Rule) -> Result<String> {
    let base = name(&n.key);
    let a = &n.attrs;
    let out = match n.kind.as_str() {
        _ if n.implementation.is_some() => base.to_owned(),
        "java_binary" => format!("{base}_deploy.jar"),
        "java_plugin" => format!("{base}.jar"),
        "rust_shared_library" => format!("lib{base}.so"),
        "pkg_tar" => format!("{base}.tar"),
        _ if a["out"].is_string() => s(&a["out"]).into(),
        _ if a["outs"].is_array() => {
            ensure!(
                list(&a["outs"]).len() == 1
                    || (n.kind == "genrule" && !list(&a["outs"]).is_empty()),
                "expected one output for {}",
                n.key
            );
            s(&a["outs"][0]).into()
        }
        _ => base.to_owned(),
    };
    Ok(exec_path(BIN, &filename(&label(pkg(&n.key), &out))))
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
    multi: HashMap<String, Vec<String>>,
    defaults: HashMap<String, Vec<String>>,
    output_groups: HashMap<String, J>,
    directories: HashSet<String>,
    runfiles: HashMap<String, Vec<String>>,
    shared_outputs: HashMap<String, J>,
}
impl Mapping<'_> {
    fn files(&self, k: &str) -> Vec<String> {
        if let Some(paths) = self.defaults.get(k).or_else(|| self.multi.get(k)) {
            return paths.clone();
        }
        if let Some(o) = self.outputs.get(k) {
            return vec![o.clone()];
        }
        let n = &self.loader.nodes[k];
        match n.kind.as_str() {
            "source" => vec![source_path(k)],
            "external" => external(self.loader, k)
                .into_iter()
                .map(|x| format!("external/{x}"))
                .collect(),
            "alias" => self.expand(n, "actual"),
            _ => self.expand(n, "srcs"),
        }
    }
    fn provider_key<'b>(&'b self, mut key: &'b str) -> &'b str {
        // Topology has already ruled out alias cycles.
        while self.loader.nodes[key].kind == "alias" {
            let alias = &self.loader.nodes[key];
            let Some(dep) = alias.edge("actual").first() else {
                break;
            };
            // A file alias has its own DefaultInfo. Looking up the producer's
            // providers would replace that file with the rule's default set.
            let p = pkg(key);
            let actual = label(p, s(&alias.attrs["actual"]));
            if self
                .loader
                .resolution
                .remap(p, &actual)
                .is_ok_and(|k| self.loader.outputs.contains_key(&k))
            {
                break;
            }
            key = dep;
        }
        key
    }
    fn locations(&self, n: &Rule) -> Result<J> {
        let mut locations = json!({});
        for (attr, refs) in n.refs() {
            for (raw, dep) in refs.iter().zip(n.edge(&attr)) {
                let key = self.loader.resolution.remap(pkg(&n.key), raw)?;
                locations[raw] = if self.loader.outputs.contains_key(&key) {
                    json!([exec_path(
                        &bin_for(&self.loader.nodes[dep]),
                        &filename(&key)
                    )])
                } else {
                    json!(self.files(dep))
                };
            }
        }
        Ok(locations)
    }
    fn expand(&self, r: &Rule, e: &str) -> Vec<String> {
        self.expand_files(r, e, false)
    }
    fn runtime_files(&self, members: &[&Rule]) -> Vec<String> {
        let mut files = IndexSet::new();
        for member in members {
            for attr in ["srcs", "deps", "data"] {
                files.extend(self.expand_files(member, attr, true));
            }
        }
        files.into_iter().collect()
    }
    fn expand_files(&self, r: &Rule, e: &str, include_runfiles: bool) -> Vec<String> {
        if r.kind == "filegroup"
            && e == "srcs"
            && let Some(group) = r.attrs["output_group"]
                .as_str()
                .filter(|v| !matches!(*v, "" | "default"))
        {
            return r
                .edge(e)
                .iter()
                .filter_map(|key| self.output_groups.get(self.provider_key(key)))
                .flat_map(|groups| strings(&groups[group]))
                .collect();
        }
        // A single predeclared output can also be absent from DefaultInfo.
        if !r.edge(e).iter().any(|key| {
            self.multi.contains_key(key)
                || self.defaults.get(key).is_some_and(Vec::is_empty)
                || (include_runfiles && self.runfiles.contains_key(self.provider_key(key)))
        }) {
            return r.edge(e).iter().flat_map(|x| self.files(x)).collect();
        }
        // Edges identify producers. Preserve the requested file for :output labels.
        let refs = r.refs();
        r.edge(e)
            .iter()
            .zip(&refs[e])
            .flat_map(|(key, raw)| {
                if let Ok(label) = self.loader.resolution.remap(pkg(&r.key), raw)
                    && self.loader.outputs.contains_key(&label)
                {
                    return vec![exec_path(
                        &bin_for(&self.loader.nodes[key]),
                        &filename(&label),
                    )];
                }
                let mut files = self.files(key);
                if include_runfiles && let Some(runtime) = self.runfiles.get(self.provider_key(key))
                {
                    files.extend(runtime.iter().cloned());
                }
                files
            })
            .collect()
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
        let action = if material.is_empty()
            && matches!(
                kind,
                "sh_binary" | "sh_test" | "filegroup" | "sh_library" | "source" | "test_suite"
            ) {
            true
        } else if go {
            datadog::material(kind)?
        } else {
            match kind {
                "sh_binary" if !l.resolution.prepared => true,
                "sh_test" => true,
                "package_group" | "platform" | "constraint_value" | "alias" | "source"
                | "filegroup" | "external" | "sh_binary" | "sh_library" => false,
                "custom" | "genrule" | "copy_file" | "write_file" => true,
                _ if l.resolution.adapters.bazel => project::material(kind)?,
                _ => bail!("unsupported rule {kind} with bazel adapter disabled"),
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
pub fn analyze(cfg: &mut Config, version: &str) -> Result<(J, BTreeSet<String>, Vec<String>)> {
    let mut l = Loader::new(&cfg.src)?;
    let target = cfg.target.clone();
    l.resolution = std::mem::take(&mut cfg.resolved);
    let initial = l.resolution.key.clone();
    if !l.resolution.pending.is_empty() {
        l.repository_config = Some(Box::new(std::mem::take(cfg)));
    }
    let result = analyze_loaded(&mut l, &target, version);
    if let Some(options) = l.repository_config.take() {
        *cfg = *options;
    }
    cfg.resolved = l.resolution;
    if cfg.resolved.key != initial {
        cfg.resolved.refresh_repositories();
    }
    result
}

fn analyze_loaded(
    l: &mut Loader,
    target: &str,
    version: &str,
) -> Result<(J, BTreeSet<String>, Vec<String>)> {
    let actual = l.unalias(target)?;
    if l.rules.get(&actual).is_some_and(|r| r.kind == "test_suite") {
        // A suite build collects its test executables without running them.
        let tests = targets::select(l, &actual, true, false, &[])?;
        l.rules.get_mut(&actual).unwrap().attrs["tests"] = json!(tests);
    }
    let root = l.visit(&actual)?;
    l.attach_metadata()?;
    let bindings = toolchains::bind(l)?;
    let resolved = &l.resolution;
    let mut owners = json!({});
    let mut targets = json!({});
    let mut sources = vec![];
    for (k, r) in &l.nodes {
        let kind = r.kind.as_str();
        targets[k] = json!({"kind":r.kind,"edges":r.edges});
        if kind == "source" {
            owners[source_path(k)] = pkg(k).into();
            if r.attrs["_forge_implicit_input"] != true {
                sources.push(source_path(k));
            }
        }
    }
    let mut actions = json!({});
    let mut map = Mapping {
        loader: l,
        outputs: HashMap::new(),
        multi: HashMap::new(),
        defaults: HashMap::new(),
        output_groups: HashMap::new(),
        directories: HashSet::new(),
        runfiles: HashMap::new(),
        shared_outputs: HashMap::new(),
    };
    // Keep provider objects on the same heap across the topological traversal.
    starlark::environment::Module::with_temp_heap(|module| -> Result<()> {
        module.set("providers", module.heap().alloc(json!({})));
        const GC_INTERVAL: usize = 64 << 20;
        let mut next_gc = GC_INTERVAL;
        let planned = groups(&l, false)?;
        let total = planned.len();
        let mut last_report = std::time::Instant::now();
        for (index, action) in planned.into_iter().enumerate() {
            let n = action.root;
            if last_report.elapsed().as_secs() >= 60 {
                telemetry::report(
                    "analysis",
                    format_args!(
                        "analysis: {index}/{total} rules complete, analyzing {}",
                        n.key
                    ),
                );
                last_report = std::time::Instant::now();
            }
            let group = &action.members;
            let deps = &action.deps;
            let out = output(n)?;
            map.outputs.insert(n.key.clone(), out.clone());
            owners[&out] = pkg(&n.key).into();
            if n.kind == "genrule" && n.implementation.is_none() {
                let outs = strings(&n.attrs["outs"]);
                ensure!(!outs.is_empty(), "{} requires outs", n.key);
                if outs.len() > 1 {
                    ensure!(
                        n.attrs["executable"] != true && n.attrs["executable"] != 1,
                        "executable genrule requires one output"
                    );
                    let mut paths = Vec::new();
                    for output in outs {
                        ensure!(
                            !output.contains(':')
                                && !output.starts_with('@')
                                && output.split('/').all(|c| !matches!(c, "" | "." | "..")),
                            "invalid genrule output {output}"
                        );
                        let path = exec_path(BIN, &filename(&label(pkg(&n.key), &output)));
                        owners[&path] = pkg(&n.key).into();
                        paths.push(path);
                    }
                    map.multi.insert(n.key.clone(), paths);
                }
            }
            let mut depmap = json!({});
            for dep in deps {
                depmap[id(dep)] = if let Some(paths) = map.multi.get(&dep.key) {
                    json!(paths)
                } else {
                    map.outputs[&dep.key].clone().into()
                };
            }
            let mut inputs = json!({});
            for field in n.edges.keys().filter(|key| key.as_str() != "$toolchains") {
                inputs[field] = json!(map.expand(n, field).into_iter().collect::<IndexSet<_>>());
            }
            let mut srcs: Vec<_> = group
                .iter()
                .filter(|x| x.kind == "source")
                .map(|x| source_path(&x.key))
                .collect();
            let mut ext: Vec<_> = group
                .iter()
                .filter(|x| x.kind == "external")
                .map(|x| x.key.as_str())
                .collect();
            ext.sort();
            let mut tools: BTreeSet<_> = ext.iter().filter_map(|x| external(l, x)).collect();
            let mut a = json!({"label":n.key,"kind":n.kind,"out":out,"deps":depmap,"inputs":inputs,"attrs":n.attrs,"externals":ext});
            if n.implementation.is_some() {
                // These members have no action of their own. Assemble their
                // DefaultInfo runfiles in postorder, including nested groups.
                for member in group {
                    if member.key != n.key
                        && matches!(
                            member.kind.as_str(),
                            "filegroup" | "sh_library" | "sh_binary"
                        )
                        && !map.runfiles.contains_key(&member.key)
                    {
                        let files = map.runtime_files(&[member]);
                        map.runfiles.insert(member.key.clone(), files);
                    }
                }
                let directory = exec_path(&bin_for(n), pkg(&n.key));
                if module.heap().allocated_bytes() >= next_gc {
                    // Starlark collects at top-level statement boundaries,
                    // never inside eval_function. Provide a safe point between
                    // rules, retaining providers as a module root across moves.
                    let checkpoint = loader::parse("<analysis>", "pass\n".into())?;
                    starlark::eval::Evaluator::new(&module)
                        .eval_module(
                            checkpoint,
                            &starlark::environment::GlobalsBuilder::new().build(),
                        )
                        .map_err(|e| anyhow!("analysis checkpoint: {e}"))?;
                    let live = module.heap().allocated_bytes();
                    next_gc = live.saturating_add(GC_INTERVAL.max(live / 2));
                }
                let recorded = l
                    .commands(
                        &module,
                        module.get("providers").context("analysis providers")?,
                        n,
                        &inputs,
                        directory.trim_end_matches('/'),
                        &map.target_inputs(n)?,
                        &owners,
                        &bindings[&n.key],
                        |field, spec| map.aspect_nodes(n, field, spec, &bindings, &actions),
                    )
                    .with_context(|| n.key.clone())?;
                map.record(n, recorded, &mut owners, &mut a, &actions, n.key == root)
                    .with_context(|| n.key.clone())?;
                // visit() maps output labels to their producer. Keep the file
                // selected by the resolved label, including through aliases.
                if n.key == root
                    && l.outputs.contains_key(&actual)
                    && a["output_groups"].is_object()
                {
                    a["default_outputs"] = json!([exec_path(BIN, &filename(&actual))]);
                }
            }
            match n.kind.as_str() {
                _ if n.implementation.is_some() => {}
                "filegroup" | "sh_library" | "source" | "test_suite" => {
                    let files = if n.kind == "source" {
                        vec![source_path(&n.key)]
                    } else if n.kind == "test_suite" {
                        strings(&inputs["tests"])
                    } else {
                        strings(&inputs["srcs"])
                    };
                    let mut paths = IndexSet::new();
                    for file in &files {
                        let rel = file.strip_prefix(BIN).unwrap_or(file);
                        ensure!(
                            rel.split('/').all(|c| !matches!(c, "" | "." | "..")),
                            "invalid file path {file}"
                        );
                        ensure!(
                            paths.insert(format!("{BIN}{rel}")),
                            "duplicate filegroup path {rel}"
                        );
                    }
                    a["outputs"] = json!(paths);
                    a["collect"] = json!(files);
                }
                "genrule" | "sh_binary" | "sh_test" => {
                    let mut loc = map.locations(n)?;
                    if n.kind == "genrule" && !n.edge("tools").is_empty() {
                        // An executable tool can publish companion files alongside
                        // its launcher. Locations reference the launcher, while
                        // its runtime tree still has to enter the sandbox.
                        let mut inputs: IndexSet<_> =
                            strings(&a["inputs"]["tools"]).into_iter().collect();
                        for (raw, dep) in n.refs()["tools"].iter().zip(n.edge("tools")) {
                            let key = resolved.remap(pkg(&n.key), raw)?;
                            if l.outputs.contains_key(&key) {
                                continue;
                            }
                            let producer = &actions[id(&l.nodes[map.provider_key(dep)])];
                            let Some(exe) = producer["executable"].as_str() else {
                                continue;
                            };
                            loc[raw] = json!([exe]);
                            inputs.insert(exe.to_owned());
                            if !list(&producer["runfiles"]).is_empty()
                                || !list(&producer["empty_runfiles"]).is_empty()
                            {
                                a["tool_runfiles"][exe] = producer["runfiles"].clone();
                                a["tool_empty_runfiles"][exe] = producer["empty_runfiles"].clone();
                                inputs.extend(strings(&producer["runfiles"]));
                            }
                        }
                        a["inputs"]["tools"] = json!(inputs);
                    }
                    if let Some(paths) = map.multi.get(&n.key) {
                        a["outputs"] = json!(paths);
                    }
                    for file in strings(&n.attrs["outs"]) {
                        let key = label(pkg(&n.key), &file);
                        loc[&key] = json!([exec_path(BIN, &filename(&key))]);
                    }
                    if resolved.adapters.bazel
                        && loc
                            .as_object()
                            .unwrap()
                            .values()
                            .any(|paths| list(paths).iter().any(|p| s(p).ends_with(".py")))
                    {
                        a["python_locations"] = true.into();
                    }
                    a["locations"] = loc;
                    if matches!(n.kind.as_str(), "sh_binary" | "sh_test") {
                        a["runfiles"] = json!(map.runtime_files(group));
                    }
                    let cmd = n.attrs["cmd_bash"].as_str().unwrap_or(s(&n.attrs["cmd"]));
                    for (name, value) in &resolved.settings.defines {
                        if cmd.contains(&format!("$({name})")) {
                            a["make"][name] = value.clone().into();
                        }
                    }
                    if cmd.contains("$(TARGET_CPU)") {
                        a["make"]["TARGET_CPU"] = platform::TARGET_CPU.into();
                    }
                    if cmd.contains("$(COMPILATION_MODE)") {
                        a["make"]["COMPILATION_MODE"] = resolved.settings.mode().into();
                    }
                }
                _ => {}
            }
            if resolved.adapters.bazel {
                project::configure(&map, &action, &mut a, &mut srcs, &mut tools, version)?;
            }
            a["tools"] = json!(tools);
            if let Some(selected) = bindings.get(&n.key) {
                a["toolchains"] = selected.clone();
            }
            if n.implementation.is_some() {
                let implicit: Vec<_> = group
                    .iter()
                    .filter(|r| r.kind == "source" && r.attrs["_forge_implicit_input"] == true)
                    .map(|r| source_path(&r.key))
                    .collect();
                if !implicit.is_empty() {
                    a["implicit_inputs"] = json!(implicit);
                }
            }
            a["sources"] = json!(srcs);
            if a["runfiles"].is_array() {
                map.runfiles.insert(n.key.clone(), strings(&a["runfiles"]));
            }
            actions[id(n)] = a;
        }
        Ok(())
    })?;
    let mut graph = json!({"root":root,"toolchains":bindings,"packages":l.packages,"modules":l.modules.keys().collect::<Vec<_>>()});
    graph["targets"] = targets;
    graph["actions"] = actions;
    Ok((graph, std::mem::take(&mut l.watches), sources))
}
