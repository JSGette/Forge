// Isolated output directories, absolute tool paths, no shell expansion.
use super::*;
use loader::name;

fn dep(k: &str) -> Result<PathBuf> {
    Ok(env::var(format!("DEP_{k}"))?.into())
}
fn files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = vec![];
    for e in walkdir::WalkDir::new(dir) {
        let e = e?;
        if e.file_type().is_file() {
            files.push(e.into_path());
        }
    }
    files.sort();
    Ok(files)
}
fn single(dir: &Path) -> Result<PathBuf> {
    let mut entries = files(dir)?;
    ensure!(entries.len() == 1, "expected one file in {}", dir.display());
    Ok(entries.remove(0))
}
fn output(out: &Path, key: &str) -> Result<PathBuf> {
    ensure!(
        !key.is_empty() && !key.starts_with('/') && !key.split('/').any(|p| p == ".."),
        "invalid output {key}"
    );
    let file = out.join(key);
    fs::create_dir_all(file.parent().unwrap())?;
    Ok(file)
}
struct GoAction<'a> {
    a: &'a J,
    tools: PathBuf,
    src: PathBuf,
    out: PathBuf,
}
impl GoAction<'_> {
    fn tool(&self, key: &str) -> &str {
        s(&self.a["executables"][key])
    }
    fn path(&self, p: &str) -> PathBuf {
        if let Some((repo, file)) = bzlmod::external_path(p)
            && let Some(base) = self.a["repository_roots"][repo].as_str()
        {
            return Path::new(base).join(file);
        }
        if p.starts_with("gazelle++go_deps+") {
            self.tools.join("external").join(p)
        } else {
            self.src.join(p)
        }
    }
    fn builder_command(&self, verb: &str) -> Command {
        let mut c = Command::new(self.tool("builder"));
        c.env("GOOS", "linux")
            .env("GOARCH", "amd64")
            .env("GOAMD64", "v1")
            .env("GOROOT", self.tools.join("stdlib"))
            .env("CGO_ENABLED", "1")
            .env("CC", self.tool("cc"))
            .env("CXX", self.tool("cxx"))
            .env("GOMAXPROCS", "2")
            .env("GOMEMLIMIT", "8GiB")
            .arg(verb);
        c
    }
    fn builder(&self, verb: &str) -> Command {
        let mut c = self.builder_command(verb);
        c.arg("-sdk")
            .arg(self.tools.join("sdk"))
            .arg("-goroot")
            .arg(self.tools.join("stdlib"))
            .args(["-installsuffix", "linux_amd64", "-tags", s(&self.a["tags"])])
            .arg("-package_list")
            .arg(self.tools.join("packages.txt"));
        c
    }
    fn compile(&self) -> Result<()> {
        let a = self.a;
        let attrs = &a["attrs"];
        let import = s(&attrs["importpath"]);
        let package = if a["main"] == true {
            "main"
        } else {
            attrs["importmap"].as_str().unwrap_or(import)
        };
        let mut cmd = self.builder("compilepkg");
        cmd.arg("-pack")
            .arg(self.tool("pack"))
            .args(["-importpath", import, "-p", package])
            .arg("-lo")
            .arg(self.out.join("pkg.a"))
            .arg("-o")
            .arg(self.out.join("pkg.x"))
            .arg("-imports")
            .arg(self.out.join("pkg.imports"));
        let mut cpp = vec![format!("-I{}", self.path(s(&a["pkg"])).display())];
        for i in strings(&a["includes"]) {
            cpp.push(format!("-I{}", self.path(&i).display()));
        }
        if strings(&attrs["cdeps"])
            .iter()
            .any(|d| d.starts_with("@systemd//"))
        {
            cpp.push(format!(
                "-I{}/external/+http_archive+systemd/src",
                self.tools.display()
            ));
        }
        let mut ld = vec!["-pthread".to_string()];
        for (k, d) in a["deps"].as_object().unwrap() {
            let dir = dep(k)?;
            if d["kind"] == "go_library" {
                let mut imports = vec![s(&d["import"]).to_owned()];
                imports.extend(strings(&d["aliases"]));
                cmd.arg("-arc").arg(format!(
                    "{}={}={}",
                    imports.join(":"),
                    s(&d["path"]),
                    dir.join("pkg.x").display()
                ));
            } else if d["kind"] == "cc_shared_library" {
                ld.push(format!("-L{}", dir.display()));
            }
        }
        for f in strings(&a["srcs"]) {
            cmd.arg("-src").arg(self.path(&f));
        }
        for f in strings(&a["embedsrcs"]) {
            cmd.arg("-embedsrc").arg(self.path(&f));
        }
        cmd.arg("-embedroot")
            .arg(self.path(s(&a["pkg"])))
            .args(["-embedlookupdir", "."]);
        for key in ["srcs", "embed", "embedsrcs"] {
            for id in strings(&a["generated"][key]) {
                let dir = dep(&id)?;
                cmd.arg("-embedroot").arg(&dir);
                for f in files(&dir)? {
                    cmd.arg(if key == "embedsrcs" {
                        "-embedsrc"
                    } else {
                        "-src"
                    })
                    .arg(f);
                }
            }
        }
        cpp.extend(strings(&attrs["cppopts"]));
        ld.extend(strings(&attrs["clinkopts"]));
        cmd.args(["-cppflags", &cpp.join(" "), "-ldflags", &ld.join(" ")]);
        for (flag, key) in [("-cflags", "copts"), ("-cxxflags", "cxxopts")] {
            let flags = strings(&attrs[key]).join(" ").replace(
                "-Iexternal/",
                &format!("-I{}/external/", self.tools.display()),
            );
            cmd.arg(flag).arg(format!("-O2 -fPIC -pthread {flags}"));
        }
        if let Some(flags) = attrs["gc_goopts"].as_array() {
            for f in flags {
                cmd.arg("-gcflags").arg(s(f));
            }
        }
        // A generated API package can have thousands of files. Long absolute
        // repository paths can push argv over Linux's execve limit. rules_go
        // accepts one shell-quoted argument per line after the verb.
        if cmd
            .get_args()
            .map(|arg| arg.len() + 1 + size_of::<usize>())
            .sum::<usize>()
            > 128 * 1024
        {
            let mut params = std::io::BufWriter::new(fs::File::create("compile.params")?);
            for arg in cmd.get_args().skip(1) {
                let value = arg.to_str().context("non-UTF8 compile argument")?;
                writeln!(params, "'{}'", value.replace('\'', "'\\''"))?;
            }
            params.flush()?;
            return run(self
                .builder_command("compilepkg")
                .arg("-param=compile.params"));
        }
        run(&mut cmd)
    }
    fn generate(&self) -> Result<()> {
        let a = self.a;
        let attrs = &a["attrs"];
        let pkg = s(&a["pkg"]);
        let mut cmd = Command::new(self.tool("python"));
        // Expose only py_binary runfiles. Importing the checkout's tasks
        // package instead would execute unrelated Invoke initializers.
        let runfiles = env::current_dir()?.join("runfiles");
        for file in strings(&a["files"]) {
            let path = output(&runfiles, &file)?;
            std::os::unix::fs::symlink(self.path(&file), path)?;
        }
        cmd.current_dir(&runfiles)
            .env("PYTHONPATH", &runfiles)
            .arg(s(&a["script"]));
        let outs = strings(&attrs["outs"]);
        for arg in strings(&attrs["args"]) {
            if arg == "$@" {
                ensure!(outs.len() == 1, "$@ needs one output");
                cmd.arg(output(&self.out, &outs[0])?);
            } else if let Some(path) = arg
                .strip_prefix("$(execpath ")
                .and_then(|v| v.strip_suffix(')'))
            {
                let key = loader::label(pkg, path);
                if let Some((id, _)) = a["deps"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .find(|(_, d)| d["label"] == key)
                {
                    cmd.arg(single(&dep(id)?)?);
                } else {
                    cmd.arg(self.src.join(loader::filename(&key)));
                }
            } else {
                cmd.arg(arg.replace("$(RULEDIR)", self.out.to_str().context("output path")?));
            }
        }
        run(&mut cmd)?;
        for f in outs {
            ensure!(
                output(&self.out, &f)?.is_file(),
                "missing generated file {f}"
            );
        }
        Ok(())
    }
    fn shared(&self) -> Result<()> {
        let a = self.a;
        let mut ld = Command::new(self.tool("cxx"));
        let so = format!("lib{}.so", name(s(&a["label"])));
        ld.args(["-shared", "-Wl,--no-undefined", "-Wl,-rpath,$ORIGIN"])
            .arg(format!("-Wl,-soname,{so}"));
        for (i, file) in strings(&a["srcs"]).iter().enumerate() {
            let cxx = file.ends_with(".cpp") || file.ends_with(".cc");
            if !cxx && !file.ends_with(".c") {
                continue;
            }
            let obj = format!("obj{i}.o");
            let mut cc = Command::new(self.tool(if cxx { "cxx" } else { "cc" }));
            cc.args(["-c", "-fPIC"]).args(strings(&a["cc"]["copts"]));
            if !cxx {
                cc.args(strings(&a["cc"]["conlyopts"]));
            }
            if cxx {
                cc.args(strings(&a["cc"]["cxxopts"]));
            }
            for def in strings(&a["cc"]["local_defines"])
                .into_iter()
                .chain(strings(&a["cc"]["defines"]))
            {
                cc.arg(format!("-D{def}"));
            }
            for dir in strings(&a["includes"]) {
                cc.arg("-I").arg(self.path(&dir));
            }
            cc.arg("-I")
                .arg(self.tools.join("external/+http_archive+cpython/Include"))
                .arg("-I")
                .arg(&self.tools);
            run(cc.arg(self.path(file)).arg("-o").arg(&obj))?;
            ld.arg(obj);
        }
        for id in a["deps"].as_object().unwrap().keys() {
            ld.arg(single(&dep(id)?)?);
        }
        if strings(&a["attrs"]["dynamic_deps"])
            .iter()
            .any(|s| s.starts_with("@cpython//"))
        {
            ld.arg(self.tools.join("libpython3.13.so.1.0"));
        }
        run(ld
            .args(strings(&a["cc"]["linkopts"]))
            .arg("-o")
            .arg(output(&self.out, &so)?))
    }
    fn link(&self) -> Result<()> {
        let a = self.a;
        let mut cmd = self.builder("link");
        let lib = self.out.join("lib");
        fs::create_dir_all(&lib)?;
        if a["python"] == true {
            fs::copy(
                self.tools.join("libpython3.13.so.1.0"),
                lib.join("libpython3.13.so.1.0"),
            )?;
        }
        let mut params = fs::File::create("archives.params")?;
        for (id, d) in a["deps"].as_object().unwrap() {
            let dir = dep(id)?;
            if d["kind"] == "cc_shared_library" {
                let file = single(&dir)?;
                fs::copy(&file, lib.join(file.file_name().unwrap()))?;
            } else if id == s(&a["main"]) {
                cmd.arg("-main")
                    .arg(dir.join("pkg.a"))
                    .arg("-main_imports")
                    .arg(dir.join("pkg.imports"))
                    .args(["-p", s(&d["path"]), "-main_package_path", s(&d["import"])]);
            } else {
                writeln!(
                    params,
                    "-arc\n{}={}={}/pkg.a",
                    s(&d["label"]),
                    s(&d["path"]),
                    dir.display()
                )?;
                writeln!(
                    params,
                    "-imports\n{}={}/pkg.imports",
                    s(&d["path"]),
                    dir.display()
                )?;
            }
        }
        drop(params);
        cmd.arg("-param=archives.params");
        let defs = a["defs"].as_object().context("x_defs")?;
        let version = defs
            .iter()
            .find(|(k, _)| k.ends_with(".AgentVersion"))
            .map(|(_, v)| s(v))
            .unwrap_or("");
        for (key, value) in defs {
            let v = s(value)
                .replace("$(INSTALL_DIR)", "/opt/datadog-agent")
                .replace("$(AGENT_PACKAGE_VERSION)", version);
            cmd.arg("-X").arg(format!("{key}={v}"));
        }
        cmd.arg("-o").arg(output(&self.out, name(s(&a["label"])))?);
        go_link::options(a, &mut cmd, &lib)?;
        run(&mut cmd)
    }
}
pub fn execute(a: &J) -> Result<()> {
    let ctx = GoAction {
        a,
        tools: PathBuf::from(env::var("TOOLS")?).join("go-tools"),
        src: env::var("SRC")?.into(),
        out: env::var("OUT")?.into(),
    };
    let attrs = &a["attrs"];
    let t = &ctx.tools;
    let out = &ctx.out;
    let one_dep = || -> Result<PathBuf> {
        let deps = a["deps"].as_object().unwrap();
        ensure!(deps.len() == 1, "expected one input");
        single(&dep(deps.keys().next().unwrap())?)
    };
    match s(&a["kind"]) {
        "go_library" => ctx.compile(),
        "go_binary" => ctx.link(),
        "run_binary" => ctx.generate(),
        "cc_shared_library" => ctx.shared(),
        "go_proto_library" => {
            let paths = strings(&a["files"]);
            ensure!(paths.len() == 1, "expected one proto");
            let src = ctx.path(&paths[0]);
            run(Command::new(ctx.tool("protoc"))
                .arg("-I")
                .arg(src.parent().unwrap())
                .arg(format!(
                    "--plugin=protoc-gen-go={}",
                    ctx.tool("protoc-gen-go")
                ))
                .arg(format!("--go_out=paths=source_relative:{}", out.display()))
                .arg(src))
        }
        "copy_file" => {
            fs::copy(one_dep()?, output(out, s(&attrs["out"]))?)?;
            Ok(())
        }
        _ if a["commands"].is_array() => {
            for id in a["deps"].as_object().unwrap().keys() {
                let input = output(Path::new("inputs"), id)?;
                std::os::unix::fs::symlink(single(&dep(id)?)?, input)?;
            }
            let name = s(&attrs["out"]);
            let dest = output(out, name)?;
            let local = output(Path::new("."), name)?;
            execute::run_steps(a)?;
            ensure!(
                local.is_file() && !local.is_symlink(),
                "missing output {name}"
            );
            fs::rename(local, dest)?;
            Ok(())
        }
        "cc_binary" => run(Command::new(ctx.tool("cc"))
            .current_dir(&ctx.src)
            .args(["-O2", "-I"])
            .arg(t.join("external/+http_archive+libseccomp/include"))
            .args(strings(&attrs["copts"]))
            .args(
                strings(&attrs["defines"])
                    .into_iter()
                    .map(|d| format!("-D{d}")),
            )
            .args(strings(&a["srcs"]))
            .arg(t.join("libseccomp.a"))
            .args(strings(&attrs["linkopts"]))
            .arg("-o")
            .arg(output(out, name(s(&a["label"])))?)),
        "ebpf_prog" => {
            ensure!(attrs["core"] == true, "expected CO-RE");
            let mut cmd = Command::new(ctx.tool("clang-bpf"));
            let bc = env::current_dir()?.join("program.bc");
            cmd.current_dir(&ctx.src).args([
                "-target",
                "bpf",
                "-emit-llvm",
                "-O2",
                "-DKBUILD_MODNAME=\"ddsysprobe\"",
                "-Wno-microsoft-anon-tag",
                "-fno-unwind-tables",
                "-fno-asynchronous-unwind-tables",
                "-fmerge-all-constants",
                "-g",
                "-fdebug-compilation-dir=.",
                "-D__KERNEL__",
                "-D__BPF_TRACING__",
                "-DCOMPILE_CORE",
                "-D__TARGET_ARCH_x86",
                "-D__x86_64__",
                "-fno-stack-protector",
                "-fno-jump-tables",
                "-fms-extensions",
            ]);
            for inc in strings(&a["includes"]) {
                cmd.arg("-isystem").arg(inc);
            }
            run(cmd.arg("-c").args(strings(&a["src"])).arg("-o").arg(&bc))?;
            run(Command::new(ctx.tool("clang-bpf"))
                .args([
                    "-O2",
                    "-Wno-override-module",
                    "-Xclang",
                    "-disable-llvm-optzns",
                    "-c",
                    "-fno-addrsig",
                    "-target",
                    "bpf",
                    "-x",
                    "ir",
                ])
                .arg(&bc)
                .arg("-o")
                .arg(out.join("program.o")))
        }
        kind => bail!("unsupported Go action {kind}"),
    }
}
