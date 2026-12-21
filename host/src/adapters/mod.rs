//! Optional project integrations. Language rules and BUILD loading are independent.
use crate::*;
pub mod bazel;
pub mod datadog;

#[derive(Clone, Copy, serde::Serialize)]
pub struct Adapters {
    pub bazel: bool,
    pub datadog: bool,
}

impl Default for Adapters {
    fn default() -> Self {
        Self {
            bazel: true,
            datadog: true,
        }
    }
}

impl Adapters {
    pub fn parse(value: &str) -> Result<Self> {
        let mut enabled = Self {
            bazel: false,
            datadog: false,
        };
        if value == "none" {
            return Ok(enabled);
        }
        for name in value.split(',') {
            match name {
                "bazel" => enabled.bazel = true,
                "datadog" => enabled.datadog = true,
                _ => bail!("unknown adapter {name:?}, expected bazel, datadog or none"),
            }
        }
        Ok(enabled)
    }

    pub fn prepared(&self, src: &Path, events: &[J]) -> bool {
        (self.datadog && datadog::workspace(src)) || (self.bazel && bazel::workspace(events))
    }

    pub fn opaque(&self, file: &str) -> bool {
        (self.bazel && bazel::OPAQUE.split_whitespace().any(|f| f == file))
            || (self.datadog && datadog::OPAQUE.split_whitespace().any(|f| f == file))
    }
}
