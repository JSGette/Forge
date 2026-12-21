//! Native materializers for the Linux Agent extensions. Only fetch the
//! repositories required by the toolchain and the requested BUILD closure.
use super::*;
use registry::Registry;
use std::os::unix::fs::PermissionsExt;

const GO_DEPS: &str = "@gazelle//:extensions.bzl%go_deps";
const GO_SDK: &str = "@rules_go//go:extensions.bzl%go_sdk";
const PREFIX: &str = "gazelle++go_deps+";

fn events(cfg: &Config) -> &[J] {
    list(&cfg.resolved.data["directives"])
}
fn report(message: &str) {
    telemetry::report("bootstrap", format_args!("bootstrap: {message}"))
}
fn executable(path: &Path) -> Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}
fn command(cmd: &mut Command) -> Result<()> {
    cmd.stdout(Stdio::from(std::io::stderr()));
    run(cmd)
}
fn run_logged(cmd: &mut Command, log: &Path) -> Result<()> {
    let f = fs::File::create(log)?;
    if let Err(e) = run(cmd.stdout(f.try_clone()?).stderr(f)) {
        let text = fs::read_to_string(log).unwrap_or_default();
        bail!(
            "{e:#}\n{}",
            text.lines()
                .rev()
                .take(20)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n")
        )
    }
    Ok(())
}
fn go_env(cfg: &Config, cmd: &mut Command, kit: &Path, tmp: &Path) -> Result<()> {
    let sdk = kit.join("sdk");
    let bin = cfg
        .llvm
        .as_ref()
        .context("missing LLVM for Go bootstrap")?
        .join("bin");
    cmd.env("GOROOT", &sdk)
        .env("GOCACHE", tmp.join("build-cache"))
        .env("GOPATH", tmp.join("gopath"))
        .env("GOMODCACHE", tmp.join("modules"))
        .env("GOTOOLCHAIN", "local")
        .env("GOWORK", "off")
        .env("GOENV", "off")
        .env("GOFLAGS", "")
        .env("GOPROXY", "off")
        .env("GOOS", "linux")
        .env("GOARCH", "amd64")
        .env("GOMAXPROCS", "4")
        .env("CC", bin.join("cc"))
        .env("CXX", bin.join("c++"))
        .env("AR", bin.join("llvm-ar"))
        .env("CGO_ENABLED", "1")
        .env("TMPDIR", tmp)
        .env(
            "PATH",
            format!("{}/bin:{}:/usr/bin:/bin", sdk.display(), bin.display()),
        );
    Ok(())
}
fn go(cfg: &Config, kit: &Path, tmp: &Path) -> Result<Command> {
    let mut c = Command::new(kit.join("sdk/bin/go"));
    c.current_dir(tmp);
    go_env(cfg, &mut c, kit, tmp)?;
    Ok(c)
}
fn source(reg: &Registry, name: &str, inputs: &mut BTreeMap<PathBuf, String>) -> Result<PathBuf> {
    let cfg = reg.cfg;
    let m = &cfg.resolved.data["modules"][format!("{name}+")];
    let registry = m["registry"]
        .as_str()
        .with_context(|| format!("missing selected {name} module"))?;
    let version = s(&m["version"]);
    report(&format!("materializing {name}@{version}"));
    let base = format!("{registry}/modules/{name}/{version}");
    let over = events(cfg)
        .iter()
        .find(|e| e["op"] == "single_version_override" && e["attrs"]["module_name"] == name)
        .map(|d| &d["attrs"])
        .unwrap_or(&J::Null);
    reg.source(&base, registry, over, inputs)
}
fn http(reg: &Registry, name: &str, inputs: &mut BTreeMap<PathBuf, String>) -> Result<PathBuf> {
    let spec = events(reg.cfg)
        .iter()
        .find(|e| {
            e["op"] == "repository" && e["rule"] == "http_archive" && e["attrs"]["name"] == name
        })
        .with_context(|| format!("missing {name} archive"))?;
    reg.archive(&spec["attrs"], "", inputs)
}
fn starlark_data(file: &Path, keys: &[&str]) -> Result<J> {
    let globals = GlobalsBuilder::standard().build();
    let ast = AstModule::parse(
        &file.to_string_lossy(),
        format!(
            "def visibility(*args):\n    pass\n{}",
            fs::read_to_string(file)?
        ),
        &Dialect::Extended,
    )
    .map_err(|e| anyhow!("{e}"))?;
    Module::with_temp_heap(|m| {
        let mut ev = Evaluator::new(&m);
        ev.eval_module(ast, &globals).map_err(|e| anyhow!("{e}"))?;
        let mut out = json!({});
        for &k in keys {
            out[k] = m
                .get(k)
                .with_context(|| format!("missing {k}"))?
                .to_json_value()?;
        }
        Ok(out)
    })
}
fn go_sdk(reg: &Registry, inputs: &mut BTreeMap<PathBuf, String>) -> Result<(PathBuf, PathBuf)> {
    let cfg = reg.cfg;
    let sdk_tag = events(cfg)
        .iter()
        .find(|e| {
            e["ext"] == GO_SDK && e["tag"] == "from_file" && e["attrs"]["name"] == "go_work_sdk"
        })
        .context("missing Go SDK tag")?;
    let go_work = cfg.src.join(file_label(s(&sdk_tag["attrs"]["go_work"]))?);
    ensure!(
        events(cfg).iter().any(|e| e["ext"] == GO_DEPS
            && e["tag"] == "from_file"
            && e["attrs"]["go_work"] == sdk_tag["attrs"]["go_work"]),
        "Go dependencies and SDK must use the same workspace"
    );
    ensure!(
        cfg.resolved
            .registrations
            .iter()
            .any(|label| label == "@go_toolchains//:all"),
        "missing Go toolchain registration"
    );
    let work = fs::read_to_string(&go_work)?;
    let v = regex::Regex::new(r"(?m)^go\s+(\d+\.\d+\.\d+)\b")?
        .captures(&work)
        .context("expected a Go patch version in go.work")?[1]
        .to_owned();
    // Published archive checksum from https://go.dev/dl/?mode=json&include=all.
    let digest = match v.as_str() {
        "1.27.5" => "174b28eaedab04ef98bf14ee72d24122d14f66fcde618c76028b61d9f88fff91",
        _ => bail!("no Linux amd64 SDK checksum for Go {v}"),
    };
    report(&format!("go_sdk.from_file selected Go {v}"));
    let url = format!("https://go.dev/dl/go{v}.linux-amd64.tar.gz");
    let archive = reg.read(&url, Some(digest))?;
    inputs.insert(url.into(), digest.into());
    Ok((archive, go_work))
}
fn build_go(
    reg: &Registry,
    (archive, go_work): (PathBuf, PathBuf),
    kit: &Path,
    tmp: &Path,
    inputs: &mut BTreeMap<PathBuf, String>,
) -> Result<()> {
    let cfg = reg.cfg;
    let sdk = kit.join("sdk");
    fs::create_dir(&sdk)?;
    run(Command::new("tar")
        .args(["--no-same-owner", "--strip-components=1", "-xf"])
        .arg(archive)
        .arg("-C")
        .arg(&sdk))?;
    let rules = source(reg, "rules_go", inputs)?;
    let gaz = source(reg, "gazelle", inputs)?;
    let builders = rules.join("go/tools/builders");
    // Consume the Linux source set from the selected rules_go BUILD.
    let mut loader = loader::Loader::new(&rules)?;
    loader.declarations_only = true;
    loader.package("//go/tools/builders:builder_srcs")?;
    let files = strings(
        &loader
            .rules
            .get("//go/tools/builders:builder_srcs")
            .context("rules_go builder sources")?
            .attrs["srcs"],
    );
    ensure!(!files.is_empty(), "empty builder sources");
    report("compiling rules_go builder, pack and Gazelle");
    command(
        go(cfg, kit, tmp)?
            .current_dir(builders)
            .args([
                "build",
                "-trimpath",
                "-ldflags",
                "-X main.rulesGoStdlibPrefix=@rules_go//stdlib:",
                "-o",
            ])
            .arg(kit.join("builder"))
            .args(files),
    )?;
    command(
        go(cfg, kit, tmp)?
            .args(["build", "-trimpath", "-o"])
            .arg(kit.join("pack.exe"))
            .arg("cmd/pack"),
    )?;
    let workspace = gaz.join("go.work");
    command(
        go(cfg, kit, tmp)?
            .current_dir(&gaz)
            .env("GOWORK", &workspace)
            .args(["build", "-mod=vendor", "-trimpath", "-o"])
            .arg(kit.join("gazelle"))
            .arg("./cmd/gazelle"),
    )?;
    let reader = tmp.join("gowork.go");
    fs::write(&reader, include_str!("gowork.go"))?;
    let output = go(cfg, kit, tmp)?
        .current_dir(&gaz)
        .env("GOWORK", &workspace)
        .args(["run", "-mod=vendor"])
        .arg(reader)
        .arg(go_work)
        .output()?;
    ensure!(
        output.status.success(),
        "go.work: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut workspace_index: J = serde_json::from_slice(&output.stdout)?;
    let mut index = workspace_index["external"].take();
    let defaults = starlark_data(
        &gaz.join("internal/bzlmod/default_gazelle_overrides.bzl"),
        &[
            "DEFAULT_BUILD_FILE_GENERATION_BY_PATH",
            "DEFAULT_DIRECTIVES_BY_PATH",
            "DEFAULT_BUILD_EXTRA_ARGS_BY_PATH",
        ],
    )?;
    configure_repositories(cfg, &mut index, &workspace_index["local"], &defaults, kit)?;
    let protobuf = "org_golang_google_protobuf";
    fetch(cfg, kit, protobuf, &index[protobuf])?;
    command(
        go(cfg, kit, tmp)?
            .current_dir(kit.join(format!("external/{PREFIX}{protobuf}")))
            .args(["build", "-trimpath", "-o"])
            .arg(kit.join("protoc-gen-go"))
            .arg("./cmd/protoc-gen-go"),
    )?;
    report("compiling netcgo standard library");
    let mut stdlib = Command::new(kit.join("builder"));
    go_env(cfg, &mut stdlib, kit, tmp)?;
    command(
        stdlib
            .current_dir(tmp)
            .args(["stdlib", "-sdk"])
            .arg(&sdk)
            .arg("-goroot")
            .arg(&sdk)
            .args(["-tags", "netcgo", "-installsuffix", "linux_amd64", "-out"])
            .arg(tmp.join("stdlib"))
            .args(["-package", "std"]),
    )?;
    fs::create_dir(kit.join("stdlib"))?;
    fs::rename(tmp.join("stdlib/pkg"), kit.join("stdlib/pkg"))?;
    let src = sdk.join("src");
    let mut packages = BTreeSet::new();
    for file in walkdir::WalkDir::new(&src) {
        let file = file?;
        if file.file_type().is_file() && file.path().extension().is_some_and(|e| e == "go") {
            let dir = file.path().parent().unwrap().strip_prefix(&src)?;
            if !dir.as_os_str().is_empty() {
                packages.insert(dir.display().to_string());
            }
        }
    }
    fs::write(
        kit.join("packages.txt"),
        packages.into_iter().collect::<Vec<_>>().join("\n") + "\n",
    )?;
    Ok(())
}
fn native(
    reg: &Registry,
    kit: &Path,
    tmp: &Path,
    inputs: &mut BTreeMap<PathBuf, String>,
) -> Result<()> {
    let cfg = reg.cfg;
    let external = kit.join("external");
    let clang = &events(cfg)
        .iter()
        .find(|e| e["tag"] == "configure" && e["attrs"]["sha256s"]["clang.amd64"].is_string())
        .context("missing LLVM BPF configuration")?["attrs"];
    let url = format!(
        "{}/clang-{}.amd64.{}",
        s(&clang["s3_base_url"]),
        s(&clang["clang_version"]),
        s(&clang["clang_build_version"])
    );
    let hash = s(&clang["sha256s"]["clang.amd64"]);
    fs::copy(reg.read(&url, Some(hash))?, kit.join("clang-bpf"))?;
    executable(&kit.join("clang-bpf"))?;
    inputs.insert(url.into(), hash.into());
    let proto = source(reg, "protobuf", inputs)?;
    let pins = starlark_data(
        &proto.join("bazel/private/oss/toolchains/prebuilt/tool_integrity.bzl"),
        &["RELEASE_VERSION", "RELEASED_BINARY_INTEGRITY"],
    )?;
    let v = s(&pins["RELEASE_VERSION"]);
    let zip = format!("protoc-{}-linux-x86_64.zip", v.trim_start_matches('v'));
    let repo=reg.archive(&json!({"url":format!("https://github.com/protocolbuffers/protobuf/releases/download/{v}/{zip}"),"sha256":pins["RELEASED_BINARY_INTEGRITY"][zip]}),"",inputs)?;
    fs::copy(repo.join("bin/protoc"), kit.join("protoc"))?;
    executable(&kit.join("protoc"))?;
    let systemd = http(reg, "systemd", inputs)?;
    let target = external.join("+http_archive+systemd/src");
    fs::create_dir_all(&target)?;
    run(Command::new("cp")
        .arg("-a")
        .arg(systemd.join("src/systemd"))
        .arg(&target))?;
    let bin = cfg
        .llvm
        .as_ref()
        .context("missing LLVM for native bootstrap")?
        .join("bin");
    report("compiling libseccomp from the Agent overlay");
    let sec = http(reg, "libseccomp", inputs)?;
    let tree = tmp.join("seccomp");
    run(Command::new("cp").arg("-a").arg(sec).arg(&tree))?;
    for (name, file) in [
        ("configure.h", "src/configure.h"),
        ("overlay.BUILD.bazel", "BUILD.bazel"),
    ] {
        fs::copy(cfg.src.join("deps/libseccomp").join(name), tree.join(file))?;
    }
    let mut loader = loader::Loader::new(&tree)?;
    loader.declarations_only = true;
    loader.package("//:libseccomp")?;
    let rule = &loader.rules["//:libseccomp"];
    let mut objects = vec![];
    for src in strings(&rule.attrs["srcs"])
        .into_iter()
        .filter(|v| v.ends_with(".c"))
    {
        let obj = Path::new(&src).with_extension("o");
        command(
            Command::new(bin.join("cc"))
                .current_dir(&tree)
                .args(["-c", "-fPIC", "-Isrc", "-Iinclude"])
                .args(strings(&rule.attrs["copts"]))
                .arg(&src)
                .arg("-o")
                .arg(&obj),
        )?;
        objects.push(obj);
    }
    ensure!(!objects.is_empty(), "missing libseccomp sources");
    command(
        Command::new(bin.join("llvm-ar"))
            .current_dir(&tree)
            .arg("rcs")
            .arg(kit.join("libseccomp.a"))
            .args(objects),
    )?;
    let dst = external.join("+http_archive+libseccomp");
    fs::create_dir(&dst)?;
    fs::rename(tree.join("include"), dst.join("include"))?;
    report("compiling CPython shared library");
    let python = http(reg, "cpython", inputs)?;
    let build = tmp.join("python");
    fs::create_dir(&build)?;
    let log = tmp.join("python.log");
    let mut configure = Command::new(python.join("configure"));
    llvm::action(&mut configure, cfg)?;
    run_logged(
        configure
            .current_dir(&build)
            .env("CFLAGS", "-O1 -g0")
            .args([
                "--enable-shared",
                "--without-ensurepip",
                "--without-static-libpython",
            ]),
        &log,
    )?;
    let mut make = Command::new("make");
    llvm::action(&mut make, cfg)?;
    run_logged(
        make.current_dir(&build)
            .arg(format!("-j{}", cfg.jobs.min(4)))
            .arg("libpython3.13.so"),
        &log,
    )?;
    for name in ["pyconfig.h", "libpython3.13.so.1.0"] {
        fs::copy(build.join(name), kit.join(name))?;
    }
    let dst = external.join("+http_archive+cpython");
    fs::create_dir(&dst)?;
    run(Command::new("cp")
        .arg("-a")
        .arg(python.join("Include"))
        .arg(dst))?;
    Ok(())
}

fn configure_repositories(
    cfg: &Config,
    index: &mut J,
    local: &J,
    defaults: &J,
    kit: &Path,
) -> Result<()> {
    let tags: Vec<_> = events(cfg)
        .iter()
        .filter(|e| e["ext"] == GO_DEPS && e["op"] == "tag")
        .collect();
    let mut config = String::new();
    // External libraries can import a module owned by the root workspace.
    // Gazelle's canonical root repository is "@" and its labels start "@@//".
    for (import, dir) in local.as_object().context("Go workspace packages")? {
        config += &format!("# gazelle:repository go_repository name=@ importpath={import}");
        if dir != "." {
            relative(s(dir))?;
            config += &format!(" prefix_dir={}", s(dir));
        }
        config.push('\n');
    }
    for (name, row) in index.as_object_mut().context("Go module index")? {
        valid_name(name)?;
        let import = s(&row["Import"]).to_owned();
        let mut mode = defaults["DEFAULT_BUILD_FILE_GENERATION_BY_PATH"][&import]
            .as_str()
            .unwrap_or("auto")
            .to_owned();
        let mut directives = strings(&defaults["DEFAULT_DIRECTIVES_BY_PATH"][&import]);
        let mut args = strings(&defaults["DEFAULT_BUILD_EXTRA_ARGS_BY_PATH"][&import]);
        for kind in [
            "gazelle_default_attributes",
            "gazelle_override",
            "module_override",
        ] {
            for event in tags.iter().filter(|e| {
                e["tag"] == kind
                    && (kind == "gazelle_default_attributes" || e["attrs"]["path"] == import)
            }) {
                let a = &event["attrs"];
                if kind == "module_override" {
                    row["patches"] = a["patches"].clone();
                    row["patch_strip"] = a["patch_strip"].clone();
                    continue;
                }
                mode = a["build_file_generation"].as_str().unwrap_or("on").into();
                if a["directives"].is_array() {
                    directives = strings(&a["directives"]);
                }
                if a["build_extra_args"].is_array() {
                    args = strings(&a["build_extra_args"]);
                }
            }
        }
        config += &format!("# gazelle:repository go_repository name={name} importpath={import}");
        for d in &directives {
            if let Some(convention) = d.strip_prefix("gazelle:go_naming_convention ") {
                config += &format!(" build_naming_convention={convention}")
            }
        }
        config.push('\n');
        row["directives"] = json!(directives);
        row["args"] = json!(args);
        row["mode"] = json!(mode);
    }
    fs::write(kit.join("WORKSPACE"), config)?;
    publish(kit.join("modules.json"), index)?;
    Ok(())
}

fn fetch(cfg: &Config, kit: &Path, name: &str, spec: &J) -> Result<()> {
    valid_name(name)?;
    let dest = kit.join(format!("external/{PREFIX}{name}"));
    if dest.is_dir() {
        return Ok(());
    }
    ensure!(
        !cfg.modules.offline,
        "offline Go repository miss for {name}"
    );
    let module = format!("{}@{}", s(&spec["Path"]), s(&spec["Version"]));
    let expected = s(&spec["Sum"]);
    ensure!(
        expected.starts_with("h1:") && !s(&spec["Version"]).is_empty(),
        "no pinned checksum for {module}"
    );
    let tmp = tempfile::tempdir_in(kit)?;
    let dir = tmp.path();
    // Go validates the module zip layout and computes h1 over its logical
    // contents. Accept only the digest in the workspace before running Gazelle.
    let mut cmd = go(cfg, kit, dir)?;
    cmd.env("GOSUMDB", "off")
        .env("GOFLAGS", "-modcacherw")
        .env(
            "GOPROXY",
            env::var("GOPROXY").unwrap_or_else(|_| "https://proxy.golang.org".into()),
        )
        .env("GOMAXPROCS", "2")
        .args(["mod", "download", "-json", &module]);
    let mut out = cmd.output()?;
    for delay in [1, 3] {
        if out.status.success() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(delay));
        out = cmd.output()?;
    }
    ensure!(
        out.status.success(),
        "downloading {module}: {}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let data: J = serde_json::from_slice(&out.stdout)?;
    ensure!(
        data["Sum"] == expected
            && data["Path"] == spec["Path"]
            && data["Version"] == spec["Version"],
        "checksum or identity mismatch for {module}"
    );
    let tree = PathBuf::from(data["Dir"].as_str().context("Go module directory")?);
    ensure!(
        tree.starts_with(dir.join("modules")),
        "unexpected module location"
    );
    // go mod download marks source files read-only, including checked-in
    // BUILD files. This is a private copy, patched only after verification.
    for entry in walkdir::WalkDir::new(&tree) {
        let entry = entry?;
        if entry.file_type().is_file() {
            let mode = entry.metadata()?.permissions().mode();
            fs::set_permissions(entry.path(), fs::Permissions::from_mode(mode | 0o200))?;
        }
    }
    let existing = ["BUILD.bazel", "BUILD"]
        .into_iter()
        .find(|f| tree.join(f).is_file());
    let mode = s(&spec["mode"]);
    if mode == "clean" {
        for file in walkdir::WalkDir::new(&tree) {
            let file = file?;
            if file.file_type().is_file()
                && matches!(file.file_name().to_str(), Some("BUILD" | "BUILD.bazel"))
            {
                fs::remove_file(file.path())?;
            }
        }
    }
    if mode != "off" && (mode != "auto" || existing.is_none()) {
        let directives = strings(&spec["directives"]);
        if !directives.is_empty() {
            let content = directives
                .iter()
                .map(|d| format!("# {d}\n"))
                .collect::<String>();
            fs::write(tree.join(existing.unwrap_or("BUILD.bazel")), content)?;
        }
        let mut gazelle = Command::new(kit.join("gazelle"));
        go_env(cfg, &mut gazelle, kit, dir)?;
        gazelle
            .current_dir(&tree)
            .env("GOMAXPROCS", "2")
            .args([
                "-go_repository_mode",
                "-go_repository_module_mode",
                "-bzlmod",
                "-go_prefix",
                s(&spec["Import"]),
                "-mode",
                "fix",
                "-repo_root",
            ])
            .arg(&tree)
            .arg("-repo_config")
            .arg(kit.join("WORKSPACE"))
            .args([
                "-r=true",
                "-external=static",
                "-go_naming_convention=import_alias",
            ])
            .args(strings(&spec["args"]))
            .arg(&tree);
        run_logged(&mut gazelle, &dir.join("gazelle.log"))?;
    }
    for patch in strings(&spec["patches"]) {
        let patch = cfg.src.join(file_label(&patch)?);
        command(
            Command::new("patch")
                .current_dir(&tree)
                .args(["--batch", "--silent"])
                .arg(format!("-p{}", spec["patch_strip"].as_u64().unwrap_or(0)))
                .arg("-i")
                .arg(&patch),
        )
        .with_context(|| patch.display().to_string())?;
    }
    fs::rename(&tree, &dest)?;
    Ok(())
}

// The same BUILD loader is used for discovery and analysis. Missing modules
// form the next frontier. Only repositories reachable from the target run
// Gazelle, regardless of the total number of entries in go.work.
pub fn discover(cfg: &Config, kit: &Path, l: &mut loader::Loader) -> Result<String> {
    let index = read(kit.join("modules.json"));
    ensure!(index.is_object(), "missing Go module index");
    l.go_repositories = index
        .as_object()
        .unwrap()
        .keys()
        .map(|name| format!("{PREFIX}{name}"))
        .collect();
    l.go_inputs.path(&kit.join("modules.json"))?;
    l.go_inputs.path(&kit.join("WORKSPACE"))?;
    let root = l.visit(&cfg.target)?;
    let mut total = 0;
    while !l.deferred.is_empty() {
        let labels = std::mem::take(&mut l.deferred);
        let pending: BTreeSet<_> = labels
            .iter()
            .map(|k| {
                loader::pkg(k)
                    .split('/')
                    .next()
                    .unwrap()
                    .trim_start_matches(PREFIX)
                    .to_owned()
            })
            .collect();
        let mut queue = VecDeque::from_iter(pending);
        total += queue.len();
        report(&format!(
            "go_deps: {} repositories requested ({total} new)",
            queue.len()
        ));
        let count = queue.len().min((cfg.jobs * 3).clamp(2, 16));
        let queue = std::sync::Mutex::new(&mut queue);
        std::thread::scope(|scope| -> Result<()> {
            let mut workers = vec![];
            for _ in 0..count {
                workers.push(scope.spawn(|| -> Result<()> {
                    loop {
                        let Some(name) = queue.lock().unwrap().pop_front() else {
                            return Ok(());
                        };
                        fetch(cfg, kit, &name, &index[&name])
                            .with_context(|| format!("go_deps @{name}"))?;
                    }
                }));
            }
            for w in workers {
                w.join()
                    .map_err(|_| anyhow!("module fetch worker failed"))??
            }
            Ok(())
        })?;
        for label in labels {
            let resolved = l.visit(&label)?;
            ensure!(
                resolved == label,
                "generated output used as an external package: {label}"
            );
        }
    }
    Ok(root)
}

fn fingerprint(cfg: &Config) -> Result<String> {
    let mut paths = BTreeSet::from([
        "go.work".to_owned(),
        "MODULE.bazel".into(),
        "deps/go.MODULE.bazel".into(),
        "MODULE.bazel.lock".into(),
        "deps/libseccomp/configure.h".into(),
        "deps/libseccomp/overlay.BUILD.bazel".into(),
    ]);
    if cfg.src.join("go.work.sum").is_file() {
        paths.insert("go.work.sum".into());
    }
    for e in events(cfg) {
        for p in strings(&e["attrs"]["patches"]) {
            if p.starts_with("//") {
                paths.insert(file_label(&p)?.display().to_string());
            }
        }
    }
    for line in fs::read_to_string(cfg.src.join("go.work"))?.lines() {
        let line = line
            .split("//")
            .next()
            .unwrap()
            .trim()
            .trim_start_matches("use ")
            .trim_matches('"');
        if line != "."
            && (line.is_empty() || line.contains(['(', ')', ' ']) || relative(line).is_err())
        {
            continue;
        }
        for f in ["go.mod", "go.sum"] {
            let p = Path::new(line).join(f);
            if cfg.src.join(&p).is_file() {
                paths.insert(p.display().to_string());
            }
        }
    }
    let mut manifest = String::new();
    for p in paths {
        let file = cfg.src.join(&p);
        manifest += &format!("{}  {p}\n", sha(fs::read(file).with_context(|| p.clone())?));
    }
    Ok(manifest)
}
pub fn prepare(cfg: &mut Config) -> Result<fs::File> {
    let manifest = fingerprint(cfg)?;
    let id = sha(format!("forge-agent-v1\n{}\n{manifest}", cfg.resolved.key));
    let root = cfg.tools.join("forge-agent").join(&id);
    fs::create_dir_all(&root)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join(".lock"))?;
    lock.lock()?;
    let kit = root.join("go-tools");
    fs::create_dir_all(kit.join("external"))?;
    let locked = serde_json::from_slice::<J>(&fs::read(cfg.src.join("MODULE.bazel.lock"))?)?;
    // Validate the workspace and resolve the SDK before provisioning a compiler.
    let mut go_inputs = BTreeMap::new();
    let mut sdk = if root.join("go.json").is_file() {
        None
    } else {
        Some(go_sdk(&Registry { cfg, lock: &locked }, &mut go_inputs)?)
    };
    #[cfg(not(feature = "standalone"))]
    if cfg.llvm.is_none() {
        llvm::development(cfg)?;
    }
    let reg = Registry { cfg, lock: &locked };
    for phase in ["go", "native"] {
        let marker = root.join(format!("{phase}.json"));
        if marker.is_file() {
            continue;
        }
        let temp = tempfile::tempdir_in(&root)?;
        let stage = temp.path().join("kit");
        fs::create_dir_all(stage.join("external"))?;
        let mut inputs = std::mem::take(&mut go_inputs);
        if phase == "go" {
            build_go(
                &reg,
                sdk.take().context("missing Go SDK")?,
                &stage,
                temp.path(),
                &mut inputs,
            )
        } else {
            native(&reg, &stage, temp.path(), &mut inputs)
        }
        .with_context(|| format!("building {phase} toolchains"))?;
        for entry in fs::read_dir(&stage)? {
            let entry = entry?;
            if entry.file_name() == "external" {
                for repo in fs::read_dir(entry.path())? {
                    let repo = repo?;
                    fs::rename(repo.path(), kit.join("external").join(repo.file_name()))?;
                }
            } else {
                fs::rename(entry.path(), kit.join(entry.file_name()))?;
            }
        }
        publish(marker, &json!(inputs))?;
    }
    if !kit.join("workspace.sha256").exists() {
        fs::write(kit.join("workspace.sha256"), manifest)?;
    }
    cfg.tools = root;
    cfg.resolved.data["agent_toolchain_id"] = json!(id);
    cfg.resolved.data["agent_tools"] = json!(cfg.tools.join("go-tools"));
    cfg.resolved.data["toolchain_inputs"] =
        json!({"go":read(cfg.tools.join("go.json")),"native":read(cfg.tools.join("native.json"))});
    cfg.resolved.key = sha(format!("{}{id}", cfg.resolved.key));
    Ok(lock)
}

pub fn selected(l: &loader::Loader, kit: &Path) -> Result<J> {
    let index = read(kit.join("modules.json"));
    let mut repos = BTreeMap::new();
    for key in l.nodes.keys() {
        if let Some(name) = loader::pkg(key)
            .split('/')
            .next()
            .and_then(|v| v.strip_prefix(PREFIX))
        {
            let info = &index[name];
            ensure!(info.is_object(), "missing module provenance for {name}");
            repos.insert(name, info);
        }
    }
    Ok(json!(repos))
}
