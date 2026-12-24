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
    pub kind: String,
    pub providers: Value<'v>,
    pub files: Value<'v>,
    pub default_info: Value<'v>,
    pub actions: Value<'v>,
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
            "_forge_kind" => Some(heap.alloc(self.kind.as_str())),
            "files" => Some(self.files),
            "files_to_run" | "default_runfiles" | "data_runfiles" => {
                self.default_info.get_attr(name, heap).ok().flatten()
            }
            "actions" if !self.actions.is_none() => Some(self.actions),
            "label" => {
                Some(heap.alloc_simple(crate::bzlmod::label::TagLabel::from_target(&self.label)))
            }
            _ => None,
        }
    }
    fn dir_attr(&self) -> Vec<String> {
        let mut names = vec![
            "data_runfiles".into(),
            "default_runfiles".into(),
            "files".into(),
            "files_to_run".into(),
            "label".into(),
        ];
        if !self.actions.is_none() {
            names.push("actions".into());
        }
        names
    }
}

#[derive(Debug, ProvidesStaticType, Trace, Allocative, NoSerialize, StarlarkPagablePanic)]
pub(super) struct Groups<'v> {
    pub fields: Value<'v>,
    pub provider: Value<'v>,
}

impl std::fmt::Display for Groups<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "OutputGroupInfo({})", self.fields)
    }
}

#[starlark_value(type = "OutputGroupInfo")]
impl<'v> StarlarkValue<'v> for Groups<'v> {
    fn at(&self, index: Value<'v>, heap: Heap<'v>) -> starlark::Result<Value<'v>> {
        self.fields.at(index, heap)
    }
    fn is_in(&self, key: Value<'v>) -> starlark::Result<bool> {
        self.fields.is_in(key)
    }
    fn get_attr(&self, name: &str, heap: Heap<'v>) -> Option<Value<'v>> {
        match name {
            "_forge_groups" => Some(self.fields),
            "_forge_provider" => Some(self.provider),
            _ => self.fields.at(heap.alloc(name), heap).ok(),
        }
    }
    fn dir_attr(&self) -> Vec<String> {
        starlark::values::dict::DictRef::from_value(self.fields)
            .unwrap()
            .iter()
            .map(|(key, _)| key.to_str())
            .collect()
    }
}

/// A depset is false when it has no elements. Keep its conversion closure
/// private so callers can only mutate fresh copies of the flattened list.
#[derive(
    Debug,
    ProvidesStaticType,
    Trace,
    Allocative,
    NoSerialize,
    StarlarkPagablePanic,
    starlark::values::Freeze,
)]
pub(super) struct Depset<V> {
    pub order: V,
    pub to_list: V,
    pub nonempty: bool,
}
impl<V> std::fmt::Display for Depset<V> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("depset")
    }
}
#[starlark_value(type = "depset")]
impl<'v, V: ValueLike<'v>> StarlarkValue<'v> for Depset<V>
where
    Self: ProvidesStaticType<'v>,
{
    fn to_bool(&self) -> bool {
        self.nonempty
    }
    fn get_attr(&self, name: &str, _heap: Heap<'v>) -> Option<Value<'v>> {
        match name {
            "order" => Some(self.order.to_value()),
            "to_list" => Some(self.to_list.to_value()),
            _ => None,
        }
    }
    fn dir_attr(&self) -> Vec<String> {
        vec!["order".into(), "to_list".into()]
    }
}
