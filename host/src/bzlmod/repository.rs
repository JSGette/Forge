//! Repository files are private to the evaluation until it completes successfully.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::os::unix::fs::PermissionsExt;

use starlark::values::{Heap, StarlarkPagablePanic, StarlarkValue, Value, starlark_value};

// Paths are resolved through the module mapping before they reach Starlark.
#[derive(
    Debug,
    starlark::any::ProvidesStaticType,
    allocative::Allocative,
    StarlarkPagablePanic,
    serde::Serialize,
)]
#[serde(transparent)]
pub(super) struct RepoPath {
    pub path: String,
    #[serde(skip)]
    pub exists: bool,
    #[serde(skip)]
    pub is_dir: bool,
}
impl std::fmt::Display for RepoPath {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.path)
    }
}
#[starlark_value(type = "path")]
impl<'v> StarlarkValue<'v> for RepoPath {
    fn get_methods() -> Option<&'static starlark::environment::Methods> {
        Some(PATH_METHODS.methods())
    }
    fn get_attr(&self, name: &str, heap: Heap<'v>) -> Option<Value<'v>> {
        match name {
            "exists" => Some(heap.alloc(self.exists)),
            "is_dir" => Some(heap.alloc(self.is_dir)),
            "dirname" => {
                let parent = Path::new(&self.path).parent()?;
                Some(heap.alloc_simple(Self {
                    path: if parent.as_os_str().is_empty() {
                        ".".into()
                    } else {
                        parent.to_str()?.into()
                    },
                    exists: self.exists,
                    is_dir: true,
                }))
            }
            "basename" => Some(heap.alloc(loader::name(&self.path).rsplit('/').next()?)),
            _ => None,
        }
    }
    fn dir_attr(&self) -> Vec<String> {
        vec![
            "exists".into(),
            "is_dir".into(),
            "readdir".into(),
            "basename".into(),
            "dirname".into(),
            "get_child".into(),
        ]
    }
}

starlark::methods_static!(PATH_METHODS = path_methods);

#[starlark::starlark_module]
fn path_methods(builder: &mut starlark::environment::MethodsBuilder) {
    fn readdir<'v>(
        this: Value<'v>,
        eval: &mut starlark::eval::Evaluator<'v, '_, '_>,
    ) -> anyhow::Result<Vec<Value<'v>>> {
        let dir = this.to_str();
        let children = extension::directory_entries(eval, &dir)?;
        ensure!(!children.contains_key(""), "not a directory");
        Ok(children
            .into_iter()
            .map(|(name, is_dir)| {
                eval.heap().alloc_simple(RepoPath {
                    path: format!("{dir}/{name}"),
                    exists: true,
                    is_dir,
                })
            })
            .collect())
    }

    fn get_child<'v>(
        this: Value<'v>,
        #[starlark(args)] names: starlark::values::tuple::UnpackTuple<&str>,
        eval: &mut starlark::eval::Evaluator<'v, '_, '_>,
    ) -> anyhow::Result<Value<'v>> {
        let mut path = PathBuf::from(this.to_str());
        for name in names {
            path.push(relative(name)?);
        }
        let path = path
            .strip_prefix(".")
            .unwrap_or(&path)
            .to_str()
            .context("non-UTF8 input")?;
        let (exists, is_dir) = extension::path_status(eval, path)?;
        Ok(eval.heap().alloc_simple(RepoPath {
            path: path.into(),
            exists,
            is_dir,
        }))
    }
}

fn staged_link_target(name: &str, target: &str) -> Result<PathBuf> {
    let up = PathBuf::from("../".repeat(relative(name)?.components().count() - 1));
    Ok(up.join(relative(target)?))
}

pub fn write(cfg: &Config, dir: &Path, files: &J) -> Result<()> {
    let mut links = vec![];
    for (name, file) in files.as_object().context("repository files")? {
        let path = dir.join(relative(name)?);
        fs::create_dir_all(path.parent().unwrap())?;
        if let Some(target) = file["link"].as_str() {
            // Every parent is created while the tree contains no symlinks.
            // Rebase from the repository root, even for absolute package links.
            links.push((path, staged_link_target(name, target)?));
            continue;
        }
        let data = bytes(cfg, file)?;
        fs::write(&path, data)?;
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(if file["executable"] == true {
                0o755
            } else {
                0o644
            }),
        )?;
    }
    for (path, target) in links {
        std::os::unix::fs::symlink(target, path)?;
    }
    Ok(())
}
fn bytes(cfg: &Config, file: &J) -> Result<Vec<u8>> {
    if let Some(id) = file["archive"].as_str() {
        ensure!(
            id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid archive key"
        );
        let root = cfg.cache.join("bzlmod/repos").join(id);
        let source = root.join(relative(s(&file["entry"]))?).canonicalize()?;
        ensure!(
            source.starts_with(&root) && source.is_file(),
            "invalid archive input"
        );
        return Ok(fs::read(source)?);
    }
    if let Some(data) = file["base64"].as_str() {
        return Ok(STANDARD.decode(data)?);
    }
    let text = file["content"].as_str().context("missing file content")?;
    if file["legacy_utf8"] == false {
        return text
            .chars()
            .map(|ch| u8::try_from(ch as u32).context("expected byte string"))
            .collect();
    }
    Ok(text.as_bytes().to_vec())
}

// Keep binary repository inputs reversible for file(legacy_utf8 = False).
// Each byte maps to one character so Starlark slicing preserves byte offsets.
fn read_content(data: Vec<u8>) -> String {
    String::from_utf8(data)
        .unwrap_or_else(|err| err.into_bytes().into_iter().map(char::from).collect())
}
#[derive(Clone, Copy)]
enum Snapshot<'a> {
    Archive(&'a str),
    Checkout,
    Staged(&'a J),
}

fn snapshot(root: &Path, prefix: &str, input: Snapshot<'_>) -> Result<J> {
    let checkout = matches!(input, Snapshot::Checkout);
    let mut files = json!({});
    let prefix = if prefix.is_empty() {
        PathBuf::new()
    } else {
        relative(prefix)?
    };
    for entry in walkdir::WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| !checkout || e.file_name() != ".git")
    {
        let e = entry?;
        if e.file_type().is_dir() {
            continue;
        }
        let path = prefix.join(e.path().strip_prefix(root)?);
        // A patch or tool may leave a staged directory alias intact. Never
        // accept a new or redirected link from a repository command.
        if let Snapshot::Staged(before) = input
            && e.file_type().is_symlink()
        {
            let name = path.to_str().context("repository path")?;
            let target = before[name]["link"]
                .as_str()
                .context("repository outputs must be regular files")?;
            ensure!(
                fs::read_link(e.path())? == staged_link_target(name, target)?,
                "repository link changed: {name}"
            );
            files[name] = before[name].clone();
            continue;
        }
        let source = if e.file_type().is_symlink() {
            let source = e
                .path()
                .canonicalize()
                .with_context(|| format!("invalid archive symlink {}", path.display()))?;
            if checkout {
                let rel = source
                    .strip_prefix(root)
                    .context("git symlink outside checkout")?;
                ensure!(
                    !rel.starts_with(".git"),
                    "git symlink to repository metadata"
                );
            }
            if source.is_dir() && source.starts_with(root) && !e.path().starts_with(&source) {
                // Preserve internal directory aliases without traversing
                // them. write() creates links only after all regular files.
                let target = prefix.join(source.strip_prefix(root)?);
                files[path.to_str().context("repository path")?] = json!({"link":target});
                continue;
            }
            ensure!(
                source.starts_with(root) && source.is_file(),
                "invalid archive symlink {}",
                path.display()
            );
            source
        } else {
            ensure!(
                e.file_type().is_file(),
                "repository outputs must be regular files"
            );
            e.path().to_owned()
        };
        let entry = source.strip_prefix(root)?;
        let executable = source.metadata()?.permissions().mode() & 0o111 != 0;
        // The extracted archive is immutable in the resolver cache. Keep a
        // reference instead of sending SDK-sized byte strings through Starlark.
        files[path.to_str().context("repository path")?] = match input {
            Snapshot::Archive(id) => json!({"archive":id,"entry":entry,"executable":executable}),
            _ => json!({"base64":STANDARD.encode(fs::read(&source)?),"executable":executable}),
        };
    }
    Ok(files)
}

// Only published repository roots can supply executables to repository rules.
// Check both the requested path and the resolved symlink destination.
fn external_root<'a>(cfg: &'a Config, file: &Path) -> Option<&'a PathBuf> {
    cfg.resolved
        .roots
        .values()
        .filter(|root| file.starts_with(root) && root.parent().is_some())
        .max_by_key(|root| root.components().count())
}

pub fn op(
    cfg: &Config,
    work: &Path,
    inputs: &mut BTreeMap<PathBuf, String>,
    operation: &str,
    spec: &J,
) -> Result<J> {
    let reg = registry::Registry {
        cfg,
        lock: &J::Null,
    };
    let path = s(&spec["path"]);
    match operation {
        "parse_netrc" => {
            let words = shlex::split(spec["contents"].as_str().context("expected netrc text")?)
                .context("invalid netrc syntax")?;
            let mut fields = words.into_iter();
            let mut machines = json!({});
            let mut current = None;
            while let Some(key) = fields.next() {
                match key.as_str() {
                    "machine" | "default" => {
                        let name = if key == "default" {
                            String::new()
                        } else {
                            fields.next().context("missing netrc machine")?
                        };
                        machines[&name] = json!({});
                        current = Some(name);
                    }
                    "login" | "password" | "account" => {
                        let machine = current.as_ref().context("missing netrc machine")?;
                        machines[machine][&key] =
                            json!(fields.next().context("missing netrc value")?);
                    }
                    _ => bail!("unsupported netrc field"),
                }
            }
            Ok(machines)
        }
        "getenv" => {
            let value = json!(cfg.modules.repo_env.get(path));
            inputs.insert(format!("repo_env:{path}").into(), sha(value.to_string()));
            Ok(value)
        }
        "os" => Ok(json!({
            "environ": cfg.modules.repo_env,
            "name": if platform::MACOS { "mac os x" } else { "linux" },
            "arch": if platform::ARM { "aarch64" } else { "amd64" },
        })),
        "which" => {
            ensure!(
                !path.is_empty() && !path.contains('/') && !matches!(path, "." | ".."),
                "which expects an executable name"
            );
            let search = cfg
                .modules
                .repo_env
                .get("PATH")
                .map(String::as_str)
                .unwrap_or("/usr/bin:/bin");
            for dir in std::env::split_paths(search).filter(|p| p.is_absolute()) {
                let tool = dir.join(path);
                if let Ok(meta) = tool.metadata()
                    && meta.is_file()
                    && meta.permissions().mode() & 0o111 != 0
                {
                    inputs.insert(tool.clone(), sha(fs::read(&tool)?));
                    return Ok(json!(tool));
                }
            }
            Ok(J::Null)
        }
        "read" | "watch" | "exists" | "archive_input" | "readdir" => {
            if let Some(input) = spec["files"].get(path) {
                return Ok(json!(read_content(bytes(cfg, input)?)));
            }
            // The repository sandbox exposes release metadata for local tool
            // discovery. Other absolute paths must not grant host file access.
            if operation == "exists"
                && Path::new(path).is_absolute()
                && inputs.contains_key(Path::new(path))
                && !path.starts_with("//")
                && Path::new(path).is_file()
            {
                return Ok(json!(path));
            }
            let (root, file) = if matches!(path, "/etc/os-release" | "/usr/lib/os-release") {
                (None, PathBuf::from(path))
            } else if path.starts_with('/') && !path.starts_with("//") {
                let root = external_root(cfg, Path::new(path))
                    .or_else(|| Path::new(path).starts_with(&cfg.src).then_some(&cfg.src));
                // Configuration probes can return system include directories.
                // Keep the spelling for str(ctx.path(...)) without probing or
                // granting read/watch access to undeclared host paths.
                if operation == "exists" && root.is_none() {
                    return Ok(J::Null);
                }
                let root = root.context("invalid repository input path")?;
                relative(
                    Path::new(path)
                        .strip_prefix(root)?
                        .to_str()
                        .context("non-UTF8 input")?,
                )?;
                (Some(root), PathBuf::from(path))
            } else {
                if operation == "exists" && !path.starts_with('@') && !path.starts_with("//") {
                    relative(path)?;
                    return Ok(json!(false));
                }
                let resolved = cfg.resolved.remap("", path)?;
                let (root, label) = match external_path(loader::pkg(&resolved)) {
                    Some((repo, rest)) if path.starts_with('@') => (
                        cfg.resolved
                            .roots
                            .get(repo)
                            .with_context(|| format!("unknown input repository {repo}"))?,
                        format!("//{rest}:{}", loader::name(&resolved)),
                    ),
                    _ => (&cfg.src, resolved),
                };
                (Some(root), root.join(file_label(&label)?))
            };
            if !matches!(operation, "read" | "readdir") && !file.try_exists()? {
                inputs.insert(file, "missing".into());
                return Ok(json!(false));
            }
            let file = file
                .canonicalize()
                .with_context(|| format!("reading repository input {path}"))?;
            ensure!(
                match root {
                    Some(root) => file.starts_with(root),
                    None => matches!(
                        file.to_str(),
                        Some("/etc/os-release" | "/usr/lib/os-release")
                    ),
                },
                "repository input escaped workspace"
            );
            if operation == "readdir" {
                let root = root.context("directory outside repository")?;
                let mut entries = BTreeMap::new();
                for item in
                    fs::read_dir(&file).with_context(|| format!("listing directory {path}"))?
                {
                    let item = item?;
                    let name = item
                        .file_name()
                        .into_string()
                        .map_err(|_| anyhow::anyhow!("non-UTF8 directory entry"))?;
                    let real = item.path().canonicalize()?;
                    ensure!(real.starts_with(root), "directory entry escaped workspace");
                    entries.insert(name, real.is_dir());
                }
                inputs.insert(file, sha(serde_json::to_vec(&entries)?));
                return Ok(json!(entries));
            }
            if operation == "exists" {
                let location = if root.is_some() {
                    json!(file)
                } else {
                    json!(path)
                };
                inputs.entry(file).or_insert_with(|| "present".into());
                return Ok(location);
            }
            let data = fs::read(&file)?;
            inputs.insert(file, sha(&data));
            if operation == "archive_input" {
                return Ok(json!({"base64":STANDARD.encode(data),"executable":false}));
            }
            if operation == "watch" {
                return Ok(J::Null);
            }
            Ok(json!(read_content(data)))
        }
        "metadata_download" => {
            relative(path)?;
            let digest = s(&spec["sha256"]).to_ascii_lowercase();
            let hash = digest.as_str();
            let lock_path = cfg.src.join("MODULE.bazel.lock");
            let lock = if hash.is_empty() && cfg.modules.lock != "off" && lock_path.try_exists()? {
                let bytes = fs::read(&lock_path)?;
                inputs.insert(lock_path, sha(&bytes));
                serde_json::from_slice::<J>(&bytes).context("invalid MODULE.bazel.lock")?
            } else {
                J::Null
            };
            let reg = registry::Registry { cfg, lock: &lock };
            let mut last = anyhow!("no metadata URLs");
            for url in strings(&spec["urls"]) {
                let read = if hash.is_empty() {
                    ensure!(
                        url.starts_with("https://"),
                        "unpinned metadata requires HTTPS"
                    );
                    reg.metadata(&url, inputs)
                } else {
                    ensure!(
                        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                        "invalid metadata sha256"
                    );
                    reg.read(&url, Some(hash)).and_then(|p| {
                        let data = fs::read_to_string(p)?;
                        ensure!(sha(&data) == hash, "metadata checksum mismatch for {url}");
                        inputs.insert(url.clone().into(), hash.into());
                        Ok(data)
                    })
                };
                match read {
                    Ok(text) => return Ok(json!({"content":text, "sha256":sha(&text)})),
                    Err(error) => last = error,
                }
            }
            if spec["allow_fail"] == true {
                return Ok(J::Null);
            }
            Err(last)
        }
        "git" => {
            let pin = json!({"remote":spec["remote"],"commit":spec["commit"]});
            let root = reg.git(&pin, inputs)?;
            if spec["submodules"] == true && root.join(".gitmodules").exists() {
                bail!("git_repo submodule initialization is unsupported");
            }
            snapshot(&root, path, Snapshot::Checkout)
        }
        "download" => {
            let (urls, hash) = reg.download_inputs(spec)?;
            let mut last = anyhow!("no download URLs");
            for url in urls {
                match reg.read(&url, Some(&hash)) {
                    Ok(file) => {
                        let data = fs::read(file)?;
                        ensure!(sha(&data) == hash, "download changed during read");
                        inputs.insert(url.into(), hash.clone());
                        return Ok(
                            json!({"base64":STANDARD.encode(data),"sha256":hash,"executable":spec["executable"]}),
                        );
                    }
                    Err(e) => last = e,
                }
            }
            Err(last)
        }
        "extract" if matches!(s(&spec["type"]), "deb" | ".deb" | "ar" | ".ar") => {
            ensure!(
                s(&spec["strip_prefix"]).is_empty(),
                "deb strip_prefix is unsupported"
            );
            let (archive, _) = reg.download(spec, inputs)?;
            let bytes = fs::read(archive)?;
            let mut out = json!({});
            let prefix = if path.is_empty() {
                PathBuf::new()
            } else {
                relative(path)?
            };
            let members = if s(&spec["type"]).ends_with("deb") {
                fetch::deb_members(&bytes)?
            } else {
                fetch::ar_members(&bytes)?
            };
            for (name, data) in members {
                let target = prefix.join(name);
                let key = target.to_str().context("archive file name")?;
                ensure!(out.get(key).is_none(), "duplicate ar member {key}");
                out[key] = json!({"base64":STANDARD.encode(data),"executable":false});
            }
            Ok(out)
        }
        "extract" => {
            let root = reg.archive(spec, "", inputs)?;
            snapshot(
                &root,
                path,
                Snapshot::Archive(
                    root.file_name()
                        .and_then(|v| v.to_str())
                        .context("archive root")?,
                ),
            )
        }
        "extract_archive"
            if s(&spec["type"]).is_empty()
                && [".tar.zst", ".tar.xz", ".tar.gz", ".tar"]
                    .iter()
                    .any(|suffix| path.ends_with(suffix)) =>
        {
            ensure!(
                spec["rename_files"]
                    .as_object()
                    .is_some_and(|v| v.is_empty()),
                "rename_files is unsupported for tar"
            );
            let archive = bytes(cfg, &spec["archive"])?;
            extract_tar(
                cfg,
                path,
                &archive,
                s(&spec["output"]),
                s(&spec["strip_prefix"]),
            )
        }
        "extract_archive" => {
            ensure!(
                s(&spec["strip_prefix"]).is_empty(),
                "strip_prefix is unsupported for ZIP archives"
            );
            ensure!(
                matches!(s(&spec["type"]), "zip" | ".zip")
                    || (s(&spec["type"]).is_empty()
                        && (path.ends_with(".zip") || path.ends_with(".whl"))),
                "ctx.extract requires a ZIP archive"
            );
            let mut prefix = s(&spec["output"]).to_owned();
            if !prefix.is_empty() {
                relative(&prefix)?;
                prefix.push('/');
            }
            let archive = if spec["archive"].is_null() {
                op(cfg, work, inputs, "archive_input", &json!({"path":path}))?
            } else {
                spec["archive"].clone()
            };
            // Keep the unpacker inside the same isolated scratch tree as
            // ctx.execute. Only regular files may leave the sandbox.
            let mut result = op(
                cfg,
                work,
                inputs,
                "execute",
                &json!({
                    "files":{"archive.zip":archive},
                    "arguments":["unzip","-q","-o","archive.zip","-d","contents"],
                    "environment":{},
                }),
            )?;
            ensure!(
                result["return_code"] == 0,
                "ZIP extraction failed: {}",
                result["stderr"]
            );
            let mut out = json!({});
            for (file, data) in result["files"]
                .as_object_mut()
                .context("missing extracted files")?
            {
                if file == "archive.zip" {
                    continue;
                }
                let name = file
                    .strip_prefix("contents/")
                    .context("unexpected archive output")?;
                let renamed = spec["rename_files"]
                    .get(name)
                    .and_then(J::as_str)
                    .unwrap_or(name);
                relative(renamed)?;
                let renamed = format!("{prefix}{renamed}");
                ensure!(
                    out.get(&renamed).is_none(),
                    "duplicate archive output {renamed}"
                );
                out[renamed] = data.take();
            }
            Ok(out)
        }
        "patch" => {
            let strip = spec["strip"]
                .as_u64()
                .context("expected nonnegative patch strip count")?;
            let dir = tempfile::tempdir_in(&cfg.cache)?;
            let repo = dir.path().join("repo");
            fs::create_dir(&repo)?;
            write(cfg, &repo, &spec["files"])?;
            let patch = dir.path().join("input.patch");
            fs::write(
                &patch,
                spec["patch"].as_str().context("expected a text patch")?,
            )?;
            run(Command::new("git")
                .current_dir(&repo)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CEILING_DIRECTORIES", dir.path())
                .args(["apply", "--whitespace=nowarn", "--ignore-space-change"])
                .arg(format!("-p{strip}"))
                .arg(patch.canonicalize()?))?;
            snapshot(&repo, "", Snapshot::Staged(&spec["files"]))
        }
        "execute" => {
            // Use the same private path that module_ctx.path handed out.
            // Recreate its contents from the staged files for every command.
            let repo = work.to_path_buf();
            if repo.exists() {
                fs::remove_dir_all(&repo)?;
            }
            fs::create_dir(&repo)?;
            write(cfg, &repo, &spec["files"])?;
            let argv = strings(&spec["arguments"]);
            ensure!(!argv.is_empty(), "empty repository command");
            // Bind only files declared via read/watch. Keep repository and
            // workspace siblings outside the command's mount namespace.
            let mut reads: BTreeSet<PathBuf> = inputs
                .iter()
                .filter(|(file, hash)| {
                    hash.len() == 64
                        && file.is_absolute()
                        && file.is_file()
                        && (file.starts_with(&cfg.src) || external_root(cfg, file).is_some())
                })
                .map(|(file, _)| file.clone())
                .collect();
            reads.extend(cfg.modules.mirrors().cloned());
            // A launcher can find a tool through a declared SDK directory
            // rather than passing the executable itself in argv. Only expose
            // resolved SDKs referenced by a path lookup in this rule.
            let supplied = spec["environment"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.values().filter_map(J::as_str));
            let assignments = argv
                .iter()
                .filter_map(|arg| arg.split_once('=').map(|(_, v)| v));
            for value in supplied.chain(assignments) {
                let path = Path::new(value);
                if path.is_absolute()
                    && let Some(root) = external_root(cfg, path)
                    && path == root
                    && root.join("bin").is_dir()
                    && inputs.keys().any(|file| file.starts_with(root))
                {
                    reads.insert(root.clone());
                }
            }
            // Include external tools invoked through env or other launchers.
            for arg in &argv {
                let exe = Path::new(arg);
                if let Some(root) = external_root(cfg, exe) {
                    let real = exe.canonicalize()?;
                    ensure!(
                        real.starts_with(root) && real.is_file(),
                        "invalid repository executable"
                    );
                    inputs.insert(real.clone(), sha(fs::read(real)?));
                    reads.insert(root.clone());
                }
            }
            let cwd = work.join(s(&spec["cwd"])).canonicalize()?;
            ensure!(cwd.is_dir(), "expected repository working directory");
            // The sandbox already creates parent directories for declared
            // files. Using one as cwd must not mount its other contents.
            let input_parent =
                cwd.starts_with(&cfg.src) && reads.iter().any(|p| p.starts_with(&cwd));
            if !cwd.starts_with(work) && !input_parent {
                let root =
                    external_root(cfg, &cwd).context("invalid repository working directory")?;
                reads.insert(root.clone());
            }
            // Avoid binding hundreds of individual source files when their
            // entire repository is already required by the command.
            let dirs: Vec<_> = reads.iter().filter(|p| p.is_dir()).cloned().collect();
            reads.retain(|p| !dirs.iter().any(|d| p != d && p.starts_with(d)));
            let timeout = u32::try_from(spec["timeout"].as_u64().unwrap_or(600))?;
            let mut vars = cfg.modules.repo_env.clone();
            for (key, value) in &vars {
                inputs.insert(
                    format!("repo_env:{key}").into(),
                    sha(json!(value).to_string()),
                );
            }
            vars.extend(serde_json::from_value::<BTreeMap<String, String>>(
                spec["environment"].clone(),
            )?);
            let mut cmd = Command::new(&cfg.host);
            cmd.current_dir(&repo)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &repo)
                .env("TMPDIR", &repo)
                .arg("__repo")
                .arg(serde_json::to_string(&reads)?)
                .arg(cwd)
                .arg(timeout.to_string())
                .args(argv)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            // Keep user-supplied variables out of the sandbox launcher's
            // command line and process environment until isolation is active.
            let mut child = cmd.spawn()?;
            let sent = serde_json::to_writer(child.stdin.take().unwrap(), &vars);
            let result = child.wait_with_output()?;
            ensure!(
                result.status.code() != Some(125),
                "repository sandbox failed: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            sent?;
            let files = snapshot(&repo, "", Snapshot::Staged(&spec["files"]))?;
            Ok(
                json!({"files":files,"return_code":result.status.code().unwrap_or(-1),"stdout":String::from_utf8_lossy(&result.stdout),"stderr":String::from_utf8_lossy(&result.stderr)}),
            )
        }
        _ => bail!("unknown repository operation {operation}"),
    }
}

// Stage package payloads without installing them. Symlinks may point into
// a second archive extracted into the same virtual root. Never follow one
// while unpacking and never resolve an absolute package link on the host.
fn link_target(name: &Path, link: &Path) -> Result<PathBuf> {
    use std::path::Component;
    let mut dst = name.parent().context("link parent")?.to_owned();
    for part in link.components() {
        match part {
            Component::RootDir => dst.clear(),
            Component::CurDir => {}
            Component::Normal(v) => dst.push(v),
            Component::ParentDir => ensure!(dst.pop(), "link escaped archive root"),
            _ => bail!("invalid archive link"),
        }
    }
    ensure!(!dst.as_os_str().is_empty(), "link to archive root");
    Ok(dst)
}

fn extract_tar(cfg: &Config, name: &str, archive: &[u8], output: &str, strip: &str) -> Result<J> {
    let subtree = if strip.is_empty() {
        PathBuf::new()
    } else {
        relative(strip)?
    };
    let prefix = if output.is_empty() {
        PathBuf::new()
    } else {
        relative(output)?
    };
    let store = cfg.cache.join("bzlmod/repos");
    fs::create_dir_all(&store)?;
    let id = sha(serde_json::to_vec(&(name, strip, sha(archive)))?);
    let root = store.join(&id);
    // The extracted files are immutable, but the tree on disk doesn't
    // preserve executable bits or virtual links. Cache the original entries
    // as well, including the output prefix used by paths and link targets.
    let index = cfg.cache.join("bzlmod/tar-index");
    let manifest = index.join(sha(serde_json::to_vec(&(&id, &prefix))?));
    if root.is_dir() && !cfg.verify {
        let files = crate::state::read(&manifest);
        if files.is_object() {
            return Ok(files);
        }
    }
    let temp = tempfile::tempdir_in(&store)?;
    let stream: Box<dyn std::io::Read + '_> = if name.ends_with(".tar.xz") {
        Box::new(lzma_rust2::XzReader::new(archive, false))
    } else if name.ends_with(".tar.gz") {
        Box::new(flate2::read::GzDecoder::new(archive))
    } else if name.ends_with(".tar.zst") {
        Box::new(
            ruzstd::decoding::StreamingDecoder::new_with_max_window_size(archive, 128 << 20)
                .map_err(|e| anyhow!("zstd: {e}"))?,
        )
    } else {
        Box::new(archive)
    };
    let mut tar = tar::Archive::new(stream);
    let mut files = json!({});
    for entry in tar.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        let name = entry.path()?.into_owned();
        if kind.is_dir() {
            continue;
        }
        let local = name.strip_prefix(".").unwrap_or(&name);
        let local = relative(local.to_str().context("invalid tar name")?)?;
        let Ok(local) = local.strip_prefix(&subtree) else {
            continue;
        };
        ensure!(
            !local.as_os_str().is_empty(),
            "expected directory for strip_prefix {strip}"
        );
        let path = prefix.join(local);
        let key = path.to_str().context("output path")?;
        ensure!(files.get(key).is_none(), "duplicate archive output {key}");
        if kind.is_symlink() {
            let link = entry.link_name()?.context("missing link target")?;
            let target = link_target(&subtree.join(local), &link)?;
            let target = target
                .strip_prefix(&subtree)
                .context("link escaped stripped archive directory")?;
            files[key] = json!({"link":prefix.join(target)});
        } else {
            ensure!(kind.is_file(), "unsupported tar entry {key}");
            let mode = entry.header().mode()?;
            let dest = temp.path().join(local);
            fs::create_dir_all(dest.parent().unwrap())?;
            std::io::copy(&mut entry, &mut fs::File::create_new(dest)?)?;
            files[key] = json!({"archive":id,"entry":local,"executable":mode & 0o111 != 0});
        }
    }
    ensure!(
        strip.is_empty() || files.as_object().is_some_and(|m| !m.is_empty()),
        "archive strip_prefix not found: {strip}"
    );
    if let Err(e) = fs::rename(temp.path(), &root)
        && !root.is_dir()
    {
        return Err(e.into());
    }
    fs::create_dir_all(&index)?;
    crate::state::publish(manifest, &files)?;
    Ok(files)
}
