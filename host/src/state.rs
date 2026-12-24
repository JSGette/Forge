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
fn cached_graph(path: &Path, profile: &J, cfg: &Config) -> Option<J> {
    use serde::de::{Deserializer, Error, MapAccess, Visitor};
    struct Snapshot<'a>(&'a J, &'a Config);
    impl<'de> Visitor<'de> for Snapshot<'_> {
        type Value = J;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("analysis snapshot")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<J, M::Error> {
            let Self(profile, cfg) = self;
            let path = |p: &str| cfg.resolved.path(&cfg.src, p);
            for field in ["profile", "sources", "watches", "graph"] {
                if map.next_key::<String>()?.as_deref() != Some(field) {
                    return Err(M::Error::missing_field(field));
                }
                let value = map.next_value::<J>()?;
                let valid = match field {
                    "profile" => value == *profile,
                    "sources" => value.as_array().is_some_and(|sources| {
                        sources
                            .iter()
                            .all(|p| p.as_str().is_some_and(|p| path(p).is_file()))
                    }),
                    "watches" => value
                        .as_object()
                        .is_some_and(|w| w.iter().all(|(p, rec)| unchanged(&path(p), rec))),
                    _ => return Ok(value),
                };
                if !valid {
                    return Err(M::Error::custom("stale analysis snapshot"));
                }
            }
            unreachable!()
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
    let graph = de.deserialize_map(Snapshot(profile, cfg)).ok()?;
    de.end().ok()?;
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
fn stamp(m: &fs::Metadata) -> J {
    json!([
        m.dev(),
        m.ino(),
        m.mode(),
        m.size(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec()
    ])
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

pub struct Index {
    path: PathBuf,
    entries: J,
    reads: usize,
    verify: bool,
    pub watches: Option<watches::Watches>,
}
impl Index {
    pub fn new(cache: &Path, verify: bool) -> Self {
        let path = cache.join("file-index");
        let entries = if verify { J::Null } else { read(&path) };
        Self {
            path,
            entries,
            reads: 0,
            verify,
            watches: None,
        }
    }
    pub fn save(&self) -> Result<()> {
        if self.reads > 0 || self.verify {
            publish(&self.path, &self.entries)?
        }
        telemetry::report("cache", format_args!("index: hashed {} files", self.reads));
        Ok(())
    }
    fn file(&mut self, path: &Path, indexed: &Path, meta: &fs::Metadata) -> Result<String> {
        let key = indexed.to_str().context("non-UTF8 input")?;
        let st = stamp(meta);
        let prev = &self.entries[key];
        if prev[0] == st && prev[1].is_string() {
            return Ok(s(&prev[1]).into());
        }
        let mut file = fs::File::open(path)?;
        let mut h = Sha256::new();
        std::io::copy(&mut file, &mut h)?;
        ensure!(
            st == stamp(&file.metadata()?) && st == stamp(&path.metadata()?),
            "input changed while hashing {key}"
        );
        let hash = format!("{:x}", h.finalize());
        self.entries[key] = json!([st, hash]);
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
    profile[0] = json!(cfg.resolved.key);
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
    fn graph_validates_metadata_before_loading_actions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("graph");
        let cfg = Config {
            src: dir.path().to_owned(),
            ..Default::default()
        };
        let profile = json!(["source", "version"]);
        let graph = json!({"actions": {"compile": {}}});
        let record = json!({"profile":profile, "sources":["input"], "watches":{}, "graph":graph});
        fs::write(dir.path().join("input"), "")?;
        publish(&path, &record)?;
        assert_eq!(cached_graph(&path, &profile, &cfg).as_ref(), Some(&graph));
        save_graph(&path, &record)?;
        assert_eq!(cached_graph(&path, &profile, &cfg).as_ref(), Some(&graph));
        assert!(cached_graph(&path, &json!(["other"]), &cfg).is_none());
        fs::remove_file(dir.path().join("input"))?;
        assert!(cached_graph(&path, &profile, &cfg).is_none());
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
