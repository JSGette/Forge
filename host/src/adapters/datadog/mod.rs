use crate::*;
pub mod go;
pub mod go_cache;
pub mod go_exec;
pub mod go_link;

pub const TARGET: &str = "//cmd/agent:agent";
pub const OPAQUE: &str = "dd_cc_packaged.bzl dd_collect_dependencies.bzl ebpf.bzl platform_install.bzl verify.bzl runtime_compilation.bzl cgo_godefs.bzl release_archive.bzl";

pub fn workspace(src: &Path) -> bool {
    src.join("deps/go.MODULE.bazel").is_file() && src.join("go.work").is_file()
}

pub fn active(cfg: &Config) -> bool {
    cfg.adapters.datadog
        && cfg.plan.is_none()
        && (workspace(&cfg.src)
            || (cfg.src.join("go.work").is_file()
                && (cfg.modules.prepared_go || cfg.tools.join("go-tools/builder").is_file())))
}

#[cfg(feature = "standalone")]
pub fn bootstrap(cfg: &Config) -> bool {
    cfg.adapters.datadog
        && (cfg.target == TARGET || (!cfg.src.as_os_str().is_empty() && workspace(&cfg.src)))
}

pub fn resolve(cfg: &mut Config) -> Result<()> {
    telemetry::phase("forge.toolchains");
    let _guard = bzlmod::agent::prepare(cfg)?;
    let kit = cfg.tools.join("go-tools");
    let mut l = loader::Loader::new(&cfg.src)?;
    l.external_dir = Some(kit.join("external"));
    l.resolution = cfg.resolved.clone();
    bzlmod::agent::discover(cfg, &kit, &mut l)?;
    cfg.resolved.data["go_repositories"] = bzlmod::agent::selected(&l, &kit)?;
    println!("{}", serde_json::to_string_pretty(&cfg.resolved.data)?);
    Ok(())
}
pub fn material(kind: &str) -> Result<bool> {
    Ok(match kind {
        "go_binary" | "go_library" | "go_proto_library" | "run_binary" | "custom" | "copy_file"
        | "ebpf_prog" | "cc_binary" | "cc_shared_library" => true,
        "alias" | "source" | "external" | "filegroup" | "pkg_files" | "pkg_filegroup"
        | "py_binary" | "py_library" | "proto_library" | "cc_library" | "cc_import"
        | "dd_cc_packaged" => false,
        _ => bail!("unsupported Go dependency {kind}"),
    })
}
impl Store<'_> {
    pub(crate) fn go_inputs(
        &self,
        name: &str,
        deps: &IndexMap<String, String>,
        paths: &mut Vec<PathBuf>,
    ) -> String {
        let a = &self.actions[name];
        // rules_go passes only pkg.x to -arc. Keep implementation
        // archives in the link key and whole outputs for generated inputs.

        let mut record = format!("{} {name}", self.system);
        for (id, digest) in deps {
            let generated = ["srcs", "embedsrcs", "embed"]
                .iter()
                .any(|field| list(&a["generated"][*field]).iter().any(|v| s(v) == id));
            if a["deps"][id]["kind"] == "go_library" && !generated {
                record += &format!(" {id}=export");
                paths.push(self.results[id].join("pkg.x"));
            } else {
                record += &format!(" {id}={digest}");
            }
        }
        record + " |"
    }
}
