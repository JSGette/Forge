use super::*;
use execute::{Action, ensure_parent, files};
use std::io::ErrorKind;
use std::os::{
    fd::AsRawFd,
    unix::{net::UnixStream, process::CommandExt},
};
fn request(dir: &Path, arg: &str) -> std::io::Result<String> {
    // Avoid the Unix socket path length limit.
    let fd = fs::File::open(dir)?;
    let mut client = UnixStream::connect(format!("/proc/self/fd/{}/javac.sock", fd.as_raw_fd()))?;
    writeln!(client, "{arg}")?;
    let mut answer = String::new();
    BufReader::new(client).read_line(&mut answer)?;
    Ok(answer.trim().into())
}
pub fn stop(cache: &Path) -> Result<()> {
    for e in fs::read_dir(cache)? {
        let d = e?.path();
        if basename(&d.to_string_lossy()).starts_with("javac-") && d.is_dir() {
            if let Err(e) = request(&d, "stop")
                && !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused)
            {
                return Err(e.into());
            }
        }
    }
    Ok(())
}
fn prepare(a: &J) -> Result<PathBuf> {
    let root = Path::new(s(&a["cache"]));
    let dir = root.join(format!("javac-{}", s(&a["worker_key"])));
    if !dir.is_dir() {
        let tmp = tempfile::tempdir_in(root)?;
        let java = tmp.path().join("JavaDelta.java");
        fs::write(&java, include_str!("JavaDelta.java"))?;
        run(Command::new("javac")
            .args(["-proc:none", "-d"])
            .arg(tmp.path())
            .arg(java))?;
        if let Err(e) = fs::rename(tmp.path(), &dir)
            && !dir.is_dir()
        {
            return Err(e.into());
        }
    }
    Ok(dir)
}
fn delta(ctx: &Action, cp: &str) -> Result<String> {
    let a = &ctx.a;
    let dir = prepare(a)?;
    let prev = Path::new(s(&a["delta"]["previous"]));
    let dest = ctx.work.join("delta");
    fs::create_dir(&dest)?;
    let args = ctx.work.join("javac.request");
    let mut input = format!(
        "{}\n{}\n{cp}\n",
        dest.display(),
        prev.join("thin.jar").display()
    );
    for f in strings(&a["delta"]["selected"]) {
        input += &format!("{}\n", env::current_dir()?.join(f).display());
    }
    fs::write(&args, input)?;
    let mut cmd = Command::new("java");
    cmd.args(["-Xmx1g", "-XX:ActiveProcessorCount=3", "-cp"])
        .arg(&dir)
        .arg("JavaDelta");
    if a["worker"] != true {
        let res = cmd.arg(args).output()?;
        ensure!(res.status.success(), "JavaDelta failed");
        return Ok(String::from_utf8(res.stdout)?.trim().into());
    }
    let arg = args.to_str().context("request path")?;
    match request(&dir, arg) {
        Ok(reply) => return Ok(reply),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {}
        Err(e) => return Err(e.into()),
    }
    let _ = fs::remove_file(dir.join("javac.sock"));
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("worker.log"))?;
    let mut child = cmd
        .arg("--serve")
        .current_dir(&dir)
        .process_group(0)
        .env_clear()
        .env("PATH", env::var("PATH")?)
        .env("JAVA_HOME", env::var("JAVA_HOME")?)
        .env("HOME", &dir)
        .env("TMPDIR", &dir)
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    fs::write(dir.join("worker.pid"), child.id().to_string())?;
    for _ in 0..250 {
        if child.try_wait()?.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        match request(&dir, arg) {
            Ok(reply) => return Ok(reply),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {}
            Err(e) => return Err(e.into()),
        }
    }
    bail!("javac worker did not start")
}
fn proto(ctx: &Action, srcs: &[String]) -> Result<Vec<String>> {
    let mut schemas: Vec<_> = srcs
        .iter()
        .filter(|x| x.ends_with(".proto"))
        .cloned()
        .collect();
    if schemas.is_empty() {
        return Ok(vec![]);
    }
    let roots: Vec<_> = fs::read_dir(ctx.t.join("api"))?
        .filter_map(|x| x.ok())
        .filter(|x| x.file_name().to_string_lossy().starts_with("googleapis-"))
        .map(|x| x.path())
        .collect();
    let [api] = roots.as_slice() else {
        bail!("expected one Google APIs checkout")
    };
    if srcs.iter().any(|p| p == "third_party/googleapis.patch") {
        let path = "google/devtools/build/v1/publish_build_event.proto";
        ensure_parent(Path::new(path))?;
        fs::copy(api.join(path), path)?;
        let patch = fs::read_to_string("third_party/googleapis.patch")?;
        let block = patch
            .split("diff --git ")
            .find(|x| x.starts_with(&format!("a/{path} ")))
            .context("Google API patch")?;
        let mut child = Command::new("patch")
            .arg("-p1")
            .stdin(Stdio::piped())
            .spawn()?;
        write!(child.stdin.take().unwrap(), "diff --git {block}")?;
        ensure!(child.wait()?.success(), "patch failed");
        schemas.push(path.into())
    }
    let dest = ctx.work.join("generated");
    fs::create_dir(&dest)?;
    for (mode, paths) in [("java", schemas), ("grpc", strings(&ctx.a["grpc"]))] {
        if paths.is_empty() {
            continue;
        }
        run(Command::new("protoc")
            .args(["-I.", "-Ithird_party/remoteapis"])
            .arg(format!("-I{}", api.display()))
            .arg(format!("-I{}/proto/include", ctx.t.display()))
            .arg(format!("--{mode}_out={}", dest.display()))
            .args(
                paths
                    .iter()
                    .map(|p| p.trim_start_matches("third_party/remoteapis/")),
            ))?
    }
    files(&dest, ".java")
}
const DATE: &str = "--date=2020-01-01T00:00:00Z";
pub fn compile(ctx: &Action) -> Result<bool> {
    let a = &ctx.a;
    let work = &ctx.work;
    let classes = work.join("classes");
    fs::create_dir(&classes)?;
    let mut libs = vec![ctx.t.join("grpc-core.jar").display().to_string()];
    for sub in ["jars", "maven"] {
        libs.extend(files(&ctx.t.join("deps/derived").join(sub), ".jar")?)
    }
    let cp = libs.join(":");
    let srcs = strings(&a["sources"]);
    if !a["delta"].is_null() {
        let response = delta(ctx, &cp).unwrap_or_else(|e| {
            eprintln!("javac fallback: {e:#}");
            "batch".into()
        });
        let selected = strings(&a["delta"]["selected"]);
        eprintln!("javac delta: {} source(s), {response}", selected.len());
        if response == "same" {
            return Ok(true);
        }
        if response == "patch" {
            match archives::patch_jars(Path::new(s(&a["delta"]["previous"])), work, &ctx.out) {
                Ok(names) => {
                    fs::write(work.join("patched"), serde_json::to_vec(&names)?)?;
                    eprintln!("jar: patched {} class record(s)", names.len());
                    return Ok(false);
                }
                Err(e) => {
                    eprintln!("jar fallback: {e:#}");
                    let _ = fs::remove_file(&ctx.out);
                    let _ = fs::remove_file(work.join("stage/thin.jar"));
                }
            }
        }
        for p in &srcs {
            if !selected.contains(p) {
                ctx.source(p)?
            }
        }
    }
    let mut sources: Vec<_> = srcs
        .iter()
        .filter(|p| p.ends_with(".java"))
        .cloned()
        .collect();
    sources.extend(proto(ctx, &srcs)?);
    if !sources.is_empty() {
        let args = work.join("javac.params");
        fs::write(&args, sources.join("\n"))?;
        let mut cmd = Command::new("javac");
        cmd.args([
            "-J-Xmx6g",
            "-J-XX:ActiveProcessorCount=3",
            "-nowarn",
            "-encoding",
            "UTF-8",
            "-cp",
            &cp,
            "-d",
        ])
        .arg(&classes)
        .arg("-s")
        .arg(work.join("generated-java"));
        let plugins = a["plugins"].as_object().context("processors")?;
        if plugins.is_empty() {
            cmd.arg("-proc:none");
        } else {
            let mut path = plugins.keys().cloned().collect::<Vec<_>>();
            path.push(cp);
            cmd.arg("-processorpath")
                .arg(path.join(":"))
                .arg("-processor")
                .arg(
                    plugins
                        .values()
                        .map(s)
                        .collect::<IndexSet<_>>()
                        .into_iter()
                        .collect::<Vec<_>>()
                        .join(","),
                );
        }
        run(cmd
            .args([
                "--add-exports=java.base/jdk.internal.misc=ALL-UNNAMED",
                "--add-exports=java.base/jdk.internal.vm=ALL-UNNAMED",
            ])
            .arg(format!("@{}", args.display())))?;
    }
    if a["kind"] == "java_plugin" {
        run(Command::new("jar")
            .args(["--create", DATE, "--file"])
            .arg(&ctx.out)
            .arg("-C")
            .arg(&classes)
            .arg("."))?;
        return Ok(false);
    }
    prepare(a)?;
    run(Command::new("jar")
        .args(["--create", "--no-compress", "--no-manifest", DATE, "--file"])
        .arg(work.join("stage/thin.jar"))
        .arg("-C")
        .arg(&classes)
        .arg("."))?;
    for jar in libs {
        run(Command::new("unzip")
            .args(["-qn", &jar, "-d"])
            .arg(&classes))?
    }
    for file in fs::read_dir(classes.join("META-INF"))? {
        let file = file?;
        if file.file_name() != "services" {
            if file.file_type()?.is_dir() {
                fs::remove_dir_all(file.path())?
            } else {
                fs::remove_file(file.path())?
            }
        }
    }
    for res in strings(&a["resources"]) {
        let rel = res.trim_start_matches(analysis::BIN);
        let dest = classes.join(
            rel.split_once("/java/")
                .map(|(_, x)| x)
                .unwrap_or_else(|| rel.trim_start_matches("src/")),
        );
        ensure_parent(&dest)?;
        fs::copy(res, dest)?;
    }
    fs::write(
        classes.join("build-data.properties"),
        format!("build.label=11.0.0-pre.master-{}\n", s(&a["version"])),
    )?;
    let manifest = work.join("manifest");
    fs::write(
        &manifest,
        format!(
            "Main-Class: {}\nAdd-Exports: java.base/jdk.internal.misc java.base/jdk.internal.vm\nAdd-Opens: java.base/java.lang\nEnable-Native-Access: ALL-UNNAMED\n",
            s(&a["attrs"]["main_class"])
        ),
    )?;
    run(Command::new("jar")
        .args(["--create", "--file"])
        .arg(&ctx.out)
        .args([DATE, "--manifest"])
        .arg(manifest)
        .arg("-C")
        .arg(classes)
        .arg("."))?;
    Ok(false)
}
