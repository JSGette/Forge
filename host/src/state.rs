// Private cache. Always publish the checksum and the serialized value together.
use super::*;
use std::os::unix::fs::MetadataExt;
use tempfile::NamedTempFile;

pub fn read(p: impl AsRef<Path>) -> J {
    load(p).unwrap_or_default()
}
pub fn load<T: serde::de::DeserializeOwned>(p: impl AsRef<Path>) -> Option<T> {
    let buf = checked_entry(p)?;
    let body = &buf[65..];
    if body.starts_with(&[0x1f, 0x8b]) {
        let json = flate2::read::GzDecoder::new(body);
        return serde_json::from_reader(std::io::BufReader::new(json)).ok();
    }
    serde_json::from_slice(body).ok()
}
fn checked_entry(p: impl AsRef<Path>) -> Option<Vec<u8>> {
    let buf = fs::read(p).ok()?;
    if buf.get(64) != Some(&b'\n') || sha(&buf[65..]).as_bytes() != &buf[..64] {
        return None;
    }
    Some(buf)
}

// save_graph writes the validation fields before the potentially multi-GB
// payload. Stop deserializing on the first miss, including a changed driver.
fn cached_graph(path: &Path, profile: &J, cfg: &mut Config) -> Option<J> {
    use serde::de::{Deserializer, Error, MapAccess, Visitor};
    struct Snapshot<'a>(&'a J, &'a Config, &'a mut Option<bzlmod::Resolution>);
    impl<'de> Visitor<'de> for Snapshot<'_> {
        type Value = J;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("analysis snapshot")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<J, M::Error> {
            let Self(profile, cfg, restored) = self;
            let mut field = |name| -> Result<J, M::Error> {
                if map.next_key::<String>()?.as_deref() != Some(name) {
                    return Err(M::Error::missing_field(name));
                }
                map.next_value()
            };
            let stale = || M::Error::custom("stale analysis snapshot");
            let saved = field("profile")?;
            let replay = saved != *profile;
            if replay && (saved["initial"] != *profile || cfg.resolved.discovery.is_some()) {
                return Err(stale());
            }
            let sources = field("sources")?;
            let sources = sources.as_array().ok_or_else(stale)?;
            let watches = field("watches")?;
            let watches = watches.as_object().ok_or_else(stale)?;
            // Reject edits in the workspace before requesting any repositories.
            // External paths can only be checked after their roots are known.
            let valid = |resolution: &bzlmod::Resolution, external: Option<bool>| {
                let skip = |p: &str| {
                    external.is_some_and(|want| bzlmod::external_input(p).is_some() != want)
                };
                sources.iter().all(|v| {
                    v.as_str()
                        .is_some_and(|p| skip(p) || resolution.path(&cfg.src, p).is_file())
                }) && watches
                    .iter()
                    .all(|(p, rec)| skip(p) || unchanged(&resolution.path(&cfg.src, p), rec))
            };
            if !valid(&cfg.resolved, replay.then_some(false)) {
                return Err(stale());
            }
            if replay {
                let candidate = cfg
                    .resolved
                    .replay(
                        cfg,
                        saved["requests"].as_array().ok_or_else(stale)?,
                        saved["resolved"].as_str().ok_or_else(stale)?,
                    )
                    .ok_or_else(stale)?;
                if !valid(&candidate, Some(true)) {
                    return Err(stale());
                }
                *restored = Some(candidate);
            }
            field("graph")
        }
    }
    let buf = checked_entry(path)?;
    let body = &buf[65..];
    let reader: Box<dyn std::io::Read + '_> = if body.starts_with(&[0x1f, 0x8b]) {
        Box::new(flate2::read::GzDecoder::new(body))
    } else {
        Box::new(body)
    };
    let mut de = serde_json::Deserializer::from_reader(std::io::BufReader::new(reader));
    let mut restored = None;
    let graph = de
        .deserialize_map(Snapshot(profile, cfg, &mut restored))
        .ok()?;
    de.end().ok()?;
    if let Some(resolution) = restored {
        cfg.resolved = resolution;
    }
    Some(graph)
}

pub fn publish(p: impl AsRef<Path>, v: &J) -> Result<()> {
    save(p, v)
}
pub fn save<T: serde::Serialize>(p: impl AsRef<Path>, v: &T) -> Result<()> {
    write_entry(p.as_ref(), &serde_json::to_vec(v)?)
}

// A large graph repeats command arguments, paths and labels across targets.
// Serialize directly into the compressor so publication doesn't need a
// second graph-sized buffer. Existing uncompressed entries stay readable.
fn save_graph(path: &Path, record: &J) -> Result<()> {
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    {
        let mut writer = std::io::BufWriter::with_capacity(64 * 1024, &mut gzip);
        serde_json::to_writer(&mut writer, record)?;
        writer.flush()?;
    }
    write_entry(path, &gzip.finish()?)
}

fn write_entry(path: &Path, data: &[u8]) -> Result<()> {
    let mut temp = NamedTempFile::new_in(path.parent().unwrap())?;
    writeln!(temp, "{}", sha(data))?;
    temp.write_all(data)?;
    temp.persist(path)?;
    Ok(())
}
// Keep the on-disk tuple representation compatible with existing indexes.
// Native fields avoid allocating a JSON array on every file lookup.
#[derive(PartialEq, serde::Serialize, serde::Deserialize)]
struct FileStamp(u64, u64, u32, u64, i64, i64, i64, i64);

impl From<&fs::Metadata> for FileStamp {
    fn from(m: &fs::Metadata) -> Self {
        Self(
            m.dev(),
            m.ino(),
            m.mode(),
            m.size(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    }
}

fn stamp(m: &fs::Metadata) -> J {
    json!(FileStamp::from(m))
}
fn entries(p: &Path) -> Result<Vec<PathBuf>> {
    let mut files = fs::read_dir(p)?
        .map(|e| Ok(e?.path()))
        .collect::<Result<Vec<_>>>()?;
    files.sort();
    Ok(files)
}
// Only the scheduler publishes or drops intermediates. Compare against a
// previously published, immutable file and replace the *staged* file only.
// Consumers may already be reading the first file. Never scan input trees,
// permanent cache entries or paths reached through symlinks.
#[derive(Default)]
pub struct IntermediateFiles {
    candidates: HashMap<(u64, u32, u32, u32), PathBuf>,
    pub saved: u64,
}

impl IntermediateFiles {
    pub fn share(&mut self, stage: &Path, published: &Path, scratch: &Path) -> Result<()> {
        if !stage.symlink_metadata()?.is_dir() {
            return Ok(());
        }
        let mut dirs = vec![stage.to_owned()];
        while let Some(dir) = dirs.pop() {
            for path in entries(&dir)? {
                let m = path.symlink_metadata()?;
                if m.is_dir() {
                    dirs.push(path);
                    continue;
                }
                if !m.is_file() || m.nlink() != 1 || m.size() < 65536 || m.mode() & 0o7000 != 0 {
                    continue;
                }
                // One candidate per size and permissions bounds the cost of
                // collisions. A missing candidate has lost its last consumer.
                let key = (m.size(), m.mode(), m.uid(), m.gid());
                let dest = published.join(path.strip_prefix(stage)?);
                if let Some(other) = self.candidates.insert(key, dest) {
                    // Two outputs of the current action are both still staged.
                    let other = match other.strip_prefix(published) {
                        Ok(relative) => stage.join(relative),
                        Err(_) => other,
                    };
                    if identical(&other, &path).unwrap_or(false)
                        && fs::hard_link(&other, scratch).is_ok()
                    {
                        if fs::rename(scratch, &path).is_ok() {
                            self.saved += m.size();
                        } else {
                            fs::remove_file(scratch)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn identical(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let ma = a.symlink_metadata()?;
    let mb = b.symlink_metadata()?;
    if !ma.is_file() || (ma.mode(), ma.uid(), ma.gid()) != (mb.mode(), mb.uid(), mb.gid()) {
        return Ok(false);
    }
    let mut a = fs::File::open(a)?;
    let mut b = fs::File::open(b)?;
    #[cfg(target_os = "linux")]
    for f in [&a, &b] {
        use std::os::fd::AsRawFd;
        // SAFETY: a zero-size query only returns the attribute list length.
        if unsafe { libc::flistxattr(f.as_raw_fd(), std::ptr::null_mut(), 0) } != 0 {
            return Ok(false);
        }
    }
    let mut left = [0; 32768];
    let mut right = [0; 32768];
    loop {
        let n = a.read(&mut left)?;
        if n == 0 {
            return Ok(b.read(&mut right)? == 0);
        }
        b.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
    }
}

fn temporary_output(cache: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(cache) else {
        return false;
    };
    let mut parts = relative.iter();
    parts
        .next()
        .is_some_and(|dir| dir.as_encoded_bytes().starts_with(b".tmp"))
        && parts
            .next()
            .is_some_and(|dir| dir == "stage" || dir == "entry")
        && parts.next().is_some_and(|dir| dir == "out")
}

type FileIndex = IndexMap<String, (FileStamp, String)>;

pub struct Index {
    path: PathBuf,
    entries: Option<FileIndex>,
    reads: usize,
    verify: bool,
    pub watches: Option<watches::Watches>,
}
impl Index {
    pub fn new(cache: &Path, verify: bool) -> Self {
        Self {
            path: cache.join("file-index"),
            entries: None,
            reads: 0,
            verify,
            watches: None,
        }
    }
    pub fn save(&mut self) -> Result<()> {
        if self.reads > 0 || self.verify {
            let entries = self.entries.get_or_insert_with(FileIndex::new);
            // Private work and intermediate directories have fresh names
            // on each invocation. Also prune old entries written for them.
            let cache = self.path.parent().unwrap();
            entries.retain(|key, _| !temporary_output(cache, Path::new(key)));
            save(&self.path, entries)?;
        }
        telemetry::report("cache", format_args!("index: hashed {} files", self.reads));
        Ok(())
    }
    fn file(&mut self, path: &Path, indexed: &Path, meta: &fs::Metadata) -> Result<String> {
        let key = indexed.to_str().context("non-UTF8 input")?;
        // Pure graph and query operations need no execution index. For a
        // build, defer loading it until after the analysis heap is gone.
        let entries = self.entries.get_or_insert_with(|| {
            if self.verify {
                FileIndex::new()
            } else {
                load(&self.path).unwrap_or_default()
            }
        });
        let st = FileStamp::from(meta);
        if let Some((prev, hash)) = entries.get(key)
            && *prev == st
        {
            return Ok(hash.clone());
        }
        let mut file = fs::File::open(path)?;
        let mut h = Sha256::new();
        std::io::copy(&mut file, &mut h)?;
        ensure!(
            st == FileStamp::from(&file.metadata()?) && st == FileStamp::from(&path.metadata()?),
            "input changed while hashing {key}"
        );
        let hash = format!("{:x}", h.finalize());
        entries.insert(key.to_owned(), (st, hash.clone()));
        self.reads += 1;
        Ok(hash)
    }
    fn tree(
        &mut self,
        p: &Path,
        published: Option<&Path>,
        h: &mut Sha256,
        stack: &mut HashSet<(u64, u64)>,
    ) -> Result<()> {
        let mut m = p
            .symlink_metadata()
            .with_context(|| p.display().to_string())?;
        let indexed = published.unwrap_or(p);
        if let Some(w) = &mut self.watches {
            w.node(indexed, &m)?
        }
        if m.is_symlink() {
            h.update(b"L");
            h.update(fs::read_link(p)?.as_os_str().as_encoded_bytes());
            h.update([0]);
            match p.metadata() {
                Ok(meta) => m = meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e.into()),
            }
        }
        if m.is_dir() {
            let id = (m.dev(), m.ino());
            ensure!(stack.insert(id), "directory cycle at {}", p.display());
            h.update(b"D");
            for f in entries(p)? {
                h.update(f.file_name().unwrap().as_encoded_bytes());
                h.update([0]);
                let dest = published.map(|d| d.join(f.file_name().unwrap()));
                self.tree(&f, dest.as_deref(), h, stack)?
            }
            h.update(b"E");
            stack.remove(&id);
        } else {
            h.update(if m.mode() & 0o111 != 0 { b"X" } else { b"F" });
            h.update(self.file(p, indexed, &m)?);
        }
        Ok(())
    }
    // A rename of stage/ preserves its children's inode identities. Record
    // output paths at their final location so the first reuse needs no rehash.
    pub fn output(&mut self, out: &Path, entry: &Path) -> Result<String> {
        let mut h = Sha256::new();
        h.update(b"\0out\0");
        self.tree(out, Some(&entry.join("out")), &mut h, &mut HashSet::new())?;
        Ok(format!("{:x}", h.finalize()))
    }
    pub fn digest(&mut self, paths: &[PathBuf], record: &str) -> Result<String> {
        let mut h = Sha256::new();
        h.update(record);
        h.update([0]);
        for p in paths {
            h.update(p.file_name().context("unnamed input")?.as_encoded_bytes());
            h.update([0]);
            self.tree(p, None, &mut h, &mut HashSet::new())?;
        }
        Ok(format!("{:x}", h.finalize()))
    }
}
// Atomic editor saves change directory metadata even when the glob's membership is unchanged.
fn listing(p: &Path) -> Result<J> {
    let mut h = Sha256::new();
    for entry in entries(p)? {
        h.update(entry.file_name().unwrap().as_encoded_bytes());
        h.update([
            0,
            entry.is_file() as u8,
            entry.is_dir() as u8,
            entry.is_symlink() as u8,
        ]);
    }
    Ok(format!("{:x}", h.finalize()).into())
}
fn snapshot(p: &Path) -> Result<J> {
    match p.metadata() {
        Ok(m) => Ok(json!([
            stamp(&m),
            if m.is_dir() { listing(p)? } else { J::Null }
        ])),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(J::Null),
        Err(e) => Err(e.into()),
    }
}
fn unchanged(p: &Path, old: &J) -> bool {
    match p.metadata() {
        Ok(m) => stamp(&m) == old[0] || m.is_dir() && listing(p).is_ok_and(|x| x == old[1]),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound && old.is_null(),
    }
}
pub fn graph(cfg: &mut Config) -> Result<J> {
    let version = Command::new("git")
        .arg("-C")
        .arg(&cfg.src)
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()?;
    let version = if version.status.success() {
        String::from_utf8(version.stdout)?.trim().to_owned()
    } else {
        "local".to_owned()
    };
    let file = cfg.cache.join(format!(
        "graph-{}",
        sha(format!("{}\0{}", cfg.src.display(), cfg.target))
    ));
    let mut profile = json!([cfg.resolved.key, version, stamp(&cfg.host.metadata()?)]);
    if !cfg.verify
        && let Some(graph) = cached_graph(&file, &profile, cfg)
    {
        telemetry::report("analysis", format_args!("analysis: hit"));
        return Ok(graph);
    }
    let (g, watches, sources) = analysis::analyze(cfg, &version)?;
    if let Some((initial, requests)) = &cfg.resolved.discovery {
        profile[0] = json!(initial);
        profile = json!({"initial":profile, "requests":requests, "resolved":cfg.resolved.key});
    } else {
        profile[0] = json!(cfg.resolved.key);
    }
    let mut watch = json!({});
    for k in watches {
        watch[&k] = snapshot(&cfg.resolved.path(&cfg.src, &k))?
    }
    // Avoid cloning the full action graph while publishing the cache entry.
    let mut record = json!({"profile":profile,"sources":sources});
    record["watches"] = watch;
    record["graph"] = g;
    save_graph(&file, &record)?;
    telemetry::report("analysis", format_args!("analysis: rebuilt"));
    Ok(record["graph"].take())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
    fn share_only_identical_private_intermediates() -> Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir()?;
        let stage = root.path().join("stage");
        let scratch = root.path().join("link");
        let published = root.path().join("published");
        let mut pool = IntermediateFiles::default();
        let data = vec![42; 65536];
        fs::create_dir(&stage)?;
        fs::write(stage.join("a"), &data)?;
        fs::write(stage.join("b"), &data)?;
        pool.share(&stage, &published, &scratch)?;
        fs::rename(&stage, &published)?;
        let inode = |p: &Path| p.symlink_metadata().unwrap().ino();
        let first = inode(&published.join("a"));
        assert_eq!(first, inode(&published.join("b")));
        fs::create_dir(&stage)?;
        fs::write(stage.join("copy"), &data)?;
        fs::write(stage.join("different"), vec![43; 65536])?;
        fs::write(stage.join("executable"), &data)?;
        fs::set_permissions(stage.join("executable"), fs::Permissions::from_mode(0o755))?;
        symlink(published.join("a"), stage.join("symlink"))?;
        pool.share(&stage, &root.path().join("second"), &scratch)?;
        assert_eq!(first, inode(&stage.join("copy")));
        for name in ["different", "executable", "symlink"] {
            assert_ne!(first, inode(&stage.join(name)));
        }
        assert_eq!(pool.saved, 2 * 65536);
        fs::remove_dir_all(&published)?;
        assert_eq!(fs::read(stage.join("copy"))?, data);
        Ok(())
    }

    #[test]
    fn file_index_is_lazy_and_preserves_legacy_stamps() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cache = dir.path();
        let path = cache.join("file-index");
        let source = cache.join("src/.tmpkeep/stage/out/src");
        fs::create_dir_all(source.parent().unwrap())?;
        fs::write(&source, "a")?;
        let mut index = Index::new(cache, false);
        assert!(index.entries.is_none());
        let meta = source.metadata()?;
        let old = json!([
            [
                meta.dev(),
                meta.ino(),
                meta.mode(),
                meta.size(),
                meta.mtime(),
                meta.mtime_nsec(),
                meta.ctime(),
                meta.ctime_nsec()
            ],
            sha("a")
        ]);
        let mut entries = json!({});
        for key in [
            &source,
            &cache.join(".tmpold/stage/out/a"),
            &cache.join(".tmpold/entry/out/b"),
        ] {
            entries[key.to_str().unwrap()] = old.clone();
        }
        publish(&path, &entries)?;
        assert_eq!(index.file(&source, &source, &meta)?, sha("a"));
        assert_eq!(index.reads, 0);
        let fresh = cache.join(".tmpnew/entry/out/c");
        index.file(&source, &fresh, &meta)?;
        index.save()?;
        let saved = read(&path);
        assert_eq!(saved.as_object().unwrap().len(), 1);
        assert_eq!(saved[source.to_str().unwrap()], old);
        Ok(())
    }

    #[test]
    fn graph_validates_metadata_before_loading_actions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("graph");
        let mut cfg = Config {
            src: dir.path().to_owned(),
            ..Default::default()
        };
        let profile = json!(["source", "version"]);
        let graph = json!({"actions": {"compile": {}}});
        let record = json!({"profile":profile, "sources":["input"], "watches":{}, "graph":graph});
        fs::write(dir.path().join("input"), "")?;
        publish(&path, &record)?;
        assert_eq!(
            cached_graph(&path, &profile, &mut cfg).as_ref(),
            Some(&graph)
        );
        save_graph(&path, &record)?;
        assert_eq!(
            cached_graph(&path, &profile, &mut cfg).as_ref(),
            Some(&graph)
        );
        assert!(cached_graph(&path, &json!(["other"]), &mut cfg).is_none());
        fs::remove_file(dir.path().join("input"))?;
        assert!(cached_graph(&path, &profile, &mut cfg).is_none());
        Ok(())
    }

    #[test]
    fn graph_cache_reads_legacy_json_and_detects_corruption() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("graph");
        let graph = json!({"actions":vec!["path/to/compiled/file"; 20_000]});
        publish(&path, &graph)?;
        let plain_size = path.metadata()?.len();
        assert_eq!(read(&path), graph);
        save_graph(&path, &graph)?;
        assert!(path.metadata()?.len() < plain_size / 10);
        assert_eq!(read(&path), graph);
        let mut bad = fs::read(&path)?;
        bad.pop();
        fs::write(&path, bad)?;
        assert!(read(&path).is_null());
        Ok(())
    }
}
