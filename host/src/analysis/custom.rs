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
                let mut provider = key;
                while self.loader.nodes[provider].kind == "alias" {
                    provider = self.loader.nodes[provider]
                        .edge("actual")
                        .first()
                        .context("missing alias target")?;
                }
                if self.loader.outputs.contains_key(&requested) {
                    entries.push(
                        json!({"key":requested,"files":[format!("{BIN}{}",filename(&requested))]}),
                    );
                } else {
                    entries.push(json!({"key":provider,"files":self.files(key)}));
                }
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
        let first = defaults.first().context("missing default output")?;
        let mut commands = result["commands"]
            .as_array_mut()
            .context("expected rule actions")?
            .drain(..)
            .collect::<Vec<_>>();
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
        for path in &published {
            owners[path] = pkg(&n.key).into();
        }
        self.outputs.insert(n.key.clone(), first.clone());
        action["out"] = first.clone().into();
        if published.len() > 1 {
            let paths: Vec<_> = published.into_iter().collect();
            action["outputs"] = json!(paths);
            self.multi.insert(n.key.clone(), paths);
            self.defaults
                .insert(n.key.clone(), defaults.into_iter().collect());
        }
        Ok(())
    }
}
