use super::*;
use starlark::{
    any::ProvidesStaticType,
    environment::{FrozenModule, Globals, GlobalsBuilder, LibraryExtension, Module},
    eval::{Evaluator, ReturnFileLoader},
    starlark_module,
    syntax::{AstModule, Dialect},
    values::{Value, dict::DictRef, none::NoneType},
};
use std::cell::RefCell;
const OPAQUE: &str = "dd_cc_packaged.bzl dd_collect_dependencies.bzl ebpf.bzl platform_install.bzl verify.bzl runtime_compilation.bzl cgo_godefs.bzl release_archive.bzl rust_bootstrap.bzl rule_size_test.bzl windows_llvm_alias.bzl win_res.bzl winsdk_toolchain.bzl bazel_cc_build_info.bzl bazel_java_build_info.bzl xcode_version_flag.bzl proguard.bzl";
const NATIVE: &str = "sh_binary sh_test forge_toolchain alias filegroup genrule genquery config_setting package_group platform toolchain_type constraint_setting constraint_value toolchain test_suite environment";
const EDGES: &str = "src srcs deps hdrs textual_hdrs implementation_deps runtime_deps resources exports tools actual data plugins exported_plugins jars proto embed embedsrcs tool cdeps input shared_library dynamic_deps";
const RUST_ATTR: &str = "crate proc_macro_deps rustc_env_files rustc_env aliases build_script_env build_script_env_files links version use_libtest_harness";
const ATTR: &str = "_forge_platform values flag_values define_values compile_data crate_features crate_name edition rustc_flags out outs cmd main_class processor_class linkshared linkopts copts conlyopts defines content is_executable crate_root strip_import_prefix import_prefix strip_prefix executable resource_strip_prefix includes local_defines dev_build importpath importmap gotags gc_linkopts gc_goopts x_defs cgo basename args main cppopts cxxopts clinkopts importpath_aliases shared_lib_name core toolchain toolchain_type target_settings exec_compatible_with target_compatible_with constraint_values parents constraint_setting exec_properties toolchains executables";
pub fn label(pkg: &str, n: &str) -> String {
    let n = n
        .strip_prefix("@io_bazel//")
        .map(|x| format!("//{x}"))
        .or_else(|| {
            n.strip_prefix("@remoteapis//")
                .map(|x| format!("//third_party/remoteapis{x}"))
        })
        .unwrap_or_else(|| n.to_owned());
    if n.starts_with('@') || n.starts_with("//") && n.contains(':') {
        n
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
}
impl Rule {
    pub fn refs(&self) -> IndexMap<String, Vec<String>> {
        let fields: Vec<_> = if self.schema.is_empty() {
            EDGES.split_whitespace().collect()
        } else {
            self.schema
                .iter()
                .filter(|(_, v)| matches!(v.as_str(), "label" | "label_list"))
                .map(|(k, _)| k.as_str())
                .collect()
        };
        let mut fields = fields;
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
                let v = if a.is_string() {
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
#[derive(ProvidesStaticType, Default)]
struct ContextData {
    platform: String,
    declarations_only: bool,
    src: PathBuf,
    pkg: String,
    path: String,
    rules: RefCell<Vec<Rule>>,
    watches: RefCell<BTreeSet<String>>,
    glob_inputs: RefCell<go_cache::Watches>,
}
fn context<'a>(eval: &'a Evaluator) -> &'a ContextData {
    eval.extra.unwrap().downcast_ref().unwrap()
}
#[starlark_module]
fn bindings(builder: &mut GlobalsBuilder) {
    fn forge_definition(
        implementation: Value,
        eval: &mut Evaluator,
    ) -> anyhow::Result<Vec<String>> {
        let n = implementation
            .function_name()
            .context("expected function")?;
        let base = n.trim_matches('_');
        Ok(vec![
            context(eval).path.clone(),
            n.into(),
            base.strip_suffix("_impl").unwrap_or(base).into(),
        ])
    }
    fn forge_platform(eval: &mut Evaluator) -> anyhow::Result<String> {
        Ok(context(eval).platform.clone())
    }
    fn forge_label(value: &str, eval: &mut Evaluator) -> anyhow::Result<String> {
        Ok(label(&context(eval).pkg, value))
    }
    fn forge_record(
        kind: &str,
        attrs: Value,
        schema: Value,
        implementation: Value,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        let cx = context(eval);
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
        for (k, v) in DictRef::from_value(attrs).context("attributes")?.iter() {
            let k = k.unpack_str().context("attribute name")?;
            if k == "name" {
                id = Some(label(&cx.pkg, v.unpack_str().context("name")?))
            } else if ((kind.starts_with("rust_") || kind == "cargo_build_script")
                && RUST_ATTR.split_whitespace().any(|a| a == k))
                || schema.contains_key(k)
                || EDGES
                    .split_whitespace()
                    .chain(ATTR.split_whitespace())
                    .any(|x| x == k)
            {
                values[k] = v.to_json_value()?;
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
                ..Default::default()
            });
        }
        Ok(NoneType)
    }
    fn forge_glob(
        include: Value,
        exclude: Value,
        eval: &mut Evaluator,
    ) -> anyhow::Result<Vec<String>> {
        let cx = context(eval);
        let folder = cx.src.clone();
        let excludes = strings(&exclude.to_json_value()?)
            .iter()
            .map(|x| glob::Pattern::new(x))
            .collect::<Result<Vec<_>, _>>()?;
        let mut files = BTreeSet::new();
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
            for f in glob::glob_with(
                &pat,
                glob::MatchOptions {
                    require_literal_separator: true,
                    ..glob::MatchOptions::new()
                },
            )? {
                let f = f?;
                if f.is_symlink() {
                    cx.glob_inputs.borrow_mut().path(&f)?;
                    watches.insert(f.display().to_string());
                }
                if !f.is_file() {
                    continue;
                }
                let rel = f.strip_prefix(&folder)?;
                if excludes.iter().any(|e| e.matches_path(rel)) {
                    continue;
                }
                if rel
                    .ancestors()
                    .skip(1)
                    .filter(|p| !p.as_os_str().is_empty())
                    .any(|p| {
                        ["BUILD", "BUILD.bazel"]
                            .iter()
                            .any(|b| folder.join(p).join(b).is_file())
                    })
                {
                    continue;
                }
                files.insert(rel.display().to_string());
            }
        }
        Ok(files.into_iter().collect())
    }
}
fn parse(path: &str, src: String) -> Result<AstModule> {
    AstModule::parse(path, src, &Dialect::Extended).map_err(|e| anyhow!("{e}"))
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
fn external(sym: &str) -> String {
    match sym {
        "with_cfg" => "forge_with_cfg".into(),
        "strip_prefix" => "struct(from_pkg=forge_strip_from_pkg)".into(),
        "env_vars" => "struct(PACKAGE_VERSION=None, CI_COMMIT_SHA=None)".into(),
        "selects" => "struct(with_or = forge_with_or, config_setting_group = builtin('config_setting_group'))".into(),
        "HOST_CONSTRAINTS" => json!([platform::OS,platform::CPU]).to_string(),
        "MINIMUM_JAVA_COMPILATION_RUNTIME_VERSION" => "25".into(),
        "MINIMUM_JAVA_RUNTIME_VERSION" => "8".into(),
        "DEFAULT_TOOLCHAIN_CONFIGURATION" => "dict(jvm_opts=[])".into(),
        "WINDOWS_RESOURCE_COMPILER_TOOLCHAIN_TYPE" => "'//tools/res:toolchain_type'".into(),
        _ => format!("builtin({sym:?})"),
    }
}
pub struct Loader {
    pub declarations_only: bool,
    pub resolution: bzlmod::Resolution,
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
    loading: HashSet<String>,
    pub nodes: IndexMap<String, Rule>,
    pub watches: BTreeSet<String>,
    pub go_inputs: go_cache::Watches,
}
impl Loader {
    pub fn new(src: &Path) -> Result<Self> {
        let globals = GlobalsBuilder::extended_by(&[
            LibraryExtension::StructType,
            LibraryExtension::Json,
            LibraryExtension::SetType,
        ])
        .with(bindings)
        .build();
        let mut prelude = format!(
            "_HOST_CONDITIONS = {}\n{}",
            json!(platform::conditions()),
            include_str!("prelude.star")
        );
        for k in NATIVE.split_whitespace() {
            prelude += &format!("{k} = builtin('{k}')\n")
        }
        prelude += &format!(
            "native = struct({})\n",
            NATIVE
                .split_whitespace()
                .chain([
                    "package_name",
                    "glob",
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
            external_dir: None,
            go_repositories: Default::default(),
            deferred: Default::default(),
            declarations_only: false,
            src: src.into(),
            globals,
            base,
            rules: Default::default(),
            outputs: Default::default(),
            packages: Default::default(),
            modules: Default::default(),
            loading: Default::default(),
            nodes: Default::default(),
            watches: Default::default(),
            go_inputs: Default::default(),
        })
    }
    pub fn path(&self, file: &str) -> PathBuf {
        if let Some(dir) = &self.external_dir {
            if file.starts_with("gazelle++go_deps+") {
                return dir.join(file);
            }
        }
        self.resolution.path(&self.src, file)
    }
    fn resolve_module(&mut self, key: &str) -> Result<String> {
        let Some(dir) = &self.external_dir else {
            return Ok(key.into());
        };
        if let Some(local) = key.strip_prefix("@@//") {
            return Ok(label("", &format!("//{local}")));
        }
        let Some((repo, target)) = key.strip_prefix('@').and_then(|v| v.split_once("//")) else {
            return Ok(key.into());
        };
        let repo = format!("gazelle++go_deps+{repo}");
        ensure!(!repo.contains('/'), "invalid repository {repo}");
        let local = label("", &format!("//{target}"));
        let path = Path::new(&repo).join(pkg(&local));
        let mapped = format!("//{}:{}", path.display(), name(&local));
        let exists = dir.join(&repo).is_dir();
        if !exists && self.go_repositories.contains(&repo) {
            self.deferred.insert(mapped.clone());
            return Ok(mapped);
        }
        self.go_inputs.path(&dir.join(&repo))?;
        Ok(if exists { mapped } else { key.into() })
    }
    fn load(&mut self, path: &str, p: &str) -> Result<FrozenModule> {
        self.watches.insert(path.into());
        self.go_inputs.path(&self.path(path))?;
        let ast = parse(
            path,
            fs::read_to_string(self.path(path)).with_context(|| path.to_owned())?,
        )?;
        let mut imports = HashMap::new();
        let mut opaque: IndexMap<String, BTreeSet<String>> = IndexMap::new();
        for l in ast.loads() {
            let spec = l.module_id;
            let k = self.resolution.remap(p, &label(p, spec))?;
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
                    self.modules.insert(
                        k.clone(),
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
                || OPAQUE
                    .split_whitespace()
                    .any(|f| name(&k).rsplit('/').next() == Some(f))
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
                self.modules.insert(k.clone(), module);
                self.loading.remove(&k);
            }
            imports.insert(spec.into(), self.modules[&k].clone());
        }
        let cx = ContextData {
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
            if k == "@dd_release_json//:release_json.bzl" {
                self.watches.insert("release.json".into());
                self.go_inputs.path(&self.src.join("release.json"))?;
                let content = fs::read_to_string(self.src.join("release.json"))?;
                let src = format!("release_json = json.decode({:?})", content);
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
                continue;
            }
            let src = syms
                .iter()
                .map(|n| format!("{n} = {}\n", external(n)))
                .collect();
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
        let module = evaluate(ast, &self.globals, Some(&self.base), &imports, &cx)?;
        self.watches.extend(cx.watches.into_inner());
        self.go_inputs.extend(cx.glob_inputs.into_inner());
        for r in cx.rules.into_inner() {
            let k = r.key.clone();
            validate(&k)?;
            let mut outs = strings(&r.attrs["outs"]);
            if let Some(o) = r.attrs["out"].as_str() {
                outs.push(o.into())
            }
            if r.kind == "java_binary" {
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
        if self.nodes.contains_key(&k) {
            return Ok(k);
        }
        let r = if let Some(rule) = self.rules.remove(&k) {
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
        let mut refs = r.refs();
        if self.external_dir.is_some() && r.kind == "go_proto_library" {
            // Generated code imports these even when the .proto itself has no imports.
            for path in ["reflect/protoreflect", "runtime/protoimpl"] {
                refs.entry("deps".into())
                    .or_default()
                    .push(format!("@org_golang_google_protobuf//{path}"));
            }
        }
        self.nodes.insert(k.clone(), r);
        for (field, labels) in refs {
            let deps = labels
                .iter()
                .map(|x| {
                    if p.starts_with("gazelle++go_deps+")
                        && x.starts_with("//")
                        && !x.starts_with("//gazelle++go_deps+")
                    {
                        let repo = p.split('/').next().unwrap();
                        let dep = Path::new(repo).join(pkg(x));
                        return self.visit(&format!("//{}:{}", dep.display(), name(x)));
                    }
                    self.visit(&self.resolution.remap(p, x)?)
                })
                .collect::<Result<Vec<_>>>()
                .with_context(|| format!("{k}.{field}"))?;
            self.nodes[&k].edges.insert(field, deps);
        }
        Ok(k)
    }
    pub fn provider(&self, r: &Rule, paths: &J) -> Result<J> {
        let (path, func) = r
            .implementation
            .as_ref()
            .context("toolchain implementation must be a Starlark rule")?;
        let m = self
            .modules
            .iter()
            .find(|(k, _)| filename(k) == *path)
            .context("toolchain rule module")?
            .1;
        let imp = m.get_any_visibility(func)?.0;
        let run = self.base.get("toolchain_info")?;
        Module::with_temp_heap(|module| {
            let h = module.heap();
            let mut ev = Evaluator::new(&module);
            let args = [
                h.access_owned_frozen_value(&imp),
                h.alloc(&r.attrs),
                h.alloc(paths),
            ];
            ev.eval_function(h.access_owned_frozen_value(&run), &args, &[])
                .map_err(|e| anyhow!("{e}"))?
                .to_json_value()
        })
    }
    pub fn commands<'v>(
        &self,
        module: &Module<'v>,
        providers: Value<'v>,
        r: &Rule,
        inputs: &J,
        out: &str,
        owners: &J,
        selected: &J,
    ) -> Result<J> {
        let (path, func) = r.implementation.as_ref().unwrap();
        let m = self
            .modules
            .iter()
            .find(|(k, _)| filename(k) == *path)
            .context("rule module")?
            .1;
        let imp = m.get_any_visibility(func)?.0;
        let run = self.base.get("record_commands")?;
        {
            let h = module.heap();
            let mut ev = Evaluator::new(module);
            let args = [
                h.access_owned_frozen_value(&imp),
                h.alloc(json!(r.schema)),
                h.alloc(&r.attrs),
                h.alloc(inputs),
                h.alloc(out),
                h.alloc(pkg(&r.key)),
                h.alloc(owners),
                h.alloc(
                    selected["types"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(k, v)| (k.clone(), v["provider"].clone()))
                        .collect::<J>(),
                ),
                h.alloc(json!(r.edges)),
                h.alloc(&r.key),
                providers,
            ];
            ev.eval_function(h.access_owned_frozen_value(&run), &args, &[])
                .map_err(|e| anyhow!("{e}"))?
                .to_json_value()
        }
    }
}
