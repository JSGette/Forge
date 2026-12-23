//! Analysis-only targets can be dictionary keys even when their providers
//! contain unhashable lists or dictionaries.
use allocative::Allocative;
use starlark::any::ProvidesStaticType;
use starlark::collections::StarlarkHasher;
use starlark::values::{
    Heap, NoSerialize, StarlarkPagablePanic, StarlarkValue, Trace, Value, ValueLike, starlark_value,
};
use std::hash::Hash;

#[derive(Debug, ProvidesStaticType, Trace, Allocative, NoSerialize, StarlarkPagablePanic)]
pub(super) struct Target<'v> {
    pub label: String,
    pub providers: Value<'v>,
    pub files: Value<'v>,
}
impl std::fmt::Display for Target<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "<target {}>", self.label)
    }
}
#[starlark_value(type = "Target")]
impl<'v> StarlarkValue<'v> for Target<'v> {
    fn write_hash(&self, hasher: &mut StarlarkHasher) -> starlark::Result<()> {
        self.label.hash(hasher);
        Ok(())
    }
    fn equals(&self, other: Value<'v>) -> starlark::Result<bool> {
        Ok(other
            .downcast_ref::<Self>()
            .is_some_and(|t| self.label == t.label))
    }
    fn at(&self, index: Value<'v>, heap: Heap<'v>) -> starlark::Result<Value<'v>> {
        self.providers.at(index, heap)
    }
    fn is_in(&self, other: Value<'v>) -> starlark::Result<bool> {
        self.providers.is_in(other)
    }
    fn get_attr(&self, name: &str, heap: Heap<'v>) -> Option<Value<'v>> {
        match name {
            "files" => Some(self.files),
            "label" => Some(heap.alloc_simple(crate::bzlmod::label::TagLabel(self.label.clone()))),
            _ => None,
        }
    }
    fn dir_attr(&self) -> Vec<String> {
        vec!["files".into(), "label".into()]
    }
}
