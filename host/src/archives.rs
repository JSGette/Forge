// ZIP32 editor for the bootstrap JARs. Preserve untouched local records and
// their attributes. All offsets are relative to the original archive until finish().
use super::*;
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use std::collections::BTreeMap;
type Meta = [u32; 3]; // uncompressed length, compressed length, CRC
type Edits = BTreeMap<usize, Payload>;
const SERVER: &str = "A-server.jar";
const KEY: &str = "install_base_key";
fn bytes(buf: &[u8], start: usize, len: usize) -> Result<&[u8]> {
    buf.get(start..start + len).context("truncated ZIP")
}
fn u16at(b: &[u8], p: usize) -> Result<usize> {
    Ok(u16::from_le_bytes(bytes(b, p, 2)?.try_into()?) as usize)
}
fn u32at(b: &[u8], p: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(bytes(b, p, 4)?.try_into()?) as usize)
}
fn put(b: &mut [u8], p: usize, n: usize) -> Result<()> {
    b[p..p + 4].copy_from_slice(&u32::try_from(n)?.to_le_bytes());
    Ok(())
}
fn deflate(raw: &[u8], level: u32, last: bool) -> Result<Vec<u8>> {
    let mut data = Vec::with_capacity(raw.len() + raw.len() / 10 + 256);
    let mut codec = Compress::new(Compression::new(level), false);
    let status = codec.compress_vec(
        raw,
        &mut data,
        if last {
            FlushCompress::Finish
        } else {
            FlushCompress::Full
        },
    )?;
    ensure!(
        codec.total_in() == raw.len() as u64
            && data.len() < data.capacity()
            && (status == Status::StreamEnd) == last,
        "incomplete deflate"
    );
    Ok(data)
}
fn inflate(encoded: &[u8], meta: Meta, last: bool) -> Result<Vec<u8>> {
    let mut decoder = Decompress::new(false);
    let mut raw = Vec::with_capacity(meta[0] as usize + 1);
    let status = decoder.decompress_vec(encoded, &mut raw, FlushDecompress::None)?;
    ensure!(
        (status == Status::StreamEnd) == last
            && decoder.total_in() == encoded.len() as u64
            && raw.len() == meta[0] as usize
            && crc32fast::hash(&raw) == meta[2],
        "invalid DEFLATE block"
    );
    Ok(raw)
}
struct Payload {
    encoded: Vec<u8>,
    method: u16,
    size: u32,
    crc: u32,
}
impl Payload {
    fn make(raw: &[u8], method: u16, key: bool) -> Result<Self> {
        ensure!(matches!(method, 0 | 8), "ZIP method {method}");
        let mut method = method;
        let mut encoded = if method == 0 {
            raw.to_vec()
        } else {
            deflate(raw, if key { 9 } else { 6 }, true)?
        };
        if key && !raw.is_empty() && encoded.len() >= raw.len() {
            method = 0;
            encoded = raw.to_vec()
        }
        Ok(Self {
            encoded,
            method,
            size: raw.len().try_into()?,
            crc: crc32fast::hash(raw),
        })
    }
}
struct Directory {
    raw: Vec<u8>,
    positions: Vec<usize>,
    offsets: Vec<usize>,
    ids: HashMap<Vec<u8>, usize>,
    growth: BTreeMap<usize, i64>,
}
impl Directory {
    fn parse(buf: &[u8], tail: bool) -> Result<Self> {
        let e = buf.len().checked_sub(22).context("missing ZIP directory")?;
        let n = u16at(buf, e + 10)?;
        ensure!(
            bytes(buf, e, 4)? == b"PK\x05\x06"
                && u32at(buf, e + 4)? == 0
                && u16at(buf, e + 8)? == n
                && (1..65535).contains(&n)
                && u16at(buf, e + 20)? == 0,
            "unsupported ZIP32 directory"
        );
        let size = u32at(buf, e + 12)?;
        let offset = u32at(buf, e + 16)?;
        ensure!(e == size + if tail { 0 } else { offset }, "directory size");
        let raw = buf[e - size..].to_vec();
        let (mut positions, mut offsets, mut ids) = (vec![], vec![], HashMap::new());
        let mut p = 0;
        for i in 0..n {
            ensure!(
                bytes(&raw, p, 4)? == b"PK\x01\x02" && u16at(&raw, p + 34)? == 0,
                "unsupported directory entry"
            );
            let local = u32at(&raw, p + 42)?;
            ensure!(
                if i == 0 {
                    local == 0
                } else {
                    local > offsets[i - 1]
                },
                "unordered ZIP"
            );
            let len = u16at(&raw, p + 28)?;
            ensure!(
                ids.insert(bytes(&raw, p + 46, len)?.to_vec(), i).is_none(),
                "duplicate ZIP member"
            );
            offsets.push(local);
            positions.push(p);
            p += 46 + len + u16at(&raw, p + 30)? + u16at(&raw, p + 32)?;
        }
        ensure!(p == size && offset > offsets[n - 1], "invalid ZIP offset");
        offsets.push(offset);
        Ok(Self {
            raw,
            positions,
            offsets,
            ids,
            growth: BTreeMap::new(),
        })
    }
    fn id(&self, n: &str) -> Result<usize> {
        self.ids
            .get(n.as_bytes())
            .copied()
            .with_context(|| format!("missing ZIP member {n}"))
    }
    fn method(&self, i: usize) -> Result<u16> {
        Ok(u16at(&self.raw, self.positions[i] + 10)? as u16)
    }
    fn header(&self, buf: &[u8], i: usize) -> Result<(usize, bool, usize)> {
        let flags = u16at(buf, 6)?;
        let n = u16at(buf, 26)?;
        let head = 30 + n + u16at(buf, 28)?;
        let packed = u32at(&self.raw, self.positions[i] + 20)?;
        let trailer = flags & 8 != 0;
        ensure!(
            bytes(buf, 0, 4)? == b"PK\x03\x04"
                && flags & !0x808 == 0
                && u16at(buf, 8)? == self.method(i)? as usize
                && self.ids.get(bytes(buf, 30, n)?) == Some(&i),
            "unsupported local header"
        );
        ensure!(
            head + packed + if trailer { 16 } else { 0 } == buf.len(),
            "invalid ZIP member size"
        );
        if trailer {
            ensure!(
                bytes(buf, head + packed, 4)? == b"PK\x07\x08",
                "unsupported descriptor"
            )
        }
        Ok((head, trailer, packed))
    }
    fn encoded<'a>(&self, data: &'a [u8], i: usize) -> Result<&'a [u8]> {
        let local = &data[self.offsets[i]..self.offsets[i + 1]];
        let (h, _, n) = self.header(local, i)?;
        bytes(local, h, n)
    }
    fn extract(&self, data: &[u8], name: &str) -> Result<Vec<u8>> {
        let i = self.id(name)?;
        let p = self.positions[i];
        let b = self.encoded(data, i)?;
        let meta = [
            u32at(&self.raw, p + 24)? as u32,
            b.len() as u32,
            u32at(&self.raw, p + 16)? as u32,
        ];
        match self.method(i)? {
            0 => {
                ensure!(
                    b.len() == meta[0] as usize && crc32fast::hash(b) == meta[2],
                    "invalid stored bytes"
                );
                Ok(b.to_vec())
            }
            8 => inflate(b, meta, true),
            _ => bail!("unsupported ZIP codec"),
        }
    }
    fn splice(
        &mut self,
        buf: &[u8],
        first: usize,
        end: usize,
        changes: &Edits,
        w: &mut impl Write,
    ) -> Result<()> {
        let base = self.offsets[first];
        let mut cursor = 0;
        ensure!(buf.len() == self.offsets[end] - base, "invalid ZIP range");
        for (&i, val) in changes.range(first..end) {
            let start = self.offsets[i] - base;
            let stop = self.offsets[i + 1] - base;
            let local = &buf[start..stop];
            let (h, desc, old) = self.header(local, i)?;
            let mut head = local[..h].to_vec();
            let pos = self.positions[i];
            head[8..10].copy_from_slice(&val.method.to_le_bytes());
            self.raw[pos + 10..pos + 12].copy_from_slice(&val.method.to_le_bytes());
            let mut info = [0; 12];
            put(&mut info, 0, val.crc as usize)?;
            put(&mut info, 4, val.encoded.len())?;
            put(&mut info, 8, val.size as usize)?;
            self.raw[pos + 16..pos + 28].copy_from_slice(&info);
            if !desc {
                head[14..26].copy_from_slice(&info)
            }
            w.write_all(&buf[cursor..start])?;
            w.write_all(&head)?;
            w.write_all(&val.encoded)?;
            if desc {
                w.write_all(b"PK\x07\x08")?;
                w.write_all(&info)?
            }
            self.growth.insert(i, val.encoded.len() as i64 - old as i64);
            cursor = stop;
        }
        w.write_all(&buf[cursor..])?;
        Ok(())
    }
    fn finish(mut self) -> Result<Vec<u8>> {
        let mut delta = 0i64;
        for (i, &p) in self.positions.iter().enumerate() {
            put(
                &mut self.raw,
                p + 42,
                (self.offsets[i] as i64 + delta).try_into()?,
            )?;
            delta += self.growth.get(&i).copied().unwrap_or(0)
        }
        let e = self.raw.len() - 6;
        put(
            &mut self.raw,
            e,
            (*self.offsets.last().unwrap() as i64 + delta).try_into()?,
        )?;
        Ok(self.raw)
    }
    fn rewrite(mut self, buf: &[u8], dst: &Path, edits: Edits) -> Result<()> {
        let mut writer = std::io::BufWriter::new(fs::File::create(dst)?);
        self.splice(
            &buf[..*self.offsets.last().unwrap()],
            0,
            self.positions.len(),
            &edits,
            &mut writer,
        )?;
        writer.write_all(&self.finish()?)?;
        writer.flush()?;
        Ok(())
    }
    fn plan(&self, changes: Option<&Edits>) -> Result<Vec<[usize; 3]>> {
        let count = self.positions.len();
        ensure!((1..65535).contains(&count), "unsupported ZIP record count");
        const WIDTH: usize = 128;
        let mut blocks = (0..count)
            .step_by(WIDTH)
            .map(|start| {
                [
                    start,
                    (start + WIDTH).min(count),
                    usize::from(changes.is_none()),
                ]
            })
            .collect::<Vec<_>>();
        if let Some(changes) = changes {
            for &i in changes.keys() {
                ensure!(i < count, "invalid ZIP entry {i}");
                blocks[i / WIDTH][2] = 1;
            }
        }
        Ok(blocks)
    }
}
pub fn patch_jars(prev: &Path, work: &Path, out: &Path) -> Result<Vec<String>> {
    let delta = work.join("delta");
    let names = execute::files(&delta, ".class")?
        .iter()
        .map(|x| Ok(Path::new(x).strip_prefix(&delta)?.display().to_string()))
        .collect::<Result<Vec<_>>>()?;
    ensure!(!names.is_empty(), "no changed classes");
    for (src, dst) in [
        (prev.join("thin.jar"), work.join("stage/thin.jar")),
        (prev.join("out").join(out.file_name().unwrap()), out.into()),
    ] {
        let data = fs::read(src)?;
        let d = Directory::parse(&data, false)?;
        let mut edits = Edits::new();
        for n in &names {
            let i = d.id(n)?;
            edits.insert(
                i,
                Payload::make(&fs::read(delta.join(n))?, d.method(i)?, false)?,
            );
        }
        d.rewrite(&data, &dst, edits)?
    }
    Ok(names)
}
#[derive(Default)]
struct Stream {
    data: Vec<u8>,
    index: Vec<Meta>,
    crc: crc32fast::Hasher,
    size: u32,
}
impl Stream {
    fn push(&mut self, b: &[u8], meta: Meta) -> Result<()> {
        ensure!(b.len() == meta[1] as usize, "invalid block length");
        self.data.extend_from_slice(b);
        self.index.push(meta);
        self.crc.combine(&crc32fast::Hasher::new_with_initial_len(
            meta[2],
            meta[0] as u64,
        ));
        self.size = self.size.checked_add(meta[0]).context("ZIP64")?;
        Ok(())
    }
    fn finish(mut self, tail: &[u8]) -> Result<(Payload, J)> {
        let (b, meta) = block(tail, true)?;
        self.push(&b, meta)?;
        Ok((
            Payload {
                encoded: self.data,
                method: 8,
                size: self.size,
                crc: self.crc.finalize(),
            },
            json!(self.index),
        ))
    }
}
fn block(raw: &[u8], last: bool) -> Result<(Vec<u8>, Meta)> {
    let b = deflate(raw, 6, last)?;
    let meta = [
        raw.len().try_into()?,
        b.len().try_into()?,
        crc32fast::hash(raw),
    ];
    Ok((b, meta))
}
pub fn seed(package: &Path) -> Result<J> {
    let src = fs::read(package)?;
    let outer = Directory::parse(&src, false)?;
    let id = outer.id(SERVER)?;
    ensure!(
        id == 0 && outer.id(KEY)? + 1 == outer.positions.len(),
        "unsupported package layout"
    );
    let raw = outer.extract(&src, SERVER)?;
    let d = Directory::parse(&raw, false)?;
    let groups = d.plan(None)?;
    let mut stream = Stream::default();
    let compress = |[i, j, _]: [usize; 3]| block(&raw[d.offsets[i]..d.offsets[j]], false);
    std::thread::scope(|scope| -> Result<()> {
        for chunk in groups.chunks(3) {
            let handles: Vec<_> = chunk
                .iter()
                .map(|&g| scope.spawn(move || compress(g)))
                .collect();
            for h in handles {
                let (data, meta) = h.join().unwrap()?;
                stream.push(&data, meta)?
            }
        }
        Ok(())
    })?;
    let (payload, index) = stream.finish(&d.raw)?;
    let tmp = package.with_extension("segmented");
    outer.rewrite(&src, &tmp, Edits::from([(id, payload)]))?;
    fs::rename(tmp, package)?;
    eprintln!("package: indexed {} server blocks", groups.len());
    Ok(index)
}
pub fn patch_package(dest: &Path, a: &J) -> Result<J> {
    let opts = &a["package"];
    let inputs = &a["inputs"];
    let prev = fs::read(s(&opts["previous"]))?;
    let outer = Directory::parse(&prev, false)?;
    let id = outer.id(SERVER)?;
    let key = outer.id(KEY)?;
    let stream = outer.encoded(&prev, id)?;
    let index: Vec<Meta> = serde_json::from_value(opts["blocks"].clone())?;
    let &tail = index.last().context("missing ZIP index")?;
    ensure!(
        outer.method(id)? == 8
            && stream.len() == index.iter().map(|x| x[1] as usize).sum::<usize>()
            && u32at(&outer.raw, outer.positions[id] + 24)?
                == index.iter().map(|x| x[0] as usize).sum::<usize>(),
        "incompatible block index"
    );
    let bytes = inflate(&stream[stream.len() - tail[1] as usize..], tail, true)?;
    let mut d = Directory::parse(&bytes, true)?;
    let mut edits = Edits::new();
    {
        let jar = fs::read(execute::one(&inputs["server_jar"])?)?;
        let new = Directory::parse(&jar, false)?;
        for n in strings(&opts["members"]) {
            ensure!(n.ends_with(".class"), "expected class change");
            let i = d.id(&n)?;
            ensure!(d.method(i)? == 0, "expected stored class");
            edits.insert(i, Payload::make(&new.extract(&jar, &n)?, 0, false)?);
        }
    }
    ensure!(!edits.is_empty(), "empty class delta");
    let groups = d.plan(Some(&edits))?;
    ensure!(groups.len() + 1 == index.len(), "different block layout");
    let mut offset = 0;
    let mut changed = 0;
    let mut updated = Stream::default();
    for (&[first, end, dirty], meta) in groups.iter().zip(index) {
        ensure!(
            d.offsets[end] - d.offsets[first] == meta[0] as usize,
            "wrong block offset"
        );
        let b = &stream[offset..offset + meta[1] as usize];
        offset += b.len();
        if dirty == 0 {
            updated.push(b, meta)?;
            continue;
        }
        let raw = inflate(b, meta, false)?;
        let mut out = vec![];
        d.splice(&raw, first, end, &edits, &mut out)?;
        let (encoded, meta) = block(&out, false)?;
        updated.push(&encoded, meta)?;
        changed += 1;
    }
    ensure!(d.growth.keys().eq(edits.keys()), "missing class updates");
    let (payload, blocks) = updated.finish(&d.finish()?)?;
    let install = Payload::make(
        &fs::read(execute::one(&inputs["install_base_key"])?)?,
        8,
        true,
    )?;
    outer.rewrite(&prev, dest, Edits::from([(id, payload), (key, install)]))?;
    eprintln!(
        "package: recompressed {changed}/{} server blocks + directory",
        groups.len()
    );
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;
    // Generate independent ZIP32 local and directory records without a host interpreter.
    fn zip(files: &[(&str, &[u8], u16)]) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        let mut directory = Vec::new();
        for &(name, raw, method) in files {
            let encoded = if method == 8 {
                deflate(raw, 6, true)?
            } else {
                raw.to_vec()
            };
            let mut fields = Vec::new();
            for n in [20u16, 0, method, 0, 33] {
                fields.extend(n.to_le_bytes());
            }
            for n in [
                crc32fast::hash(raw),
                encoded.len() as u32,
                raw.len() as u32,
                name.len() as u32,
            ] {
                fields.extend(n.to_le_bytes());
            }
            directory.extend(b"PK\x01\x02\x14\x03");
            directory.extend(&fields);
            directory.extend([0; 6]);
            directory.extend((0o600u32 << 16).to_le_bytes());
            directory.extend((data.len() as u32).to_le_bytes());
            directory.extend(name.as_bytes());
            data.extend(b"PK\x03\x04");
            data.extend(fields);
            data.extend(name.as_bytes());
            data.extend(encoded);
        }
        let start = data.len();
        data.extend(&directory);
        data.extend(b"PK\x05\x06\0\0\0\0");
        for _ in 0..2 {
            data.extend((files.len() as u16).to_le_bytes());
        }
        data.extend((directory.len() as u32).to_le_bytes());
        data.extend((start as u32).to_le_bytes());
        data.extend([0; 2]);
        Ok(data)
    }

    fn fixtures(dir: &Path) -> Result<()> {
        let mut classes = (0..390)
            .map(|i| (format!("p/C{i:03}.class"), b"abcde".repeat(100 + i)))
            .collect::<Vec<_>>();
        let jar = |files: &[(String, Vec<u8>)], method| {
            zip(&files
                .iter()
                .map(|(n, b)| (n.as_str(), b.as_slice(), method))
                .collect::<Vec<_>>())
        };
        let package = |files: &[(String, Vec<u8>)], key: &[u8]| {
            zip(&[
                (SERVER, &jar(files, 0)?, 8),
                ("embedded_tools/data", b"unchanged", 0),
                (KEY, key, 0),
            ])
        };
        fs::write(
            dir.join("base.zip"),
            package(&classes, b"0123456789abcdef0123456789abcdef")?,
        )?;
        for (i, edits) in [
            vec![
                (0, b"first".to_vec()),
                (127, b"boundary".to_vec()),
                (389, b"last".repeat(4096)),
            ],
            vec![(128, b"next".repeat(512)), (129, b"new".to_vec())],
            vec![(256, b"smaller".to_vec())],
        ]
        .into_iter()
        .enumerate()
        {
            let mut names = vec![];
            for (id, value) in edits {
                classes[id].1 = value;
                names.push(classes[id].0.clone());
            }
            fs::write(dir.join(format!("names{i}")), names.join("\n"))?;
            fs::write(dir.join(format!("jar{i}")), jar(&classes, 8)?)?;
            fs::write(
                dir.join(format!("expected{i}")),
                package(&classes, &(0..32).collect::<Vec<_>>())?,
            )?;
        }
        Ok(())
    }
    #[test]
    fn repeated_updates_across_boundaries() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let dir = folder.path();
        fixtures(dir)?;
        let base = dir.join("base.zip");
        let actual = dir.join("patched.zip");
        let key = dir.join("key");
        fs::write(&key, (0..32u8).collect::<Vec<_>>())?;
        let mut blocks = seed(&base)?;
        assert_eq!(list(&blocks).len(), 5);
        for i in 0..3 {
            let jar = dir.join(format!("jar{i}"));
            let expected = dir.join(format!("expected{i}"));
            let names = fs::read_to_string(dir.join(format!("names{i}")))?;
            let mut action = json!({
                "package":{"previous":base, "members":names.lines().collect::<Vec<_>>(), "blocks": blocks},
                "inputs":{"server_jar":[jar], "install_base_key":[key]}
            });
            if i == 0 {
                let mut bad = action.clone();
                bad["package"]["blocks"][0][2] = 123.into();
                assert!(patch_package(&actual, &bad).is_err());
                action["package"]["blocks"].as_array_mut().unwrap().pop();
                assert!(patch_package(&actual, &action).is_err());
                action["package"]["blocks"] = blocks;
            }
            blocks = patch_package(&actual, &action)?;
            assert_eq!(blocks, seed(&expected)?);
            assert_eq!(fs::read(&actual)?, fs::read(&expected)?);
            fs::rename(&actual, &base)?;
        }
        let data = fs::read(base)?;
        let d = Directory::parse(&data, false)?;
        assert!(d.id("absent").is_err());
        assert!(Directory::parse(b"truncated", false).is_err());
        assert_eq!(d.extract(&data, KEY)?, fs::read(key)?);
        Ok(())
    }
}
