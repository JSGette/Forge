//! Module tags can inspect labels before passing them to a repository rule.
//! At the repository boundary serialize the canonical spelling as a string.
use allocative::Allocative;
use starlark::any::ProvidesStaticType;
use starlark::collections::StarlarkHasher;
use starlark::values::{
    Heap, StarlarkPagablePanic, StarlarkValue, Value, ValueLike, starlark_value,
};
use std::hash::Hash;

#[derive(Debug, ProvidesStaticType, Allocative, StarlarkPagablePanic, serde::Serialize)]
#[serde(transparent)]
pub(super) struct TagLabel(pub String);

impl std::fmt::Display for TagLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[starlark_value(type = "Label")]
impl<'v> StarlarkValue<'v> for TagLabel {
    fn write_hash(&self, hasher: &mut StarlarkHasher) -> starlark::Result<()> {
        self.0.hash(hasher);
        Ok(())
    }
    fn equals(&self, other: Value<'v>) -> starlark::Result<bool> {
        Ok(other
            .downcast_ref::<Self>()
            .is_some_and(|label| self.0 == label.0))
    }
    fn get_attr(&self, name: &str, heap: Heap<'v>) -> Option<Value<'v>> {
        let (owner, path) = self.0.split_once("//").unwrap_or(("", self.0.as_str()));
        let (package, target) = path
            .split_once(':')
            .unwrap_or((path, path.rsplit('/').next()?));
        Some(heap.alloc(match name {
            "name" => target,
            "package" => package,
            "repo_name" | "workspace_name" => owner.trim_start_matches('@'),
            _ => return None,
        }))
    }
    fn dir_attr(&self) -> Vec<String> {
        ["name", "package", "repo_name", "workspace_name"]
            .map(str::to_owned)
            .into()
    }
}
