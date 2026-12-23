use super::*;
use starlark::{
    any::ProvidesStaticType,
    environment::{FrozenModule, Globals},
    eval::ReturnFileLoader,
    starlark_module,
    values::{Value, none::NoneType},
};
use std::cell::RefCell;

#[derive(Default, ProvidesStaticType)]
struct Emissions {
    owner: String,
    package: String,
    rows: RefCell<Vec<J>>,
    defer: bool,
    prefix: String,
    work: PathBuf,
    missing: RefCell<Option<String>>,
    cfg: Config,
    inputs: RefCell<BTreeMap<PathBuf, String>>,
}

pub(super) fn directory_entries(eval: &Evaluator, path: &str) -> Result<BTreeMap<String, bool>> {
    if let Some(entries) = staged_entries(eval, path)? {
        return Ok(entries);
    }
    let ctx = eval.extra.unwrap().downcast_ref::<Emissions>().unwrap();
    let entries = repository::op(
        &ctx.cfg,
        &ctx.work,
        &mut ctx.inputs.borrow_mut(),
        "readdir",
        &json!({"path":path}),
    )?;
    Ok(serde_json::from_value(entries)?)
}

// A path may have been created before a download/extraction. Consult the
// current staging dictionary whenever a child or directory is requested.
pub(super) fn staged_entries(
    eval: &Evaluator,
    path: &str,
) -> Result<Option<std::collections::BTreeMap<String, bool>>> {
    let ctx = eval.extra.unwrap().downcast_ref::<Emissions>().unwrap();
    let Ok(dir) = Path::new(path).strip_prefix(&ctx.work) else {
        return Ok(None);
    };
    let mut entries = std::collections::BTreeMap::new();
    if let Some(files) = eval
        .module()
        .get("forge_staged_files")
        .and_then(starlark::values::dict::DictRef::from_value)
    {
        for key in files.keys() {
            let name = key.unpack_str().context("staged file name")?;
            if !name.starts_with(dir.to_str().context("staged path")?) {
                continue;
            }
            let item = relative(name)?;
            let Ok(child) = item.strip_prefix(dir) else {
                continue;
            };
            let mut parts = child.iter();
            let first = parts
                .next()
                .map_or(Ok(""), |v| v.to_str().context("staged path"))?;
            entries.insert(first.to_owned(), parts.next().is_some());
        }
    }
    Ok(Some(entries))
}

pub(super) fn path_status(eval: &Evaluator, path: &str) -> Result<(bool, bool)> {
    let ctx = eval.extra.unwrap().downcast_ref::<Emissions>().unwrap();
    if let Some(entries) = staged_entries(eval, path)? {
        let exists = !entries.is_empty() || Path::new(path) == ctx.work;
        return Ok((exists, exists && !entries.contains_key("")));
    }
    let file = repository::op(
        &ctx.cfg,
        &ctx.work,
        &mut ctx.inputs.borrow_mut(),
        "exists",
        &json!({"path":path}),
    )?;
    Ok((
        file.is_string(),
        file.as_str()
            .is_some_and(|v| Path::new(v).is_absolute() && Path::new(v).is_dir()),
    ))
}

// Bazel sorts object keys recursively. Extensions compare encoded declarations
// to lockfile entries that may have been constructed in a different order.
#[starlark_module]
fn bazel_json(builder: &mut GlobalsBuilder) {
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
fn bindings(builder: &mut GlobalsBuilder) {
    fn forge_repository_name(name: &str, eval: &mut Evaluator) -> anyhow::Result<String> {
        let ctx = eval.extra.unwrap().downcast_ref::<Emissions>().unwrap();
        Ok(format!("{}{name}", ctx.prefix))
    }
    fn forge_workdir(eval: &mut Evaluator) -> anyhow::Result<String> {
        let ctx = eval.extra.unwrap().downcast_ref::<Emissions>().unwrap();
        Ok(ctx
            .work
            .to_str()
            .context("non-UTF8 scratch path")?
            .to_owned())
    }
    fn forge_stage_files<'v>(
        files: Value<'v>,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> anyhow::Result<NoneType> {
        eval.module().set("forge_staged_files", files);
        Ok(NoneType)
    }
    fn forge_repo_path<'v>(
        path: &str,
        exists: bool,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> anyhow::Result<Value<'v>> {
        let (staged, is_dir) = if !Path::new(path).is_absolute() || path.starts_with("//") {
            (
                false,
                staged_entries(eval, path)?.is_some_and(|e| !e.contains_key("")),
            )
        } else {
            path_status(eval, path)?
        };
        let exists = exists || staged;
        Ok(eval.heap().alloc_simple(repository::RepoPath {
            path: path.into(),
            exists,
            is_dir,
        }))
    }
    fn forge_tag_label<'v>(
        label: &str,
        heap: starlark::values::Heap<'v>,
    ) -> anyhow::Result<Value<'v>> {
        Ok(heap.alloc_simple(label::TagLabel(label.into())))
    }
    fn forge_extension_label<'v>(
        label: &str,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> anyhow::Result<Value<'v>> {
        let ctx = eval.extra.unwrap().downcast_ref::<Emissions>().unwrap();
        let loc = eval.call_stack_top_location();
        let package = loc
            .as_ref()
            .map(|loc| loader::pkg(loc.file.filename()))
            .unwrap_or("");
        let (owner, pkg) = external_path(package).unwrap_or(("", package));
        let label = loader::label(pkg, label);
        let canonical = if let Some((alias, path)) =
            label.strip_prefix('@').and_then(|s| s.split_once("//"))
            && let Some(repo) = ctx.cfg.resolved.maps.get(owner).and_then(|m| m.get(alias))
        {
            format!("@@{repo}//{path}")
        } else if !owner.is_empty() && label.starts_with("//") {
            format!("@@{owner}{label}")
        } else {
            label
        };
        Ok(eval.heap().alloc_simple(label::TagLabel(canonical)))
    }
    fn forge_label_default(label: &str, eval: &mut Evaluator) -> anyhow::Result<String> {
        let ctx = eval.extra.unwrap().downcast_ref::<Emissions>().unwrap();
        let package = external_path(&ctx.package).map_or(ctx.package.as_str(), |v| v.1);
        let label = if label.is_empty() || label.starts_with('@') {
            label.to_owned()
        } else {
            loader::label(package, label)
        };
        Ok(if label.starts_with("//") && !ctx.owner.is_empty() {
            format!("@@{}{label}", ctx.owner)
        } else {
            label
        })
    }
    fn forge_repo(op: &str, spec: Value, eval: &mut Evaluator) -> anyhow::Result<String> {
        let ctx = eval.extra.unwrap().downcast_ref::<Emissions>().unwrap();
        let data = repository::op(
            &ctx.cfg,
            &ctx.work,
            &mut ctx.inputs.borrow_mut(),
            op,
            &spec.to_json_value()?,
        )
        .inspect_err(|err| {
            if let Some(Required(name)) = err.downcast_ref() {
                *ctx.missing.borrow_mut() = Some(name.clone());
            }
        })?;
        Ok(serde_json::to_string(&data)?)
    }
    // Freeze the rule and its arguments, including Label values, with the
    // extension invocation. A demand for a sibling must not replay the extension.
    fn forge_defer_repository<'v>(
        name: &str,
        run: Value<'v>,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> anyhow::Result<bool> {
        let ctx = eval.extra.unwrap().downcast_ref::<Emissions>().unwrap();
        if !ctx.defer {
            return Ok(false);
        }
        valid_name(name)?;
        eval.module().set(&format!("repo_{name}"), run);
        ctx.rows
            .borrow_mut()
            .push(json!({"rule":"deferred","attrs":{"name":name}}));
        Ok(true)
    }
    fn forge_has_repository(name: &str, eval: &mut Evaluator) -> anyhow::Result<bool> {
        let ctx = eval.extra.unwrap().downcast_ref::<Emissions>().unwrap();
        Ok(ctx.rows.borrow().iter().any(|e| e["attrs"]["name"] == name))
    }
    fn forge_emit_repository(
        rule: &str,
        attrs: Value,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        let emitted = eval.extra.unwrap().downcast_ref::<Emissions>().unwrap();
        emitted
            .rows
            .borrow_mut()
            .push(json!({"rule":rule,"attrs":attrs.to_json_value()?}));
        Ok(NoneType)
    }
}
struct Runtime<'a> {
    cfg: &'a Config,
    resolution: &'a Resolution,
    globals: Globals,
    inputs: &'a mut BTreeMap<PathBuf, String>,
    loading: HashSet<String>,
    modules: HashMap<String, FrozenModule>,
}
impl Runtime<'_> {
    fn load(&mut self, label: &str) -> Result<FrozenModule> {
        if let Some(m) = self.modules.get(label) {
            return Ok(m.clone());
        }
        ensure!(
            self.loading.insert(label.into()),
            "extension load cycle at {label}"
        );
        let builtin =
            label == "<extension>" || label.starts_with("@bazel_tools//tools/build_defs/repo:");
        let source = if builtin {
            let version = self.cfg.src.join(".bazelversion");
            let pin = if version.is_file() {
                let text = fs::read_to_string(&version)?;
                self.inputs.insert(version, sha(&text));
                text
            } else {
                String::new()
            };
            format!(
                "native = struct(bazel_version = {})\n{}",
                serde_json::to_string(pin.trim())?,
                concat!(
                    include_str!("../cc.star"),
                    include_str!("../definitions.star"),
                    include_str!("extension.star")
                )
            )
        } else {
            let path = self
                .resolution
                .path(&self.cfg.src, &file_label(label)?.to_string_lossy());
            let text = fs::read_to_string(&path).with_context(|| path.display().to_string())?;
            self.inputs.insert(path, sha(&text));
            text
        };
        let ast = loader::parse(label, source)?;
        let mut imports = HashMap::new();
        for l in ast.loads() {
            let pkg = loader::pkg(label);
            let dep = self
                .resolution
                .remap(pkg, &loader::label(pkg, l.module_id))?;
            let dep = if let Some(target) = self.resolution.legacy_cc_load(pkg, &dep) {
                self.resolution.remap(pkg, target)?
            } else {
                dep
            };
            imports.insert(l.module_id.to_owned(), self.load(&dep)?);
        }
        let base = if builtin {
            None
        } else {
            Some(self.load("<extension>")?)
        };
        let m = Module::with_temp_heap(|m| -> Result<FrozenModule> {
            if let Some(b) = base {
                m.import_public_symbols(&b)
            }
            {
                let modules = imports.iter().map(|(k, v)| (k.as_str(), v)).collect();
                let loader = ReturnFileLoader { modules: &modules };
                let mut context = Emissions {
                    package: loader::pkg(label).into(),
                    owner: external_path(loader::pkg(label))
                        .map(|p| p.0)
                        .unwrap_or("")
                        .into(),
                    ..Default::default()
                };
                if let Some(mapping) = self.resolution.maps.get(&context.owner) {
                    context
                        .cfg
                        .resolved
                        .maps
                        .insert(context.owner.clone(), mapping.clone());
                }
                let mut ev = Evaluator::new(&m);
                ev.extra = Some(&context);
                ev.set_loader(&loader);
                ev.eval_module(ast, &self.globals)
                    .map_err(|e| anyhow!("{e}"))?;
            }
            m.freeze().map_err(|e| anyhow!("{e:?}"))
        })?;
        self.modules.insert(label.into(), m.clone());
        self.loading.remove(label);
        Ok(m)
    }
    fn invoke(
        &mut self,
        path: &str,
        symbol: &str,
        args: &J,
        caller: Option<&str>,
        defer: bool,
    ) -> Result<(Vec<J>, FrozenModule)> {
        let callable = self.load(path)?.get(symbol)?;
        let base = self.load("<extension>")?.get("forge_call_extension")?;
        let mut emitted = Emissions::default();
        let dir = tempfile::tempdir_in(&self.cfg.cache)?;
        emitted.work = dir.path().join("repo");
        emitted.defer = defer;
        if caller.is_none() {
            emitted.prefix = s(&args["prefix"]).to_owned();
        }
        emitted
            .cfg
            .resolved
            .roots
            .clone_from(&self.resolution.roots);
        // Labels created by callbacks retain their defining module's mapping.
        emitted.cfg.resolved.maps.clone_from(&self.resolution.maps);
        // Direct rule arguments use the caller's repository mapping.
        let owner = caller.unwrap_or_else(|| external_path(loader::pkg(path)).map_or("", |v| v.0));
        if let Some(mapping) = self.resolution.maps.get(owner) {
            emitted
                .cfg
                .resolved
                .maps
                .insert(String::new(), mapping.clone());
        }
        emitted
            .cfg
            .resolved
            .pending
            .clone_from(&self.resolution.pending);
        emitted.cfg.src = self.cfg.src.clone();
        emitted.cfg.tools = self.cfg.tools.clone();
        emitted.cfg.host = self.cfg.host.clone();
        emitted.cfg.cache = self.cfg.cache.clone();
        emitted
            .cfg
            .modules
            .repo_env
            .clone_from(&self.cfg.modules.repo_env);
        emitted
            .cfg
            .modules
            .repos
            .clone_from(&self.cfg.modules.repos);
        emitted.cfg.modules.lock.clone_from(&self.cfg.modules.lock);
        emitted.cfg.modules.offline = self.cfg.modules.offline;
        let frozen = Module::with_temp_heap(|m| -> Result<FrozenModule> {
            let h = m.heap();
            let mut ev = Evaluator::new(&m);
            ev.extra = Some(&emitted);
            let v = h.access_owned_frozen_value(&callable);
            if caller.is_none() {
                ev.eval_function(h.access_owned_frozen_value(&base), &[v, h.alloc(args)], &[])
            } else {
                let kw: Vec<_> = args
                    .as_object()
                    .unwrap()
                    .iter()
                    .filter(|(k, _)| *k != "dev_dependency")
                    .map(|(k, v)| (k.as_str(), h.alloc(v)))
                    .collect();
                ev.eval_function(v, &[], &kw)
            }
            .map_err(|e| match emitted.missing.take() {
                Some(name) => anyhow::Error::new(Required(name)),
                None => anyhow!("{e}"),
            })?;
            drop(ev);
            m.freeze().map_err(|e| anyhow!("{e:?}"))
        })?;
        self.inputs.extend(emitted.inputs.into_inner());
        Ok((emitted.rows.into_inner(), frozen))
    }
}
fn materialize(
    r: &Resolution,
    owner: &str,
    reg: &registry::Registry,
    record: &J,
    inputs: &mut BTreeMap<PathBuf, String>,
) -> Result<PathBuf> {
    let spec = &record["attrs"];
    match s(&record["rule"]) {
        "local_repository" => Ok(reg
            .cfg
            .src
            .join(spec["path"].as_str().context("missing local path")?)
            .canonicalize()?),
        "http_archive" => reg.archive_from(spec, "", inputs, Some((r, owner))),
        "http_file" => {
            use std::os::unix::fs::PermissionsExt;
            let name = spec["downloaded_file_path"]
                .as_str()
                .filter(|n| !n.is_empty())
                .unwrap_or("downloaded");
            let path = relative(name)?;
            ensure!(
                !matches!(name, "BUILD" | "BUILD.bazel" | "file"),
                "reserved http_file path"
            );
            let (source, _) = reg.download(spec, inputs)?;
            let dir = reg.cfg.cache.join("bzlmod/http_file");
            fs::create_dir_all(&dir)?;
            let out = dir.join(sha(serde_json::to_vec(spec)?));
            if !out.is_dir() {
                let tmp = tempfile::tempdir_in(&dir)?;
                let dest = tmp.path().join("file").join(path);
                fs::create_dir_all(dest.parent().unwrap())?;
                fs::copy(source, &dest)?;
                let mode = if spec["executable"] == true {
                    0o755
                } else {
                    0o644
                };
                fs::set_permissions(&dest, fs::Permissions::from_mode(mode))?;
                fs::write(
                    tmp.path().join("file/BUILD.bazel"),
                    format!(
                        r#"filegroup(name="file", srcs=[{}], visibility=["//visibility:public"])"#,
                        serde_json::to_string(name)?
                    ),
                )?;
                if let Err(e) = fs::rename(tmp.path(), &out)
                    && !out.is_dir()
                {
                    return Err(e.into());
                }
            }
            Ok(out)
        }
        "generated" => {
            let dir = reg.cfg.cache.join("bzlmod/generated");
            fs::create_dir_all(&dir)?;
            let out = dir.join(sha(serde_json::to_vec(spec)?));
            if !out.exists() {
                let temp = tempfile::tempdir_in(&dir)?;
                repository::write(reg.cfg, temp.path(), &spec["files"])?;
                if let Err(e) = fs::rename(temp.path(), &out)
                    && !out.is_dir()
                {
                    return Err(e.into());
                }
            }
            Ok(out)
        }
        k => bail!("unsupported repository rule {k}"),
    }
}
fn pairs(event: &J) -> Vec<(String, String)> {
    let mut result: Vec<_> = strings(&event["args"])
        .into_iter()
        .map(|k| (k.clone(), k))
        .collect();
    if let Some(attrs) = event["attrs"].as_object() {
        for (alias, name) in attrs {
            result.push((alias.clone(), s(name).into()))
        }
    }
    result
}
fn add(r: &mut Resolution, owner: &str, name: &str, dest: String) -> Result<()> {
    valid_name(name)?;
    let prev = r
        .maps
        .entry(owner.into())
        .or_default()
        .insert(name.into(), dest);
    ensure!(
        r.prepared || prev.is_none(),
        "duplicate repository name @{name}"
    );
    Ok(())
}
fn path(r: &Resolution, owner: &str, label: &str) -> Result<String> {
    let from = if owner.is_empty() {
        String::new()
    } else {
        format!("_forge_external/{owner}")
    };
    r.remap(&from, label)
}
fn runtime<'a>(
    reg: &'a registry::Registry,
    r: &'a Resolution,
    inputs: &'a mut BTreeMap<PathBuf, String>,
) -> Runtime<'a> {
    let globals = GlobalsBuilder::extended_by(&[
        LibraryExtension::Print,
        LibraryExtension::SetType,
        LibraryExtension::StructType,
    ])
    .with_namespace("json", bazel_json)
    .with(loader::shared_bindings)
    .with(bindings)
    .build();
    Runtime {
        cfg: reg.cfg,
        resolution: r,
        globals,
        inputs,
        loading: Default::default(),
        modules: Default::default(),
    }
}
pub fn evaluate(
    reg: &registry::Registry,
    live: &IndexMap<String, Vec<J>>,
    inputs: &mut BTreeMap<PathBuf, String>,
    r: &mut Resolution,
) -> Result<()> {
    let lazy = r.prepared || reg.cfg.modules.command.as_deref() == Some("graph");
    let cfg = reg.cfg;
    let defer = !lazy
        && cfg.modules.command.is_none()
        && cfg.query.command.is_empty()
        && !cfg.inspect
        && !cfg.test
        && cfg.more_targets.is_empty()
        && (cfg.target.starts_with("//") || cfg.target.starts_with('@'))
        && !query::pattern(&cfg.target);
    let mut groups = IndexMap::<(String, String, String), Vec<(String, String)>>::new();
    for (owner, events) in live {
        for event in events {
            if event["op"] == "repository" {
                let name = s(&event["attrs"]["name"]);
                let dest = format!("{owner}+{}+{name}", s(&event["rule"]));
                add(r, owner, name, dest.clone())?;
                if !lazy {
                    let recipe = Recipe::Direct {
                        owner: owner.clone(),
                        event: event.clone(),
                    };
                    if defer {
                        r.pending.insert(dest, recipe.into());
                    } else {
                        recipe.run(reg, inputs, r, &dest)?;
                    }
                }
            }
            if event["op"] != "extension" {
                continue;
            }
            let ext = s(&event["ext"]);
            let (spec, symbol) = ext.split_once('%').context("invalid extension")?;
            let (symbol, isolation) = symbol.split_once('#').unwrap_or((symbol, ""));
            let file = if lazy {
                spec.into()
            } else {
                path(r, owner, spec)?
            };
            let group = groups
                .entry((file, symbol.into(), isolation.into()))
                .or_default();
            if !group.iter().any(|(m, _)| m == owner) {
                group.push((owner.clone(), ext.into()));
            }
        }
    }
    for ((file, symbol, isolate), group) in groups {
        let origin = external_path(loader::pkg(&file)).map(|p| p.0).unwrap_or("");
        let prefix = if r.prepared && symbol == "go_deps" {
            "gazelle++go_deps+".into()
        } else if isolate.is_empty() {
            format!("{origin}+{symbol}+")
        } else {
            format!("{origin}+{symbol}+{}+", &sha(&isolate)[..12])
        };
        let mut users = vec![];
        let mut root_non_dev = false;
        let mut imports = vec![];
        let mut substitutes = BTreeMap::new();
        for (owner, ext) in group {
            let ev = &live[&owner];
            let decl = ev
                .iter()
                .find(|e| e["op"] == "module")
                .map(|e| &e["attrs"])
                .unwrap_or(&J::Null);
            let mut tags = vec![];
            for d in ev.iter().filter(|e| e["ext"] == ext) {
                match s(&d["op"]) {
                    "extension" if owner.is_empty() && d["attrs"]["dev_dependency"] != true => {
                        root_non_dev = true
                    }
                    "tag" => tags.push(d),
                    "use_repo" => {
                        for (alias, name) in pairs(d) {
                            imports.push((owner.clone(), alias, name))
                        }
                    }
                    "override_repo" | "inject_repo" if owner.is_empty() && !lazy => {
                        for (alias, name) in pairs(d) {
                            let dst = r.maps[&owner]
                                .get(&name)
                                .with_context(|| format!("unknown replacement @{name}"))?;
                            substitutes.insert(alias, dst.clone());
                        }
                    }
                    _ => {}
                }
            }
            users.push(json!({"owner":owner,"name":s(&decl["name"]),"version":s(&decl["version"]),"root":owner.is_empty(),"tags":tags}));
        }
        // An isolated usage has a separate lockfile identity and must never
        // inherit facts recorded for a shared extension.
        let facts = if isolate.is_empty() {
            let (repo, pkg) = external_path(loader::pkg(&file)).unwrap_or(("", loader::pkg(&file)));
            let id = format!("@@{repo}//{pkg}:{}%{symbol}", loader::name(&file));
            let facts = &reg.lock["facts"];
            // Root extension IDs in MODULE.bazel.lock omit the repository
            // marker. Older Forge fixtures used an explicit empty name.
            facts
                .get(if repo.is_empty() { &id[2..] } else { &id })
                .or_else(|| facts.get(&id))
                .cloned()
                .unwrap_or_else(|| json!({}))
        } else {
            json!({})
        };
        let recipe = std::sync::Arc::new(Recipe::Extension {
            file,
            symbol,
            prefix: prefix.clone(),
            users:
                json!({"modules":users,"facts":facts,"prefix":prefix,"root_non_dev":root_non_dev})
                    .into(),
            substitutes: substitutes.clone(),
        });
        if !lazy && !defer && !imports.is_empty() {
            recipe.run(reg, inputs, r, "")?;
        }
        for (owner, alias, name) in imports {
            valid_name(&name)?;
            let dest = if let Some(replacement) = substitutes.get(&name) {
                replacement.clone()
            } else {
                let key = format!("{prefix}{name}");
                if defer {
                    r.pending.insert(key.clone(), recipe.clone());
                } else if !lazy {
                    ensure!(
                        r.roots.contains_key(&key),
                        "extension did not generate @{name}"
                    );
                }
                key
            };
            add(r, &owner, &alias, dest)?;
        }
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) enum Recipe {
    Emitted {
        record: J,
        module: FrozenModule,
        file: String,
        mapping: std::sync::Arc<BTreeMap<String, String>>,
    },
    Direct {
        owner: String,
        event: J,
    },
    Extension {
        file: String,
        symbol: String,
        prefix: String,
        users: std::sync::Arc<J>,
        substitutes: BTreeMap<String, String>,
    },
}

impl Recipe {
    fn run(
        &self,
        reg: &registry::Registry,
        inputs: &mut BTreeMap<PathBuf, String>,
        r: &mut Resolution,
        requested: &str,
    ) -> Result<()> {
        match self {
            Self::Emitted {
                record,
                module,
                file,
                mapping,
            } => {
                let generated;
                let spec = if record["rule"] == "deferred" {
                    let mut rt = runtime(reg, r, inputs);
                    rt.modules.insert(file.clone(), module.clone());
                    let owner = external_path(loader::pkg(file)).map_or("", |v| v.0);
                    let name = s(&record["attrs"]["name"]);
                    let (mut rows, _) = rt.invoke(
                        file,
                        &format!("repo_{name}"),
                        &json!({}),
                        Some(owner),
                        false,
                    )?;
                    ensure!(
                        rows.len() == 1 && rows[0]["attrs"]["name"] == name,
                        "invalid deferred repository {name}"
                    );
                    generated = rows.remove(0);
                    &generated
                } else {
                    record
                };
                let root = materialize(
                    r,
                    external_path(loader::pkg(file)).map(|p| p.0).unwrap_or(""),
                    reg,
                    spec,
                    inputs,
                )?;
                r.roots.insert(requested.into(), root);
                r.maps.insert(requested.into(), mapping.as_ref().clone());
            }
            Self::Direct { owner, event } => {
                let file = path(r, owner, s(&event["file"]))?;
                let record = if file.starts_with("@bazel_tools//tools/build_defs/repo:") {
                    event.clone()
                } else {
                    let (mut rows, _) = runtime(reg, r, inputs).invoke(
                        &file,
                        s(&event["rule"]),
                        &event["attrs"],
                        Some(owner),
                        false,
                    )?;
                    ensure!(rows.len() == 1, "repository rule must emit one repository");
                    rows.remove(0)
                };
                let root = materialize(r, owner, reg, &record, inputs)?;
                r.roots.insert(requested.into(), root);
                r.maps.insert(requested.into(), r.maps[owner].clone());
            }
            Self::Extension {
                file,
                symbol,
                prefix,
                users,
                substitutes,
            } => {
                let origin = external_path(loader::pkg(file)).map(|p| p.0).unwrap_or("");
                let (records, module) = runtime(reg, r, inputs).invoke(
                    file,
                    symbol,
                    users,
                    None,
                    !requested.is_empty(),
                )?;
                let mut generated = BTreeMap::new();
                let mut mapping = r.maps.get(origin).cloned().unwrap_or_default();
                for record in records {
                    let name = s(&record["attrs"]["name"]).to_owned();
                    valid_name(&name)?;
                    if substitutes.contains_key(&name) {
                        continue;
                    }
                    let dest = format!("{prefix}{name}");
                    mapping.insert(name, dest.clone());
                    ensure!(
                        generated.insert(dest.clone(), record).is_none(),
                        "duplicate generated repository {dest}"
                    );
                }
                mapping.extend(substitutes.clone());
                let mapping = std::sync::Arc::new(mapping);
                for (dest, record) in generated {
                    if !requested.is_empty() {
                        if !r.roots.contains_key(&dest) {
                            let pending = Recipe::Emitted {
                                record,
                                module: module.clone(),
                                file: file.clone(),
                                mapping: mapping.clone(),
                            };
                            r.pending.insert(dest, pending.into());
                        } else {
                            // A caller-supplied root replaces the files only.
                            // The extension still defines sibling visibility.
                            r.maps
                                .entry(dest)
                                .or_insert_with(|| mapping.as_ref().clone());
                        }
                    } else {
                        let root = materialize(r, origin, reg, &record, inputs)?;
                        ensure!(
                            r.roots.insert(dest.clone(), root).is_none(),
                            "duplicate generated repository {dest}"
                        );
                        r.maps.insert(dest, mapping.as_ref().clone());
                    }
                }
                ensure!(
                    requested.is_empty()
                        || r.pending.contains_key(requested)
                        || r.maps.contains_key(requested),
                    "{file}%{symbol} did not generate @{requested}"
                );
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct Required(pub String);
impl std::fmt::Display for Required {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "repository @{} required", self.0)
    }
}
impl std::error::Error for Required {}

fn provide(
    reg: &registry::Registry,
    inputs: &mut BTreeMap<PathBuf, String>,
    r: &mut Resolution,
    name: &str,
) -> Result<()> {
    let mut recipe = r
        .pending
        .remove(name)
        .with_context(|| format!("unknown repository @{name}"))?;
    loop {
        match recipe.run(reg, inputs, r, name) {
            Ok(()) if !r.roots.contains_key(name) => {
                recipe = r
                    .pending
                    .remove(name)
                    .context("missing emitted repository")?;
            }
            Err(error) if error.is::<Required>() => {
                let dep = &error.downcast_ref::<Required>().unwrap().0;
                provide(reg, inputs, r, dep)?;
            }
            result => return result.with_context(|| format!("resolving @{name}")),
        }
    }
}

// Discover imports during analysis, before scheduling any actions. Each
// retry adds at least one repository to the snapshot and updates its key.
pub fn with_repositories<T>(
    cfg: &mut Config,
    operation: impl Fn(&mut Config) -> Result<T>,
) -> Result<T> {
    loop {
        let error = match operation(cfg) {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        let Some(Required(name)) = error.downcast_ref() else {
            return Err(error);
        };
        let mut r = std::mem::take(&mut cfg.resolved);
        r.provide_next(cfg, name)?;
        r.refresh_repositories();
        cfg.resolved = r;
    }
}

impl Resolution {
    pub(crate) fn refresh_repositories(&mut self) {
        self.data["digest"] = json!(self.key);
        self.data["repositories"] = json!(self.roots);
        self.data["mappings"] = json!(self.maps);
    }

    fn provide_next(&mut self, cfg: &Config, name: &str) -> Result<()> {
        let mut inputs = BTreeMap::new();
        let reg = registry::Registry {
            cfg,
            lock: &J::Null,
        };
        provide(&reg, &mut inputs, self, name)?;
        self.key = sha(serde_json::to_vec(&(
            &self.key,
            name,
            &inputs,
            &self.roots,
            self.maps.get(name),
        ))?);
        for (path, hash) in inputs {
            self.data["inputs"][path.to_string_lossy().as_ref()] = json!(hash);
        }
        Ok(())
    }

    // Labels on the ordinary load and dependency paths can be resolved
    // before visiting the child. No previously loaded package needs a retry.
    pub(crate) fn load_label(&mut self, cfg: &Config, from: &str, label: &str) -> Result<String> {
        // An overridden extension repository can be the first consumer of
        // a sibling. Discover the original mapping without running its recipe.
        if label.starts_with('@')
            && !label.starts_with("@@")
            && let Some((owner, _)) = external_path(from)
            && !self.maps.contains_key(owner)
            && self.roots.contains_key(owner)
            && matches!(
                self.pending.get(owner).map(|p| p.as_ref()),
                Some(Recipe::Extension { .. })
            )
        {
            self.provide_next(cfg, owner)?;
        }
        loop {
            let error = match self.remap(from, label) {
                Ok(key) => return Ok(key),
                Err(error) => error,
            };
            let Some(Required(name)) = error.downcast_ref() else {
                return Err(error);
            };
            self.provide_next(cfg, name)?;
        }
    }
}
