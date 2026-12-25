#[path = "adapters/datadog/loader.rs"]
mod agent;
#[path = "loader_conditions.rs"]
mod conditions;
#[path = "loader_target.rs"]
mod target;
#[path = "loader_transition.rs"]
mod transition;
use super::*;
use starlark::{
    any::ProvidesStaticType,
    environment::{FrozenModule, Globals, GlobalsBuilder, LibraryExtension, Module},
    eval::{Evaluator, ReturnFileLoader},
    starlark_module,
    syntax::{AstModule, Dialect},
    values::{
        NoSerialize, StarlarkPagablePanic, StarlarkValue, Value, ValueLike, dict::DictRef,
        none::NoneType, starlark_value,
    },
};
use std::cell::RefCell;
use transition::Flags;
// An unmatched select can belong to a sibling rule. Keep the error until
// that rule is requested. Never serialize it as a valid attribute value.
#[derive(Debug, ProvidesStaticType, allocative::Allocative, NoSerialize, StarlarkPagablePanic)]
struct UnmatchedSelect(String, Vec<String>);
impl std::fmt::Display for UnmatchedSelect {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "<select: {}>", self.0)
    }
}
#[starlark_value(type = "select")]
impl<'v> StarlarkValue<'v> for UnmatchedSelect {}

const NATIVE: &str = "sh_binary sh_library sh_test forge_toolchain cc_toolchain_suite cc_libc_top_alias alias filegroup genrule genquery config_setting package_group platform toolchain_type constraint_setting constraint_value toolchain test_suite environment";
const EDGES: &str = "tests src srcs deps hdrs textual_hdrs implementation_deps runtime_deps resources exports tools actual data plugins exported_plugins jars proto embed embedsrcs tool cdeps input shared_library dynamic_deps";
const RUST_ATTR: &str = "crate proc_macro_deps rustc_env_files rustc_env aliases build_script_env build_script_env_files links version use_libtest_harness";
const ATTR: &str = "tags features testonly deprecation size output_group _forge_platform values flag_values define_values compile_data crate_features crate_name edition rustc_flags out outs cmd cmd_bash main_class processor_class linkshared linkopts copts conlyopts defines content is_executable crate_root strip_import_prefix import_prefix strip_prefix executable resource_strip_prefix includes local_defines dev_build importpath importmap gotags gc_linkopts gc_goopts x_defs cgo basename args main cppopts cxxopts clinkopts importpath_aliases shared_lib_name core toolchain toolchain_type target_settings exec_compatible_with target_compatible_with constraint_values parents constraint_setting default_constraint_value exec_properties toolchains executables";
pub fn label(pkg: &str, n: &str) -> String {
    if n.starts_with('@') || n.starts_with("//") && n.contains(':') {
        n.to_owned()
    } else if n.starts_with("//") {
        format!("{n}:{}", n.rsplit('/').next().unwrap())
    } else {
        format!("//{pkg}:{}", n.trim_start_matches(':'))
    }
}
pub fn pkg(k: &str) -> &str {
    k.trim_start_matches("//").split(':').next().unwrap()
}
pub fn name(k: &str) -> &str {
    k.rsplit(':').next().unwrap()
}
pub fn filename(k: &str) -> String {
    Path::new(pkg(k)).join(name(k)).display().to_string()
}
fn validate(k: &str) -> Result<()> {
    ensure!(
        k.starts_with("//")
            && k.contains(':')
            && [pkg(k), name(k)]
                .iter()
                .all(|p| !p.starts_with('/') && !p.split('/').any(|x| x == "..")),
        "invalid label {k}"
    );
    Ok(())
}
#[derive(Default, Clone)]
pub struct Rule {
    pub kind: String,
    pub key: String,
    pub attrs: J,
    pub schema: IndexMap<String, String>,
    pub implementation: Option<(String, String)>,
    pub edges: IndexMap<String, Vec<String>>,
    metadata: Vec<String>,
    retry_conditions: Vec<String>,
}
impl Rule {
    fn check_selection(&self) -> Result<()> {
        if let Some(error) = self.attrs["_forge_selection_error"].as_str() {
            bail!("{}.{}", self.key, error);
        }
        Ok(())
    }
    pub fn is_test(&self) -> bool {
        matches!(self.kind.as_str(), "sh_test" | "rust_test")
            || (self.implementation.is_some() && self.attrs["_forge_test"] == true)
    }
    pub fn refs(&self) -> IndexMap<String, Vec<String>> {
        let fields: Vec<_> = if self.schema.is_empty() {
            EDGES
                .split_whitespace()
                .chain(["package_metadata"])
                .collect()
        } else {
            self.schema
                .iter()
                .filter(|(_, v)| {
                    matches!(
                        v.as_str(),
                        "label"
                            | "label_list"
                            | "label_keyed_string_dict"
                            | "string_keyed_label_dict"
                    )
                })
                .map(|(k, _)| k.as_str())
                .collect()
        };
        let mut fields = fields;
        if self.kind == "package_group" {
            fields.push("includes");
        }
        if self.kind.starts_with("rust_") || self.kind == "cargo_build_script" {
            fields.extend([
                "crate",
                "proc_macro_deps",
                "compile_data",
                "rustc_env_files",
                "build_script_env_files",
            ]);
        }
        fields
            .into_iter()
            .filter_map(|f| {
                let a = &self.attrs[f];
                let v = if self
                    .schema
                    .get(f)
                    .is_some_and(|kind| kind == "label_keyed_string_dict")
                {
                    a.as_object()
                        .into_iter()
                        .flat_map(|d| d.keys().cloned())
                        .collect()
                } else if self
                    .schema
                    .get(f)
                    .is_some_and(|kind| kind == "string_keyed_label_dict")
                {
                    a.as_object()
                        .into_iter()
                        .flat_map(|d| d.values().filter_map(J::as_str).map(str::to_owned))
                        .collect()
                } else if a.is_string() {
                    vec![s(a).to_owned()]
                } else {
                    strings(a)
                };
                (!v.is_empty()).then(|| {
                    (
                        f.to_owned(),
                        v.iter().map(|x| label(pkg(&self.key), x)).collect(),
                    )
                })
            })
            .collect()
    }
    pub fn edge(&self, k: &str) -> &[String] {
        self.edges.get(k).map(Vec::as_slice).unwrap_or_default()
    }
}
#[derive(Default, Clone, serde::Serialize, ProvidesStaticType)]
pub struct Settings {
    pub mode: Option<String>,
    pub strip: Option<String>,
    pub defines: std::collections::BTreeMap<String, String>,
}

impl Settings {
    pub fn mode(&self) -> &str {
        self.mode.as_deref().unwrap_or("fastbuild")
    }

    // Only conditions with known semantics can match. Keep the tests as a set
    // so a strict specialization wins independent of declaration order.
    pub fn predicates(&self, attrs: &J) -> Option<BTreeSet<String>> {
        let mut matched = BTreeSet::new();
        if attrs["flag_values"]
            .as_object()
            .is_some_and(|v| !v.is_empty())
        {
            return None;
        }
        for (k, v) in attrs["values"].as_object().into_iter().flatten() {
            let value = v.as_str()?;
            match k.as_str() {
                "compilation_mode" if value == self.mode() => {
                    matched.insert(format!("mode:{value}"));
                }
                "strip" if value == self.strip.as_deref().unwrap_or("sometimes") => {
                    matched.insert(format!("strip:{value}"));
                }
                // Native proto settings exposed to config_setting alongside
                // ctx.fragments.proto. Public imports are opt-in.
                "strict_public_imports" if value == "off" => {
                    matched.insert(format!("{k}:{value}"));
                }
                "strict_proto_deps" if value == "error" => {
                    matched.insert(format!("{k}:{value}"));
                }
                "experimental_proto_descriptor_sets_include_source_info" if value == "false" => {
                    matched.insert(format!("{k}:{value}"));
                }
                "define" => {
                    let (key, expected) = value.split_once('=')?;
                    if self.defines.get(key)? != expected {
                        return None;
                    }
                    matched.insert(format!("define:{value}"));
                }
                _ => return None,
            }
        }
        for (k, v) in attrs["define_values"].as_object().into_iter().flatten() {
            let value = v.as_str()?;
            if self.defines.get(k)? != value {
                return None;
            }
            matched.insert(format!("define:{k}={value}"));
        }
        Some(matched)
    }
}
#[derive(ProvidesStaticType, Default)]
struct ContextData {
    cc_runfiles: bool,
    module: Option<(String, String)>,
    next_closure: RefCell<usize>,
    metadata: RefCell<Vec<String>>,
    settings: Settings,
    flags: Flags,
    aliases: bzlmod::RepoMapping,
    pending: RefCell<HashSet<String>>,
    retry_conditions: HashSet<String>,
    late: Option<HashMap<String, Option<BTreeSet<String>>>>,
    provisional_aliases: HashSet<String>,
    project_conditions: bool,
    platform: String,
    declarations_only: bool,
    src: PathBuf,
    pkg: String,
    path: String,
    rules: RefCell<Vec<Rule>>,
    watches: RefCell<BTreeSet<String>>,
    glob_inputs: RefCell<watches::Watches>,
}
fn context<'a>(eval: &'a Evaluator) -> Result<&'a ContextData> {
    eval.extra
        .and_then(|extra| extra.downcast_ref())
        .context("this operation requires package loading")
}

// Directory watches cover ordinary package markers. A symlink's target can
// appear or disappear without changing the directory containing the link.
pub(crate) fn is_package_dir(
    dir: &Path,
    watches: &mut BTreeSet<String>,
    inputs: &mut watches::Watches,
) -> Result<bool> {
    for name in ["BUILD.bazel", "BUILD"] {
        let path = dir.join(name);
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if meta.is_file() {
            return Ok(true);
        }
        if meta.is_symlink() {
            watches.insert(path.display().to_string());
            inputs.node(&path, &meta)?;
            if path.is_file() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[derive(ProvidesStaticType)]
struct RuleMappings<'a> {
    repositories: &'a std::collections::BTreeMap<String, bzlmod::RepoMapping>,
    package: &'a str,
    cc_runfiles: bool,
    owners: &'a HashMap<String, String>,
}

// Bazel sorts object keys recursively. Extensions compare encoded declarations
// to lockfile entries that may have been constructed in a different order.
#[starlark_module]
pub(crate) fn bazel_json(builder: &mut GlobalsBuilder) {
    fn encode(#[starlark(require = pos)] x: Value) -> anyhow::Result<String> {
        let mut value = x.to_json_value()?;
        value.sort_all_objects();
        Ok(serde_json::to_string(&value)?)
    }
    fn encode_indent(
        #[starlark(require = pos)] x: Value,
        #[starlark(require = named, default = "")] prefix: &str,
        #[starlark(require = named, default = "\t")] indent: &str,
    ) -> anyhow::Result<String> {
        let mut value = x.to_json_value()?;
        value.sort_all_objects();
        let mut bytes = Vec::new();
        let fmt = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
        serde::Serialize::serialize(
            &value,
            &mut serde_json::Serializer::with_formatter(&mut bytes, fmt),
        )?;
        let text = String::from_utf8(bytes)?;
        Ok(if prefix.is_empty() {
            text
        } else {
            text.replace('\n', &format!("\n{prefix}"))
        })
    }
    fn decode<'v>(
        #[starlark(require = pos)] x: &str,
        default: Option<Value<'v>>,
        heap: starlark::values::Heap<'v>,
    ) -> anyhow::Result<Value<'v>> {
        match serde_json::from_str::<J>(x) {
            Ok(value) => Ok(heap.alloc(value)),
            Err(e) => default.ok_or_else(|| e.into()),
        }
    }
}

#[starlark_module]
pub(crate) fn shared_bindings(builder: &mut GlobalsBuilder) {
    // Provider identity is Forge metadata. Reflection-based copies such as
    // Info(**structs.to_dict(info)) must contain only the public fields.
    #[starlark(speculative_exec_safe)]
    fn dir(#[starlark(require = pos)] value: Value) -> anyhow::Result<Vec<String>> {
        let mut fields = value.dir_attr();
        if fields.iter().any(|key| key == "_forge_provider") {
            fields.retain(|key| !matches!(key.as_str(), "_forge_provider" | "_forge_groups"));
        }
        Ok(fields)
    }

    fn forge_depset<'v>(
        order: Value<'v>,
        to_list: Value<'v>,
        nonempty: bool,
        heap: starlark::values::Heap<'v>,
    ) -> anyhow::Result<Value<'v>> {
        Ok(heap.alloc_complex(target::Depset {
            order,
            to_list,
            nonempty,
        }))
    }
    fn r#type<'v>(
        #[starlark(require = pos)] value: Value<'v>,
        heap: starlark::values::Heap<'v>,
    ) -> anyhow::Result<String> {
        if value.get_type() == "struct" {
            for (marker, kind) in [("_forge_file", "File"), ("_forge_runfiles", "runfiles")] {
                if value.has_attr(marker, heap) {
                    return Ok(kind.to_owned());
                }
            }
        }
        Ok(value.get_type().to_owned())
    }
    fn forge_check_private_api(
        allowlist: Value,
        #[starlark(default = 1)] depth: i32,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        let span = eval
            .call_stack_nth_location(depth.try_into()?)
            .context("missing private API caller")?;
        let path = span.filename().rsplit_once('/').map_or("", |v| v.0);
        let (repo, package) = bzlmod::external_path(path).unwrap_or(("", path));
        let module = repo.split('+').next().unwrap();
        let allowed: Vec<(String, String)> = serde_json::from_value(allowlist.to_json_value()?)?;
        ensure!(
            allowed
                .iter()
                .any(|(name, prefix)| (name == repo || name == module)
                    && (prefix.is_empty()
                        || package == prefix
                        || package
                            .strip_prefix(prefix)
                            .is_some_and(|suffix| suffix.starts_with('/')))),
            "private API is not visible to {}",
            span.filename()
        );
        Ok(NoneType)
    }
    // A module is local to one analysis session. Expose the active context
    // to frozen subrule closures only during the enclosing rule call.
    fn forge_subrule_context<'v>(eval: &mut Evaluator<'v, '_, '_>) -> anyhow::Result<Value<'v>> {
        eval.module()
            .get("forgeActiveContext")
            .filter(|v| !v.is_none())
            .context("subrule outside rule analysis")
    }
    // Look up owners on demand. A propagating aspect can see the full
    // workspace, but each batch only requests a small subset of its files.
    fn forge_file_owner(path: &str, eval: &mut Evaluator) -> anyhow::Result<String> {
        let mappings = eval
            .extra
            .and_then(|v| v.downcast_ref::<RuleMappings>())
            .context("file owner outside rule analysis")?;
        Ok(mappings.owners.get(path).cloned().unwrap_or_default())
    }
    fn forge_repo_manifest(repositories: Value, eval: &mut Evaluator) -> anyhow::Result<String> {
        let maps = eval
            .extra
            .and_then(|v| v.downcast_ref::<RuleMappings>())
            .context("no repository mappings")?
            .repositories;
        let mut repos: BTreeSet<String> = serde_json::from_value(repositories.to_json_value()?)?;
        repos.insert(String::new());
        let mut text = String::new();
        for src in &repos {
            if let Some(mapping) = maps.get(src) {
                for (name, dest) in mapping.iter() {
                    if !name.is_empty() && repos.contains(dest) {
                        let dest = if dest.is_empty() { "_main" } else { dest };
                        text.push_str(&format!("{src},{name},{dest}\n"));
                    }
                }
            }
        }
        Ok(text)
    }
    fn forge_short_filename(name: &str) -> anyhow::Result<String> {
        if name.len() <= 255 {
            return Ok(name.to_owned());
        }
        let suffix = name
            .rsplit_once('.')
            .map(|(_, ext)| format!(".{ext}"))
            .unwrap_or_default();
        let short = format!("{}{suffix}", sha(name));
        ensure!(short.len() <= 255, "file extension too long");
        Ok(short)
    }
    fn forge_depset_values<'v>(
        groups: Value<'v>,
        heap: starlark::values::Heap<'v>,
    ) -> starlark::Result<Vec<Value<'v>>> {
        use starlark::values::{dict::Dict, structs::StructRef};
        let mut values = Vec::new();
        let mut seen = Dict::new(Default::default());
        let mut identities = HashSet::new();
        let mut structs: HashMap<_, Vec<Value<'v>>> = HashMap::new();
        for group in groups.iterate(heap)? {
            'items: for value in group.iterate(heap)? {
                let key = value.get_attr("path", heap)?.unwrap_or(value);
                if let Some(fields) = StructRef::from_value(key) {
                    // Providers are shared across diamonds. They may also
                    // contain lists or entire source trees, making a deep
                    // hash invalid or disproportionately expensive.
                    if !identities.insert(key.identity()) {
                        continue;
                    }
                    // Select a string field independent of declaration order.
                    // This only narrows the search. Starlark equality decides
                    // membership even on collisions and absent string fields.
                    let bucket = fields
                        .iter()
                        .filter_map(|(name, v)| v.unpack_str().map(|s| (s.len(), name.as_str(), s)))
                        .max();
                    let candidates = structs.entry(bucket).or_default();
                    for other in candidates.iter() {
                        if key.equals(*other)? {
                            continue 'items;
                        }
                    }
                    candidates.push(key);
                } else if seen
                    .insert_hashed(key.get_hashed()?, Value::new_bool(true))
                    .is_some()
                {
                    continue;
                }
                values.push(value);
            }
        }
        Ok(values)
    }
    fn forge_shell_quote(value: &str) -> anyhow::Result<String> {
        // Response file readers can consume safe path arguments verbatim.
        if !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"@%_+=:,./-".contains(&b))
        {
            return Ok(value.to_owned());
        }
        Ok(format!("'{}'", value.replace('\'', "'\\''")))
    }
    fn forge_tokenize(value: &str) -> anyhow::Result<Vec<String>> {
        shlex::split(value).context("invalid token quoting")
    }
    fn forge_exec_os() -> anyhow::Result<&'static str> {
        Ok(if platform::MACOS {
            "osx"
        } else {
            std::env::consts::OS
        })
    }
    fn forge_regex_match(value: &str, pattern: &str) -> anyhow::Result<bool> {
        // Java's (?U) enables Unicode classes, the default in Rust regex.
        let pattern = pattern.strip_prefix("(?U)").unwrap_or(pattern);
        Ok(regex::Regex::new(&format!(r"\A(?:{pattern})\z"))?.is_match(value))
    }
}

#[starlark_module]
fn bindings(builder: &mut GlobalsBuilder) {
    // Bazel legacy macros use str(callable) to distinguish functions from rules.
    fn str<'v>(
        #[starlark(require = pos)] value: Value<'v>,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> anyhow::Result<String> {
        if let Some(name) = value.function_name() {
            let rendered = value.to_str();
            if rendered == "prelude.star.register" {
                return Ok(eval
                    .eval_function(value, &[], &[("_forge_display", Value::new_bool(true))])
                    .map_err(|e| anyhow!("{e}"))?
                    .to_str());
            }
            if let Some((origin, _)) = rendered.rsplit_once('.')
                && origin.ends_with(".bzl")
            {
                return Ok(format!("<function {name} from {origin}>"));
            }
            return Ok(rendered);
        }
        Ok(value.to_str())
    }

    fn forge_set_subrule_context<'v>(
        ctx: Value<'v>,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> anyhow::Result<NoneType> {
        eval.module().set("forgeActiveContext", ctx);
        Ok(NoneType)
    }
    fn forge_groups<'v>(
        fields: Value<'v>,
        provider: Value<'v>,
        heap: starlark::values::Heap<'v>,
    ) -> anyhow::Result<Value<'v>> {
        Ok(heap.alloc_complex_no_freeze(target::Groups { fields, provider }))
    }
    fn forge_target<'v>(
        label: &str,
        providers: Value<'v>,
        files: Value<'v>,
        default_info: Value<'v>,
        actions: Value<'v>,
        kind: &'v str,
        heap: starlark::values::Heap<'v>,
    ) -> anyhow::Result<Value<'v>> {
        Ok(heap.alloc_complex_no_freeze(target::Target {
            label: label.to_owned(),
            kind: kind.to_owned(),
            providers,
            files,
            default_info,
            actions,
        }))
    }
    fn forge_default_parameters(callback: Value) -> anyhow::Result<Vec<String>> {
        use starlark::docs::{DocItem, DocMember};
        let DocItem::Member(DocMember::Function(function)) = callback.documentation() else {
            bail!("expected a computed default function");
        };
        let args = function.params;
        ensure!(
            args.pos_only.is_empty() && args.args.is_none() && args.kwargs.is_none(),
            "computed defaults require named attribute parameters"
        );
        Ok(args
            .pos_or_named
            .into_iter()
            .chain(args.named_only)
            .map(|p| p.name)
            .collect())
    }
    fn forge_aspect_definition<'v>(
        value: Value<'v>,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> anyhow::Result<Vec<String>> {
        let mut index = context(eval)?.next_closure.borrow_mut();
        let symbol = format!("__forge_aspect_{}", *index);
        *index += 1;
        eval.module().set(&symbol, value);
        Ok(vec![context(eval)?.path.clone(), symbol])
    }
    fn forge_definition<'v>(
        implementation: Value<'v>,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> anyhow::Result<Vec<String>> {
        let n = implementation
            .function_name()
            .context("expected function")?;
        // Closures from rule factories do not have a module-level symbol.
        // Freeze each captured environment in the calling definition module.
        if n == "lambda" {
            let module = eval.module();
            let mut index = context(eval)?.next_closure.borrow_mut();
            let symbol = format!("__forge_lambda_{}", *index);
            *index += 1;
            module.set(&symbol, implementation);
            return Ok(vec![context(eval)?.path.clone(), symbol, n.to_owned()]);
        }
        let base = n.trim_matches('_');
        // A macro can forward an implementation from a different .bzl
        // file. The callback belongs to the defining module.
        let rendered = implementation.to_str();
        let origin = rendered
            .rsplit_once('.')
            .map(|(file, _)| file)
            .filter(|file| file.ends_with(".bzl"))
            .unwrap_or(&context(eval)?.path);
        Ok(vec![
            origin.to_owned(),
            n.into(),
            base.strip_suffix("_impl").unwrap_or(base).into(),
        ])
    }
    fn forge_unmatched_select<'v>(
        message: &str,
        keys: Value,
        heap: starlark::values::Heap<'v>,
    ) -> anyhow::Result<Value<'v>> {
        Ok(heap.alloc_simple(UnmatchedSelect(
            message.into(),
            strings(&keys.to_json_value()?),
        )))
    }
    fn forge_module_name<'v>(eval: &mut Evaluator<'v, '_, '_>) -> anyhow::Result<Value<'v>> {
        Ok(context(eval)?
            .module
            .as_ref()
            .map_or_else(Value::new_none, |m| eval.heap().alloc(m.0.as_str())))
    }
    fn forge_module_version<'v>(eval: &mut Evaluator<'v, '_, '_>) -> anyhow::Result<Value<'v>> {
        Ok(context(eval)?
            .module
            .as_ref()
            .map_or_else(Value::new_none, |m| eval.heap().alloc(m.1.as_str())))
    }
    fn forge_loading_bzl(eval: &mut Evaluator) -> anyhow::Result<bool> {
        Ok(context(eval)?.path.ends_with(".bzl"))
    }
    fn forge_select(
        keys: Value,
        scalar: bool,
        eval: &mut Evaluator,
    ) -> anyhow::Result<Vec<String>> {
        let cx = context(eval)?;
        let rules = cx.rules.borrow();
        let mut matches: Vec<(String, BTreeSet<String>)> = vec![];
        let host = platform::conditions();
        let keys = strings(&keys.to_json_value()?);
        // A select with only cross-package branches and no fallback can be
        // deferred as an unmatched attribute until its rule is requested.
        let defer = scalar
            && keys.iter().all(|k| {
                k.starts_with('@')
                    && !host.contains(&conditions::host_key(k))
                    && !cx.retry_conditions.contains(k)
            });
        let mut provisional = None;
        for key in &keys {
            let absolute = label(&cx.pkg, key);
            let host_key = conditions::host_key(key);
            if cx.provisional_aliases.contains(&absolute) {
                provisional.get_or_insert(key.clone());
            }
            if let Some(tests) = cx.late.as_ref().and_then(|v| v.get(&absolute)) {
                if let Some(tests) = tests {
                    matches.push((key.clone(), tests.clone()));
                }
                continue;
            }
            let attrs = rules
                .iter()
                .find(|r| r.kind == "config_setting" && r.key == absolute)
                .map(|r| &r.attrs);
            if !defer
                && cx.late.is_none()
                && key != "//conditions:default"
                && ((attrs.is_none() && pkg(&absolute) == cx.pkg)
                    || (!cx.project_conditions
                        && !cx.declarations_only
                        && !host.contains(&host_key)
                        && !cx.path.ends_with(".bzl")
                        && (attrs.is_none()
                            || attrs.is_some_and(|a| {
                                a["flag_values"].is_object() || a["constraint_values"].is_array()
                            }))))
            {
                cx.pending.borrow_mut().insert(absolute);
                provisional.get_or_insert(key.clone());
            }
            if let Some(attrs) = attrs {
                let Some(mut tests) = cx.predicates(attrs) else {
                    continue;
                };
                let constraints = strings(&attrs["constraint_values"]);
                if !constraints
                    .iter()
                    .all(|c| host.contains(&conditions::host_key(c)))
                {
                    continue;
                }
                tests.extend(constraints);
                if !tests.is_empty() {
                    matches.push((key.clone(), tests));
                }
            } else if host.contains(&host_key)
                && (cx.project_conditions || !key.starts_with("//src/conditions:"))
            {
                matches.push((key.clone(), BTreeSet::from([key.clone()])));
            }
        }
        // An unknown local label may name a config_setting later in this BUILD.
        // Discard the first evaluation and resolve it strictly on the second pass.
        if matches.is_empty()
            && !keys.iter().any(|k| k == "//conditions:default")
            && let Some(key) = provisional
        {
            return Ok(vec![key]);
        }
        let mut selected = vec![];
        for (key, tests) in &matches {
            if !matches
                .iter()
                .any(|(_, other)| other.len() > tests.len() && other.is_superset(tests))
            {
                selected.push(key.clone());
            }
        }
        // A later specialization can disambiguate these matches. Let the
        // second pass compare all matching branches before reporting a tie.
        if provisional.is_some() {
            selected.truncate(1);
        }
        Ok(selected)
    }
    fn forge_platform(eval: &mut Evaluator) -> anyhow::Result<String> {
        Ok(context(eval)?.platform.clone())
    }
    fn forge_label_value<'v>(
        label: &str,
        heap: starlark::values::Heap<'v>,
    ) -> anyhow::Result<Value<'v>> {
        Ok(heap.alloc_simple(bzlmod::label::TagLabel::from_target(label)))
    }
    fn forge_label(
        value: &str,
        #[starlark(default = false)] definition: bool,
        eval: &mut Evaluator,
    ) -> anyhow::Result<String> {
        let analysis = eval.extra.and_then(|e| e.downcast_ref::<RuleMappings>());
        let package = match analysis {
            Some(m) => m.package,
            None => &context(eval)?.pkg,
        };
        let caller = definition
            .then(|| eval.call_stack_nth_location(1))
            .flatten();
        let pkg = caller
            .as_ref()
            .map(|loc| loc.filename())
            .filter(|f| f.ends_with(".bzl"))
            .map(|f| f.rsplit_once('/').map_or("", |t| t.0))
            .unwrap_or(package);
        let aliases = match analysis {
            Some(m) => m
                .repositories
                .get(bzlmod::external_path(pkg).map_or("", |(repo, _)| repo)),
            None => Some(&context(eval)?.aliases),
        };
        if let Some(label) = bzlmod::legacy_runfiles(value)
            && match analysis {
                Some(m) => m.cc_runfiles,
                None => context(eval)?.cc_runfiles,
            }
        {
            return Ok(label.to_owned());
        }
        if let Some((alias, path)) = value.strip_prefix('@').and_then(|v| v.split_once("//"))
            && !alias.is_empty()
            && !alias.starts_with('@')
            && let Some(canonical) = aliases.and_then(|m| m.get(alias))
        {
            return Ok(format!("@@{canonical}//{path}"));
        }
        if let Some((repo, local)) = bzlmod::external_path(pkg)
            && !value.starts_with('@')
            && !value.starts_with("//command_line_option:")
        {
            return Ok(format!("@@{repo}{}", label(local, value)));
        }
        Ok(label(pkg, value))
    }
    fn forge_package(metadata: Value, eval: &mut Evaluator) -> anyhow::Result<NoneType> {
        *context(eval)?.metadata.borrow_mut() = serde_json::from_value(metadata.to_json_value()?)?;
        Ok(NoneType)
    }
    fn forge_record(
        kind: &str,
        attrs: Value,
        schema: Value,
        implementation: Value,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        let cx = context(eval)?;
        if cx.declarations_only && !matches!(kind, "filegroup" | "cc_library") {
            return Ok(NoneType);
        }
        let schema: IndexMap<String, String> = schema
            .to_json_value()?
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), s(v).into()))
            .collect();
        let mut values = json!({});
        let mut id = None;
        let mut retry_conditions = Vec::new();
        let mut metadata = cx.metadata.borrow().clone();
        for (k, v) in DictRef::from_value(attrs).context("attributes")?.iter() {
            let k = k.unpack_str().context("attribute name")?;
            if k != "name"
                && let Some(err) = v.downcast_ref::<UnmatchedSelect>()
            {
                if !cx.project_conditions && err.1.iter().all(|k| k.starts_with('@')) {
                    retry_conditions.extend(err.1.clone());
                }
                values["_forge_selection_error"] = json!(format!("{k}: {}", err.0));
                continue;
            }
            if matches!(k, "package_metadata" | "applicable_licenses") && !v.is_none() {
                metadata = serde_json::from_value(v.to_json_value()?)?;
            }
            if k == "name" {
                id = Some(label(&cx.pkg, v.unpack_str().context("name")?))
            } else if ((kind.starts_with("rust_") || kind == "cargo_build_script")
                && RUST_ATTR.split_whitespace().any(|a| a == k))
                || (matches!(kind, "sh_test" | "sh_binary" | "rust_test")
                    && matches!(
                        k,
                        "env" | "env_inherit" | "shard_count" | "flaky" | "timeout"
                    ))
                || ((!implementation.is_none() || kind == "analysis_test")
                    && matches!(
                        k,
                        "_forge_test"
                            | "_forge_single_files"
                            | "_forge_optional_toolchains"
                            | "_forge_toolchain_owner"
                            | "_forge_exec_groups"
                            | "_forge_aspects"
                            | "_forge_transition"
                            | "_forge_attr_transitions"
                            | "_forge_unsupported"
                            | "timeout"
                            | "flaky"
                            | "shard_count"
                            | "env"
                            | "env_inherit"
                    ))
                || (kind == "package_group" && matches!(k, "packages" | "includes"))
                || (kind == "alias" && k == "_forge_label_setting")
                || schema.contains_key(k)
                || EDGES
                    .split_whitespace()
                    .chain(ATTR.split_whitespace())
                    .any(|x| x == k)
            {
                values[k] = v
                    .to_json_value()
                    .with_context(|| format!("recording {kind} attribute {k}"))?;
            }
        }
        if let Some(key) = id {
            let implementation = serde_json::from_value(implementation.to_json_value()?)?;
            cx.rules.borrow_mut().push(Rule {
                kind: kind.into(),
                key,
                attrs: values,
                schema,
                implementation,
                metadata,
                retry_conditions,
                ..Default::default()
            });
        }
        Ok(NoneType)
    }
    fn forge_glob(
        include: Value,
        exclude: Value,
        #[starlark(default = false)] subpackages: bool,
        #[starlark(default = false)] directories: bool,
        eval: &mut Evaluator,
    ) -> anyhow::Result<Vec<String>> {
        let cx = context(eval)?;
        let folder = cx.src.clone();
        let options = glob::MatchOptions {
            require_literal_separator: true,
            ..glob::MatchOptions::new()
        };
        let excludes = strings(&exclude.to_json_value()?)
            .iter()
            .map(|x| glob::Pattern::new(x))
            .collect::<Result<Vec<_>, _>>()?;
        let mut files = BTreeSet::new();
        let mut packages = HashMap::new();
        let mut watches = cx.watches.borrow_mut();
        for mut pattern in strings(&include.to_json_value()?) {
            ensure!(
                !pattern.starts_with('/') && !pattern.split('/').any(|p| p == ".."),
                "invalid glob"
            );
            if pattern.ends_with("**") {
                pattern.push_str("/*")
            }
            let mut prefix = folder.clone();
            watches.insert(cx.pkg.clone());
            cx.glob_inputs.borrow_mut().path(&folder)?;
            let parent = Path::new(&pattern).parent().unwrap();
            for part in parent.iter() {
                if part.to_string_lossy().contains(['*', '?', '[']) {
                    break;
                }
                prefix.push(part);
                cx.glob_inputs.borrow_mut().path(&prefix)?;
                watches.insert(prefix.display().to_string());
            }
            if parent.to_string_lossy().contains(['*', '?', '[']) && prefix.is_dir() {
                // glob_with follows directory links. Watch the same subtree,
                // including dangling links that may become directories later.
                let mut walk = walkdir::WalkDir::new(&prefix).follow_links(true);
                if !parent.iter().any(|part| part == "**") {
                    let fixed = prefix.strip_prefix(&folder)?.iter().count();
                    walk = walk.max_depth(parent.iter().count() - fixed);
                }
                for entry in walk {
                    let path = match entry {
                        Ok(f) if f.file_type().is_dir() || f.path_is_symlink() => f.into_path(),
                        Ok(_) => continue,
                        Err(e) => {
                            if !e
                                .io_error()
                                .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
                            {
                                return Err(e.into());
                            }
                            e.path().context("missing glob path")?.to_owned()
                        }
                    };
                    cx.glob_inputs.borrow_mut().path(&path)?;
                    watches.insert(path.display().to_string());
                }
            }
            let pat = format!(
                "{}/{}",
                glob::Pattern::escape(&folder.to_string_lossy()),
                pattern
            );
            'matches: for f in glob::glob_with(&pat, options)? {
                let f = f?;
                if f.is_symlink() {
                    cx.glob_inputs.borrow_mut().path(&f)?;
                    watches.insert(f.display().to_string());
                }
                if subpackages {
                    if !f.is_dir() || f == folder {
                        continue;
                    }
                    // A BUILD file may appear in an existing directory.
                    watches.insert(f.display().to_string());
                    cx.glob_inputs.borrow_mut().path(&f)?;
                    if !is_package_dir(&f, &mut watches, &mut cx.glob_inputs.borrow_mut())? {
                        continue;
                    }
                } else if directories && f.is_dir() {
                    if f == folder
                        || is_package_dir(&f, &mut watches, &mut cx.glob_inputs.borrow_mut())?
                    {
                        continue;
                    }
                } else if !f.is_file() {
                    continue;
                }
                let rel = f.strip_prefix(&folder)?;
                if excludes.iter().any(|e| e.matches_path_with(rel, options)) {
                    continue;
                }
                for dir in rel
                    .ancestors()
                    .skip(1)
                    .filter(|p| !p.as_os_str().is_empty())
                {
                    let boundary = match packages.get(dir) {
                        Some(&found) => found,
                        None => {
                            let found = is_package_dir(
                                &folder.join(dir),
                                &mut watches,
                                &mut cx.glob_inputs.borrow_mut(),
                            )?;
                            packages.insert(dir.to_owned(), found);
                            found
                        }
                    };
                    if boundary {
                        continue 'matches;
                    }
                }
                files.insert(rel.display().to_string());
            }
        }
        Ok(files.into_iter().collect())
    }
}
// Generated BUILD files may use tabs for indentation. The Starlark lexer
// rejects these, but tabs in string literals are part of the rule inputs.
fn expand_tabs(src: String) -> String {
    if !src.contains('\t') {
        return src;
    }
    let bytes = src.as_bytes();
    let mut result = String::with_capacity(src.len());
    let (mut start, mut i) = (0, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'#' => i += src[i..].find('\n').unwrap_or(src.len() - i),
            quote @ (b'"' | b'\'') => {
                let width = if bytes[i..].starts_with(&[quote; 3]) {
                    3
                } else {
                    1
                };
                let delimiter = &bytes[i..i + width];
                i += width;
                while i < bytes.len() {
                    if bytes[i..].starts_with(delimiter) {
                        i += width;
                        break;
                    }
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'\t' => {
                result.push_str(&src[start..i]);
                result.push_str("        ");
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    result.push_str(&src[start..]);
    result
}

#[test]
fn keep_literal_tabs() {
    assert_eq!(
        expand_tabs("f(\n\tmsg = \"\"\"\n\ttext\"\"\", # 'quote\n\ts = 'a\tb'\n)".into()),
        "f(\n        msg = \"\"\"\n\ttext\"\"\", # 'quote\n        s = 'a\tb'\n)"
    );
}

// Bazel string elements are indexable. starlark-rust returns a lazy
// iterator, so only materialize the calls used as a slice or index base.
fn adapt_collection_methods(path: &str, ast: AstModule) -> Result<AstModule> {
    use starlark::syntax::ast::{AstExpr, Expr};
    fn visit(expr: &AstExpr, edits: &mut Vec<(usize, &'static str)>) {
        // Preserve the receiver and arguments, including custom methods
        // on non-set objects. Only adapt actual attribute expressions.
        if let Expr::Dot(value, method) = &expr.node
            && matches!(
                method.node.as_str(),
                "difference_update" | "intersection_update" | "symmetric_difference_update"
            )
        {
            edits.push((value.span.begin().get() as usize, "forge_set_methods("));
            edits.push((value.span.end().get() as usize, ")"));
        }
        let base = match &expr.node {
            Expr::Index(pair) => Some(&pair.0),
            Expr::Slice(value, ..) => Some(value.as_ref()),
            _ => None,
        };
        if let Some(base) = base
            && let Expr::Call(func, _) = &base.node
            && let Expr::Dot(_, name) = &func.node
            && name.node == "elems"
        {
            edits.push((base.span.begin().get() as usize, "list("));
            edits.push((base.span.end().get() as usize, ")"));
        }
        expr.visit_expr(|child| visit(child, edits));
    }
    let mut edits = Vec::new();
    ast.statement().visit_expr(|x| visit(x, &mut edits));
    if edits.is_empty() {
        return Ok(ast);
    }
    let mut source = ast.file_span(ast.statement().span).file.source().to_owned();
    edits.sort_unstable();
    for (pos, s) in edits.into_iter().rev() {
        source.insert_str(pos, s);
    }
    AstModule::parse(path, source, &Dialect::Extended).map_err(|e| anyhow!("{e}"))
}

pub(crate) fn parse(path: &str, src: String) -> Result<AstModule> {
    let mut source = expand_tabs(src);
    loop {
        let collections = source.contains(".elems") || source.contains("_update");
        let err = match AstModule::parse(path, source, &Dialect::Extended) {
            Ok(ast) if collections => return adapt_collection_methods(path, ast),
            Ok(ast) => return Ok(ast),
            Err(err) => err,
        };
        // Bazel accepts unparenthesized tuple iterables. Only rewrite a
        // rejected loop header, never matching text inside a string literal.
        let Some(span) = err.span() else {
            bail!("{err}")
        };
        let row = span.resolve_span().begin.line;
        let line = span.file.source_line(row).trim_end();
        static TUPLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r#"^(\s*for\s+\w+\s+in\s+)([^()#]+,[^()#]+):$"#).unwrap()
        });
        let Some(parts) = TUPLE.captures(line) else {
            bail!("{err}")
        };
        let start = span
            .file
            .source()
            .split_inclusive('\n')
            .take(row)
            .map(str::len)
            .sum::<usize>();
        source = span.file.source().to_owned();
        source.replace_range(
            start..start + line.len(),
            &format!("{}({}):", &parts[1], &parts[2]),
        );
    }
}
fn evaluate(
    ast: AstModule,
    globals: &Globals,
    base: Option<&FrozenModule>,
    imports: &HashMap<String, FrozenModule>,
    cx: &ContextData,
) -> Result<FrozenModule> {
    let modules = imports.iter().map(|(k, v)| (k.as_str(), v)).collect();
    Module::with_temp_heap(|m| {
        if let Some(b) = base {
            m.import_public_symbols(b)
        }
        {
            let loader = ReturnFileLoader { modules: &modules };
            let mut ev = Evaluator::new(&m);
            ev.extra = Some(cx);
            ev.set_loader(&loader);
            ev.eval_module(ast, globals).map_err(|e| anyhow!("{e}"))?;
        }
        m.freeze().map_err(|e| anyhow!("{e:?}"))
    })
}
fn external(sym: &str, adapters: Adapters) -> String {
    match sym {
        "with_cfg" => "forge_with_cfg".into(),
        "strip_prefix" => "struct(from_pkg=forge_strip_from_pkg)".into(),
        "env_vars" if adapters.datadog => "struct(PACKAGE_VERSION=None, CI_COMMIT_SHA=None)".into(),
        "selects" => "struct(with_or = forge_with_or, config_setting_group = builtin('config_setting_group'))".into(),
        "HOST_CONSTRAINTS" => json!([platform::OS,platform::CPU]).to_string(),
        _ if adapters.bazel => bazel::external(sym),
        _ => format!("builtin({sym:?})"),
    }
}
pub struct Loader {
    pub declarations_only: bool,
    pub preserve_output_labels: bool,
    pub resolution: bzlmod::Resolution,
    pub repository_config: Option<Box<Config>>,
    pub external_dir: Option<PathBuf>,
    pub go_repositories: HashSet<String>,
    pub deferred: BTreeSet<String>,
    src: PathBuf,
    globals: Globals,
    base: FrozenModule,
    pub rules: HashMap<String, Rule>,
    pub outputs: HashMap<String, String>,
    pub packages: IndexMap<String, String>,
    pub modules: IndexMap<String, FrozenModule>,
    module_paths: HashMap<String, usize>,
    loading: HashSet<String>,
    templates: HashMap<String, Rule>,
    configured_aliases: HashMap<String, conditions::ConfiguredAliases>,
    active_flags: Flags,
    node_flags: HashMap<String, Flags>,
    conditional: HashSet<String>,
    pub nodes: IndexMap<String, Rule>,
    pub watches: BTreeSet<String>,
    pub go_inputs: watches::Watches,
}
pub(crate) const GC_INTERVAL: usize = 64 << 20;

// Starlark collects at top-level statement boundaries, not in eval_function.
// Between calls the module must root every live value. Reacquire those values
// afterwards, since a collection can move them.
pub(crate) fn checkpoint(module: &Module, next: &mut usize) -> Result<()> {
    if module.heap().allocated_bytes() >= *next {
        Evaluator::new(module)
            .eval_module(
                parse("<analysis>", "pass\n".into())?,
                &GlobalsBuilder::new().build(),
            )
            .map_err(|e| anyhow!("analysis checkpoint: {e}"))?;
        let live = module.heap().allocated_bytes();
        *next = live.saturating_add((live / 2).clamp(GC_INTERVAL, 512 << 20));
    }
    Ok(())
}

impl Loader {
    pub fn new(src: &Path) -> Result<Self> {
        let globals = GlobalsBuilder::extended_by(&[
            LibraryExtension::StructType,
            LibraryExtension::SetType,
            LibraryExtension::Print,
        ])
        .with_namespace("json", bazel_json)
        .with(shared_bindings)
        .with(bindings)
        .build();
        let mut prelude = concat!(
            include_str!("cc.star"),
            include_str!("definitions.star"),
            include_str!("prelude.star")
        )
        .to_owned();
        for k in NATIVE.split_whitespace() {
            prelude += &format!("{k} = builtin('{k}')\n")
        }
        let pin = src.join(".bazelversion");
        let version = if pin.is_file() {
            fs::read_to_string(pin)?
        } else {
            String::new()
        };
        prelude += &format!(
            "native = struct(bazel_version={}, module_name=forge_module_name, module_version=forge_module_version, package_relative_label=package_relative_label, {})\n",
            serde_json::to_string(version.trim())?,
            NATIVE
                .split_whitespace()
                .chain([
                    "label_flag",
                    "package_name",
                    "glob",
                    "subpackages",
                    "package",
                    "exports_files",
                    "licenses",
                    "select"
                ])
                .map(|k| format!("{k}={k}"))
                .collect::<Vec<_>>()
                .join(",")
        );
        let base = evaluate(
            parse("prelude.star", prelude)?,
            &globals,
            None,
            &HashMap::new(),
            &Default::default(),
        )?;
        Ok(Self {
            resolution: Default::default(),
            repository_config: None,
            external_dir: None,
            go_repositories: Default::default(),
            deferred: Default::default(),
            declarations_only: false,
            preserve_output_labels: false,
            src: src.into(),
            globals,
            base,
            rules: Default::default(),
            outputs: Default::default(),
            packages: Default::default(),
            modules: Default::default(),
            module_paths: Default::default(),
            loading: Default::default(),
            templates: Default::default(),
            configured_aliases: Default::default(),
            active_flags: Default::default(),
            node_flags: Default::default(),
            conditional: Default::default(),
            nodes: Default::default(),
            watches: BTreeSet::from([".bazelversion".into()]),
            go_inputs: Default::default(),
        })
    }
    // Implementation origins are filenames, while loads are keyed by label.
    // Preserve first-match semantics when two labels resolve to the same file.
    fn insert_module(&mut self, label: &str, module: FrozenModule) {
        let (index, _) = self.modules.insert_full(label.to_owned(), module);
        self.module_paths.entry(filename(label)).or_insert(index);
    }
    fn module_by_path(&self, path: &str) -> Option<&FrozenModule> {
        self.modules
            .get_index(*self.module_paths.get(path)?)
            .map(|(_, m)| m)
    }
    pub fn path(&self, file: &str) -> PathBuf {
        if let Some(dir) = &self.external_dir {
            if file.starts_with("gazelle++go_deps+") {
                return dir.join(file);
            }
        }
        self.resolution.path(&self.src, file)
    }
    fn evaluate_rules(
        &mut self,
        path: &str,
        p: &str,
        flags: Flags,
        retry: &[String],
    ) -> Result<(FrozenModule, Vec<Rule>)> {
        self.watches.insert(path.into());
        self.go_inputs.path(&self.path(path))?;
        let source = fs::read_to_string(self.path(path)).with_context(|| path.to_owned())?;
        let ast = parse(path, source.clone())?;
        let mut imports = HashMap::new();
        let mut opaque: IndexMap<String, BTreeSet<String>> = IndexMap::new();
        for l in ast.loads() {
            let spec = l.module_id;
            let k = self.load_label(p, &label(p, spec))?;
            let k = if let Some(target) = self.resolution.legacy_cc_load(p, &k) {
                self.load_label(p, target)?
            } else {
                k
            };
            if self.resolution.rust.is_some() && rules_rs::is_module(&self.resolution, &k) {
                if !self.modules.contains_key(&k) {
                    let mut rules = HashMap::new();
                    for (path, source) in rules_rs::modules(&self.resolution, &k)? {
                        let module = evaluate(
                            parse(&path, source)?,
                            &self.globals,
                            Some(&self.base),
                            &rules,
                            &Default::default(),
                        )?;
                        rules.insert(path, module);
                    }
                    self.insert_module(
                        &k,
                        rules
                            .remove(&k)
                            .with_context(|| format!("unsupported rules_rs module {k}"))?,
                    );
                }
                imports.insert(spec.into(), self.modules[&k].clone());
                continue;
            }
            if self.declarations_only
                || k.starts_with('@')
                || self.resolution.adapters.opaque(basename(name(&k)))
            {
                opaque
                    .entry(spec.into())
                    .or_default()
                    .extend(l.symbols.values().map(|s| s.to_string()));
                continue;
            }
            validate(&k)?;
            if !self.modules.contains_key(&k) {
                ensure!(self.loading.insert(k.clone()), "load cycle through {k}");
                let module = self.load(&filename(&k), pkg(&k))?;
                self.insert_module(&k, module);
                self.loading.remove(&k);
            }
            imports.insert(spec.into(), self.modules[&k].clone());
        }
        let owner = bzlmod::external_path(p).map_or("_main", |(repo, _)| repo);
        let mut cx = ContextData {
            cc_runfiles: self.resolution.roots.contains_key(bzlmod::CC_RUNFILES),
            module: self
                .resolution
                .data
                .get("modules")
                .and_then(|modules| modules.get(owner))
                .map(|module| {
                    (
                        s(&module["name"]).to_owned(),
                        s(&module["version"]).to_owned(),
                    )
                }),
            aliases: bzlmod::external_path(p)
                .and_then(|(owner, _)| self.resolution.maps.get(owner))
                .cloned()
                .unwrap_or_default(),
            flags,
            retry_conditions: retry.iter().cloned().collect(),
            settings: self.resolution.settings.clone(),
            project_conditions: self.resolution.adapters.bazel,
            platform: self
                .resolution
                .target
                .clone()
                .unwrap_or_else(|| "@local_config_platform//:host".into()),
            declarations_only: self.declarations_only,
            src: self.path(p),
            pkg: p.into(),
            path: path.into(),
            ..Default::default()
        };
        for (k, syms) in opaque {
            let src = if let Some(source) = self.agent_module(&k)? {
                source
            } else {
                syms.iter()
                    .map(|n| format!("{n} = {}\n", external(n, self.resolution.adapters)))
                    .collect()
            };
            imports.insert(
                k.clone(),
                evaluate(
                    parse(&k, src)?,
                    &self.globals,
                    Some(&self.base),
                    &HashMap::new(),
                    &cx,
                )?,
            );
        }
        let mut module = evaluate(ast, &self.globals, Some(&self.base), &imports, &cx)?;
        let pending = cx.pending.take();
        // A cross-package config_setting can depend on transitioned flags
        // even if this package declares no settings of its own.
        if !pending.is_empty() {
            self.conditional.insert(p.to_owned());
        }
        // An alias can itself select its destination. Resolve local chains
        // until their destinations stop changing, then require a strict match.
        let mut rounds = 0;
        while !pending.is_empty() {
            let local = cx
                .rules
                .take()
                .into_iter()
                .map(|r| (r.key.clone(), r))
                .collect::<HashMap<_, _>>();
            let mut late = HashMap::new();
            for label in &pending {
                let Some(key) = self.condition_key(p, label)? else {
                    continue;
                };
                if let Some(rule) = self.condition_rule(&local, &key)? {
                    if rule.kind == "alias" && local.contains_key(&key) {
                        cx.provisional_aliases.insert(label.clone());
                    }
                    let matched = self
                        .condition_tests(&cx, &local, rule, &platform::conditions())?
                        .filter(|tests| !tests.is_empty());
                    late.insert(label.clone(), matched);
                }
            }
            cx.late = Some(late);
            cx.metadata.get_mut().clear();
            module = evaluate(
                parse(path, source.clone())?,
                &self.globals,
                Some(&self.base),
                &imports,
                &cx,
            )?;
            if cx.provisional_aliases.is_empty() {
                break;
            }
            if !cx.rules.get_mut().iter().any(|r| {
                r.kind == "alias"
                    && local
                        .get(&r.key)
                        .is_none_or(|old| old.attrs["actual"] != r.attrs["actual"])
            }) {
                cx.provisional_aliases.clear();
                cx.rules.get_mut().clear();
                cx.metadata.get_mut().clear();
                module = evaluate(
                    parse(path, source)?,
                    &self.globals,
                    Some(&self.base),
                    &imports,
                    &cx,
                )?;
                break;
            }
            rounds += 1;
            ensure!(
                rounds <= local.len(),
                "unstable condition aliases in {path}"
            );
        }
        self.watches.extend(cx.watches.into_inner());
        self.go_inputs.extend(cx.glob_inputs.into_inner());
        Ok((module, cx.rules.into_inner()))
    }
    fn load(&mut self, path: &str, p: &str) -> Result<FrozenModule> {
        let (module, rules) = self.evaluate_rules(path, p, Flags::default(), &[])?;
        for r in rules {
            if r.kind == "config_setting" && r.attrs["flag_values"].is_object() {
                self.conditional.insert(p.to_owned());
            }
            let k = r.key.clone();
            validate(&k)?;
            let mut outs = vec![];
            if r.implementation.is_some() {
                for (field, kind) in &r.schema {
                    match kind.as_str() {
                        "output" if !r.attrs[field].is_null() => {
                            outs.push(
                                r.attrs[field]
                                    .as_str()
                                    .context("expected output name")?
                                    .to_owned(),
                            );
                        }
                        "output_list" => outs.extend(strings(&r.attrs[field])),
                        _ => {}
                    }
                }
                for name in &outs {
                    ensure!(
                        !name.contains(':')
                            && !name.starts_with('@')
                            && name.split('/').all(|c| !matches!(c, "" | "." | "..")),
                        "invalid output name {name}"
                    );
                }
            } else {
                outs = strings(&r.attrs["outs"]);
                if let Some(o) = r.attrs["out"].as_str() {
                    outs.push(o.into())
                }
            }
            if r.kind == "java_binary" && r.implementation.is_none() {
                outs.push(format!("{}_deploy.jar", name(&k)))
            }
            for o in outs {
                let t = label(p, &o);
                validate(&t)?;
                ensure!(
                    self.outputs.insert(t.clone(), k.clone()).is_none(),
                    "multiple producers of {t}"
                )
            }
            ensure!(
                self.rules.insert(k.clone(), r).is_none(),
                "duplicate rule {k}"
            );
        }
        Ok(module)
    }
    pub(crate) fn flags_for(&self, key: &str) -> Option<&std::collections::BTreeMap<String, J>> {
        self.node_flags.get(key).map(|flags| flags.as_ref())
    }
    pub(crate) fn load_label(&mut self, from: &str, label: &str) -> Result<String> {
        if let Some(cfg) = &self.repository_config {
            self.resolution.load_label(cfg, from, label)
        } else {
            self.resolution.remap(from, label)
        }
    }
    pub fn package(&mut self, key: &str) -> Result<()> {
        let p = pkg(key);
        if !key.starts_with('@') {
            validate(key)?;
            if !self.packages.contains_key(p) {
                for b in ["BUILD.bazel", "BUILD"] {
                    let path = Path::new(p).join(b).display().to_string();
                    self.watches.insert(path.clone());
                    self.go_inputs.path(&self.path(&path))?;
                    if self.path(&path).is_file() {
                        self.packages.insert(p.into(), path.clone());
                        self.load(&path, p)?;
                        break;
                    }
                }
                ensure!(self.packages.contains_key(p), "no BUILD for {key}");
            }
        }
        Ok(())
    }
    pub fn unalias(&mut self, key: &str) -> Result<String> {
        let mut current = key.to_owned();
        let mut seen = HashSet::new();
        loop {
            self.package(&current)?;
            let Some(rule) = self.rules.get(&current).filter(|r| r.kind == "alias") else {
                return Ok(current);
            };
            ensure!(
                seen.insert(current.clone()),
                "alias cycle through {current}"
            );
            let rule = self.configured_rule(rule.clone(), self.active_flags.clone())?;
            rule.check_selection()?;
            let actual = rule.attrs["actual"]
                .as_str()
                .context("alias requires actual")?;
            let p = pkg(&current);
            current = self.load_label(p, &label(p, actual))?;
        }
    }
    pub fn visit(&mut self, key: &str) -> Result<String> {
        let resolved = self.resolve_module(key)?;
        let key = resolved.as_str();
        if self.deferred.contains(key) {
            return Ok(resolved);
        }
        let p = pkg(key);
        self.package(key)?;
        let k = self
            .outputs
            .get(key)
            .map(String::as_str)
            .unwrap_or(key)
            .to_owned();
        // Target queries distinguish sibling outputs. Build planning instead
        // schedules their shared producer and selects files during analysis.
        if self.preserve_output_labels && k != key {
            if !self.nodes.contains_key(key) {
                self.nodes.insert(
                    key.to_owned(),
                    Rule {
                        key: key.to_owned(),
                        kind: "generated".into(),
                        attrs: json!({}),
                        edges: IndexMap::from([("generator".into(), vec![k.clone()])]),
                        ..Default::default()
                    },
                );
                self.visit(&k)?;
            }
            return Ok(resolved);
        }
        let mut r = if let Some(rule) = self.templates.get(&k) {
            if self.node_flags.get(&k) == Some(&self.active_flags)
                && rule.attrs["_forge_transition"].is_null()
            {
                return Ok(k);
            }
            rule.clone()
        } else if self.nodes.contains_key(&k) {
            return Ok(k);
        } else if let Some(rule) = self.rules.remove(&k) {
            if rule.implementation.is_some()
                || self.conditional.contains(p)
                || matches!(rule.kind.as_str(), "alias" | "filegroup" | "genrule")
            {
                self.templates.insert(k.clone(), rule.clone());
            }
            rule
        } else {
            let kind = if k.starts_with('@') {
                "external"
            } else if self.path(&filename(&k)).is_file() {
                "source"
            } else {
                bail!("missing target {k}")
            };
            Rule {
                key: k.clone(),
                kind: kind.into(),
                attrs: json!({}),
                ..Default::default()
            }
        };
        let incoming = self.active_flags.clone();
        let flags = self
            .transition_flags(&r, &r.attrs["_forge_transition"])
            .with_context(|| format!("unsupported configuration transition for {k}"))?;
        let original = k;
        let k = if let Some(first) = self.node_flags.get(&original) {
            if first == &flags {
                return Ok(original);
            }
            let variant = format!(
                "{}~cfg-{}",
                original,
                sha(serde_json::to_vec(flags.as_ref())?)
            );
            ensure!(
                !self.rules.contains_key(&variant) && !self.outputs.contains_key(&variant),
                "configured label collides with target {variant}"
            );
            if let Some(existing) = self.nodes.get(&variant) {
                ensure!(
                    existing.attrs["_forge_original_label"] == original,
                    "configured label collision"
                );
                return Ok(variant);
            }
            variant
        } else {
            original.clone()
        };
        r = self.configured_rule(r, flags.clone())?;
        if k != original {
            ensure!(
                r.implementation.is_some() || matches!(r.kind.as_str(), "alias" | "filegroup"),
                "multiple configurations required for {original}"
            );
            r.attrs["_forge_original_label"] = json!(original);
            r.key = k.clone();
        }
        if let Some(value) = flags.get(&original) {
            if r.attrs["_forge_label_setting"] == true {
                r.attrs["actual"] = value.clone();
            } else {
                r.attrs["build_setting_default"] = value.clone();
            }
        }
        self.node_flags.insert(k.clone(), flags.clone());
        r.check_selection()?;
        if let Some(feature) = r.attrs["_forge_unsupported"].as_str() {
            bail!("unsupported {feature} for {k}");
        }
        let mut refs = r.refs();
        self.agent_deps(&r, &mut refs);
        self.nodes.insert(k.clone(), r);
        for (field, labels) in refs {
            self.active_flags = flags.clone();
            if !labels.is_empty()
                && !self.nodes[&k].attrs["_forge_attr_transitions"][&field].is_null()
            {
                let rule = self.nodes[&k].clone();
                self.active_flags = self
                    .transition_flags(&rule, &rule.attrs["_forge_attr_transitions"][&field])
                    .with_context(|| format!("configuration transition on {k}.{field}"))?;
            }
            // A file-valued label may only be inspected as a label. For
            // same-package implicit inputs, check existence when staging
            // the file rather than while constructing the Target.
            if list(&self.nodes[&k].attrs["_forge_single_files"])
                .iter()
                .any(|v| v == &field)
            {
                for key in &labels {
                    if pkg(key) == p
                        && key.starts_with("//")
                        && !self.rules.contains_key(key)
                        && !self.nodes.contains_key(key)
                        && !self.outputs.contains_key(key)
                    {
                        validate(key)?;
                        let path = filename(key);
                        if !self.path(&path).try_exists()? {
                            self.watches.insert(path);
                            self.nodes.insert(
                                key.clone(),
                                Rule {
                                    key: key.clone(),
                                    kind: "source".into(),
                                    attrs: json!({"_forge_implicit_input":true}),
                                    ..Default::default()
                                },
                            );
                        }
                    }
                }
            }
            let deps = labels
                .iter()
                .map(|x| self.visit_dep(p, x))
                .collect::<Result<Vec<_>>>()
                .with_context(|| format!("{k}.{field}"))?;
            self.nodes[&k].edges.insert(field, deps);
        }
        self.active_flags = incoming;
        Ok(k)
    }
    // Metadata edges are consumed by aspects. Keep them out of ordinary
    // action inputs when no target in this graph requests an aspect.
    pub fn attach_metadata(&mut self) -> Result<()> {
        if !self
            .nodes
            .values()
            .any(|r| r.attrs["_forge_aspects"].is_object())
        {
            return Ok(());
        }
        let targets: Vec<_> = self
            .nodes
            .values()
            .filter(|r| !r.metadata.is_empty())
            .map(|r| (r.key.clone(), r.metadata.clone()))
            .collect();
        for (key, labels) in targets {
            let from = pkg(&key);
            let mut deps = vec![];
            let mut refs = vec![];
            for raw in labels {
                let name = label(from, &raw);
                let dep = self.visit_dep(from, &name)?;
                if dep != key {
                    deps.push(dep);
                    refs.push(raw);
                }
            }
            let r = &mut self.nodes[&key];
            r.attrs["package_metadata"] = json!(refs);
            if !r.schema.is_empty() {
                r.schema
                    .insert("package_metadata".into(), "label_list".into());
            }
            r.edges.insert("package_metadata".into(), deps);
        }
        Ok(())
    }
    pub fn commands<'v>(
        &self,
        module: &Module<'v>,
        next_gc: &mut usize,
        r: &Rule,
        inputs: &J,
        directory: &str,
        edges: &J,
        owners: &HashMap<String, String>,
        selected: &J,
        aspect_nodes: impl Fn(&str, &J, &mut dyn FnMut(J) -> Result<()>) -> Result<()>,
    ) -> Result<J> {
        let (path, func) = r.implementation.as_ref().unwrap();
        let m = self.module_by_path(path).context("rule module")?;
        let imp = m.get_any_visibility(func)?.0;
        let run = self.base.get("record_commands")?;
        {
            let h = module.heap();
            let mappings = RuleMappings {
                repositories: &self.resolution.maps,
                package: pkg(&r.key),
                cc_runfiles: self.resolution.roots.contains_key(bzlmod::CC_RUNFILES),
                owners,
            };
            let variables = {
                let mut variables = json!(self.resolution.settings.defines);
                variables["TARGET_CPU"] = platform::TARGET_CPU.into();
                variables["COMPILATION_MODE"] = self.resolution.settings.mode().into();
                variables["BINDIR"] = analysis::bin_for(r).trim_end_matches('/').into();
                variables["GENDIR"] = variables["BINDIR"].clone();
                variables
            };
            // Root shared input Files on the module. Collection may move
            // them between aspect batches, so fetch the cache after each checkpoint.
            if module.get("input_files").is_none() {
                module.set("input_files", h.alloc(json!({})));
            }
            module.set("aspect_actions", h.alloc(json!([])));
            module.set("aspect_imports", h.alloc(json!({})));
            module.set("aspect_results", h.alloc(json!({})));
            if let Some(fields) = r.attrs["_forge_aspects"]
                .as_object()
                .filter(|f| !f.is_empty())
            {
                let apply = self.base.get("apply_aspect")?;
                for (field, specs) in fields {
                    let mut scope = String::new();
                    for (index, spec) in list(specs).iter().enumerate() {
                        let path = s(&spec["origin"]);
                        let func = s(&spec["func"]);
                        let aspect = self
                            .module_by_path(path)
                            .with_context(|| format!("aspect module {path}"))?
                            .get_any_visibility(func)?
                            .0;
                        let mut params = json!({"schema":{},"values":{},"files":{},"edges":{}});
                        for (name, spec_key) in spec["inputs"].as_object().into_iter().flatten() {
                            let key = s(spec_key);
                            params["schema"][name] = json!(r.schema[key]);
                            if let Some(value) = r.attrs.get(key) {
                                params["values"][name] = value.clone();
                            }
                            if let Some(value) = inputs.get(key) {
                                params["files"][name] = value.clone();
                            }
                            if let Some(value) = edges.get(key) {
                                params["edges"][name] = value.clone();
                            }
                        }
                        // The same configured target may be reached from multiple
                        // rules or fields. Prior aspects can contribute providers.
                        let binding = &selected["aspects"][field][index.to_string()];
                        scope = sha(serde_json::to_vec(&(
                            &scope, path, func, &params, binding, &variables,
                        ))?);
                        let output_dir = format!(
                            "{directory}/_forge_aspects/{}",
                            sha(serde_json::to_vec(&(&r.key, field, index))?)
                        );
                        aspect_nodes(field, spec, &mut |nodes| {
                            checkpoint(module, next_gc)?;
                            let mut ev = Evaluator::new(module);
                            ev.extra = Some(&mappings);
                            let args = [
                                h.access_owned_frozen_value(&aspect),
                                h.alloc(nodes),
                                module.get("providers").context("analysis providers")?,
                                module.get("input_files").context("analysis input files")?,
                                module.get("aspect_results").context("aspect results")?,
                                h.alloc(field.as_str()),
                                h.alloc(index as i32),
                                h.alloc(binding),
                                module.get("aspect_actions").context("aspect actions")?,
                                h.alloc(output_dir.as_str()),
                                h.alloc(&variables),
                                Value::new_bool(!self.resolution.maps.is_empty()),
                                h.alloc(&params),
                                module.get("aspect_cache").context("aspect cache")?,
                                module.get("aspect_imports").context("aspect imports")?,
                                h.alloc(scope.as_str()),
                                h.alloc(r.key.as_str()),
                            ];
                            ev.eval_function(h.access_owned_frozen_value(&apply), &args, &[])
                                .map_err(|e| anyhow!("aspect {path}%{func}: {e}"))?;
                            Ok(())
                        })?;
                    }
                }
            }
            let mut ev = Evaluator::new(module);
            ev.extra = Some(&mappings);
            let args = [
                h.access_owned_frozen_value(&imp),
                h.alloc(json!(r.schema)),
                h.alloc(&r.attrs),
                h.alloc(inputs),
                h.alloc(directory),
                h.alloc(pkg(&r.key)),
                h.alloc(selected),
                h.alloc(edges),
                h.alloc(&r.key),
                module.get("providers").context("analysis providers")?,
                module.get("input_files").context("analysis input files")?,
                h.alloc(&variables),
                module.get("aspect_results").context("aspect results")?,
                Value::new_bool(!self.resolution.maps.is_empty()),
                h.alloc(r.kind.as_str()),
                module.get("aspect_actions").context("aspect actions")?,
                h.alloc(
                    self.packages
                        .get(pkg(&r.key))
                        .map(String::as_str)
                        .unwrap_or_default(),
                ),
            ];
            let mut result = ev
                .eval_function(h.access_owned_frozen_value(&run), &args, &[])
                .map_err(|e| anyhow!("{e}"))?
                .to_json_value()?;
            result["aspect_imports"] = module
                .get("aspect_imports")
                .context("aspect imports")?
                .to_json_value()?;
            module.set("aspect_imports", Value::new_none());
            module.set("aspect_results", Value::new_none());
            module.set("aspect_actions", Value::new_none());
            Ok(result)
        }
    }
}
