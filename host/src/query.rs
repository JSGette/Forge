//! Evaluate single-root expressions over the loaded target or analyzed action graph.
use super::*;
use std::collections::{BTreeMap, VecDeque};

#[derive(Default)]
pub struct Query {
    pub command: String,
    pub output: String,
    depth: usize,
    filters: Vec<(bool, regex::Regex)>,
}
impl Query {
    pub fn parse(&mut self, expr: &str) -> Result<String> {
        let mut rest = expr.trim();
        ensure!(!rest.is_empty(), "missing query expression");
        while let Some((function, args)) = rest.split_once('(') {
            let inner = args
                .strip_suffix(')')
                .context("expected closing parenthesis")?
                .trim();
            rest = match function.trim() {
                "deps" => {
                    if let Some((root, depth)) = inner.rsplit_once(',') {
                        self.depth = depth.trim().parse()?;
                        root.trim()
                    } else {
                        self.depth = usize::MAX;
                        inner
                    }
                }
                "kind" | "filter" => {
                    let (pattern, root) = inner
                        .split_once(',')
                        .context("expected pattern and expression")?;
                    let pattern = pattern.trim().trim_matches(['\'', '"']);
                    self.filters
                        .push((function.trim() == "kind", regex::Regex::new(pattern)?));
                    root.trim()
                }
                _ => bail!("unsupported query function {function}"),
            };
        }
        ensure!(
            matches!(self.output.as_str(), "" | "label" | "label_kind" | "json"),
            "expected --output=label, label_kind or json"
        );
        Ok(rest.into())
    }
    pub fn show(&self, graph: &J, root: &str) -> Result<()> {
        let actions = &graph["actions"];
        let use_actions = self.command == "aquery" || graph["targets"].is_null();
        let nodes = if use_actions {
            actions
        } else {
            &graph["targets"]
        };
        let nodes = nodes.as_object().context("missing query graph")?;
        let root = if use_actions {
            nodes
                .iter()
                .find(|(_, a)| a["label"] == root)
                .context("missing root action")?
                .0
                .as_str()
        } else {
            root
        };
        let mut queue = VecDeque::from([(root, 0usize)]);
        let mut visited = HashSet::new();
        let mut results = BTreeMap::new();
        while let Some((key, depth)) = queue.pop_front() {
            if !visited.insert(key) {
                continue;
            }
            let node = nodes
                .get(key)
                .with_context(|| format!("missing query node {key}"))?;
            let label = node["label"].as_str().unwrap_or(key);
            let kind = s(&node["kind"]);
            if self
                .filters
                .iter()
                .all(|(by_kind, re)| re.is_match(if *by_kind { kind } else { label }))
            {
                let mut row = node.clone();
                row["label"] = json!(label);
                if self.command == "cquery" {
                    row["toolchains"] = graph["toolchains"].get(label).cloned().unwrap_or(J::Null);
                }
                results.insert((label, key), row);
            }
            if depth == self.depth {
                continue;
            }
            if use_actions {
                for id in node["deps"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(id, _)| id)
                {
                    queue.push_back((id, depth + 1));
                }
            } else {
                for (_, refs) in node["edges"].as_object().into_iter().flatten() {
                    for reference in list(refs) {
                        queue.push_back((s(reference), depth + 1))
                    }
                }
            }
        }
        if self.output == "json" || (self.command == "aquery" && self.output.is_empty()) {
            serde_json::to_writer_pretty(
                std::io::stdout().lock(),
                &results.values().collect::<Vec<_>>(),
            )?;
            println!();
        } else {
            for ((label, _), node) in results {
                if self.output == "label_kind" {
                    print!("{} ", s(&node["kind"]))
                }
                println!("{label}");
            }
        }
        Ok(())
    }
}
