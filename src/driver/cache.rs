//! Small, optional executable cache for the host LLVM runner. Only published
//! binaries live here. A private hard link pins the exact file while we verify
//! its digest and execute it, even if another process evicts the cache entry.
use sha2::{Digest, Sha256};
use std::env;
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 64;
const MAX_BYTES: u64 = 128 * 1024 * 1024;

pub(super) struct Cache {
    dir: PathBuf,
    key: String,
    pub(super) source_digest: [u8; 32],
}

pub(super) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

fn file_id(hash: &mut Sha256, path: &Path) -> Option<()> {
    let path = fs::canonicalize(path).ok()?;
    let stat = fs::metadata(&path).ok()?;
    hash.update(path.as_os_str().as_encoded_bytes());
    for n in [
        stat.dev(),
        stat.ino(),
        stat.len(),
        stat.mtime() as u64,
        stat.mtime_nsec() as u64,
    ] {
        hash.update(n.to_le_bytes());
    }
    Some(())
}

fn fingerprint(sources: &[u8; 32]) -> Option<String> {
    let mut hash = Sha256::new();
    hash.update(b"heme-run-v2\0");
    hash.update(sources);
    // Include the actual compiler (including its embedded host runtime).
    hash.update(Sha256::digest(fs::read(env::current_exe().ok()?).ok()?));
    let path = env::var_os("PATH")?;
    let clang = env::split_paths(&path).map(|p| p.join("clang")).find(|p| {
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
    })?;
    file_id(&mut hash, &clang)?;
    for var in [
        "PATH",
        "DEVELOPER_DIR",
        "SDKROOT",
        "MACOSX_DEPLOYMENT_TARGET",
        "CPATH",
        "C_INCLUDE_PATH",
        "LIBRARY_PATH",
        "COMPILER_PATH",
        "LDFLAGS",
    ] {
        hash.update([0]);
        if let Some(value) = env::var_os(var) {
            hash.update(value.as_encoded_bytes());
        }
    }
    Some(hex(&hash.finalize()) + ".")
}

fn digest(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.mode() & 0o111 == 0 || meta.len() > MAX_BYTES {
        return None;
    }
    Some(hex(&Sha256::digest(fs::read(path).ok()?)))
}

impl Cache {
    pub(super) fn open(input: &Path) -> Option<Self> {
        let uid = rustix::process::geteuid().as_raw();
        let parent = env::temp_dir();
        let stat = fs::metadata(&parent).ok()?;
        if (stat.uid() != uid && stat.uid() != 0)
            || (stat.mode() & 0o022 != 0 && stat.mode() & 0o1000 == 0)
        {
            return None;
        }
        let dir = parent.join(format!("heme-run-{uid}"));
        match DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return None,
            _ => {}
        }
        let meta = fs::symlink_metadata(&dir).ok()?;
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
            return None;
        }
        let source_digest = heme::compiler::diagnostics::source_digest(input).ok()?;
        Some(Self {
            dir,
            source_digest,
            key: fingerprint(&source_digest)?,
        })
    }

    fn entries(&self) -> impl Iterator<Item = (PathBuf, String)> {
        fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let (key, binary) = name.split_once('.')?;
                if key.len() != 64
                    || binary.len() != 64
                    || !key
                        .bytes()
                        .chain(binary.bytes())
                        .all(|b| b.is_ascii_hexdigit())
                {
                    return None;
                }
                Some((entry.path(), name))
            })
    }

    pub(super) fn restore(&self, bin: &Path) -> bool {
        for (source, name) in self.entries() {
            let Some(expected) = name.strip_prefix(&self.key) else {
                continue;
            };
            if !source.symlink_metadata().is_ok_and(|m| m.is_file())
                || fs::hard_link(&source, bin).is_err()
            {
                continue;
            }
            if digest(bin).as_deref() == Some(expected) {
                return true;
            }
            let _ = fs::remove_file(bin);
            let _ = fs::remove_file(source);
        }
        false
    }

    pub(super) fn store(&self, bin: &Path) {
        let Some(binary) = digest(bin) else { return };
        let dest = self.dir.join(format!("{}{binary}", self.key));
        if fs::hard_link(bin, dest).is_err() {
            return;
        }
        let mut files: Vec<_> = self
            .entries()
            .filter_map(|(path, _)| {
                let meta = path.symlink_metadata().ok()?;
                meta.is_file()
                    .then_some((meta.modified().ok()?, meta.len(), path))
            })
            .collect();
        files.sort_unstable_by_key(|file| std::cmp::Reverse(file.0));
        let mut bytes = 0_u64;
        for (i, (_, size, path)) in files.into_iter().enumerate() {
            bytes = bytes.saturating_add(size);
            if i >= MAX_ENTRIES || bytes > MAX_BYTES {
                let _ = fs::remove_file(path);
            }
        }
    }
}
