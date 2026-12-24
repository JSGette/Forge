use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

pub(super) fn integrity(pin: &str) -> Result<String> {
    let bytes = STANDARD.decode(
        pin.strip_prefix("sha256-")
            .context("only sha256 SRI is supported")?,
    )?;
    ensure!(bytes.len() == 32, "invalid sha256 integrity");
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

// Overlay files replace archive entries before registry patches are applied.
// Never follow an archive link or write through a hard link.
fn install_overlay(repo: &Path, name: &Path, source: &Path) -> Result<()> {
    let mut parent = repo.to_owned();
    for dir in name.parent().context("missing overlay parent")? {
        parent.push(dir);
        ensure!(
            !parent.is_symlink(),
            "symlink in overlay path {}",
            name.display()
        );
        if !parent.is_dir() {
            fs::create_dir(&parent)?;
        }
    }
    let mut file = tempfile::NamedTempFile::new_in(&parent)?;
    std::io::copy(&mut fs::File::open(source)?, file.as_file_mut())?;
    file.persist(repo.join(name))?;
    Ok(())
}

pub struct Registry<'a> {
    pub cfg: &'a Config,
    pub lock: &'a J,
}
impl Registry<'_> {
    fn strip(spec: &J) -> Result<String> {
        let args = strings(&spec["patch_args"]);
        if args.is_empty() {
            return Ok(format!("-p{}", spec["patch_strip"].as_u64().unwrap_or(0)));
        }
        ensure!(
            args.len() == 1
                && args[0]
                    .strip_prefix("-p")
                    .is_some_and(|s| s.parse::<u32>().is_ok()),
            "unsupported patch_args"
        );
        Ok(args[0].clone())
    }
    fn patches(&self, spec: &J, inputs: &mut BTreeMap<PathBuf, String>) -> Result<Vec<PathBuf>> {
        ensure!(
            list(&spec["patch_cmds"]).is_empty(),
            "patch commands are unsupported"
        );
        let mut files = vec![];
        for label in strings(&spec["patches"]) {
            let path = self.cfg.src.join(file_label(&label)?);
            inputs.insert(
                path.clone(),
                sha(fs::read(&path).with_context(|| label.clone())?),
            );
            files.push(path);
        }
        Ok(files)
    }
    pub fn patch_module(
        &self,
        source: String,
        spec: &J,
        inputs: &mut BTreeMap<PathBuf, String>,
    ) -> Result<String> {
        let files = self.patches(spec, inputs)?;
        if files.is_empty() {
            return Ok(source);
        }
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("MODULE.bazel");
        fs::write(&path, source)?;
        for p in files {
            let bytes = fs::read(&p)?;
            if String::from_utf8_lossy(&bytes)
                .lines()
                .any(|l| l.starts_with("+++ ") && l.contains("MODULE.bazel"))
            {
                run(Command::new("git")
                    .current_dir(temp.path())
                    .args(["apply", "--include=MODULE.bazel", "--whitespace=nowarn"])
                    .arg(Self::strip(spec)?)
                    .arg(p))?;
            }
        }
        Ok(fs::read_to_string(path)?)
    }
    pub fn git(&self, spec: &J, inputs: &mut BTreeMap<PathBuf, String>) -> Result<PathBuf> {
        let commit = s(&spec["commit"]);
        ensure!(
            matches!(commit.len(), 40 | 64) && commit.bytes().all(|c| c.is_ascii_hexdigit()),
            "git_override requires a full commit ID"
        );
        let remote = s(&spec["remote"]);
        let local = remote.strip_prefix("file://").unwrap_or(remote);
        let path = Path::new(local);
        let local = path.is_absolute() && path.is_dir();
        ensure!(
            local || remote.starts_with("https://"),
            "expected a local or HTTPS git remote"
        );
        let files = self.patches(spec, inputs)?;
        let dir = self.cfg.cache.join("bzlmod/git");
        fs::create_dir_all(&dir)?;
        let out = dir.join(sha(serde_json::to_vec(&(
            spec,
            files.iter().map(|p| &inputs[p]).collect::<Vec<_>>(),
        ))?));
        if !out.exists() {
            ensure!(
                local || !self.cfg.modules.offline,
                "offline git cache miss for {commit}"
            );
            let tmp = tempfile::tempdir_in(&dir)?;
            let git = |args: &[&str]| {
                run(Command::new("git")
                    .current_dir(tmp.path())
                    .env("GIT_TERMINAL_PROMPT", "0")
                    .args(args))
            };
            git(&["init", "-q"])?;
            git(&["fetch", "-q", "--depth=1", "--no-tags", remote, commit])?;
            git(&["checkout", "-q", "--detach", commit])?;
            for patch in files {
                run(Command::new("git")
                    .current_dir(tmp.path())
                    .args(["apply", "--whitespace=nowarn"])
                    .arg(Self::strip(spec)?)
                    .arg(patch))?;
            }
            if let Err(e) = fs::rename(tmp.path(), &out)
                && !out.is_dir()
            {
                return Err(e.into());
            }
        }
        let prefix = s(&spec["strip_prefix"]);
        Ok(if prefix.is_empty() {
            out
        } else {
            out.join(relative(prefix)?)
        })
    }

    pub(super) fn read(&self, url: &str, hash: Option<&str>) -> Result<PathBuf> {
        ensure!(!url.starts_with('-'), "invalid URL");
        // Both the content-addressed and URL caches use lowercase hex.
        let normalized = hash.map(str::to_ascii_lowercase);
        let hash = normalized.as_deref();
        let local = url.strip_prefix("file://").unwrap_or(url);
        let remote = url.starts_with("https://") || url.starts_with("http://");
        let p = if !remote {
            ensure!(!local.contains("://"), "unsupported URL {url}");
            PathBuf::from(local)
        } else {
            let key = hash.unwrap_or_default();
            if !key.is_empty() {
                ensure!(
                    key.len() == 64 && key.bytes().all(|c| c.is_ascii_hexdigit()),
                    "invalid sha256"
                );
            }
            let shared = self.cfg.tools.join(format!(
                "deps/derived/repository_cache/content_addressable/sha256/{key}/file"
            ));
            let dir = self.cfg.cache.join("bzlmod/downloads");
            let path = dir.join(sha(format!("{url}\0{key}")));
            if !self.cfg.modules.native_agent && !key.is_empty() && shared.is_file() {
                shared
            } else if path.is_file() && (!key.is_empty() || self.cfg.modules.offline) {
                path
            } else {
                if let Some(pin) = hash
                    && url.starts_with("https://")
                {
                    let pem = env::var_os("SSL_CERT_FILE")
                        .filter(|_| !self.cfg.modules.offline)
                        .map(fs::read)
                        .transpose()?;
                    return fetch::Downloads::new(
                        dir.join("sha256"),
                        self.cfg.modules.offline,
                        pem.as_deref(),
                    )?
                    .get(url, pin);
                }
                ensure!(!self.cfg.modules.offline, "offline cache miss for {url}");
                fs::create_dir_all(&dir)?;
                let mut f = tempfile::NamedTempFile::new_in(&dir)?;
                fetch::registry_file(url, f.as_file_mut())?;
                if let Some(h) = hash {
                    ensure!(sha(fs::read(f.path())?) == h, "checksum mismatch for {url}");
                }
                f.persist(&path)?;
                path
            }
        };
        ensure!(p.is_file(), "missing {url}");
        if let Some(h) = hash {
            ensure!(sha(fs::read(&p)?) == h, "checksum mismatch for {url}");
        }
        Ok(p)
    }
    pub fn metadata(&self, url: &str, inputs: &mut BTreeMap<PathBuf, String>) -> Result<String> {
        let pin = &self.lock["registryFileHashes"][url];
        ensure!(
            pin.as_str().is_some() || self.cfg.modules.lock != "error",
            "missing registry pin for {url}"
        );
        let bytes = fs::read(self.read(url, pin.as_str())?)?;
        inputs.insert(url.into(), sha(&bytes));
        Ok(String::from_utf8(bytes)?)
    }
    pub fn download_inputs(&self, spec: &J) -> Result<(Vec<String>, String)> {
        let mut urls = strings(&spec["urls"]);
        if let Some(url) = spec["url"].as_str() {
            urls.push(url.into())
        }
        let mut hash = if let Some(h) = spec["integrity"].as_str().filter(|x| !x.is_empty()) {
            let digest = integrity(h)?;
            ensure!(
                s(&spec["sha256"]).is_empty() || s(&spec["sha256"]).eq_ignore_ascii_case(&digest),
                "conflicting download checksums"
            );
            digest
        } else {
            s(&spec["sha256"]).to_owned()
        };
        // All mirrors represent the same bytes. An explicit URL pin
        // supplements a missing checksum but cannot replace one.
        for url in &urls {
            if let Some(pin) = self.cfg.modules.download_pins.get(url) {
                ensure!(
                    hash.is_empty() || hash.eq_ignore_ascii_case(pin),
                    "conflicting download pins for {url}"
                );
                hash.clone_from(pin);
            }
        }
        ensure!(
            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "download needs a sha256 integrity pin"
        );
        hash.make_ascii_lowercase();
        Ok((urls, hash))
    }
    pub fn download(
        &self,
        spec: &J,
        inputs: &mut BTreeMap<PathBuf, String>,
    ) -> Result<(PathBuf, String)> {
        let (urls, hash) = self.download_inputs(spec)?;
        let mut error = anyhow!("no archive URLs");
        for url in urls {
            match self.read(&url, Some(&hash)) {
                Ok(path) => {
                    inputs.insert(url.clone().into(), hash.clone());
                    return Ok((path, url));
                }
                Err(e) => error = e,
            }
        }
        Err(error)
    }
    pub fn archive(
        &self,
        spec: &J,
        base: &str,
        inputs: &mut BTreeMap<PathBuf, String>,
    ) -> Result<PathBuf> {
        self.archive_from(spec, base, inputs, None)
    }
    pub fn archive_from(
        &self,
        spec: &J,
        base: &str,
        inputs: &mut BTreeMap<PathBuf, String>,
        owner: Option<(&Resolution, &str)>,
    ) -> Result<PathBuf> {
        let (archive, url) = self.download(spec, inputs)?;
        let mut overlays = Vec::new();
        if !spec["overlay"].is_null() {
            let entries = spec["overlay"]
                .as_object()
                .context("expected an archive overlay map")?;
            ensure!(
                !base.is_empty() || entries.is_empty(),
                "overlay requires a registry"
            );
            for (file, pin) in entries {
                let name = relative(file)?;
                let digest = integrity(s(pin))?;
                let url = format!("{base}/overlay/{file}");
                let source = self
                    .read(&url, Some(&digest))
                    .with_context(|| url.clone())?;
                inputs.insert(url.into(), digest);
                overlays.push((name, source));
            }
        }
        let mut patches = vec![];
        if let Some(map) = spec["patches"].as_object() {
            for (file, pin) in map {
                relative(file)?;
                let digest = integrity(s(pin))?;
                patches.push(self.read(&format!("{base}/patches/{file}"), Some(&digest))?);
            }
        } else {
            for label in strings(&spec["patches"]) {
                patches.push(self.cfg.src.join(file_label(&label)?))
            }
        }
        let mut local = BTreeMap::new();
        if let Some(label) = spec["build_file"].as_str().filter(|s| !s.is_empty()) {
            ensure!(
                spec["build_file_content"].is_null(),
                "conflicting archive BUILD files"
            );
            local.insert(PathBuf::from("BUILD.bazel"), label);
        }
        if !spec["files"].is_null() {
            for (file, label) in spec["files"]
                .as_object()
                .context("expected archive files map")?
            {
                ensure!(
                    local.insert(relative(file)?, s(label)).is_none(),
                    "duplicate archive file {file}"
                );
            }
        }
        let mut ids = vec![];
        for p in &patches {
            let digest = sha(fs::read(p)?);
            inputs.insert(p.clone(), digest.clone());
            ids.push(digest);
        }
        let mut extras = vec![];
        for (name, label) in local {
            let (root, path) = if let Some((r, owner)) = owner {
                let from = if owner.is_empty() {
                    String::new()
                } else {
                    format!("_forge_external/{owner}")
                };
                let resolved = r.remap(&from, label)?;
                if let Some((repo, package)) = external_path(loader::pkg(&resolved)) {
                    let root = r
                        .roots
                        .get(repo)
                        .with_context(|| format!("unknown archive input repository {repo}"))?;
                    (
                        root,
                        file_label(&format!("//{package}:{}", loader::name(&resolved)))?,
                    )
                } else {
                    (&self.cfg.src, file_label(&resolved)?)
                }
            } else {
                (&self.cfg.src, file_label(label)?)
            };
            let input = root
                .join(path)
                .canonicalize()
                .with_context(|| label.to_string())?;
            ensure!(input.starts_with(root), "archive input escaped repository");
            let hash = sha(fs::read(&input)?);
            inputs.insert(input.clone(), hash.clone());
            ids.push(hash);
            extras.push((name, input));
        }
        ensure!(
            list(&spec["patch_cmds"]).is_empty(),
            "archive patch commands unsupported"
        );
        let dir = self.cfg.cache.join("bzlmod/repos");
        fs::create_dir_all(&dir)?;
        let out = dir.join(sha(serde_json::to_vec(&(spec, ids))?));
        if !out.exists() {
            let tmp = tempfile::tempdir_in(&dir)?;
            let tree = tmp.path().join("repo");
            fs::create_dir(&tree)?;
            if url.ends_with(".zip") || spec["type"] == "zip" {
                run(Command::new("unzip")
                    .arg("-q")
                    .arg(archive)
                    .arg("-d")
                    .arg(&tree))?;
            } else if url.ends_with(".tar.gz") || url.ends_with(".tgz") || spec["type"] == "tar.gz"
            {
                tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(archive)?))
                    .unpack(&tree)?;
            } else {
                run(Command::new("tar")
                    .args(["--no-same-owner", "--no-same-permissions", "-xf"])
                    .arg(archive)
                    .arg("-C")
                    .arg(&tree))?;
            }
            let prefix = s(&spec["strip_prefix"]);
            let repo = if prefix.is_empty() {
                tree.clone()
            } else {
                tree.join(relative(prefix)?)
            };
            ensure!(
                repo.canonicalize()?.starts_with(tree.canonicalize()?) && !repo.is_symlink(),
                "invalid strip_prefix"
            );
            for (name, source) in overlays {
                install_overlay(&repo, &name, &source)
                    .with_context(|| format!("overlay {}", name.display()))?;
            }
            for patch in patches {
                // Some upstream archives contain CRLF files but publish LF patches.
                run(Command::new("git")
                    .current_dir(&repo)
                    .env("GIT_CEILING_DIRECTORIES", repo.parent().unwrap())
                    .args(["apply", "--whitespace=nowarn", "--ignore-space-change"])
                    .arg(Self::strip(spec)?)
                    .arg(patch.canonicalize()?))
                .with_context(|| patch.display().to_string())?;
            }
            if let Some(content) = spec["build_file_content"].as_str() {
                let file = repo.join("BUILD.bazel");
                ensure!(!file.is_symlink(), "symlinked BUILD");
                fs::write(file, content)?;
            }
            for (name, source) in extras {
                install_overlay(&repo, &name, &source)?;
            }
            if let Err(e) = fs::rename(repo, &out)
                && !out.is_dir()
            {
                return Err(e.into());
            }
        }
        Ok(out)
    }
    pub fn source(
        &self,
        base: &str,
        registry: &str,
        over: &J,
        inputs: &mut BTreeMap<PathBuf, String>,
    ) -> Result<PathBuf> {
        let spec: J =
            serde_json::from_str(&self.metadata(&format!("{base}/source.json"), inputs)?)?;
        let dir = match s(&spec["type"]) {
            "local_path" => {
                let mut path = PathBuf::from(s(&spec["path"]));
                if path.is_relative() {
                    let root = Path::new(registry.strip_prefix("file://").unwrap_or(registry));
                    let settings: J = serde_json::from_str(
                        &self.metadata(&format!("{registry}/bazel_registry.json"), inputs)?,
                    )?;
                    path = root.join(s(&settings["module_base_path"])).join(path)
                }
                Ok(path.canonicalize()?)
            }
            "archive" | "" | "zip" | "tar.gz" => self.archive(&spec, base, inputs),
            "git_repository" => self.git(&spec, inputs),
            t => bail!("unsupported registry source type {t}"),
        }?;
        let patches = self.patches(over, inputs)?;
        if patches.is_empty() {
            return Ok(dir);
        }
        let cache = self.cfg.cache.join("bzlmod/patched");
        fs::create_dir_all(&cache)?;
        let out = cache.join(sha(serde_json::to_vec(&(
            &spec,
            over,
            patches.iter().map(|p| &inputs[p]).collect::<Vec<_>>(),
        ))?));
        if !out.is_dir() {
            let tmp = tempfile::tempdir_in(&cache)?;
            run(Command::new("cp")
                .arg("-a")
                .arg(dir.join("."))
                .arg(tmp.path()))?;
            for p in patches {
                run(Command::new("patch")
                    .current_dir(tmp.path())
                    .args(["--silent", "--batch"])
                    .arg(Self::strip(over)?)
                    .arg("-i")
                    .arg(p))?;
            }
            if let Err(e) = fs::rename(tmp.path(), &out)
                && !out.is_dir()
            {
                return Err(e.into());
            }
        }
        Ok(out)
    }
}
