//! One scheduler task per rule, with an ordered graph of Starlark actions inside.
use super::*;

fn dependency_paths(value: &J) -> impl Iterator<Item = &str> {
    value.as_str().into_iter().chain(list(value).iter().map(s))
}

impl Mapping<'_> {
    // Exclusions apply only to the group that declares them. Keep included
    // groups separate so a matching inclusion is never cancelled by a sibling.
    fn package_specs(&self, root: &str) -> Result<J> {
        let mut specs = vec![];
        let mut queue = vec![root];
        let mut seen = HashSet::new();
        while let Some(key) = queue.pop() {
            if !seen.insert(key) {
                continue;
            }
            let rule = &self.loader.nodes[key];
            ensure!(
                rule.kind == "package_group",
                "expected package_group at {key}"
            );
            let repo = bzlmod::external_path(pkg(key)).map_or("", |v| v.0);
            let packages = strings(&rule.attrs["packages"]);
            for pattern in &packages {
                let spec = pattern.strip_prefix('-').unwrap_or(pattern);
                ensure!(
                    matches!(spec, "public" | "private") || spec.starts_with("//"),
                    "invalid package specification {spec}"
                );
            }
            specs.push(json!({"repo":repo,"packages":packages}));
            queue.extend(rule.edge("includes").iter().map(|s| self.provider_key(s)));
        }
        Ok(json!(specs))
    }
    // ctx.files is flattened. Keep each label's own file set for DefaultInfo.
    pub(super) fn target_inputs(&self, n: &Rule) -> Result<J> {
        let mut info = json!({});
        for (attr, refs) in n.refs() {
            let mut entries = vec![];
            for (raw, key) in refs.iter().zip(n.edge(&attr)) {
                let requested = self.loader.resolution.remap(pkg(&n.key), raw)?;
                let (provider, files) = if self.loader.outputs.contains_key(&requested) {
                    (
                        requested.as_str(),
                        vec![exec_path(
                            &bin_for(&self.loader.nodes[key]),
                            &filename(&requested),
                        )],
                    )
                } else {
                    (self.provider_key(key), self.files(key))
                };
                let source = self
                    .loader
                    .nodes
                    .get(provider)
                    .is_some_and(|r| r.kind == "source");
                // Target.label identifies the actual dependency, while
                // location expansion still accepts the original attribute.
                let visible = self
                    .loader
                    .nodes
                    .get(provider)
                    .and_then(|r| r.attrs["_forge_original_label"].as_str())
                    .unwrap_or(provider);
                let mut entry = json!({"key":provider,"label":visible,"spec":raw,"files":files,"source":source});
                if let Some(rule) = self.loader.nodes.get(provider) {
                    entry["kind"] = json!(rule.kind);
                }
                if !platform::MACOS && provider == "@bazel_tools//tools/osx:current_xcode_config" {
                    entry["xcode_unavailable"] = true.into();
                }
                match self
                    .loader
                    .nodes
                    .get(provider)
                    .map(|rule| rule.kind.as_str())
                {
                    Some("constraint_value") => entry["constraint"] = json!(provider),
                    Some("package_group") => {
                        entry["package_specs"] = self.package_specs(provider)?
                    }
                    Some("platform") => entry["platform"] = json!(provider),
                    _ => {}
                }
                if let Some(runtime) = self.runfiles.get(provider) {
                    entry["runfiles"] = json!(runtime);
                }
                // Native filegroups forward paths without Starlark File
                // objects, including files selected from output groups.
                if !self.directories.is_empty() {
                    let trees: Vec<_> = files
                        .iter()
                        .chain(self.runfiles.get(provider).into_iter().flatten())
                        .filter(|path| self.directories.contains(*path))
                        .collect();
                    if !trees.is_empty() {
                        entry["directories"] = json!(trees);
                    }
                }
                entries.push(entry);
            }
            info[attr] = J::Array(entries);
        }
        Ok(info)
    }

    // Build the view for each annotated dependency separately from ordinary
    // action inputs. Only the requested attributes propagate the aspect.
    pub(super) fn aspect_nodes(
        &self,
        n: &Rule,
        attr: &str,
        spec: &J,
        bindings: &J,
        actions: &J,
        emit: &mut dyn FnMut(J) -> Result<()>,
    ) -> Result<()> {
        ensure!(
            list(&spec["unsupported"]).is_empty(),
            "unsupported aspect options {}",
            spec["unsupported"]
        );
        let fields = strings(&spec["propagate"]);
        let requested = strings(&spec["toolchains"]);
        let mut roots: Vec<_> = n
            .edge(attr)
            .iter()
            .map(|k| (self.provider_key(k), false))
            .collect();
        let mut seen = HashSet::new();
        let mut result = vec![];
        let mut batch_files = 0;
        while let Some((key, done)) = roots.pop() {
            let rule = &self.loader.nodes[key];
            if matches!(rule.kind.as_str(), "source" | "external") {
                continue;
            }
            let mut tools = std::collections::BTreeMap::new();
            for (ty, info) in bindings[key]["types"].as_object().into_iter().flatten() {
                if requested.iter().any(|t| t == "*" || t == ty)
                    && let Some(dep) = info["provider_target"].as_str()
                {
                    tools.insert(ty, dep);
                }
            }
            let attrs: Vec<_> = rule
                .edges
                .keys()
                .filter(|k| {
                    k.as_str() != "$toolchains" && fields.iter().any(|f| f == "*" || f == *k)
                })
                .collect();
            if !done {
                if seen.insert(key) {
                    roots.push((key, true));
                    roots.extend(tools.values().map(|k| (*k, false)));
                    for field in attrs {
                        roots.extend(
                            rule.edge(field)
                                .iter()
                                .map(|k| (self.provider_key(k), false)),
                        );
                    }
                }
            } else {
                // Keep action metadata small: arguments and contents need
                // not be duplicated for every propagating aspect.
                let action = &actions[id(rule)];
                let steps: Vec<_> = list(&action["commands"])
                    .iter()
                    .map(|step| json!({"mnemonic":step["mnemonic"],"outputs":step["outputs"]}))
                    .collect();
                let files = self.files(key);
                let edges = self.target_inputs(rule)?;
                // A single toolchain or filegroup can contribute tens of
                // thousands of inputs. Bound the work between GC checkpoints
                // by both node and path counts, without splitting any node.
                batch_files += files.len();
                for entries in edges.as_object().unwrap().values() {
                    for edge in list(entries) {
                        batch_files += list(&edge["files"]).len() + list(&edge["runfiles"]).len();
                    }
                }
                let mut node = json!({"actions":steps,"directories":action["directories"],"label":key,"package":pkg(key),"build_file":self.loader.packages.get(pkg(key)),"kind":rule.kind,"attrs":rule.attrs,"schema":rule.schema,
                    "files":files,"edges":null,"propagate":attrs,"tools":tools});
                node["edges"] = edges;
                result.push(node);
                if result.len() >= 64 || batch_files >= 16_384 {
                    batch_files = 0;
                    emit(J::Array(std::mem::take(&mut result)))?;
                }
            }
        }
        emit(J::Array(result))
    }

    pub(super) fn record(
        &mut self,
        n: &Rule,
        mut result: J,
        owners: &mut HashMap<String, String>,
        action: &mut J,
        actions: &J,
        is_root: bool,
    ) -> Result<()> {
        if !list(&result["empty_runfiles"]).is_empty() {
            action["empty_runfiles"] = result["empty_runfiles"].take();
        }
        let defaults: IndexSet<_> = strings(&result["defaults"]).into_iter().collect();
        let declared: IndexSet<_> = strings(&result["declared"]).into_iter().collect();
        if !list(&result["directories"]).is_empty() {
            for path in &declared {
                for ancestor in Path::new(path).ancestors().skip(1) {
                    ensure!(
                        !declared.contains(ancestor.to_str().context("output path")?),
                        "overlapping declared outputs at {path}"
                    );
                }
            }
            self.directories.extend(strings(&result["directories"]));
            action["directories"] = result["directories"].take();
        }
        let mut commands = result["commands"]
            .as_array_mut()
            .context("expected rule actions")?
            .drain(..)
            .collect::<Vec<_>>();
        if commands
            .iter()
            .any(|step| step["relative_link"].is_string())
        {
            let mut files = HashMap::new();
            for path in strings(&result["runfiles"]) {
                let name = runfile_name(&path)?;
                ensure!(
                    files.insert(name.clone(), path).is_none(),
                    "conflicting runfiles at {name}"
                );
            }
            for step in &mut commands {
                let Some(target) = step["relative_link"].as_str() else {
                    continue;
                };
                let output = runfile_name(s(&step["outputs"][0]))?;
                let mut dest = PathBuf::from(&output);
                dest.pop();
                for part in Path::new(target).components() {
                    match part {
                        std::path::Component::Normal(p) => dest.push(p),
                        std::path::Component::CurDir => (),
                        std::path::Component::ParentDir if dest.pop() => (),
                        _ => bail!("link escapes runfiles: {target}"),
                    }
                }
                let input = files
                    .get(dest.to_str().context("invalid link")?)
                    .with_context(|| {
                        format!(
                            "undeclared runfile link {output} -> {target} ({})",
                            dest.display()
                        )
                    })?;
                step["link"] = json!(input);
                step["inputs"] = json!([input]);
            }
        }
        // A provider can publish a File that was not in DefaultInfo.
        // Validate that the file belongs to this rule's actual dependency
        // closure. stage_forwarded_inputs promotes it only on demand.
        let mut available: HashSet<_> = action["inputs"]
            .as_object()
            .context("missing inputs")?
            .values()
            .flat_map(dependency_paths)
            .map(str::to_owned)
            .collect();
        // The first consumer owns the aspect commands. Add an edge to that
        // earlier action so stage_forwarded_inputs can promote just the files
        // actually used here, including private outputs of the aspect.
        for (owner, paths) in result["aspect_imports"].as_object().into_iter().flatten() {
            let producer = id(&self.loader.nodes[owner]);
            ensure!(
                actions.get(&producer).is_some(),
                "missing aspect producer {owner}"
            );
            action["deps"]
                .as_object_mut()
                .context("missing dependencies")?
                .entry(producer)
                .or_insert_with(|| json!([]));
            available.extend(
                paths
                    .as_object()
                    .context("invalid aspect imports")?
                    .keys()
                    .cloned(),
            );
        }
        let mut requested: HashSet<_> = defaults
            .iter()
            .filter(|p| !declared.contains(*p) && !available.contains(*p))
            .map(String::as_str)
            .collect();
        if !requested.is_empty() {
            let mut queue: Vec<_> = action["deps"]
                .as_object()
                .context("missing dependencies")?
                .keys()
                .map(String::as_str)
                .collect();
            let mut seen = HashSet::new();
            while let Some(id) = queue.pop() {
                if !seen.insert(id) {
                    continue;
                }
                let dep = &actions[id];
                // Native genrules publish their artifacts directly on the action
                // instead of recording a list of Starlark commands. A provider
                // may forward any of those files through a metadata-only rule.
                if dep["kind"] == "genrule" && dep["commands"].is_null() {
                    let outputs = if dep["outputs"].is_array() {
                        &dep["outputs"]
                    } else {
                        &dep["out"]
                    };
                    for path in dependency_paths(outputs) {
                        if requested.remove(path) {
                            available.insert(path.to_owned());
                        }
                    }
                }
                for item in list(&dep["sources"]).iter().chain(
                    list(&dep["commands"])
                        .iter()
                        .flat_map(|step| list(&step["outputs"])),
                ) {
                    if requested.remove(s(item)) {
                        available.insert(s(item).to_owned());
                    }
                }
                if requested.is_empty() {
                    break;
                }
                if let Some(deps) = dep["deps"].as_object() {
                    queue.extend(deps.keys().map(String::as_str));
                }
            }
        }
        drop(requested);
        // Pure mapping rules (for example pkg_files) expose their inputs in
        // DefaultInfo. Keep the original file identities for all consumers.
        if commands.is_empty()
            && declared.is_empty()
            && !defaults.is_empty()
            && result["groups"].as_object().is_some_and(|g| g.is_empty())
            && result["executable"].is_null()
        {
            let mut paths = IndexSet::new();
            for path in &defaults {
                ensure!(
                    available.contains(path.as_str()),
                    "undeclared forwarded input {path}"
                );
                let rel = path.strip_prefix(BIN).unwrap_or(path);
                ensure!(
                    rel.split('/').all(|c| !matches!(c, "" | "." | "..")),
                    "invalid forwarded input {path}"
                );
                if is_root {
                    ensure!(
                        paths.insert(format!("{BIN}{rel}")),
                        "duplicate forwarded output {rel}"
                    );
                }
            }
            if is_root {
                action["collect"] = json!(defaults);
            }
            action["forwarded"] = json!(defaults);
            action["outputs"] = json!(paths);
            action["commands"] = json!([]);
            if result["runfiles"].is_array() {
                action["runfiles"] = result["runfiles"].take();
            }
            self.defaults
                .insert(n.key.clone(), defaults.into_iter().collect());
            self.multi.insert(n.key.clone(), vec![]);
            return Ok(());
        }
        let inputs: HashSet<_> = action["deps"]
            .as_object()
            .context("missing action dependencies")?
            .values()
            .flat_map(dependency_paths)
            .collect();
        let mut producers = HashMap::new();
        let mut prefix = exec_path(&bin_for(n), pkg(&n.key));
        if !prefix.ends_with('/') {
            prefix.push('/');
        }
        for (i, step) in commands.iter().enumerate() {
            ensure!(
                !list(&step["outputs"]).is_empty(),
                "action requires outputs"
            );
            for path in strings(&step["outputs"]) {
                ensure!(
                    (path.starts_with(&prefix)
                        || (path.starts_with(BIN)
                            && list(&result["shared"]).iter().any(|p| p == &path)))
                        && declared.contains(&path)
                        && path.split('/').all(|p| !matches!(p, "" | "." | "..")),
                    "invalid or undeclared output {path}"
                );
                if list(&result["shared"]).iter().any(|p| p == &path) {
                    let previous = self
                        .shared_outputs
                        .entry(path.clone())
                        .or_insert_with(|| step.clone());
                    ensure!(previous == step, "conflicting shared output {path}");
                }
                ensure!(
                    !inputs.contains(path.as_str()),
                    "output overwrites dependency {path}"
                );
                ensure!(
                    producers.insert(path.clone(), i).is_none(),
                    "multiple actions generate {path}"
                );
            }
        }
        // A rule may publish an input as its default file and generate other
        // outputs in separate groups. Keep forwarded files at their original
        // producers. Only a direct build needs copies in its output directory.
        let mut published_defaults = IndexSet::new();
        let mut forwarded = Vec::new();
        for path in &defaults {
            if producers.contains_key(path) {
                published_defaults.insert(path.clone());
                continue;
            }
            ensure!(available.contains(path), "missing declared output {path}");
            forwarded.push(path);
            if is_root {
                let rel = path.strip_prefix(BIN).unwrap_or(path);
                ensure!(
                    rel.split('/').all(|p| !matches!(p, "" | "." | "..")),
                    "invalid forwarded input {path}"
                );
                let dest = format!("{BIN}{rel}");
                ensure!(
                    !declared.contains(&dest) && published_defaults.insert(dest.clone()),
                    "duplicate forwarded output {rel}"
                );
                action["copies"][dest] = json!(path);
            }
        }
        if !forwarded.is_empty() {
            action["forwarded"] = json!(forwarded);
        }
        for path in &declared {
            ensure!(
                producers.contains_key(path),
                "missing declared output {path}"
            );
        }
        let mut graph = vec![];
        let mut labels = vec![];
        for step in &commands {
            graph.push(
                list(&step["inputs"])
                    .iter()
                    .filter_map(|input| producers.get(s(input)).copied())
                    .collect(),
            );
            labels.push(s(&step["outputs"][0]));
        }
        // A synthetic root also checks disconnected actions for cycles.
        graph.push((0..commands.len()).collect());
        labels.push(&n.key);
        let order = scheduler::postorder(commands.len(), &graph, &labels)?;
        let mut ordered = vec![];
        for i in order.into_iter().take(commands.len()) {
            ordered.push(commands[i].take());
        }
        action["commands"] = J::Array(ordered);
        if let Some(exe) = result["executable"].as_str() {
            ensure!(defaults.contains(exe), "executable must be a default file");
            action["executable"] = exe.into();
        }

        // Named outputs are addressable even when omitted from DefaultInfo.
        // Leave intermediate declare_file artifacts inside the private execroot.
        let mut published = published_defaults.clone();
        published.extend(strings(&result["predeclared"]));
        if result["runfiles"].is_array() || n.is_test() {
            let runtime = strings(&result["runfiles"]);
            let own: Vec<_> = runtime
                .iter()
                .filter(|path| producers.contains_key(*path))
                .cloned()
                .collect();
            published.extend(own.iter().cloned());
            action["runtime_outputs"] = json!(own);
            action["runfiles"] = json!(runtime);
            action["locations"] = self.locations(n)?;
        }
        let groups = result["groups"]
            .as_object()
            .context("invalid output groups")?;
        if !groups.is_empty() {
            let mut selected_groups = json!({});
            let mut reachable = None;
            for (name, files) in groups {
                ensure!(
                    name != "default" && !name.is_empty(),
                    "invalid output group {name:?}"
                );
                let mut selected = IndexSet::new();
                for path in strings(files) {
                    if producers.contains_key(&path) {
                        published.insert(path.clone());
                        selected.insert(path);
                        continue;
                    }
                    // Output groups can re-export source and generated files
                    // from transitive providers, e.g. compilation prerequisites.
                    if !available.contains(&path) {
                        let closure = reachable.get_or_insert_with(|| {
                            let mut seen = HashSet::new();
                            let mut stack: Vec<_> = n.edges.values().flatten().collect();
                            let mut files = HashSet::new();
                            while let Some(dep) = stack.pop() {
                                if seen.insert(dep) {
                                    let Some(node) = self.loader.nodes.get(dep) else {
                                        continue;
                                    };
                                    stack.extend(node.edges.values().flatten());
                                    files.extend(self.files(dep));
                                    if let Some(paths) = self.multi.get(dep) {
                                        files.extend(paths.iter().cloned());
                                    }
                                }
                            }
                            files
                        });
                        ensure!(
                            closure.contains(&path),
                            "undeclared file {path} in group {name}"
                        );
                    }
                    if is_root {
                        let rel = path.strip_prefix(BIN).unwrap_or(&path);
                        let dest = format!("{BIN}{rel}");
                        ensure!(
                            rel.split('/').all(|c| !matches!(c, "" | "." | ".."))
                                && !declared.contains(&dest)
                                && (action["copies"][&dest].is_null()
                                    || action["copies"][&dest] == path),
                            "invalid forwarded output {path}"
                        );
                        action["copies"][&dest] = json!(path);
                        published.insert(dest.clone());
                        selected.insert(dest);
                    } else {
                        selected.insert(path);
                    }
                }
                selected_groups[name] = json!(selected);
            }
            self.output_groups
                .insert(n.key.clone(), result["groups"].take());
            action["output_groups"] = selected_groups;
            action["default_outputs"] = json!(published_defaults);
            action["named_outputs"] = result["predeclared"].take();
        }
        for path in &published {
            if producers.contains_key(path) {
                owners.insert(path.clone(), pkg(&n.key).to_owned());
            }
        }
        if let Some(first) = published.first() {
            self.outputs.insert(n.key.clone(), first.clone());
            action["out"] = first.clone().into();
        }
        self.defaults
            .insert(n.key.clone(), defaults.into_iter().collect());
        // Preserve the path list even for a single grouped output. A consumer
        // may request only the provider metadata, leaving no files to stage.
        if action["directories"].is_array()
            || (!is_root && declared.iter().any(|path| !published.contains(path)))
            || published.len() != 1
            || action["output_groups"].is_object()
            || action["copies"].is_object()
        {
            let paths: Vec<_> = published.into_iter().collect();
            action["outputs"] = json!(paths);
            self.multi.insert(n.key.clone(), paths);
        }
        Ok(())
    }
}

// Keep the cached analysis independent of command-line group selection.
pub fn select_groups(graph: &mut J, cfg: &Config) -> Result<()> {
    let root = s(&graph["root"]).to_owned();
    let actions = graph["actions"].as_object_mut().context("no actions")?;
    let Some(action) = actions.values_mut().find(|a| a["label"] == root) else {
        return Ok(());
    };
    select_root(action, &root, cfg)?;
    let runtime = if cfg.run || cfg.test {
        strings(&action["runfiles"]).into_iter().collect()
    } else {
        HashSet::new()
    };
    let executing = cfg.query.command.is_empty();
    select_dependencies(actions, &root, &runtime, executing)?;
    if executing {
        // Validations apply even through metadata-only edges. Schedule them
        // once without staging their stamps among the requested artifacts.
        let checks: Vec<_> = actions
            .iter()
            .filter(|(_, a)| {
                a["label"] != root && !list(&a["output_groups"]["_validation"]).is_empty()
            })
            .map(|(key, _)| key.clone())
            .collect();
        if !checks.is_empty() {
            let action = actions.values_mut().find(|a| a["label"] == root).unwrap();
            let deps = action["deps"]
                .as_object_mut()
                .context("missing action dependencies")?;
            for key in checks {
                deps.entry(key).or_insert_with(|| json!([]));
            }
        }
    }
    // Preserve the real location of source executables (in particular,
    // runtimes which find their standard library relative to argv[0]).
    let mut links = HashMap::new();
    for action in actions.values() {
        for step in list(&action["commands"]) {
            let Some(source) = step["link"].as_str() else {
                continue;
            };
            if list(&action["sources"]).iter().any(|item| item == source) {
                links.insert(s(&step["outputs"][0]).to_owned(), source.to_owned());
            } else {
                ensure!(
                    action["deps"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .flat_map(|(_, v)| dependency_paths(v))
                        .any(|p| p == source)
                        || list(&action["commands"])
                            .iter()
                            .flat_map(|command| list(&command["outputs"]))
                            .any(|p| p == source),
                    "undeclared symlink input {source}"
                );
            }
        }
    }
    if !links.is_empty() {
        for action in actions.values_mut() {
            let mut sources: IndexSet<String> = IndexSet::from_iter(strings(&action["sources"]));
            let mut selected = json!({});
            for path in action["deps"]
                .as_object()
                .into_iter()
                .flatten()
                .flat_map(|(_, v)| dependency_paths(v))
            {
                if let Some(src) = links.get(path) {
                    selected[path] = json!(src);
                    sources.insert(src.clone());
                }
            }
            if !selected.as_object().unwrap().is_empty() {
                action["source_links"] = selected;
                action["sources"] = json!(sources);
            }
        }
    }
    Ok(())
}

fn select_root(action: &mut J, root: &str, cfg: &Config) -> Result<()> {
    if action["output_groups"].is_null() {
        ensure!(
            cfg.output_groups
                .iter()
                .all(|v| matches!(v.as_str(), "default" | "+default")),
            "{root} has no named output groups"
        );
        return Ok(());
    }
    let mut groups = IndexSet::new();
    if cfg.output_groups.iter().all(|v| v.starts_with(['+', '-'])) {
        groups.insert("default");
    }
    for option in &cfg.output_groups {
        if let Some(name) = option.strip_prefix('-') {
            groups.shift_remove(name);
        } else {
            groups.insert(option.trim_start_matches('+'));
        }
    }
    let mut outputs = IndexSet::new();
    for name in groups {
        let files = if name == "default" {
            &action["default_outputs"]
        } else {
            &action["output_groups"][name]
        };
        ensure!(files.is_array(), "unknown output group {name} on {root}");
        outputs.extend(strings(files));
    }
    if (cfg.run || cfg.test)
        && let Some(exe) = action["executable"].as_str()
    {
        ensure!(
            outputs.contains(exe),
            "selected output groups omit the executable"
        );
    }
    if cfg.run || cfg.test {
        outputs.extend(strings(&action["runtime_outputs"]));
    }
    if let Some(path) = outputs.first() {
        action["out"] = path.clone().into();
    }
    if let Some(copies) = action["copies"].as_object_mut() {
        copies.retain(|dest, _| outputs.contains(dest));
    }
    if outputs.len() == 1 && !action["copies"].is_object() {
        action.as_object_mut().unwrap().remove("outputs");
    } else {
        action["outputs"] = json!(outputs);
    }
    outputs.extend(strings(&action["output_groups"]["_validation"]));
    retain_commands(action, outputs)
}

// A provider can pass File objects through rules that have no outputs.
// Resolve only inputs of live commands, and only inside this rule's closure.
fn stage_forwarded_inputs(
    actions: &mut serde_json::Map<String, J>,
    key: &str,
    runtime: &HashSet<String>,
) -> Result<()> {
    let action = &actions[key];
    let steps = list(&action["commands"]);
    let mut missing: HashSet<_> = steps
        .iter()
        .flat_map(|step| list(&step["inputs"]).iter().map(s))
        .collect();
    if !action["commands"].is_array() {
        missing.extend(
            action["inputs"]
                .as_object()
                .into_iter()
                .flatten()
                .flat_map(|(_, v)| dependency_paths(v)),
        );
    }
    // A provider can supply a generated runfile without a command reading it.
    // Connect that file directly to its consumer before dropping metadata edges.
    missing.extend(
        list(&action["runfiles"])
            .iter()
            .map(s)
            .filter(|path| runtime.contains(*path)),
    );
    missing.extend(list(&action["collect"]).iter().map(s));
    missing.extend(
        action["copies"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values().map(s)),
    );
    if missing.is_empty() {
        return Ok(());
    }
    let direct = action["deps"]
        .as_object()
        .context("missing action dependencies")?;
    for path in list(&action["sources"])
        .iter()
        .chain(steps.iter().flat_map(|step| list(&step["outputs"])))
    {
        missing.remove(s(path));
    }
    for path in direct.values().flat_map(dependency_paths) {
        missing.remove(path);
    }
    if missing.is_empty() || direct.is_empty() {
        return Ok(());
    }

    let mut sources = Vec::new();
    let mut deps = IndexMap::new();
    let mut promoted = Vec::new();
    let mut stack: Vec<_> = direct.keys().collect();
    let mut seen: HashSet<_> = stack.iter().copied().collect();
    while let Some(id) = stack.pop() {
        let ancestor = &actions[id];
        // A custom provider may carry a generated File outside DefaultInfo
        // and OutputGroupInfo. Publish it only if a consuming command asks
        // for its path and the producer is in this consumer's closure.
        for path in list(&ancestor["commands"])
            .iter()
            .flat_map(|step| list(&step["outputs"]))
        {
            if missing.remove(s(path))
                && !deps
                    .get(id)
                    .is_some_and(|paths| dependency_paths(paths).any(|p| p == s(path)))
            {
                let paths = deps
                    .entry(id.clone())
                    .or_insert_with(|| direct.get(id).cloned().unwrap_or_else(|| json!([])));
                paths
                    .as_array_mut()
                    .context("expected generated file dependency")?
                    .push(path.clone());
                promoted.push((id.clone(), path.clone()));
            }
        }
        for source in list(&ancestor["sources"]) {
            if missing.remove(s(source)) {
                sources.push(source.clone());
            }
        }
        if missing.is_empty() {
            break;
        }
        // The reverse traversal leaves ancestor edges unpruned here. Preserve
        // their single-file or directory layout when adding a consumer edge.
        for (dep, paths) in ancestor["deps"]
            .as_object()
            .context("missing action dependencies")?
        {
            if !seen.insert(dep) {
                continue;
            }
            stack.push(dep);
            if let Some(path) = paths.as_str() {
                if missing.contains(path) {
                    deps.insert(dep.clone(), paths.clone());
                }
            } else {
                let selected: Vec<_> = list(paths)
                    .iter()
                    .filter(|p| missing.contains(s(p)))
                    .cloned()
                    .collect();
                if !selected.is_empty() {
                    deps.insert(dep.clone(), J::Array(selected));
                }
            }
        }
    }
    for (id, path) in promoted {
        let producer = &mut actions[&id];
        let outputs = producer["outputs"]
            .as_array_mut()
            .context("expected generated outputs")?;
        if !outputs.contains(&path) {
            outputs.push(path);
        }
    }
    let action = &mut actions[key];
    action["sources"]
        .as_array_mut()
        .context("missing action sources")?
        .extend(sources);
    action["deps"].as_object_mut().unwrap().extend(deps);
    Ok(())
}

// A grouped dependency can serve several consumers, each requesting a
// different subset. Keep their union in its cache directory, but link only
// the consumer's selected files into each individual execroot.
fn select_dependencies(
    actions: &mut serde_json::Map<String, J>,
    root: &str,
    runtime: &HashSet<String>,
    executing: bool,
) -> Result<()> {
    let grouped: HashSet<_> = actions
        .iter()
        .filter(|(_, a)| a["output_groups"].is_object() && a["outputs"].is_array())
        .map(|(key, _)| key.clone())
        .collect();
    let custom = |a: &J| a["commands"].is_array() && a["adapter"].is_null();
    let forwarding = actions.values().any(|a| a["forwarded"].is_array());
    let order: Vec<_> = actions
        .iter()
        .rev()
        .filter(|(_, a)| {
            !grouped.is_empty() || custom(a) || a["tool_runfiles"].is_object() || forwarding
        })
        .map(|(key, _)| key.clone())
        .collect();
    let mut needed: HashMap<String, IndexSet<String>> = HashMap::new();
    // Analysis inserts producers first and the JSON cache preserves order.
    // Prune each consumer before propagating its remaining inputs upstream.
    for key in order {
        let action = &mut actions[&key];
        if executing
            && action["label"] != root
            && !list(&action["output_groups"]["_validation"]).is_empty()
        {
            needed.entry(key.clone()).or_default();
        }
        if let Some(mut selected) = needed.remove(&key) {
            // A provider can forward a File without reading it. Keep the
            // executable's requested runfiles at their original producers.
            selected.extend(
                list(&action["outputs"])
                    .iter()
                    .map(s)
                    .filter(|path| runtime.contains(*path))
                    .map(str::to_owned),
            );
            action["outputs"]
                .as_array_mut()
                .context("expected multiple dependency outputs")?
                .retain(|p| selected.contains(s(p)));
            if let Some(first) = action["outputs"][0].as_str() {
                action["out"] = first.to_owned().into();
            }
            selected.extend(strings(&action["output_groups"]["_validation"]));
            retain_commands(action, selected)?;
        }
        if custom(action) || action["tool_runfiles"].is_object() || forwarding {
            stage_forwarded_inputs(actions, &key, runtime)?;
        }
        let action = &mut actions[&key];
        let prune = executing && custom(action);
        if !prune
            && !action["deps"]
                .as_object()
                .unwrap()
                .keys()
                .any(|key| grouped.contains(key))
        {
            continue;
        }
        let mut files: HashSet<_> = strings(&action["runfiles"]).into_iter().collect();
        files.extend(strings(&action["collect"]));
        files.extend(
            action["copies"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.values().map(|v| s(v).to_owned())),
        );
        if let Some(commands) = action["commands"].as_array() {
            // A label attribute can supply just provider metadata. Only the
            // retained commands declare which artifacts they actually read.
            for step in commands {
                files.extend(strings(&step["inputs"]));
            }
        } else if let Some(inputs) = action["inputs"].as_object() {
            files.extend(inputs.values().flat_map(strings));
        }
        // Label dependencies expose providers during analysis. Only their
        // requested artifacts are execution dependencies. Forwarded files
        // have already been connected to the consumer by this point.
        if prune {
            // Keep any requested implicit file on the ordinary input
            // path so a missing file still fails before execution.
            if action["implicit_inputs"].is_array() {
                let implicit = action["implicit_inputs"].take();
                action["sources"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|p| !list(&implicit).contains(p) || files.contains(s(p)));
            }
            action["deps"].as_object_mut().unwrap().retain(|_, paths| {
                dependency_paths(paths).any(|p| files.contains(p) || runtime.contains(p))
            });
        }
        for (dep, paths) in action["deps"].as_object_mut().unwrap() {
            if grouped.contains(dep) {
                let paths = paths
                    .as_array_mut()
                    .context("expected multiple dependency outputs")?;
                paths.retain(|p| files.contains(s(p)));
                needed
                    .entry(dep.clone())
                    .or_default()
                    .extend(paths.iter().map(|p| s(p).to_owned()));
            }
        }
    }
    Ok(())
}

fn retain_commands(action: &mut J, mut outputs: IndexSet<String>) -> Result<()> {
    // Commands are in producer-first order. Walk backwards so private
    // intermediates of the selected outputs remain reachable.
    let commands = action["commands"]
        .as_array_mut()
        .context("missing group commands")?;
    commands.reverse();
    commands.retain(|step| {
        if list(&step["outputs"])
            .iter()
            .any(|p| outputs.contains(s(p)))
        {
            outputs.extend(strings(&step["inputs"]));
            true
        } else {
            false
        }
    });
    commands.reverse();
    Ok(())
}
