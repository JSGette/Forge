use super::*;
use std::cmp::Ordering;

fn compare(a: &str, b: &str) -> Ordering {
    fn parts(s: &str) -> (&str, Option<&str>) {
        let s = s.split('+').next().unwrap();
        s.split_once('-').map_or((s, None), |(a, b)| (a, Some(b)))
    }
    fn sequence(a: &str, b: &str) -> Ordering {
        fn id(s: &str) -> (bool, usize, &str) {
            if s.bytes().all(|c| c.is_ascii_digit()) {
                let v = s.trim_start_matches('0');
                (false, v.len(), v)
            } else {
                (true, 0, s)
            }
        }
        a.split('.').map(id).cmp(b.split('.').map(id))
    }
    let ((x, y), (u, v)) = (parts(a), parts(b));
    sequence(x, u).then_with(|| match (y, v) {
        (Some(p), Some(q)) => sequence(p, q),
        _ => y.is_none().cmp(&v.is_none()),
    })
}
fn declaration(events: &[J]) -> J {
    events
        .iter()
        .find(|e| e["op"] == "module")
        .map(|x| x["attrs"].clone())
        .unwrap_or(json!({}))
}
fn level(events: &[J]) -> i64 {
    declaration(events)["compatibility_level"]
        .as_i64()
        .unwrap_or(0)
}
type Id = (String, String);
struct Node {
    events: Vec<J>,
    root: Option<PathBuf>,
    registry: String,
    base: String,
}
fn bind(map: &mut BTreeMap<String, String>, name: &str, dest: String) -> Result<()> {
    valid_name(name)?;
    ensure!(
        map.insert(name.into(), dest).is_none(),
        "duplicate repository name @{name}"
    );
    Ok(())
}
pub fn select(
    cfg: &Config,
    events: &[J],
    locked: &J,
    inputs: &mut BTreeMap<PathBuf, String>,
    r: &mut Resolution,
) -> Result<J> {
    let mut overrides = BTreeMap::new();
    for e in events.iter().filter(|e| s(&e["op"]).ends_with("_override")) {
        let name = s(&e["attrs"]["module_name"]);
        valid_name(name)?;
        ensure!(
            overrides.insert(name.to_owned(), e.clone()).is_none(),
            "duplicate override for {name}"
        );
    }
    for (name, p) in &cfg.modules.overrides {
        overrides.insert(
            name.clone(),
            json!({"op":"local_path_override","attrs":{"path":p}}),
        );
    }
    let registry = registry::Registry { cfg, lock: locked };
    let root_decl = declaration(events);
    let main = s(&root_decl["name"]);
    let root = (main.to_owned(), s(&root_decl["version"]).to_owned());
    let mut nodes = BTreeMap::from([(
        root.clone(),
        Node {
            events: events.to_owned(),
            root: None,
            registry: String::new(),
            base: String::new(),
        },
    )]);
    let discover = cfg.modules.native_agent
        || !r.prepared
        || !cfg.modules.registry.is_empty()
        || cfg.modules.command.as_deref() == Some("graph")
        || cfg.modules.lock == "error";
    let mut queue = VecDeque::from([root.clone()]);
    // Bazel injects a built-in module independently of the workspace.
    let builtin = if discover
        && (main == "bazel" && cfg.src.join("src/MODULE.tools").is_file()
            || cfg.src.join("deps/go.MODULE.bazel").is_file()
                && fs::read_to_string(cfg.src.join(".bazelversion"))
                    .unwrap_or_default()
                    .trim()
                    == "9.4.0")
    {
        let key = ("bazel_tools".to_owned(), String::new());
        let version = fs::read_to_string(cfg.src.join(".bazelversion")).unwrap_or_default();
        let events = if matches!(version.trim(), "9.3.3" | "9.4.0") {
            let builtin = include_str!("bootstrap_9_3_3.star");
            inputs.insert(
                format!("bazel_tools/{}/MODULE.bazel", version.trim()).into(),
                sha(builtin),
            );
            eval("bazel_tools", builtin.into())?
        } else {
            active(
                read_module(
                    &cfg.src,
                    Path::new("src/MODULE.tools"),
                    inputs,
                    &mut HashSet::new(),
                )?,
                true,
            )
        };
        nodes.insert(
            key.clone(),
            Node {
                events,
                root: None,
                registry: String::new(),
                base: String::new(),
            },
        );
        queue.push_back(key.clone());
        Some(key)
    } else {
        None
    };
    let mut weak = BTreeMap::<String, Vec<J>>::new();
    let mut strong = HashSet::new();
    let mut edges = BTreeMap::<Id, Vec<(J, Id)>>::new();
    let mut highest = BTreeMap::<String, String>::new();
    while let Some(owner) = queue.pop_front() {
        let mut deps: VecDeque<_> = nodes[&owner]
            .events
            .iter()
            .filter(|e| e["op"] == "bazel_dep")
            .map(|e| e["attrs"].clone())
            .collect();
        while let Some(mut a) = deps.pop_front() {
            let name = s(&a["name"]).to_owned();
            valid_name(&name)?;
            let over = overrides.get(&name).cloned().unwrap_or_default();
            let o = &over["attrs"];
            let mut v = s(&a["version"]).to_owned();
            match s(&over["op"]) {
                "local_path_override" | "archive_override" | "git_override" => v.clear(),
                "single_version_override" if !s(&o["version"]).is_empty() => {
                    v = s(&o["version"]).into()
                }
                _ => {}
            }
            if !v.is_empty() {
                valid_name(&v)?
            }
            let id = if name == main {
                root.clone()
            } else {
                (name.clone(), v.clone())
            };
            // A nodep (repo_name=None) only affects selection if a strong
            // dependency reaches this module, regardless of traversal order.
            if a["revisit"] != true {
                edges
                    .entry(owner.clone())
                    .or_default()
                    .push((a.clone(), id.clone()));
            }
            if !discover || nodes.contains_key(&id) {
                continue;
            }
            if a.get("repo_name") == Some(&J::Null) && !strong.contains(&name) {
                a["revisit"] = json!(true);
                weak.entry(name).or_default().push(a);
                continue;
            }
            if strong.insert(name.clone()) {
                deps.extend(weak.remove(&name).unwrap_or_default())
            }
            let mut node = Node {
                events: vec![],
                root: None,
                registry: String::new(),
                base: String::new(),
            };
            match s(&over["op"]) {
                "local_path_override" => {
                    node.root = Some(
                        cfg.src
                            .join(s(&o["path"]))
                            .canonicalize()
                            .with_context(|| format!("override {name}"))?,
                    )
                }
                "archive_override" => node.root = Some(registry.archive(o, "", inputs)?),
                "git_override" => node.root = Some(registry.git(o, inputs)?),
                _ => {
                    ensure!(!v.is_empty(), "no version or override for {name}");

                    let mut urls = cfg.modules.registry.clone();
                    if !s(&o["registry"]).is_empty() {
                        urls = vec![s(&o["registry"]).into()]
                    }
                    if urls.is_empty() {
                        urls.push("https://bcr.bazel.build".into())
                    }
                    let mut errors = vec![];
                    for reg in urls {
                        let reg = reg.trim_end_matches('/');
                        let base = format!("{reg}/modules/{name}/{v}");
                        let path = format!("{base}/MODULE.bazel");
                        match registry.metadata(&path, inputs) {
                            Ok(source) => {
                                let source = registry.patch_module(source, o, inputs)?;
                                node.events = active(eval(&path, source)?, true);
                                node.registry = reg.to_owned();
                                node.base = base;
                                break;
                            }
                            Err(e) => errors.push(e.to_string()),
                        }
                    }
                    ensure!(
                        !node.base.is_empty(),
                        "cannot resolve {name}@{v}: {}",
                        errors.join(", ")
                    );
                }
            }
            if let Some(dir) = &node.root {
                node.events = active(
                    read_module(dir, Path::new("MODULE.bazel"), inputs, &mut HashSet::new())?,
                    true,
                );
            }
            let decl = declaration(&node.events);
            ensure!(decl["name"] == name, "module name mismatch for {name}@{v}");
            ensure!(
                v.is_empty() || decl["version"] == v,
                "module version mismatch for {name}@{v}"
            );
            let best = highest.entry(name).or_insert(v.clone());
            if compare(best, &v).is_lt() {
                *best = v
            }
            queue.push_back(id.clone());
            nodes.insert(id, node);
        }
    }
    let mut graph = json!({});
    let mut live = IndexMap::new();
    let mut todo = VecDeque::from([(root.clone(), String::new())]);
    if let Some(key) = builtin {
        todo.push_back((key, "bazel_tools".into()))
    }
    while let Some((id, canonical)) = todo.pop_front() {
        if live.contains_key(&canonical) {
            continue;
        }
        let node = &nodes[&id];
        let decl = declaration(&node.events);
        let own = decl["repo_name"].as_str().unwrap_or(&id.0);
        let mut map = BTreeMap::new();
        if !own.is_empty() {
            bind(&mut map, own, canonical.clone())?
        }
        if id != root && !r.prepared && canonical != "bazel_tools" {
            if let Some(dir) = &node.root {
                r.roots.insert(canonical.clone(), dir.clone());
            } else if cfg.modules.command.as_deref() != Some("graph")
                && !cfg.modules.repos.iter().any(|(name, _)| {
                    name == &canonical
                        || r.maps.get("").and_then(|m| m.get(name)) == Some(&canonical)
                })
            {
                r.roots.insert(
                    canonical.clone(),
                    registry
                        .source(
                            &node.base,
                            &node.registry,
                            overrides
                                .get(&id.0)
                                .map(|d| &d["attrs"])
                                .unwrap_or(&J::Null),
                            inputs,
                        )
                        .with_context(|| format!("resolving {canonical} from {}", node.base))?,
                );
            }
        }
        for (dep, requested) in edges.get(&id).into_iter().flatten() {
            let name = &requested.0;
            let mut key = format!("{name}+");
            if name == main {
                key.clear()
            } else if discover {
                if !nodes.contains_key(requested) {
                    continue;
                }
                let mut version = highest[name].clone();
                if let Some(over) = overrides.get(name)
                    && over["op"] == "multiple_version_override"
                {
                    version = strings(&over["attrs"]["versions"])
                        .into_iter()
                        .filter(|v| {
                            !compare(v, &requested.1).is_lt()
                                && nodes.contains_key(&(name.clone(), v.clone()))
                        })
                        .min_by(|a, b| compare(a, b))
                        .with_context(|| {
                            format!("no allowed version for {name}@{}", requested.1)
                        })?;
                    key += &version;
                }
                let selected = (name.clone(), version);
                todo.push_back((selected, key.clone()));
            }
            if dep.get("repo_name") != Some(&J::Null) {
                bind(&mut map, dep["repo_name"].as_str().unwrap_or(name), key)?
            }
        }
        if !map.is_empty() {
            r.maps.insert(canonical.clone(), map.into());
        }
        graph[if canonical.is_empty() {
            "_main"
        } else {
            &canonical
        }] = json!({"name":id.0,"version":decl["version"],"compatibility_level":level(&node.events),"registry":node.registry});
        live.insert(canonical, node.events.clone());
    }
    // Module extensions can themselves be loaded from an overridden repository.
    for (name, path) in &cfg.modules.repos {
        if let Some(repo) = r.maps.get("").and_then(|map| map.get(name)) {
            r.roots.insert(repo.clone(), path.clone());
        }
    }
    extension::evaluate(&registry, &live, inputs, r)?;
    for (owner, ev) in &live {
        for event in ev {
            let dest = match s(&event["op"]) {
                "register_execution_platforms" => &mut r.platforms,
                "register_toolchains" => &mut r.registrations,
                _ => continue,
            };
            for label in strings(&event["args"]) {
                let qualified = if owner.is_empty() {
                    label
                } else if label.starts_with("//") {
                    format!("@@{owner}{label}")
                } else if let Some((alias, path)) =
                    label.strip_prefix('@').and_then(|l| l.split_once("//"))
                {
                    let repo = r.maps[owner]
                        .get(alias)
                        .with_context(|| format!("unknown repository @{alias}"))?;
                    format!("@@{repo}//{path}")
                } else {
                    bail!("invalid registration {label}")
                };
                dest.push(qualified);
            }
        }
    }
    Ok(graph)
}
