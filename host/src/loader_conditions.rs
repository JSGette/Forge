//! Resolve select conditions through package-relative aliases after declaration.
use super::*;

pub(super) fn host_key(label: &str) -> String {
    if label.starts_with("@@//") {
        return label[2..].to_owned();
    }
    if let Some(rest) = label
        .strip_prefix("@@platforms+//")
        .or_else(|| label.strip_prefix("@@platforms//"))
    {
        return format!("@platforms//{rest}");
    }
    label.to_owned()
}

// One evaluation resolves every alias in a package. Keep only the most
// recent configuration per package and discard unrelated declarations.
pub(super) struct ConfiguredAliases {
    flags: Flags,
    retry: Vec<String>,
    rules: HashMap<String, Rule>,
}

impl Loader {
    pub(super) fn configured_rule(&mut self, r: Rule, flags: Flags) -> Result<Rule> {
        let p = pkg(&r.key);
        if r.retry_conditions.is_empty()
            && (flags.is_empty() || r.kind == "source" || !self.conditional.contains(p))
        {
            return Ok(r);
        }
        if r.kind == "alias"
            && let Some(cache) = self.configured_aliases.get(p)
            && cache.flags == flags
            && cache.retry == r.retry_conditions
            && let Some(alias) = cache.rules.get(&r.key)
        {
            return Ok(alias.clone());
        }
        let path = self
            .packages
            .get(p)
            .context("missing configured package")?
            .clone();
        ensure!(
            self.loading.insert(r.key.clone()),
            "configuration cycle through {}",
            r.key
        );
        let result = self.evaluate_rules(&path, p, flags.clone(), &r.retry_conditions);
        self.loading.remove(&r.key);
        let rules = result?.1;
        if r.kind == "alias" {
            let aliases = rules
                .iter()
                .filter(|v| v.kind == "alias")
                .map(|v| (v.key.clone(), v.clone()))
                .collect();
            self.configured_aliases.insert(
                p.to_owned(),
                ConfiguredAliases {
                    flags,
                    retry: r.retry_conditions,
                    rules: aliases,
                },
            );
        }
        rules
            .into_iter()
            .find(|candidate| candidate.key == r.key)
            .with_context(|| format!("missing configured rule {}", r.key))
    }

    pub(super) fn condition_key(&self, p: &str, key: &str) -> Result<Option<String>> {
        let q = self.resolution.remap(p, &label(p, key));
        let Ok(q) = q else { return Ok(None) };
        if q.starts_with('@') {
            return Ok(None);
        }
        validate(&q)?;
        Ok(Some(q))
    }
    pub(crate) fn condition_rule(
        &mut self,
        local: &HashMap<String, Rule>,
        key: &str,
    ) -> Result<Option<Rule>> {
        if let Some(r) = local.get(key) {
            return Ok(Some(r.clone()));
        }
        let p = pkg(key);
        if !self.packages.contains_key(p) {
            for b in ["BUILD.bazel", "BUILD"] {
                let path = Path::new(p).join(b).display().to_string();
                self.watches.insert(path.clone());
                self.go_inputs.path(&self.path(&path))?;
                if self.path(&path).is_file() {
                    self.package(key)?;
                    break;
                }
            }
        }
        Ok(self
            .rules
            .get(key)
            .or_else(|| self.templates.get(key))
            .or_else(|| self.nodes.get(key))
            .cloned())
    }

    pub(crate) fn matches_setting(
        &mut self,
        from: &str,
        rule: Rule,
        constraints: Vec<String>,
    ) -> Result<bool> {
        let cx = ContextData {
            settings: self.resolution.settings.clone(),
            flags: self.node_flags.get(from).cloned().unwrap_or_default(),
            ..Default::default()
        };
        Ok(self
            .condition_tests(&cx, &HashMap::new(), rule, &constraints)?
            .is_some())
    }

    fn constraint_matches(
        &mut self,
        local: &HashMap<String, Rule>,
        key: &str,
        host: &[String],
    ) -> Result<bool> {
        if host.iter().any(|k| k == key) {
            return Ok(true);
        }
        if !key.starts_with("//") {
            return Ok(false);
        }
        let Some(value) = self.condition_rule(local, key)? else {
            return Ok(false);
        };
        let Some(setting) = value.attrs["constraint_setting"].as_str() else {
            return Ok(false);
        };
        let Some(id) = self.condition_key(pkg(key), setting)? else {
            return Ok(false);
        };
        let Some(decl) = self.condition_rule(local, &id)? else {
            return Ok(false);
        };
        let Some(default) = decl.attrs["default_constraint_value"].as_str() else {
            return Ok(false);
        };
        if self.condition_key(pkg(&id), default)?.as_deref() != Some(key) {
            return Ok(false);
        }
        for other in host.iter().filter(|k| k.starts_with("//")) {
            if let Some(v) = local
                .get(other)
                .or_else(|| self.rules.get(other))
                .or_else(|| self.nodes.get(other))
                && let Some(s) = v.attrs["constraint_setting"].as_str()
                && self.condition_key(pkg(other), s)?.as_ref() == Some(&id)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn condition_tests(
        &mut self,
        cx: &ContextData,
        local: &HashMap<String, Rule>,
        mut rule: Rule,
        host: &[String],
    ) -> Result<Option<BTreeSet<String>>> {
        let mut seen = HashSet::new();
        while rule.kind == "alias" {
            ensure!(
                seen.insert(rule.key.clone()),
                "condition alias cycle through {}",
                rule.key
            );
            if !rule.retry_conditions.is_empty()
                || (!cx.flags.is_empty() && !local.contains_key(&rule.key))
            {
                rule = self.configured_rule(rule, cx.flags.clone())?;
            }
            let Some(actual) = rule.attrs["actual"].as_str() else {
                return Ok(None);
            };
            let h = host_key(actual);
            if host.contains(&h) {
                return Ok(Some(BTreeSet::from([h])));
            }
            let Some(key) = self.condition_key(pkg(&rule.key), actual)? else {
                return Ok(None);
            };
            let Some(next) = self.condition_rule(local, &key)? else {
                return Ok(None);
            };
            rule = next;
        }
        if rule.kind == "constraint_value" {
            return Ok(self
                .constraint_matches(local, &rule.key, host)?
                .then(|| BTreeSet::from([rule.key])));
        }
        if rule.kind != "config_setting" {
            return Ok(None);
        }
        let constraints = strings(&rule.attrs["constraint_values"])
            .iter()
            .map(|k| toolchains::constraint_key(self, &rule.key, k))
            .collect::<Result<Vec<_>>>()?;
        for key in &constraints {
            if !self.constraint_matches(local, key, host)? {
                return Ok(None);
            }
        }
        let mut attrs = rule.attrs.clone();
        let mut flags = std::collections::BTreeMap::new();
        let mut expected = json!({});
        for (k, v) in rule.attrs["flag_values"].as_object().into_iter().flatten() {
            let Some(key) = self.condition_key(pkg(&rule.key), k)? else {
                return Ok(None);
            };
            let Some(value) = self.condition_flag(cx, local, &key, &mut HashSet::new())? else {
                return Ok(None);
            };
            expected[&key] = v.clone();
            flags.insert(key, value);
        }
        attrs["flag_values"] = expected;
        let context = ContextData {
            flags: flags.into(),
            settings: cx.settings.clone(),
            ..Default::default()
        };
        let Some(mut tests) = context.predicates(&attrs) else {
            return Ok(None);
        };
        tests.extend(constraints);
        Ok(Some(tests))
    }

    fn condition_flag(
        &mut self,
        cx: &ContextData,
        local: &HashMap<String, Rule>,
        key: &str,
        visiting: &mut HashSet<String>,
    ) -> Result<Option<J>> {
        ensure!(
            visiting.insert(key.to_owned()),
            "setting cycle through {key}"
        );
        let Some(r) = self.condition_rule(local, key)? else {
            return Ok(None);
        };
        let value = cx
            .flags
            .get(key)
            .unwrap_or(&r.attrs["build_setting_default"]);
        if value.is_null() {
            return Ok(None);
        }
        let Some((path, func)) = &r.implementation else {
            return Ok(Some(value.clone()));
        };
        let mut deps = json!({});
        for (field, kind) in &r.schema {
            if kind != "label" {
                continue;
            }
            let Some(target) = r.attrs[field].as_str() else {
                continue;
            };
            let Some(dep) = self.condition_key(pkg(key), target)? else {
                return Ok(None);
            };
            let Some(v) = self.condition_flag(cx, local, &dep, &mut visiting.clone())? else {
                return Ok(None);
            };
            deps[field] = v;
        }
        let m = self
            .modules
            .iter()
            .find(|(k, _)| filename(k) == *path)
            .context("setting module")?
            .1;
        let imp = m.get_any_visibility(func)?.0;
        let apply = self.base.get("setting_value")?;
        Module::with_temp_heap(|m| -> Result<Option<J>> {
            let h = m.heap();
            let mut ev = Evaluator::new(&m);
            ev.extra = Some(cx);
            let out = ev
                .eval_function(
                    h.access_owned_frozen_value(&apply),
                    &[
                        h.access_owned_frozen_value(&imp),
                        h.alloc(value),
                        h.alloc(&r.attrs),
                        h.alloc(&deps),
                        h.alloc(json!(r.schema)),
                        h.alloc(key),
                    ],
                    &[],
                )
                .map_err(|e| anyhow!("{key}: {e}"))?;
            Ok(Some(out.to_json_value()?))
        })
    }
}
