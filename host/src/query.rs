//! Evaluate expressions over the loaded target or analyzed action graph.
use super::*;
use std::collections::{BTreeMap, VecDeque};

#[derive(Default)]
pub struct Query {
    pub command: String,
    pub output: String,
    depth: usize,
    pub tests: bool,
    attrs: Vec<(String, regex::Regex)>,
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
                "tests" => {
                    ensure!(
                        self.command == "query" && !inner.contains('(') && self.depth == 0,
                        "tests() expects a query label or pattern"
                    );
                    self.tests = true;
                    inner
                }
                "attr" => {
                    let (field, rest) = inner
                        .split_once(',')
                        .context("attr expects name, pattern, expression")?;
                    let (pattern, root) = rest
                        .split_once(',')
                        .context("attr expects name, pattern, expression")?;
                    self.attrs.push((
                        field.trim().trim_matches(['\'', '"']).into(),
                        regex::Regex::new(pattern.trim().trim_matches(['\'', '"']))?,
                    ));
                    root.trim()
                }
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
    pub fn show_tests(&self, l: &mut loader::Loader, targets: IndexSet<String>) -> Result<()> {
        let mut nodes = json!({});
        for key in &targets {
            let rule = &l.rules[key];
            nodes[key] = json!({"kind":rule.kind,"attrs":rule.attrs});
        }
        self.show(
            &json!({"targets":nodes}),
            &targets.into_iter().collect::<Vec<_>>(),
        )
    }
    pub fn loaded(&self, loader: &mut loader::Loader, target: &str) -> Result<()> {
        let mut roots = vec![];
        if pattern(target) {
            for rule in toolchains::expand(loader, target, "*")? {
                if self.depth == 0 && self.command == "query" {
                    roots.push(rule.key.clone());
                    loader.nodes.insert(rule.key.clone(), rule);
                } else {
                    roots.push(loader.visit(&rule.key)?);
                }
            }
        } else {
            roots.push(loader.visit(target)?);
            analysis::inspect(loader)?;
        }
        let bindings = if self.command == "cquery" {
            toolchains::bind(loader)?
        } else {
            J::Null
        };
        let mut nodes = json!({});
        for (key, rule) in &loader.nodes {
            nodes[key] = json!({"kind":rule.kind,"attrs":rule.attrs,"edges":rule.edges});
        }
        self.show(&json!({"targets":nodes,"toolchains":bindings}), &roots)
    }
    pub fn show(&self, graph: &J, roots: &[String]) -> Result<()> {
        let actions = &graph["actions"];
        let use_actions = self.command == "aquery" || graph["targets"].is_null();
        let nodes = if use_actions {
            actions
        } else {
            &graph["targets"]
        };
        let nodes = nodes.as_object().context("missing query graph")?;
        let mut queue = VecDeque::new();
        for root in roots {
            let key = if use_actions {
                nodes
                    .iter()
                    .find(|(_, a)| a["label"] == *root)
                    .context("missing root action")?
                    .0
                    .as_str()
            } else {
                root.as_str()
            };
            queue.push_back((key, 0usize));
        }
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
                && self.attrs.iter().all(|(name, re)| {
                    if name == "name" {
                        return re.is_match(loader::name(label));
                    }
                    let value = &node["attrs"][name];
                    !value.is_null()
                        && match value {
                            J::String(v) => re.is_match(v),
                            J::Array(values) => re.is_match(&format!(
                                "[{}]",
                                values.iter().map(s).collect::<Vec<_>>().join(", ")
                            )),
                            _ => re.is_match(&value.to_string()),
                        }
                })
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

pub fn pattern(target: &str) -> bool {
    target.ends_with("/...")
        || target.ends_with(":all")
        || target.ends_with(":*")
        || target.ends_with(":all-targets")
}
