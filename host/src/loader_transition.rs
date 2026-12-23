//! Evaluate single-output-configuration Starlark transitions on reachable rules.
//! Configured provider nodes retain the original label visible to Starlark.
use super::*;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) type Flags = Arc<BTreeMap<String, J>>;
const STAMP: &str = "//command_line_option:stamp";
const COVERAGE: &str = "//command_line_option:collect_code_coverage";
const RUNFILES: &str = "//command_line_option:enable_runfiles";
const LINKS: &str = "//command_line_option:build_runfile_links";
const EXTRA: &str = "//command_line_option:extra_toolchains";
const PLATFORMS: &str = "//command_line_option:platforms";

impl ContextData {
    pub(super) fn predicates(&self, attrs: &J) -> Option<BTreeSet<String>> {
        let Some(flags) = attrs["flag_values"].as_object().filter(|v| !v.is_empty()) else {
            return self.settings.predicates(attrs);
        };
        let mut ordinary = attrs.clone();
        ordinary.as_object_mut()?.remove("flag_values");
        let mut tests = self.settings.predicates(&ordinary)?;
        for (name, expected) in flags {
            let mut key = label(&self.pkg, name);
            if name.starts_with("//")
                && let Some((repo, _)) = bzlmod::external_path(&self.pkg)
            {
                key = format!("//_forge_external/{repo}/{}", name.trim_start_matches("//"));
            }
            let value = self.flags.get(&key)?;
            let expected = expected.as_str()?;
            let matched = match value {
                J::Bool(v) => matches!(
                    (v, expected),
                    (true, "1" | "True" | "true") | (false, "0" | "False" | "false")
                ),
                J::String(v) => v == expected,
                J::Array(v) => v.iter().any(|e| e == expected),
                J::Number(v) => v.to_string() == expected,
                _ => false,
            };
            if !matched {
                return None;
            }
            tests.insert(format!("flag:{key}={expected}"));
        }
        Some(tests)
    }
}

impl Loader {
    pub(super) fn transition_flags(&mut self, r: &Rule, spec: &J) -> Result<Flags> {
        if spec.is_null() {
            return Ok(self.active_flags.clone());
        }
        let origin = s(&spec["origin"]);
        let module = self
            .modules
            .iter()
            .find(|(k, _)| filename(k) == origin)
            .context("transition module")?
            .1
            .clone();
        let package = origin.rsplit_once('/').map_or("", |v| v.0);
        let imp = module.get_any_visibility(s(&spec["func"]))?.0;
        let apply = self.base.get("apply_transition")?;
        let inputs = strings(&spec["inputs"]);
        let outputs = strings(&spec["outputs"]);
        let mut settings = json!({});
        let mut declared = BTreeMap::new();
        let mut labels = vec![];
        let platform = self
            .resolution
            .target
            .as_deref()
            .unwrap_or("@local_config_platform//:host")
            .to_owned();
        let options = BTreeMap::from([
            (COVERAGE, json!(false)),
            (STAMP, json!(false)),
            (RUNFILES, json!("auto")),
            (LINKS, json!(true)),
            (EXTRA, json!(self.resolution.extra)),
        ]);
        for name in inputs.iter().chain(&outputs) {
            if let Some(value) = options.get(name.as_str()) {
                if inputs.contains(name) {
                    settings[name] = value.clone();
                }
                continue;
            }
            if name == PLATFORMS {
                if inputs.contains(name) {
                    settings[name] = json!([platform]);
                }
                continue;
            }
            ensure!(
                !name.starts_with("//command_line_option:"),
                "unsupported option {name}"
            );
            if declared.contains_key(name) {
                continue;
            }
            let key = self.resolution.remap(package, &label(package, name))?;
            self.package(&key)?;
            let setting = self
                .rules
                .get(&key)
                .or_else(|| self.templates.get(&key))
                .or_else(|| self.nodes.get(&key))
                .with_context(|| format!("unknown build setting {name}"))?;
            let (kind, default) = if setting.attrs["_forge_label_setting"] == true {
                let base = pkg(&key);
                let actual = self
                    .resolution
                    .remap(base, &label(base, s(&setting.attrs["actual"])))?;
                let canonical = if let Some((repo, local)) = bzlmod::external_path(pkg(&actual)) {
                    format!("@@{repo}//{local}:{}", super::name(&actual))
                } else {
                    actual
                };
                ("label".to_owned(), json!(canonical))
            } else {
                (
                    setting
                        .schema
                        .get("build_setting_default")
                        .with_context(|| format!("{name} is not a setting"))?
                        .clone(),
                    setting.attrs["build_setting_default"].clone(),
                )
            };
            if inputs.contains(name) {
                settings[name] = self.active_flags.get(&key).unwrap_or(&default).clone();
                if kind == "label" {
                    labels.push(name.clone());
                }
            }
            declared.insert(name.clone(), (key, kind, default));
        }
        let cx = ContextData {
            pkg: package.into(),
            path: origin.into(),
            platform: platform.clone(),
            ..Default::default()
        };
        let changed = Module::with_temp_heap(|m| -> Result<J> {
            let h = m.heap();
            let mut ev = Evaluator::new(&m);
            ev.extra = Some(&cx);
            ev.eval_function(
                h.access_owned_frozen_value(&apply),
                &[
                    h.access_owned_frozen_value(&imp),
                    h.alloc(settings),
                    h.alloc(labels),
                    h.alloc(&spec["outputs"]),
                    h.alloc(&r.attrs),
                    h.alloc(json!(r.schema)),
                ],
                &[],
            )
            .map_err(|e| anyhow!("{e}"))?
            .to_json_value()
        })?;
        let mut next = self.active_flags.clone();
        for output in outputs {
            let value = &changed[&output];
            if let Some(old) = options.get(output.as_str()) {
                ensure!(value == old, "changing {output} is unsupported");
                continue;
            }
            if output == PLATFORMS {
                ensure!(
                    value == &json!([platform]) || value == &platform,
                    "transition changes both platform and build settings"
                );
                continue;
            }
            let (key, kind, default) = declared
                .get(&output)
                .context("undeclared transition output")?;
            let valid = match kind.as_str() {
                "label" | "string" => value.is_string(),
                "bool" => value.is_boolean(),
                "int" => value.is_i64(),
                "string_list" => value.as_array().is_some_and(|a| a.iter().all(J::is_string)),
                _ => false,
            };
            ensure!(valid, "expected {kind} for {output}");
            if value == default {
                Arc::make_mut(&mut next).remove(key);
            } else {
                Arc::make_mut(&mut next).insert(key.clone(), value.clone());
            }
        }
        Ok(next)
    }
}
