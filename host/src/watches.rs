// Observe the same files, directories and missing paths as analysis and hashing.
// Like the file index, this assumes a trusted local filesystem with reliable ctime.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;

type Stamp = [u64; 8];
fn identity(m: &fs::Metadata) -> Stamp {
    [
        m.dev(),
        m.ino(),
        m.mode() as u64,
        m.size(),
        m.mtime() as u64,
        m.mtime_nsec() as u64,
        m.ctime() as u64,
        m.ctime_nsec() as u64,
    ]
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Observation {
    node: Stamp,
    target: Option<Stamp>,
}
fn observe(p: &Path, m: &fs::Metadata) -> Result<Observation> {
    let target = if m.is_symlink() {
        match p.metadata() {
            Ok(t) => Some(identity(&t)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        }
    } else {
        None
    };
    Ok(Observation {
        node: identity(m),
        target,
    })
}
fn stat(p: &Path) -> Result<Option<Observation>> {
    match p.symlink_metadata() {
        Ok(m) => Ok(Some(observe(p, &m)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct Watches(BTreeMap<PathBuf, Option<Observation>>);
impl Watches {
    pub fn path(&mut self, p: &Path) -> Result<()> {
        if !self.0.contains_key(p) {
            self.0.insert(p.to_owned(), stat(p)?);
        }
        Ok(())
    }
    pub fn node(&mut self, p: &Path, m: &fs::Metadata) -> Result<()> {
        let v = Some(observe(p, m)?);
        if self.0.get(p) != Some(&v) {
            self.0.insert(p.to_owned(), v);
        }
        Ok(())
    }
    pub fn valid(&self) -> bool {
        self.0
            .iter()
            .all(|(p, old)| stat(p).is_ok_and(|new| &new == old))
    }
    pub fn extend(&mut self, other: Self) {
        self.0.extend(other.0)
    }
}
