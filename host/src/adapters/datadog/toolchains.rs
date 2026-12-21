use super::*;
// The Linux Agent kit materializes external registrations as host executables.
// Bind each action only to the executables it can invoke.
pub fn go(cfg: &Config, graph: &mut J, index: &mut Index) -> Result<()> {
    let kit = cfg.tools.join("go-tools");
    let mut profiles = BTreeMap::from([
        ("cc", PathBuf::from("/usr/bin/gcc")),
        ("cxx", "/usr/bin/g++".into()),
        ("python", "/usr/bin/python3".into()),
        ("zstd", "/usr/bin/zstd".into()),
        ("protoc", kit.join("protoc")),
        ("protoc-gen-go", kit.join("protoc-gen-go")),
        ("clang-bpf", kit.join("clang-bpf")),
        ("builder", kit.join("builder")),
        ("pack", kit.join("pack.exe")),
    ]);
    if let Some(llvm) = &cfg.llvm {
        profiles.insert("cc", llvm.join("bin/cc"));
        profiles.insert("cxx", llvm.join("bin/c++"));
    }
    let mut selection = json!({});
    let mut l = Loader::new(&cfg.src)?;
    l.resolution = cfg.resolved.clone();
    if cfg.resolved.prepared {
        ensure!(
            cfg.modules.target.is_none() && cfg.modules.exec.is_empty(),
            "the prepared Agent SDK supports only the Linux x86_64 host"
        );
        ensure!(
            cfg.resolved
                .registrations
                .iter()
                .any(|x| x == "@go_toolchains//:all"),
            "missing go_sdk registration"
        );
        let go = list(&cfg.resolved.data["directives"])
            .iter()
            .find(|e| {
                e["tag"] == "from_file"
                    && e["attrs"]["name"] == "go_work_sdk"
                    && e["attrs"]["go_work"] == "//:go.work"
            })
            .context("missing go_sdk.from_file for go.work")?;
        selection["go"] = json!({"registration":"@go_toolchains//:all","sdk":go["attrs"],"version":fs::read_to_string(kit.join("sdk/VERSION"))?.lines().next()});
    }
    if graph["actions"]
        .as_object()
        .unwrap()
        .values()
        .any(|a| a["kind"] == "ebpf_prog")
    {
        let chosen = select(&mut l, "", &[BPF.into()])?;
        let implementation = s(&chosen["types"][BPF]["implementation"]);
        if implementation == "@llvm_bpf_amd64//:llvm_bpf" {
            let hash = list(&cfg.resolved.data["directives"])
                .iter()
                .find_map(|e| e["attrs"]["sha256s"]["clang.amd64"].as_str())
                .context("missing clang.amd64 integrity")?;
            ensure!(
                sha(fs::read(&profiles["clang-bpf"])?) == hash,
                "clang-bpf checksum mismatch"
            );
        } else {
            let impl_rule = get(&mut l, implementation)?;
            let executable = impl_rule.attrs["clang_bpf"]
                .as_str()
                .context("expected clang_bpf attribute")?;
            profiles.insert(
                "clang-bpf",
                l.path(&filename(&key(&l, implementation, executable)?)),
            );
        }
        selection["ebpf"] = chosen;
    }
    // Explicit registrations can replace any tool with a source executable.
    let mut types = BTreeSet::new();
    let mut bound = BTreeSet::new();
    let patterns = if cfg.resolved.prepared {
        &cfg.resolved.extra
    } else {
        &cfg.resolved.registrations
    };
    for pattern in patterns {
        for rule in expand(&mut l, pattern, "toolchain")? {
            let ty = key(&l, &rule.key, s(&rule.attrs["toolchain_type"]))?;
            if ty != BPF {
                types.insert(ty);
            }
        }
    }
    if !types.is_empty() {
        let chosen = select(&mut l, "", &types.into_iter().collect::<Vec<_>>())?;
        for entry in chosen["types"].as_object().unwrap().values() {
            let implementation = get(&mut l, s(&entry["implementation"]))?;
            ensure!(
                implementation.kind == "forge_toolchain",
                "expected forge_toolchain for {}",
                implementation.key
            );
            for (tool, file) in implementation.attrs["executables"]
                .as_object()
                .context("missing executables")?
            {
                let Some(slot) = profiles.get_mut(tool.as_str()) else {
                    bail!("unknown adapter executable {tool}")
                };
                ensure!(
                    bound.insert(tool.clone()),
                    "multiple toolchains supply {tool}"
                );
                let label = key(&l, &implementation.key, s(file))?;
                *slot = l.path(&filename(&label));
            }
        }
        selection["overrides"] = chosen;
    }
    if let Some(w) = &mut index.watches {
        w.extend(l.go_inputs)
    }
    selection["executables"] = json!(profiles);
    graph["toolchains"] = selection;
    for a in graph["actions"].as_object_mut().unwrap().values_mut() {
        let keys: &[&str] = match s(&a["kind"]) {
            "go_library" => &["builder", "pack", "cc", "cxx"],
            "go_binary" => &["builder", "cc", "cxx"],
            "run_binary" => &["python"],
            "go_proto_library" => &["protoc", "protoc-gen-go"],
            "cc_binary" => &["cc"],
            "cc_shared_library" => &["cc", "cxx"],
            "zstd_compress" => &["zstd"],
            "ebpf_prog" => &["clang-bpf"],
            _ => &[],
        };
        for &name in keys {
            let path = &profiles[name];
            ensure!(
                path.is_file(),
                "missing {name} executable at {}",
                path.display()
            );
            a["executables"][name] = json!(path);
            if bound.contains(name)
                || !matches!(name, "pack" | "builder" | "protoc" | "protoc-gen-go")
            {
                let tools = a["tools"].as_array_mut().unwrap();
                if !tools.contains(&json!(path)) {
                    tools.push(json!(path))
                }
            }
        }
    }
    Ok(())
}
