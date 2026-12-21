use super::*;
pub(super) fn external(k: &str) -> Option<&'static str> {
    Some(match k {
        "@rules_java//toolchains:jni_header" => "jdk/include/jni.h",
        "@rules_java//toolchains:jni_md_header-linux" => "jdk/include/linux/jni_md.h",
        "@openjdk_linux_vanilla//file" => "jdk.tgz",
        "@bazel_tools//tools/bash/runfiles" => "runfiles.bash",
        _ => return None,
    })
}
pub(super) fn material(kind: &str) -> Result<bool> {
    Ok(match kind {
        "pkg_filegroup" | "pkg_files" | "py_binary" | "py_library" | "proto_library"
        | "java_library" | "java_grpc_library" | "java_proto_library" | "java_import"
        | "proguard_jar" | "cc_library" | "cc_grpc_library" | "cc_proto_library"
        | "rust_library" | "rust_proto_library" => false,
        "pkg_tar" | "cc_binary" | "java_binary" | "java_plugin" | "rust_shared_library" => true,
        _ => bail!("unsupported rule {kind}"),
    })
}
pub(super) fn configure(
    map: &Mapping,
    action: &Group,
    a: &mut J,
    srcs: &mut Vec<String>,
    tools: &mut BTreeSet<&'static str>,
    version: &str,
) -> Result<()> {
    let n = action.root;
    let group = &action.members;
    let deps = &action.deps;
    let l = map.loader;
    let ext = strings(&a["externals"]);
    match n.kind.as_str() {
        "pkg_tar" => {
            ensure!(
                ext == ["@platforms//:srcs"],
                "unbound pkg_tar inputs: {ext:?}"
            );
            tools.insert("platforms");
        }
        "java_binary" | "java_plugin" => {
            tools.extend([
                "jdk",
                "deps/derived/jars",
                "deps/derived/maven",
                "grpc-core.jar",
            ]);
            let mut plugins = json!({});
            for x in deps.iter().filter(|x| x.kind == "java_plugin") {
                plugins[&map.outputs[&x.key]] = x.attrs["processor_class"].clone()
            }
            a["plugins"] = plugins;
            a["resources"] = json!(
                group
                    .iter()
                    .flat_map(|x| map.expand(x, "resources"))
                    .collect::<Vec<_>>()
            );
            a["version"] = version.into();
            if n.kind == "java_binary" {
                let mut libs = json!({});
                for x in group
                    .iter()
                    .filter(|x| matches!(x.kind.as_str(), "java_binary" | "java_library"))
                {
                    libs[&x.key] = json!(
                        x.edge("srcs")
                            .iter()
                            .filter(|y| y.ends_with(".java") && l.nodes[*y].kind == "source")
                            .map(|y| filename(y))
                            .collect::<Vec<_>>()
                    );
                }
                a["libraries"] = libs;
            }
            if srcs.iter().any(|x| x.ends_with(".proto")) {
                tools.extend(["api", "proto"]);
                if ext
                    .iter()
                    .any(|x| x == "@googleapis//google/devtools/build/v1:build_java_proto")
                {
                    srcs.push("third_party/googleapis.patch".into())
                }
            }
        }
        "cc_binary" => {
            tools.extend(["sysroot", "jdk/include"]);
            if ext.iter().any(|x| x == "@blake3") {
                tools.insert("BLAKE3-1.8.2/c");
            }
            a["cc"] = json!(
                group
                    .iter()
                    .filter(|x| matches!(x.kind.as_str(), "cc_binary" | "cc_library"))
                    .map(|x| json!({"srcs":map.expand(x,"srcs"),"pkg":pkg(&x.key),"attrs":x.attrs}))
                    .collect::<Vec<_>>()
            );
        }
        "rust_shared_library" => {
            tools.extend(["proto", "vendor"]);
            let schemas: Vec<_> = group
                .iter()
                .filter(|x| x.kind == "rust_proto_library")
                .collect();
            ensure!(schemas.len() == 1, "expected one proto crate");
            a["proto_crate"] = name(&schemas[0].key).into();
        }
        _ => {}
    }
    if matches!(n.kind.as_str(), "cc_binary" | "java_binary" | "java_plugin") {
        a["grpc"] = json!(
            group
                .iter()
                .filter(|x| matches!(x.kind.as_str(), "cc_grpc_library" | "java_grpc_library"))
                .flat_map(|x| map.expand(x, "srcs"))
                .collect::<Vec<_>>()
        );
    }
    let mut rust = vec![];
    for x in group.iter().filter(|x| x.kind == "rust_library") {
        let src = x.attrs["crate_root"]
            .as_str()
            .unwrap_or(s(&x.attrs["srcs"][0]));
        let deps: Vec<_> = x
            .edge("deps")
            .iter()
            .filter(|y| {
                matches!(
                    l.nodes[*y].kind.as_str(),
                    "rust_library" | "rust_proto_library"
                )
            })
            .map(|y| name(y))
            .collect();
        rust.push(json!({"name":name(&x.key),"src":filename(&label(pkg(&x.key),src)),"deps":deps}));
    }
    if !rust.is_empty() {
        tools.extend(["rust/bin", "rust/lib"]);
        a["rust"] = rust.into()
    }
    Ok(())
}
