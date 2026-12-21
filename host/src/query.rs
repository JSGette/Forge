//! Evaluate expressions over loaded targets or analyzed actions.
use super::*;
use std::collections::VecDeque;
mod parse;
use parse::{Field, Op};

type Set = IndexSet<String>;

#[derive(Default)]
pub struct Query {
    pub command: String,
    pub output: String,
    inputs: Vec<(String, bool)>,
    ops: Vec<Op>,
}

impl Query {
    pub fn loaded(&self, l: &mut loader::Loader) -> Result<()> {
        l.preserve_output_labels = true;
        let edges = self.command == "cquery"
            || self.ops.iter().any(|op| {
                matches!(
                    op,
                    Op::Deps(1..) | Op::Reverse(_) | Op::Paths(_) | Op::Labels(_)
                )
            });
        // Expand suites before visit() moves declarations into the graph.
        let mut inputs = vec![];
        let mut shallow = Set::new();
        for (spec, tests) in &self.inputs {
            let keys = if *tests {
                targets::select(l, spec, true, false, &[])?
            } else if pattern(spec) {
                toolchains::expand(l, spec, "*")?
                    .into_iter()
                    .map(|r| r.key)
                    .collect()
            } else {
                Set::from([l.resolution.remap("", &loader::label("", spec))?])
            };
            if !edges && (*tests || pattern(spec)) {
                shallow.extend(keys.iter().cloned());
            }
            inputs.push(keys);
        }
        let mut nodes = json!({});
        for keys in &mut inputs {
            let mut resolved = Set::new();
            for key in keys.drain(..) {
                if shallow.contains(&key) {
                    let rule = l
                        .rules
                        .get(&key)
                        .or_else(|| l.nodes.get(&key))
                        .context("missing query rule")?;
                    nodes[&key] = json!({"kind":rule.kind,"attrs":rule.attrs,"edges":rule.edges});
                    resolved.insert(key);
                } else {
                    resolved.insert(l.visit(&key)?);
                }
            }
            *keys = resolved;
        }
        if self.inputs.len() == 1 && !pattern(&self.inputs[0].0) && !self.inputs[0].1 {
            analysis::inspect(l)?;
        }
        let bindings = if self.command == "cquery" {
            toolchains::bind(l)?
        } else {
            J::Null
        };
        for (key, rule) in &l.nodes {
            nodes[key] = json!({"kind":rule.kind,"attrs":rule.attrs,"edges":rule.edges});
        }
        self.evaluate(&nodes, &bindings, inputs, false)
    }

    pub fn analyzed(&self, graph: &J) -> Result<()> {
        ensure!(self.inputs.len() == 1, "analyzed query requires one root");
        let actions = self.command == "aquery" || graph["targets"].is_null();
        let nodes = if actions {
            &graph["actions"]
        } else {
            &graph["targets"]
        };
        let root = if actions {
            nodes
                .as_object()
                .context("missing actions")?
                .iter()
                .find(|(_, a)| a["label"] == graph["root"])
                .context("missing root action")?
                .0
                .clone()
        } else {
            s(&graph["root"]).to_owned()
        };
        self.evaluate(
            nodes,
            &graph["toolchains"],
            vec![Set::from([root])],
            actions,
        )
    }

    fn evaluate(&self, nodes: &J, bindings: &J, inputs: Vec<Set>, actions: bool) -> Result<()> {
        let mut stack: Vec<Set> = Vec::new();
        let mut inputs = inputs.into_iter();
        let mut edges = Edges::new();
        for (key, node) in nodes.as_object().context("missing query graph")? {
            let deps = if actions {
                node["deps"]
                    .as_object()
                    .into_iter()
                    .flat_map(|m| m.keys())
                    .cloned()
                    .collect()
            } else {
                node["edges"]
                    .as_object()
                    .into_iter()
                    .flat_map(|m| m.values())
                    .flat_map(strings)
                    .collect()
            };
            edges.insert(key.clone(), deps);
        }
        for op in &self.ops {
            match op {
                Op::Input => stack.push(inputs.next().context("missing query operand")?),
                Op::Set(n) => {
                    let set = stack.drain(stack.len() - n..).flatten().collect();
                    stack.push(set);
                }
                Op::Filter(field, re) => {
                    stack.last_mut().unwrap().retain(|key| {
                        let node = &nodes[key];
                        let label = node["label"].as_str().unwrap_or(key);
                        match field {
                            Field::Kind => re.is_match(s(&node["kind"])),
                            Field::Label => re.is_match(label),
                            Field::Attr(name) if name == "name" => re.is_match(loader::name(label)),
                            Field::Attr(name) => match &node["attrs"][name] {
                                J::Null => false,
                                J::String(v) => re.is_match(v),
                                J::Array(v) => re.is_match(&format!(
                                    "[{}]",
                                    v.iter().map(s).collect::<Vec<_>>().join(", ")
                                )),
                                v => re.is_match(&v.to_string()),
                            },
                        }
                    });
                }
                Op::Labels(attr) => {
                    ensure!(!actions, "labels requires a target graph");
                    let roots = stack.pop().unwrap();
                    stack.push(
                        roots
                            .iter()
                            .flat_map(|key| strings(&nodes[key]["edges"][attr]))
                            .collect(),
                    );
                }
                Op::Deps(depth) => {
                    let roots = stack.pop().unwrap();
                    stack.push(walk(&edges, roots, *depth, None));
                }
                _ => {
                    let right = stack.pop().unwrap();
                    let left = stack.last_mut().unwrap();
                    match op {
                        Op::Union => left.extend(right),
                        Op::Except => left.retain(|k| !right.contains(k)),
                        Op::Intersect => left.retain(|k| right.contains(k)),
                        Op::Paths(true) => {
                            *left = walk(&edges, std::mem::take(left), usize::MAX, Some(&right))
                        }
                        Op::Reverse(_) | Op::Paths(false) => {
                            let universe = walk(&edges, std::mem::take(left), usize::MAX, None);
                            let mut reverse = Edges::new();
                            for key in &universe {
                                for dep in edges
                                    .get(key)
                                    .with_context(|| format!("missing query node {key}"))?
                                {
                                    reverse.entry(dep.clone()).or_default().push(key.clone());
                                }
                            }
                            let roots =
                                right.into_iter().filter(|k| universe.contains(k)).collect();
                            let limit = if let Op::Reverse(n) = op {
                                *n
                            } else {
                                usize::MAX
                            };
                            *left = walk(&reverse, roots, limit, None);
                        }
                        _ => unreachable!(),
                    }
                }
            }
        }
        let mut keys = stack.pop().context("missing query result")?;
        if !matches!(self.ops.last(), Some(Op::Paths(true))) {
            keys.sort_by_cached_key(|k| nodes[k]["label"].as_str().unwrap_or(k).to_owned());
        }
        let mut rows = vec![];
        for key in keys {
            let mut row = nodes
                .get(&key)
                .with_context(|| format!("missing query node {key}"))?
                .clone();
            let label = row["label"].as_str().unwrap_or(&key).to_owned();
            row["label"] = json!(label);
            if self.command == "cquery" {
                row["toolchains"] = bindings[&label].clone();
            }
            rows.push(row);
        }
        if self.output == "json" || (self.command == "aquery" && self.output.is_empty()) {
            serde_json::to_writer_pretty(std::io::stdout().lock(), &rows)?;
            println!();
        } else {
            for node in rows {
                if self.output == "label_kind" {
                    print!("{} ", s(&node["kind"]))
                }
                println!("{}", s(&node["label"]));
            }
        }
        Ok(())
    }
}

type Edges = HashMap<String, Vec<String>>;

// Breadth-first traversal gives shortest depths across all starting nodes.
// With a destination set, return the first shortest path in traversal order.
fn walk(edges: &Edges, mut seen: Set, depth: usize, ends: Option<&Set>) -> Set {
    let mut queue: VecDeque<_> = seen.iter().cloned().map(|k| (k, 0usize)).collect();
    let mut parents = HashMap::new();
    while let Some((mut key, d)) = queue.pop_front() {
        if ends.is_some_and(|targets| targets.contains(&key)) {
            let mut path = vec![key.clone()];
            while let Some(prev) = parents.remove(&key) {
                key = prev;
                path.push(key.clone());
            }
            return path.into_iter().rev().collect();
        }
        if d < depth {
            for dep in edges.get(&key).into_iter().flatten() {
                if seen.insert(dep.clone()) {
                    if ends.is_some() {
                        parents.insert(dep.clone(), key.clone());
                    }
                    queue.push_back((dep.clone(), d + 1));
                }
            }
        }
    }
    if ends.is_some() { Set::new() } else { seen }
}

pub fn pattern(target: &str) -> bool {
    target.ends_with("/...")
        || target.ends_with(":all")
        || target.ends_with(":*")
        || target.ends_with(":all-targets")
}
