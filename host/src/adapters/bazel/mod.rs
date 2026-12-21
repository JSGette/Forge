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
