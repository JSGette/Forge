//! Expand suites before scheduling so overlapping patterns run each test once.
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
            "rust_test" | "sh_test" => {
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
                        if matches!(r.kind.as_str(), "rust_test" | "sh_test") && !manual(&r) {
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
            _ => bail!("{} is not a supported test or test_suite", rule.key),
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
    let mut tests = Tests::default();
    for target in std::iter::once(&cfg.target).chain(&cfg.more_targets) {
        if query::pattern(target) {
            for r in toolchains::expand(l, target, "*")? {
                if !manual(&r) && matches!(r.kind.as_str(), "sh_test" | "rust_test" | "test_suite")
                {
                    tests.add(l, r, &cfg.test_tags, &[])?;
                }
            }
        } else {
            let rule = resolve(l, target)?;
            tests.add(l, rule, &cfg.test_tags, &[])?;
        }
    }
    ensure!(
        !tests.selected.is_empty(),
        "no supported tests matched {}",
        cfg.target
    );
    Ok(tests.selected)
}
