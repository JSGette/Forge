//! Labels expose their components to Starlark and serialize as strings at
//! the repository and BUILD evaluation boundaries.
use allocative::Allocative;
use starlark::any::ProvidesStaticType;
use starlark::collections::StarlarkHasher;
use starlark::values::{
    Heap, StarlarkPagablePanic, StarlarkValue, Value, ValueLike, starlark_value,
};
use std::hash::Hash;

#[derive(Debug, ProvidesStaticType, Allocative, StarlarkPagablePanic, serde::Serialize)]
#[serde(transparent)]
pub(crate) struct TagLabel(pub String);

impl TagLabel {
    pub(crate) fn from_target(key: &str) -> Self {
        if let Some((repo, package)) = super::external_path(crate::loader::pkg(key)) {
            return Self(format!("@@{repo}//{package}:{}", crate::loader::name(key)));
        }
        Self(key.into())
    }
}

impl std::fmt::Display for TagLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[starlark_value(type = "Label")]
impl<'v> StarlarkValue<'v> for TagLabel {
    fn get_methods() -> Option<&'static starlark::environment::Methods> {
        Some(LABEL_METHODS.methods())
    }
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
            "workspace_root" => {
                let repo = owner.trim_start_matches('@');
                if repo.is_empty() {
                    ""
                } else {
                    let root = if owner.starts_with("@@") {
                        "_forge_external"
                    } else {
                        "external"
                    };
                    return Some(heap.alloc(format!("{root}/{repo}")));
                }
            }
            "name" => target,
            "package" => package,
            "repo_name" | "workspace_name" => owner.trim_start_matches('@'),
            _ => return None,
        }))
    }
    fn dir_attr(&self) -> Vec<String> {
        [
            "name",
            "package",
            "repo_name",
            "workspace_name",
            "workspace_root",
        ]
        .map(str::to_owned)
        .into()
    }
}

starlark::methods_static!(LABEL_METHODS = label_methods);

#[starlark::starlark_module]
fn label_methods(builder: &mut starlark::environment::MethodsBuilder) {
    fn same_package_label<'v>(
        this: Value<'v>,
        name: &str,
        heap: Heap<'v>,
    ) -> anyhow::Result<Value<'v>> {
        let label = this.to_str();
        let package = label.split_once(':').map_or(label.as_str(), |v| v.0);
        anyhow::ensure!(
            !name.contains(':') && name.split('/').all(|c| !matches!(c, "" | "." | "..")),
            "invalid target name {name}"
        );
        Ok(heap.alloc_simple(TagLabel(format!("{package}:{name}"))))
    }
}
