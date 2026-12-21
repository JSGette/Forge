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
    rows: RefCell<Vec<J>>,
    cfg: Config,
    inputs: RefCell<BTreeMap<PathBuf, String>>,
}

#[starlark_module]
fn bindings(builder: &mut GlobalsBuilder) {
    fn forge_repo(op: &str, spec: Value, eval: &mut Evaluator) -> anyhow::Result<String> {
        let ctx = eval.extra.unwrap().downcast_ref::<Emissions>().unwrap();
        let data = repository::op(
            &ctx.cfg,
            &mut ctx.inputs.borrow_mut(),
            op,
            &spec.to_json_value()?,
        )?;
        Ok(serde_json::to_string(&data)?)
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
            include_str!("extension.star").to_owned()
        } else {
            let path = self
                .resolution
                .path(&self.cfg.src, &file_label(label)?.to_string_lossy());
            let text = fs::read_to_string(&path).with_context(|| path.display().to_string())?;
            self.inputs.insert(path, sha(&text));
            text
        };
        let ast =
            AstModule::parse(label, source, &Dialect::Extended).map_err(|e| anyhow!("{e}"))?;
        let mut imports = HashMap::new();
        for l in ast.loads() {
            let pkg = loader::pkg(label);
            let dep = self
                .resolution
                .remap(pkg, &loader::label(pkg, l.module_id))?;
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
                let mut ev = Evaluator::new(&m);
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
    fn invoke(&mut self, path: &str, symbol: &str, args: &J, extension: bool) -> Result<Vec<J>> {
        let callable = self.load(path)?.get(symbol)?;
        let base = self.load("<extension>")?.get("forge_call_extension")?;
        let mut emitted = Emissions::default();
        emitted.cfg.src = self.cfg.src.clone();
        emitted.cfg.tools = self.cfg.tools.clone();
        emitted.cfg.host = self.cfg.host.clone();
        emitted.cfg.cache = self.cfg.cache.clone();
        emitted.cfg.modules.offline = self.cfg.modules.offline;
        Module::with_temp_heap(|m| -> Result<()> {
            let h = m.heap();
            let mut ev = Evaluator::new(&m);
            ev.extra = Some(&emitted);
            let v = h.access_owned_frozen_value(&callable);
            if extension {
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
            .map_err(|e| anyhow!("{e}"))?;
            Ok(())
        })?;
        self.inputs.extend(emitted.inputs.into_inner());
        Ok(emitted.rows.into_inner())
    }
}
fn materialize(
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
        "http_archive" => reg.archive(spec, "", inputs),
        "generated" => {
            let dir = reg.cfg.cache.join("bzlmod/generated");
            fs::create_dir_all(&dir)?;
            let out = dir.join(sha(serde_json::to_vec(spec)?));
            if !out.exists() {
                let temp = tempfile::tempdir_in(&dir)?;
                repository::write(temp.path(), &spec["files"])?;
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
        LibraryExtension::Json,
        LibraryExtension::StructType,
    ])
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
    let mut groups = IndexMap::<(String, String, String), Vec<(String, String)>>::new();
    for (owner, events) in live {
        for event in events {
            if event["op"] == "repository" {
                let name = s(&event["attrs"]["name"]);
                let dest = format!("{owner}+{}+{name}", s(&event["rule"]));
                add(r, owner, name, dest.clone())?;
                if !lazy {
                    let file = path(r, owner, s(&event["file"]))?;
                    let record = if file.starts_with("@bazel_tools//tools/build_defs/repo:") {
                        event.clone()
                    } else {
                        let rows = runtime(reg, r, inputs).invoke(
                            &file,
                            s(&event["rule"]),
                            &event["attrs"],
                            false,
                        )?;
                        ensure!(rows.len() == 1, "repository rule must emit one repository");
                        rows[0].clone()
                    };
                    let root = materialize(reg, &record, inputs)?;
                    r.roots.insert(dest.clone(), root);
                    r.maps.insert(dest, r.maps[owner].clone());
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
            format!("{origin}+{symbol}+{}+", &sha(isolate)[..12])
        };
        let mut users = vec![];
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
            users.push(json!({"name":s(&decl["name"]),"version":s(&decl["version"]),"root":owner.is_empty(),"tags":tags}));
        }
        let mut generated = BTreeMap::new();
        if !lazy && !imports.is_empty() {
            let records = runtime(reg, r, inputs).invoke(&file, &symbol, &json!(users), true)?;
            for e in records {
                let name = s(&e["attrs"]["name"]);
                valid_name(name)?;
                if substitutes.contains_key(name) {
                    continue;
                }
                let dest = format!("{prefix}{name}");
                let root = materialize(reg, &e, inputs)?;
                ensure!(
                    r.roots.insert(dest.clone(), root).is_none(),
                    "duplicate generated repository {dest}"
                );
                generated.insert(name.to_owned(), dest);
            }
            let mut map = r.maps.get(origin).cloned().unwrap_or_default();
            map.extend(generated.clone());
            map.extend(substitutes.clone());
            for dest in generated.values() {
                r.maps.insert(dest.clone(), map.clone());
            }
        }
        for (owner, alias, name) in imports {
            valid_name(&name)?;
            let dest = if lazy {
                format!("{prefix}{name}")
            } else {
                substitutes
                    .get(&name)
                    .or_else(|| generated.get(&name))
                    .with_context(|| format!("{file}%{symbol} did not generate @{name}"))?
                    .clone()
            };
            add(r, &owner, &alias, dest)?;
        }
    }
    Ok(())
}
