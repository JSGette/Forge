use crate::*;
mod actions;
pub mod archives;
pub mod history;
pub mod java;

pub const TARGET: &str = "//src:bazel";
pub const OPAQUE: &str = "rust_bootstrap.bzl rule_size_test.bzl windows_llvm_alias.bzl win_res.bzl winsdk_toolchain.bzl bazel_cc_build_info.bzl bazel_java_build_info.bzl xcode_version_flag.bzl proguard.bzl";

pub fn workspace(events: &[J]) -> bool {
    events.iter().any(|e| {
        e["op"] == "module"
            && e["attrs"]["name"] == "bazel"
            && e["attrs"]["repo_name"] == "io_bazel"
    })
}

pub fn remap(request: &str) -> Option<String> {
    request
        .strip_prefix("@io_bazel//")
        .map(|x| format!("//{x}"))
        .or_else(|| {
            request
                .strip_prefix("@remoteapis//")
                .map(|x| format!("//third_party/remoteapis{x}"))
        })
}
pub fn external(sym: &str) -> String {
    match sym {
        "MINIMUM_JAVA_COMPILATION_RUNTIME_VERSION" => "25".into(),
        "MINIMUM_JAVA_RUNTIME_VERSION" => "8".into(),
        "DEFAULT_TOOLCHAIN_CONFIGURATION" => "dict(jvm_opts=[])".into(),
        "WINDOWS_RESOURCE_COMPILER_TOOLCHAIN_TYPE" => "'//tools/res:toolchain_type'".into(),
        _ => format!("builtin({sym:?})"),
    }
}

pub use actions::execute_action;
use history::{Java, Package};
pub fn inputs(cfg: &Config, a: &J, actions: &J, paths: &mut Vec<PathBuf>) -> Option<Package> {
    if a["kind"] == "rust_shared_library" && a["adapter"].is_null() {
        paths.extend([
            cfg.root.join("ffi/Cargo.toml"),
            cfg.root.join("ffi/Cargo.lock"),
        ]);
    }
    if a["kind"] != "package_zip" {
        return None;
    }
    let package = Package::profile(a, actions)?;
    paths.push(cfg.src.join(&package.source));
    Some(package)
}

#[derive(Default)]
pub struct Incremental {
    java: Option<Java>,
    pointer: Option<PathBuf>,
    pub previous: Option<PathBuf>,
}
impl Incremental {
    pub fn prepare(
        cfg: &Config,
        index: &mut Index,
        job: &Job,
        results: &HashMap<String, PathBuf>,
        a: &mut J,
    ) -> Result<Self> {
        let mut h = Self::default();
        if a["kind"] == "java_binary" && a["commands"].is_null() {
            h.java = Some(Java::prepare(cfg, index, a, &job.paths, &job.record)?);
            h.previous = a["delta"]["previous"].as_str().map(PathBuf::from);
        }
        if let Some(p) = &job.package {
            h.pointer = p.prepare(cfg, index, job, results, a)?;
        }
        Ok(h)
    }
    pub fn reuse(&self, index: &mut Index, tmp: &Path, stage: &Path) -> Result<Option<PathBuf>> {
        if let (Some(p), Some(java)) = (&self.previous, &self.java) {
            java.validate(index, p)?;
            if tmp.join("unchanged").is_file() {
                fs::remove_dir(stage.join("out"))?;
                publish(
                    stage.join("reuse"),
                    &json!({"key":p.file_name().unwrap().to_string_lossy()}),
                )?;
                return Ok(Some(p.clone()));
            }
        }
        Ok(None)
    }
    pub fn delta(&self, index: &mut Index, tmp: &Path, stage: &Path, result: &str) -> Result<()> {
        if let Some(previous) = &self.previous
            && tmp.join("patched").is_file()
        {
            let from = index.digest(&[previous.join("out")], "")?;
            let members: J = serde_json::from_slice(&fs::read(tmp.join("patched"))?)?;
            publish(
                stage.join("class-delta"),
                &json!({"from":from,"to":result,"members":members}),
            )?;
        }
        Ok(())
    }
    pub fn remember(
        self,
        index: &mut Index,
        tmp: &Path,
        producer: &Path,
        key: &str,
        result: &str,
    ) -> Result<()> {
        if let Some(p) = self.pointer
            && tmp.join("blocks").is_file()
        {
            let blocks: J = serde_json::from_slice(&fs::read(tmp.join("blocks"))?)?;
            publish(p, &json!({"key":key,"digest":result,"blocks":blocks}))?;
        }
        if let Some(java) = self.java {
            java.remember(index, producer)?;
        }
        Ok(())
    }
}
