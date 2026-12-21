//! Expand command-line patterns and test suites in order before scheduling.
use super::*;
use loader::{Loader, Rule, label, pkg};

fn tags(rule: &Rule) -> Vec<String> {
    let mut tags = strings(&rule.attrs["tags"]);
    tags.push(rule.attrs["size"].as_str().unwrap_or("medium").to_owned());
    tags
}

fn matches(tags: &[String], filters: &[String], all: bool) -> bool {
    let mut positive = false;
    let mut matched = false;
    for filter in filters {
        if let Some(tag) = filter.strip_prefix('-') {
            if tags.iter().any(|t| t == tag) {
                return false;
            }
        } else {
            positive = true;
            let tag = filter.strip_prefix('+').unwrap_or(filter);
            if tags.iter().any(|t| t == tag) {
                matched = true;
            } else if all {
                return false;
            }
        }
    }
    !positive || matched
}

#[derive(Default)]
struct Tests {
    selected: IndexSet<String>,
    stack: HashSet<String>,
    expanded: HashSet<String>,
}
impl Tests {
    fn add(
        &mut self,
        l: &mut Loader,
        rule: Rule,
        filters: &[String],
        suite_tags: &[String],
    ) -> Result<()> {
        match rule.kind.as_str() {
            _ if rule.is_test() => {
                let t = tags(&rule);
                if matches(&t, filters, false) && matches(&t, suite_tags, true) {
                    self.selected.insert(rule.key);
                }
            }
            "test_suite" => {
                if self.expanded.contains(&rule.key) {
                    return Ok(());
                }
                ensure!(
                    self.stack.insert(rule.key.clone()),
                    "test_suite cycle through {}",
                    rule.key
                );
                let mut selected = strings(&rule.attrs["tags"]);
                selected.retain(|t| t != "manual");
                let p = pkg(&rule.key);
                let tests = strings(&rule.attrs["tests"]);
                if tests.is_empty() {
                    for r in toolchains::expand(l, &format!("//{p}:all"), "*")? {
                        if r.is_test() && !manual(&r) {
                            self.add(l, r, filters, &selected)?;
                        }
                    }
                } else {
                    for name in tests {
                        let key = l.resolution.remap(p, &label(p, &name))?;
                        let child = resolve(l, &key)?;
                        self.add(l, child, filters, &selected)?;
                    }
                }
                self.stack.remove(&rule.key);
                self.expanded.insert(rule.key);
            }
            _ => bail!(
                "test requires a rust_test, sh_test, Starlark test or test_suite, got {}",
                rule.key
            ),
        }
        Ok(())
    }
}
fn manual(rule: &Rule) -> bool {
    list(&rule.attrs["tags"]).iter().any(|tag| tag == "manual")
}
fn resolve(l: &mut Loader, key: &str) -> Result<Rule> {
    let key = l.unalias(key)?;
    l.rules
        .get(&key)
        .cloned()
        .with_context(|| format!("missing test {key}"))
}
pub fn expand(l: &mut Loader, cfg: &Config) -> Result<IndexSet<String>> {
    let mut selected = IndexSet::new();
    for spec in std::iter::once(&cfg.target).chain(&cfg.more_targets) {
        let (remove, raw) = spec
            .strip_prefix('-')
            .map_or((false, spec.as_str()), |s| (true, s));
        let matches = select(l, raw, cfg.test, remove, &cfg.test_tags)?;
        if remove {
            selected.retain(|k| !matches.contains(k));
        } else {
            selected.extend(matches);
        }
    }
    if cfg.test {
        let mut filtered = IndexSet::new();
        for key in selected {
            if cfg.test_options.includes(&l.rules[&key])? {
                filtered.insert(key);
            }
        }
        selected = filtered;
        ensure!(
            !selected.is_empty(),
            "no supported tests matched {}",
            cfg.target
        );
    } else {
        ensure!(
            !selected.is_empty(),
            "no build targets matched {}",
            cfg.target
        );
    }
    Ok(selected)
}
pub fn select(
    l: &mut Loader,
    raw: &str,
    testing: bool,
    remove: bool,
    tags: &[String],
) -> Result<IndexSet<String>> {
    let target = if query::pattern(raw) {
        raw.to_owned()
    } else {
        l.resolution.remap("", &label("", raw))?
    };
    let mut matches = Tests::default();
    if query::pattern(&target) {
        for rule in toolchains::expand(l, &target, "*")? {
            if manual(&rule) && !remove {
                continue;
            }
            match rule.kind.as_str() {
                _ if rule.kind == "test_suite" || rule.is_test() => {
                    // An explicit suite build keeps the suite as an aggregate
                    // root. A negative pattern must remove that root as well.
                    if remove && !testing && rule.kind == "test_suite" {
                        matches.selected.insert(rule.key.clone());
                    }
                    matches.add(l, rule, tags, &[])?;
                }
                // Metadata declarations have no output action.
                "config_setting"
                | "config_setting_group"
                | "constraint_setting"
                | "constraint_value"
                | "toolchain_type"
                | "toolchain"
                | "platform"
                | "package_group"
                | "environment"
                | "source" => {}
                _ if !testing => {
                    matches.selected.insert(rule.key);
                }
                _ => {}
            }
        }
    } else if testing {
        let rule = resolve(l, &target)?;
        matches.add(l, rule, tags, &[])?;
    } else {
        matches.selected.insert(target);
    }
    Ok(matches.selected)
}
