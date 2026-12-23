use super::*;
impl Loader {
    pub(super) fn resolve_module(&mut self, key: &str) -> Result<String> {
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
    pub(super) fn agent_module(&mut self, k: &str) -> Result<Option<String>> {
        if !self.resolution.adapters.datadog || k != "@dd_release_json//:release_json.bzl" {
            return Ok(None);
        }
        self.watches.insert("release.json".into());
        self.go_inputs.path(&self.src.join("release.json"))?;
        let content = fs::read_to_string(self.src.join("release.json"))?;
        Ok(Some(format!("release_json = json.decode({:?})", content)))
    }
    pub(super) fn agent_deps(&self, r: &Rule, refs: &mut IndexMap<String, Vec<String>>) {
        if self.external_dir.is_some() && r.kind == "go_proto_library" {
            // Generated code imports these even when the .proto itself has no imports.
            for path in ["reflect/protoreflect", "runtime/protoimpl"] {
                refs.entry("deps".into())
                    .or_default()
                    .push(format!("@org_golang_google_protobuf//{path}"));
            }
        }
    }
    pub(super) fn visit_dep(&mut self, p: &str, x: &str) -> Result<String> {
        if self.external_dir.is_some()
            && p.starts_with("gazelle++go_deps+")
            && x.starts_with("//")
            && !x.starts_with("//gazelle++go_deps+")
        {
            let repo = p.split('/').next().unwrap();
            let dep = Path::new(repo).join(pkg(x));
            return self.visit(&format!("//{}:{}", dep.display(), name(x)));
        }
        let key = self.load_label(p, x)?;
        self.visit(&key)
    }
}
