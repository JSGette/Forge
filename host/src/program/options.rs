use super::*;

const SIZES: [&str; 4] = ["small", "medium", "large", "enormous"];
const CLASSES: [&str; 4] = ["short", "moderate", "long", "eternal"];
const SECONDS: [u32; 4] = [60, 300, 900, 3600];

#[derive(Default)]
pub struct Options {
    sizes: Vec<String>,
    classes: Vec<String>,
    langs: Vec<String>,
    seconds: Option<[u32; 4]>,
    shards: Option<u32>,
}

fn class(attrs: &J) -> Result<(&str, usize)> {
    let size = attrs["size"].as_str().unwrap_or("medium");
    let index = SIZES
        .iter()
        .position(|v| *v == size)
        .with_context(|| format!("unknown test size {size}"))?;
    let timeout = attrs["timeout"].as_str().unwrap_or(CLASSES[index]);
    let index = CLASSES
        .iter()
        .position(|v| *v == timeout)
        .with_context(|| format!("unknown test timeout {timeout}"))?;
    Ok((size, index))
}

fn matches(value: &str, list: &[String]) -> bool {
    let mut positive = false;
    let mut selected = false;
    for item in list {
        if let Some(excluded) = item.strip_prefix('-') {
            if excluded == value {
                return false;
            }
        } else {
            positive = true;
            selected |= item == value;
        }
    }
    !positive || selected
}

impl Options {
    pub fn filter(&mut self, name: &str, spec: &str) -> Result<()> {
        let (slot, allowed): (_, &[&str]) = match name {
            "--test_size_filters" => (&mut self.sizes, &SIZES),
            "--test_timeout_filters" => (&mut self.classes, &CLASSES),
            _ => (&mut self.langs, &[]),
        };
        slot.clear();
        for token in spec.split(',').filter(|v| !v.is_empty()) {
            let item = token.strip_prefix('-').unwrap_or(token);
            ensure!(
                !item.is_empty() && (allowed.is_empty() || allowed.contains(&item)),
                "invalid {name} item {token}"
            );
            slot.push(token.to_owned());
        }
        Ok(())
    }

    pub fn includes(&self, rule: &loader::Rule) -> Result<bool> {
        let (size, idx) = class(&rule.attrs)?;
        Ok(matches(size, &self.sizes)
            && matches(CLASSES[idx], &self.classes)
            && matches(rule.kind.trim_end_matches("_test"), &self.langs))
    }

    pub fn timeout(&mut self, spec: &str) -> Result<()> {
        let args: Vec<_> = spec.split(',').collect();
        ensure!(
            matches!(args.len(), 1 | 4),
            "--test_timeout expects one or four values"
        );
        let mut seconds = SECONDS;
        for (i, value) in seconds.iter_mut().enumerate() {
            let arg = args[i % args.len()];
            if arg != "-1" {
                *value = arg.parse().context("invalid test timeout")?;
                ensure!(*value > 0, "test timeout must be positive or -1");
            }
        }
        self.seconds = Some(seconds);
        Ok(())
    }

    pub fn sharding(&mut self, spec: &str) -> Result<()> {
        self.shards = match spec {
            "explicit" => None,
            "disabled" => Some(1),
            _ => {
                let n = spec
                    .strip_prefix("forced=")
                    .context("expected explicit, disabled or forced=N")?
                    .parse()?;
                ensure!(n > 0, "forced shard count must be positive");
                Some(n)
            }
        };
        Ok(())
    }

    pub(super) fn settings(&self, attrs: &J) -> Result<Settings> {
        let (size, idx) = class(attrs)?;
        let shards = match (self.shards, &attrs["shard_count"]) {
            (Some(n), _) => n,
            (_, J::Null) => 1,
            (_, v) => u32::try_from(v.as_i64().context("invalid shard_count")?)
                .context("invalid shard_count")?
                .max(1),
        };
        Ok(Settings {
            size: size.to_owned(),
            timeout: self.seconds.unwrap_or(SECONDS)[idx],
            shards,
        })
    }
}

#[derive(serde::Serialize)]
pub(super) struct Settings {
    pub size: String,
    pub timeout: u32,
    pub shards: u32,
}
