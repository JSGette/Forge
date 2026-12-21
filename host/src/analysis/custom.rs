//! One scheduler task per rule, with an ordered graph of Starlark actions inside.
use super::*;

impl Mapping<'_> {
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
                        vec![format!("{BIN}{}", filename(&requested))],
                    )
                } else {
                    (self.provider_key(key), self.files(key))
                };
                entries.push(json!({"key":provider,"spec":raw,"files":files}));
            }
            info[attr] = json!(entries);
        }
        Ok(info)
    }

    pub(super) fn record(
        &mut self,
        n: &Rule,
        mut result: J,
        owners: &mut J,
        action: &mut J,
    ) -> Result<()> {
        let defaults: IndexSet<_> = strings(&result["defaults"]).into_iter().collect();
        let declared: IndexSet<_> = strings(&result["declared"]).into_iter().collect();
        let mut commands = result["commands"]
            .as_array_mut()
            .context("expected rule actions")?
            .drain(..)
            .collect::<Vec<_>>();
        let inputs: HashSet<_> = action["deps"]
            .as_object()
            .context("missing action dependencies")?
            .values()
            .flat_map(|v| v.as_str().into_iter().chain(list(v).iter().map(s)))
            .collect();
        let mut producers = HashMap::new();
        let mut prefix = format!("{BIN}{}", pkg(&n.key));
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
                    path.starts_with(&prefix)
                        && declared.contains(&path)
                        && path.split('/').all(|p| !matches!(p, "" | "." | "..")),
                    "invalid or undeclared output {path}"
                );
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
        for path in declared.iter().chain(&defaults) {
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
        let mut published = defaults.clone();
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
            for (name, files) in groups {
                ensure!(
                    name != "default" && !name.is_empty(),
                    "invalid output group {name:?}"
                );
                for path in strings(files) {
                    ensure!(
                        producers.contains_key(&path),
                        "undeclared file {path} in group {name}"
                    );
                    published.insert(path);
                }
            }
            self.output_groups
                .insert(n.key.clone(), result["groups"].clone());
            action["output_groups"] = result["groups"].take();
            action["default_outputs"] = json!(defaults);
            action["named_outputs"] = result["predeclared"].take();
        }
        for path in &published {
            owners[path] = pkg(&n.key).into();
        }
        if let Some(first) = published.first() {
            self.outputs.insert(n.key.clone(), first.clone());
            action["out"] = first.clone().into();
        }
        self.defaults
            .insert(n.key.clone(), defaults.into_iter().collect());
        // Preserve the path list even for a single grouped output. A consumer
        // may request only the provider metadata, leaving no files to stage.
        if published.len() != 1 || action["output_groups"].is_object() {
            let paths: Vec<_> = published.into_iter().collect();
            action["outputs"] = json!(paths);
            self.multi.insert(n.key.clone(), paths);
        }
        Ok(())
    }
}

// Apply command-line group selection to the root only. Other rules still
// publish their named outputs for filegroups and provider consumers.
pub fn select_groups(graph: &mut J, cfg: &Config) -> Result<()> {
    let root = s(&graph["root"]).to_owned();
    let Some(action) = graph["actions"]
        .as_object_mut()
        .context("no actions")?
        .values_mut()
        .find(|a| a["label"] == root)
    else {
        return Ok(());
    };
    if action["output_groups"].is_null() {
        ensure!(
            cfg.output_groups
                .iter()
                .all(|v| matches!(v.as_str(), "default" | "+default")),
            "{root} has no named output groups"
        );
        return Ok(());
    }
    if cfg.output_groups.is_empty()
        && cfg.target != root
        && list(&action["named_outputs"])
            .iter()
            .any(|out| s(out) == format!("{BIN}{}", filename(&cfg.target)))
    {
        // Individual predeclared file labels select their producing action.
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
    if outputs.len() == 1 {
        action.as_object_mut().unwrap().remove("outputs");
    } else {
        action["outputs"] = json!(outputs);
    }
    retain_commands(action, outputs)
}

// A grouped dependency can serve several consumers, each requesting a
// different subset. Keep their union in its cache directory, but link only
// the consumer's selected files into each individual execroot.
pub(super) fn select_dependencies(actions: &mut J) -> Result<()> {
    let actions = actions.as_object_mut().context("missing actions")?;
    let grouped: HashSet<_> = actions
        .iter()
        .filter(|(_, a)| a["output_groups"].is_object() && a["outputs"].is_array())
        .map(|(key, _)| key.clone())
        .collect();
    if grouped.is_empty() {
        return Ok(());
    }
    let mut needed: HashMap<String, IndexSet<String>> = HashMap::new();
    for action in actions.values_mut() {
        if !action["deps"]
            .as_object()
            .unwrap()
            .keys()
            .any(|key| grouped.contains(key))
        {
            continue;
        }
        let mut files: HashSet<_> = action["inputs"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .flat_map(strings)
            .collect();
        files.extend(strings(&action["runfiles"]));
        for step in list(&action["commands"]) {
            files.extend(strings(&step["inputs"]));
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
    for (key, selected) in needed {
        let action = &mut actions[&key];
        action["outputs"]
            .as_array_mut()
            .unwrap()
            .retain(|p| selected.contains(s(p)));
        if let Some(first) = action["outputs"][0].as_str() {
            action["out"] = first.to_owned().into();
        }
        retain_commands(action, selected)?;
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
