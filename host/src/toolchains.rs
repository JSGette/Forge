//! Resolve registered types together, on one execution platform per execution group.
use super::*;
use loader::{Loader, Rule, filename, label, pkg};
use std::collections::BTreeMap;

const HOST: &str = "@local_config_platform//:host";
const BPF: &str = "//bazel/toolchains/llvm_bpf:llvm_bpf_toolchain_type";
fn key(l: &Loader, from: &str, spec: &str) -> Result<String> {
    l.resolution.remap(pkg(from), &label(pkg(from), spec))
}
// Registration and request labels can point at the same toolchain type
// through different aliases. Keep the requested spelling for ctx.toolchains.
fn toolchain_type(l: &mut Loader, from: &str, ty: &str) -> Result<String> {
    let name = key(l, from, ty)?;
    if name.starts_with('@') || l.resolution.prepared {
        return Ok(name);
    }
    if l.condition_rule(&HashMap::new(), &name)?
        .is_some_and(|r| r.kind == "alias")
    {
        return l.unalias(&name);
    }
    Ok(name)
}
fn get(l: &mut Loader, label: &str) -> Result<Rule> {
    l.package(label)?;
    l.rules
        .get(label)
        .or_else(|| l.nodes.get(label))
        .cloned()
        .with_context(|| format!("no declaration for {label}"))
}
pub(crate) fn expand(l: &mut Loader, pattern: &str, kind: &str) -> Result<Vec<Rule>> {
    let recursive = pattern
        .rsplit_once(':')
        .filter(|(_, suffix)| matches!(*suffix, "all" | "*" | "all-targets"))
        .map_or(pattern, |(root, _)| root);
    if let Some(prefix) = recursive.strip_suffix("/...") {
        let suffix = if prefix.ends_with('/') {
            "/:all"
        } else {
            ":all"
        };
        let root = l.load_label("", &label("", &format!("{prefix}{suffix}")))?;
        let root = pkg(&root);
        ensure!(
            !root.split('/').any(|p| p == "..") && !root.starts_with('/'),
            "invalid recursive target pattern"
        );
        let mut found = BTreeSet::new();
        let base = l.path(root);
        let workspace = bzlmod::external_path(root)
            .map(|(repo, _)| l.path(&format!("_forge_external/{repo}/")))
            .unwrap_or_else(|| l.path(""));
        let ignore = workspace.join(".bazelignore");
        l.watches.insert(ignore.display().to_string());
        let ignored: Vec<_> = if ignore.try_exists()? {
            fs::read_to_string(ignore)?
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.starts_with('#'))
                .map(|s| workspace.join(s))
                .collect()
        } else {
            Vec::new()
        };
        for entry in walkdir::WalkDir::new(&base).into_iter().filter_entry(|e| {
            (e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'))
                && !ignored.iter().any(|dir| e.path().starts_with(dir))
        }) {
            let entry = entry?;
            if entry.file_type().is_dir() {
                l.watches.insert(entry.path().display().to_string());
                if loader::is_package_dir(entry.path(), &mut l.watches, &mut l.go_inputs)? {
                    let p = Path::new(root).join(entry.path().strip_prefix(&base)?);
                    found.insert(format!(
                        "//{}:all",
                        p.display().to_string().trim_end_matches('/')
                    ));
                }
            }
        }
        let mut rules = vec![];
        for p in found {
            rules.extend(expand(l, &p, kind)?)
        }
        return Ok(rules);
    }
    let k = l.load_label("", &label("", pattern))?;
    if !matches!(loader::name(&k), "all" | "*" | "all-targets") {
        let rule = get(l, &k)?;
        ensure!(rule.kind == kind, "{pattern} is not a {kind}");
        return Ok(vec![rule]);
    }
    l.package(&k)?;
    let mut rules: Vec<_> = l
        .rules
        .values()
        .chain(l.nodes.values())
        .filter(|v| pkg(&v.key) == pkg(&k) && (kind == "*" || v.kind == kind))
        .cloned()
        .collect();
    rules.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(rules)
}

type Constraints = BTreeMap<String, String>;

// Normalize the materialized @platforms module and its built-in fallback
// to the same spelling before comparing them to the host platform.
pub(crate) fn constraint_key(l: &Loader, from: &str, spec: &str) -> Result<String> {
    let mut label = key(l, from, spec)?;
    if let Some((repo, package)) = bzlmod::external_path(pkg(&label))
        && l.resolution
            .maps
            .get("")
            .and_then(|m| m.get("platforms"))
            .is_some_and(|p| p == repo)
    {
        label = format!("@platforms//{package}:{}", loader::name(&label));
    }
    Ok(match label.as_str() {
        "@platforms//cpu:arm64" => "@platforms//cpu:aarch64".into(),
        "@platforms//os:macos" => "@platforms//os:osx".into(),
        _ => label,
    })
}

fn platform(l: &mut Loader, id: &str, seen: &mut HashSet<String>) -> Result<Constraints> {
    if id == HOST {
        return Ok(Constraints::from([
            ("@platforms//cpu".into(), platform::CPU.into()),
            ("@platforms//os".into(), platform::OS.into()),
        ]));
    }
    ensure!(seen.insert(id.to_owned()), "platform cycle at {id}");
    let rule = get(l, id)?;
    ensure!(rule.kind == "platform", "{id} is not a platform");
    let parents = strings(&rule.attrs["parents"]);
    ensure!(parents.len() <= 1, "multiple parents of platform {id}");
    let mut values = if let Some(p) = parents.first() {
        platform(l, &key(l, id, p)?, seen)?
    } else {
        Constraints::new()
    };
    let mut own = HashSet::new();
    for spec in strings(&rule.attrs["constraint_values"]) {
        let k = constraint_key(l, id, &spec)?;
        let setting = if k.starts_with("@platforms//") {
            k.split(':').next().unwrap().into()
        } else {
            let value = get(l, &k)?;
            key(
                l,
                &k,
                value.attrs["constraint_setting"]
                    .as_str()
                    .context("missing constraint_setting")?,
            )?
        };
        ensure!(
            own.insert(setting.clone()),
            "conflicting constraints on {id}"
        );
        values.insert(setting, k);
    }
    Ok(values)
}
fn matches(l: &mut Loader, r: &Rule, field: &str, values: &Constraints) -> Result<bool> {
    for v in strings(&r.attrs[field]) {
        let mut k = constraint_key(l, &r.key, &v)?;
        let mut seen = HashSet::new();
        while k.starts_with("//") && !values.values().any(|x| x == &k) {
            ensure!(seen.insert(k.clone()), "constraint alias cycle through {k}");
            let value = get(l, &k)?;
            if value.kind != "alias" {
                break;
            }
            k = constraint_key(l, &k, s(&value.attrs["actual"]))?;
        }
        if !values.values().any(|x| x == &k) {
            return Ok(false);
        }
    }
    Ok(true)
}
// Registrations belong to one loaded workspace. Expand each pattern only
// when reached, preserving declaration order and lazy repository loading.
// Compatibility and target_settings still depend on the requesting rule.
#[derive(Default)]
struct SelectionCache {
    selections: HashMap<Vec<u8>, J>,
    registrations: Registrations,
    settings: HashMap<Vec<u8>, bool>,
}

#[derive(Default)]
struct Registrations(HashMap<String, Vec<(String, Rule)>>);

impl Registrations {
    fn expand(&mut self, l: &mut Loader, pattern: &str) -> Result<&[(String, Rule)]> {
        if !self.0.contains_key(pattern) {
            let mut rules = Vec::new();
            for rule in expand(l, pattern, "toolchain")? {
                let ty = toolchain_type(l, &rule.key, s(&rule.attrs["toolchain_type"]))?;
                rules.push((ty, rule));
            }
            self.0.insert(pattern.to_owned(), rules);
        }
        Ok(&self.0[pattern])
    }
}

fn select(l: &mut Loader, from: &str, types: &[String]) -> Result<J> {
    select_group(
        l,
        from,
        None,
        types,
        &[],
        &[],
        &mut SelectionCache::default(),
    )
}

fn select_group(
    l: &mut Loader,
    from: &str,
    aspect_owner: Option<&str>,
    types: &[String],
    optional: &[String],
    required: &[String],
    cache: &mut SelectionCache,
) -> Result<J> {
    let target = l
        .nodes
        .get(from)
        .and_then(|r| r.attrs["_forge_platform"].as_str())
        .map(str::to_owned)
        .or_else(|| l.resolution.target.clone())
        .unwrap_or_else(|| HOST.into());
    // Type and constraint labels use the repository mapping in scope
    // when rule() was called, even if a different package instantiates it.
    let declaration = aspect_owner
        .or_else(|| {
            l.nodes
                .get(from)
                .and_then(|r| r.attrs["_forge_toolchain_owner"].as_str())
        })
        .map(|s| l.resolution.remap("", s))
        .transpose()?;
    let owner = declaration.as_deref().unwrap_or(from);
    // A package can instantiate hundreds of rules with identical toolchain
    // requirements. Cache the selection within this graph only. Provider edges
    // are still bound for each consumer below.
    let cache_key = serde_json::to_vec(&(
        pkg(owner),
        &target,
        types,
        optional,
        required,
        l.flags_for(from),
    ))?;
    if let Some(selected) = cache.selections.get(&cache_key) {
        return Ok(selected.clone());
    }
    let t = if target == HOST {
        target.clone()
    } else {
        key(l, "", &target)?
    };
    let constraints = platform(l, &t, &mut HashSet::new())?;
    let mut executions = vec![];
    for pattern in l.resolution.platforms.clone() {
        executions.extend(expand(l, &pattern, "platform")?.into_iter().map(|r| r.key))
    }
    executions.push(HOST.into());
    let requested = types
        .iter()
        .map(|ty| Ok((ty, toolchain_type(l, owner, ty)?)))
        .collect::<Result<Vec<_>>>()?;
    let registrations = l.resolution.registrations.clone();
    // Try registrations in order. A later registration cannot change an
    // already complete selection, and may refer to a deferred repository.
    let mut expanded = Vec::new();
    let required = required
        .iter()
        .map(|spec| constraint_key(l, owner, spec))
        .collect::<Result<Vec<_>>>()?;
    for execution in executions {
        let exec = platform(l, &execution, &mut HashSet::new())?;
        if !required.iter().all(|k| exec.values().any(|v| v == k)) {
            continue;
        }
        let mut chosen = json!({});
        for (index, pattern) in registrations.iter().enumerate() {
            if requested
                .iter()
                .all(|(ty, _)| chosen.get(ty.as_str()).is_some())
            {
                break;
            }
            if index == expanded.len() {
                let mut candidates = vec![];
                if !l.resolution.prepared
                    || pattern.starts_with("//bazel/toolchains/llvm_bpf:")
                    || l.resolution.extra.contains(pattern)
                {
                    for (ty, rule) in cache.registrations.expand(l, pattern)? {
                        if !requested.iter().any(|(_, k)| k == ty)
                            || !matches(l, rule, "target_compatible_with", &constraints)?
                        {
                            continue;
                        }
                        let mut compatible = true;
                        for setting in strings(&rule.attrs["target_settings"]) {
                            let setting = key(l, &rule.key, &setting)?;
                            // A setting alias can force reevaluation of its entire
                            // package. Its result depends on the configured flags
                            // and target constraints, not the requesting package.
                            let condition =
                                serde_json::to_vec(&(&setting, l.flags_for(from), &constraints))?;
                            compatible = match cache.settings.entry(condition) {
                                std::collections::hash_map::Entry::Occupied(value) => *value.get(),
                                std::collections::hash_map::Entry::Vacant(slot) => {
                                    let config = get(l, &setting)?;
                                    ensure!(
                                        matches!(config.kind.as_str(), "config_setting" | "alias"),
                                        "unsupported target setting {setting}"
                                    );
                                    *slot.insert(l.matches_setting(
                                        from,
                                        config,
                                        constraints.values().cloned().collect(),
                                    )?)
                                }
                            };
                            if !compatible {
                                break;
                            }
                        }
                        if compatible {
                            candidates.push((ty.clone(), rule.clone()));
                        }
                    }
                }
                expanded.push(candidates);
            }
            for (candidate, rule) in &expanded[index] {
                for (ty, id) in &requested {
                    if candidate != id
                        || chosen.get(ty.as_str()).is_some()
                        || !matches(l, rule, "exec_compatible_with", &exec)?
                    {
                        continue;
                    }
                    let p = pkg(&rule.key);
                    let implementation = l.load_label(
                        p,
                        &label(
                            p,
                            rule.attrs["toolchain"]
                                .as_str()
                                .context("missing toolchain")?,
                        ),
                    )?;
                    chosen[ty.as_str()] =
                        json!({"registration":rule.key,"implementation":implementation});
                }
            }
        }
        for ty in optional {
            if chosen[ty].is_null() {
                chosen[ty] = J::Null;
            }
        }
        if types.iter().all(|ty| chosen.get(ty).is_some()) {
            telemetry::info("toolchains", &format!("{execution} {chosen}"));
            let mut canonical = BTreeMap::new();
            for (ty, id) in &requested {
                let name = match bzlmod::external_path(pkg(id)) {
                    Some((repo, package)) => format!("@@{repo}//{package}:{}", loader::name(id)),
                    None => id.clone(),
                };
                if let Some((repo, package)) = bzlmod::external_path(pkg(id))
                    && bzlmod::external_path(pkg(owner)).is_some_and(|(own, _)| own == repo)
                {
                    let local = format!("//{package}:{}", loader::name(id));
                    if !types.contains(&local) {
                        canonical.insert(local, ty.as_str());
                    }
                }
                canonical.insert(name, ty.as_str());
            }
            let result = json!({"execution_platform":execution,"target_platform":target,"types":chosen,"canonical_types":canonical});
            cache.selections.insert(cache_key, result.clone());
            return Ok(result);
        }
    }
    bail!("no compatible toolchains for {types:?} on {target} (required by {from})")
}
// Implementation rules run during ordinary analysis, after their tools and
// runtime dependencies. Keep provider objects on the same heap as consumers.
fn bind_providers(
    l: &mut Loader,
    selected: &mut J,
    dependencies: &mut BTreeSet<String>,
) -> Result<()> {
    for info in selected["types"]
        .as_object_mut()
        .context("missing toolchain selection")?
        .values_mut()
    {
        if info.is_null() {
            continue;
        }
        let implementation = s(&info["implementation"]);
        let key = l
            .visit(implementation)
            .with_context(|| format!("toolchain {implementation}"))?;
        let mut resolved = key.as_str();
        let mut aliases = HashSet::new();
        while let Some(node) = l.nodes.get(resolved).filter(|n| n.kind == "alias") {
            ensure!(
                aliases.insert(resolved),
                "toolchain alias cycle through {resolved}"
            );
            resolved = node
                .edge("actual")
                .first()
                .context("missing toolchain alias target")?;
        }
        ensure!(
            l.nodes
                .get(resolved)
                .is_some_and(|node| node.implementation.is_some()),
            "toolchain implementation must be a Starlark rule: {resolved}"
        );
        info["provider_target"] = json!(resolved);
        dependencies.insert(key);
    }
    Ok(())
}

pub fn bind(l: &mut Loader) -> Result<J> {
    let mut result = json!({});
    let mut selections = SelectionCache::default();
    // Visiting an implementation can append targets with their own requests.
    let mut index = 0;
    while let Some((_, n)) = l.nodes.get_index(index) {
        index += 1;
        let mut aspect_groups = Vec::new();
        for (field, specs) in n.attrs["_forge_aspects"].as_object().into_iter().flatten() {
            for (index, spec) in list(specs).iter().enumerate() {
                if spec["requirements"].is_object() {
                    aspect_groups.push((
                        field.clone(),
                        index.to_string(),
                        spec["requirements"].clone(),
                    ));
                }
            }
        }
        if n.implementation.is_none()
            || (aspect_groups.is_empty()
                && list(&n.attrs["toolchains"]).is_empty()
                && !n.attrs["_forge_exec_groups"].is_object())
        {
            continue;
        }
        let from = n.key.clone();
        let types = strings(&n.attrs["toolchains"]);
        let optional = strings(&n.attrs["_forge_optional_toolchains"]);
        let groups = n.attrs["_forge_exec_groups"].clone();
        let mut selected = select_group(l, &from, None, &types, &optional, &[], &mut selections)?;
        let mut dependencies = BTreeSet::new();
        bind_providers(l, &mut selected, &mut dependencies)?;
        for (name, spec) in groups.as_object().into_iter().flatten() {
            let mut group = select_group(
                l,
                &from,
                None,
                &strings(&spec["types"]),
                &strings(&spec["optional"]),
                &strings(&spec["constraints"]),
                &mut selections,
            )
            .with_context(|| format!("execution group {name} of {from}"))?;
            bind_providers(l, &mut group, &mut dependencies)?;
            selected["exec_groups"][name] = group;
        }
        // An aspect requests its own toolchains. These must not leak into
        // the rule's ctx.toolchains or change propagation via ctx.rule.
        for (field, index, spec) in aspect_groups {
            let mut group = select_group(
                l,
                &from,
                spec["owner"].as_str(),
                &strings(&spec["types"]),
                &strings(&spec["optional"]),
                &[],
                &mut selections,
            )
            .with_context(|| format!("aspect on {from}.{field}"))?;
            bind_providers(l, &mut group, &mut dependencies)?;
            selected["aspects"][&field][&index] = group;
        }
        if !dependencies.is_empty() {
            let edges = &mut l.nodes.get_mut(&from).unwrap().edges;
            ensure!(
                !edges.contains_key("$toolchains"),
                "reserved toolchain edge on {from}"
            );
            edges.insert("$toolchains".into(), dependencies.into_iter().collect());
        }
        result[&from] = selected;
    }
    // A rule can query platform constraints without requesting toolchains.
    if l.nodes.values().any(|r| r.kind == "constraint_value") {
        let mut platforms = BTreeMap::new();
        let requests: Vec<_> = l
            .nodes
            .values()
            .filter(|n| n.implementation.is_some())
            .map(|n| {
                (
                    n.key.clone(),
                    n.attrs["_forge_platform"]
                        .as_str()
                        .or(l.resolution.target.as_deref())
                        .unwrap_or(HOST)
                        .to_owned(),
                )
            })
            .collect();
        for (from, target) in requests {
            if !platforms.contains_key(&target) {
                let t = if target == HOST {
                    target.clone()
                } else {
                    key(l, "", &target)?
                };
                let constraints = platform(l, &t, &mut HashSet::new())?;
                let labels = constraints
                    .values()
                    // Match str(ConstraintValueInfo.label), including @@repo labels.
                    .map(|k| key(l, "", k).map(|id| bzlmod::label::TagLabel::from_target(&id).0))
                    .collect::<Result<Vec<_>>>()?;
                platforms.insert(target.clone(), labels);
            }
            result[&from]["target_constraints"] = json!(platforms[&target]);
        }
    }
    Ok(result)
}
pub fn describe(cfg: &Config) -> Result<J> {
    if cfg.resolved.rust.is_some() {
        let data = &cfg.resolved.data;
        return Ok(
            json!({"registrations":cfg.resolved.registrations,"rust":data["rust"],"rustc":data["rustc"]}),
        );
    }
    let mut l = Loader::new(&cfg.src)?;
    l.resolution = cfg.resolved.clone();
    if l.resolution.prepared && datadog::active(cfg) {
        return select(&mut l, "", &[BPF.into()]);
    }
    if l.resolution.prepared {
        return Ok(json!({"registrations":l.resolution.registrations}));
    }
    let mut types = BTreeSet::new();
    for pattern in l.resolution.registrations.clone() {
        for r in expand(&mut l, &pattern, "toolchain")? {
            types.insert(key(&l, &r.key, s(&r.attrs["toolchain_type"]))?);
        }
    }
    let mut out = json!({});
    for ty in types {
        out[&ty] = select(&mut l, "", std::slice::from_ref(&ty))?
    }
    Ok(out)
}

#[path = "adapters/datadog/toolchains.rs"]
mod agent;
pub use agent::go;
