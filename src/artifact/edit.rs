//! Source-verified edits of Heme's own direct-native output. The input is
//! immutable. A single no-replace directory rename publishes the new
//! executable, both manifests, the old bytes, and a deterministic receipt.
use super::{
    EmbeddedArtifactMetadata, EmbeddedFunctionMeta, get_opt_str, get_str, json_quote,
    observe_elf_bytes_with_sidecar, parse_embedded_metadata, parse_json_object,
    serialize_embedded_metadata, sha256_prefixed, sidecar_manifest_path,
};
use crate::compiler::{ModuleAst, canonical_module, load_module, typecheck};
use crate::native::compile_native_elf_with_metadata;
use rustix::fs::{self as rfs, Mode, OFlags, RenameFlags};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const SCHEMA: &str = "heme-artifact-edit-v1";
const RESULT: &str = "program";
const BACKUP: &str = "previous";
const RECEIPT: &str = "receipt.json";

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let fd =
        rfs::open(path, flags, Mode::empty()).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut file = File::from(fd);
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err(format!("expected a regular file at {}", path.display()));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(bytes)
}

fn checked_source(path: &Path) -> Result<ModuleAst, String> {
    let module = load_module(path).map_err(|e| e.to_string())?;
    typecheck(&module).map_err(|e| e.to_string())?;
    Ok(module)
}

struct Image {
    elf: Vec<u8>,
    manifest: Vec<u8>,
    meta: EmbeddedArtifactMetadata,
}

impl Image {
    fn checked(elf: Vec<u8>, manifest: Vec<u8>) -> Result<Self, String> {
        let obs = observe_elf_bytes_with_sidecar(&elf, Some(&manifest), None);
        if !obs.ok || obs.metadata.metadata_source.as_deref() != Some("sidecar_manifest") {
            let reasons = obs
                .diagnostics
                .iter()
                .map(|d| d.code.as_str())
                .collect::<Vec<_>>();
            return Err(format!(
                "expected a valid Heme ELF and sidecar ({})",
                reasons.join(", ")
            ));
        }
        let meta = parse_embedded_metadata(&manifest)?;
        if !meta.slotted
            || meta.backend != "direct-native"
            || meta.target != "linux-x86_64"
            || meta.provenance != "compiled"
            || meta.module_digest.is_none()
            || serialize_embedded_metadata(&meta) != manifest
        {
            return Err("expected a canonical, source-bound direct-native manifest".into());
        }
        Ok(Self {
            elf,
            manifest,
            meta,
        })
    }

    fn read(path: &Path) -> Result<Self, String> {
        Self::checked(read_file(path)?, read_file(&sidecar_manifest_path(path))?)
    }

    fn rebuild(module: &ModuleAst, label: Option<&str>) -> Result<Self, String> {
        let (elf, meta) =
            compile_native_elf_with_metadata(module, label).map_err(|e| e.to_string())?;
        Self::checked(elf, serialize_embedded_metadata(&meta))
    }

    fn verify(&self, module: &ModuleAst) -> Result<(), String> {
        // The recorded source path is a label only. Never open a path from
        // untrusted metadata. Resolve imports from the caller's source.
        let other = Self::rebuild(module, self.meta.source_path.as_deref())?;
        if self.elf != other.elf || self.manifest != other.manifest {
            return Err(
                "executable or manifest does not match a clean build of the supplied source".into(),
            );
        }
        Ok(())
    }

    fn range(&self, id: &str) -> Result<&EmbeddedFunctionMeta, String> {
        self.meta
            .functions
            .iter()
            .find(|f| f.range_id == id)
            .ok_or_else(|| format!("no live function range {id:?}"))
    }

    fn state(&self, range: &EmbeddedFunctionMeta) -> Result<String, String> {
        let offset = usize::try_from(range.file_offset).map_err(|e| e.to_string())?;
        let capacity = usize::try_from(range.capacity_bytes.ok_or("unslotted range")?)
            .map_err(|e| e.to_string())?;
        let end = offset.checked_add(capacity).ok_or("slot overflow")?;
        let slot = self.elf.get(offset..end).ok_or("slot outside executable")?;
        Ok(format!(
            "{{\"artifact_digest\":{},\"manifest_digest\":{},\"module_digest\":{},\"def_hash\":{},\"slot_digest\":{}}}",
            json_quote(&sha256_prefixed(&self.elf)),
            json_quote(&sha256_prefixed(&self.manifest)),
            json_quote(
                self.meta
                    .module_digest
                    .as_deref()
                    .ok_or("missing module digest")?
            ),
            json_quote(&range.def_hash),
            json_quote(&sha256_prefixed(slot)),
        ))
    }
}

/// Return the SHA-256 of an executable that exactly matches a clean build.
pub fn verify(elf: &Path, source: &Path) -> Result<String, String> {
    verify_with_loader(elf, source, checked_source)
}

/// Use the caller's checked import snapshot, including its package policy.
/// The input manifest cannot supply or redirect a path for the loader.
pub fn verify_with_loader(
    elf: &Path,
    source: &Path,
    load: impl FnOnce(&Path) -> Result<ModuleAst, String>,
) -> Result<String, String> {
    let image = Image::read(elf)?;
    image.verify(&load(source)?)?;
    Ok(sha256_prefixed(&image.elf))
}

fn validate_source_delta(mut base: ModuleAst, next: &ModuleAst, id: &str) -> Result<(), String> {
    let name = id.strip_prefix("fn:").ok_or("expected --range fn:<name>")?;
    let target = base
        .functions
        .iter_mut()
        .find(|f| f.name == name)
        .ok_or("unknown base function")?;
    let replacement = next
        .functions
        .iter()
        .find(|f| f.name == name)
        .ok_or("missing replacement function")?;
    // Replacing only this body must reproduce all canonical source, even for
    // declarations that optimizer passes would later remove or inline.
    target.body.clone_from(&replacement.body);
    if canonical_module(&base) != canonical_module(next) {
        return Err("the function signature, effects, or another declaration changed".into());
    }
    Ok(())
}

fn receipt(
    before: &Image,
    after: &Image,
    id: &str,
    parent: Option<&str>,
) -> Result<String, String> {
    let from = before.range(id)?;
    let to = after.range(id)?;
    if before.meta.envelope != after.meta.envelope
        || before.meta.abi != after.meta.abi
        || before.meta.functions.len() != after.meta.functions.len()
        || before.elf.len() != after.elf.len()
    {
        return Err("the proposed edit changes the executable layout".into());
    }
    for (a, b) in before.meta.functions.iter().zip(&after.meta.functions) {
        // Source spans can move when the text of one function changes.
        if a.range_id != b.range_id
            || a.file_offset != b.file_offset
            || a.capacity_bytes != b.capacity_bytes
            || a.used_bytes != b.used_bytes
            || a.vaddr != b.vaddr
            || a.effects != b.effects
            || a.param_count != b.param_count
            || a.return_type != b.return_type
            || (a.range_id != id && a.def_hash != b.def_hash)
        {
            return Err(format!(
                "non-local change or unequal length in {}",
                a.range_id
            ));
        }
    }
    let start = usize::try_from(from.file_offset).map_err(|e| e.to_string())?;
    let length = usize::try_from(from.used_bytes).map_err(|e| e.to_string())?;
    let end = start.checked_add(length).ok_or("function range overflow")?;
    // A clean rebuild is the oracle for every byte, including all branch
    // displacements, string data, headers and every 0xCC in the slot slack.
    let mut patched = before.elf.clone();
    let new_body = after
        .elf
        .get(start..end)
        .ok_or("function outside executable")?;
    patched
        .get_mut(start..end)
        .ok_or("function outside executable")?
        .copy_from_slice(new_body);
    if patched != after.elf {
        return Err("the rebuild changes bytes outside the requested function".into());
    }
    if patched == before.elf || from.def_hash == to.def_hash {
        return Err("expected a change to both the definition and its emitted code".into());
    }
    let action = if parent.is_some() {
        "rollback"
    } else {
        "apply"
    };
    Ok(format!(
        concat!(
            "{{\"schema\":{},\"action\":{},\"range_id\":{},\"target\":{},\"abi\":{},",
            "\"file_offset\":{},\"used_bytes\":{},\"capacity_bytes\":{},",
            "\"before\":{},\"after\":{},\"parent_receipt\":{}}}\n"
        ),
        json_quote(SCHEMA),
        json_quote(action),
        json_quote(id),
        json_quote(&before.meta.target),
        json_quote(&before.meta.abi),
        from.file_offset,
        from.used_bytes,
        from.capacity_bytes.ok_or("unslotted function")?,
        before.state(from)?,
        after.state(to)?,
        parent.map(json_quote).unwrap_or_else(|| "null".into()),
    ))
}

fn write_synced(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    let mut f = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(mode)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

fn publish(dir: &Path, before: &Image, after: &Image, receipt: &str) -> Result<String, String> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let parent = dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = loop {
        let sequence = SERIAL.fetch_add(1, Ordering::Relaxed);
        let stage = parent.join(format!(".heme-edit-{}-{sequence}", std::process::id()));
        match fs::DirBuilder::new().mode(0o700).create(&stage) {
            Ok(()) => break stage,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("cannot stage edit in {}: {e}", parent.display())),
        }
    };
    let commit = || -> std::io::Result<()> {
        for (name, image, mode) in [(BACKUP, before, 0o600), (RESULT, after, 0o700)] {
            let file = staging.join(name);
            write_synced(&file, &image.elf, mode)?;
            write_synced(&sidecar_manifest_path(&file), &image.manifest, 0o600)?;
        }
        write_synced(&staging.join(RECEIPT), receipt.as_bytes(), 0o600)?;
        File::open(&staging)?.sync_all()?;
        // NOREPLACE is atomic on both Linux and Darwin. A concurrent
        // publisher (even of an empty directory) keeps its own output.
        rfs::renameat_with(rfs::CWD, &staging, rfs::CWD, dir, RenameFlags::NOREPLACE)?;
        Ok(())
    };
    if let Err(e) = commit() {
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("cannot publish edit at {}: {e}", dir.display()));
    }
    let digest = sha256_prefixed(receipt.as_bytes());
    File::open(parent).and_then(|d| d.sync_all()).map_err(|e| {
        format!(
            "published {} with receipt {digest}, but parent sync failed: {e}",
            dir.display()
        )
    })?;
    Ok(digest)
}

/// Publish a new bundle for exactly one function. Returns the receipt digest
/// to retain separately when the bundle itself may later be untrusted.
pub fn apply(
    elf: &Path,
    base: &Path,
    source: &Path,
    range: &str,
    out: &Path,
) -> Result<String, String> {
    apply_with_loader(elf, base, source, range, out, checked_source)
}

/// Verify the original and replacement with the same source-loading policy.
/// Neither snapshot is read again during validation or publication.
pub fn apply_with_loader(
    elf: &Path,
    base: &Path,
    source: &Path,
    range: &str,
    out: &Path,
    load: impl Fn(&Path) -> Result<ModuleAst, String>,
) -> Result<String, String> {
    let before = Image::read(elf)?;
    let base = load(base)?;
    before.verify(&base)?;
    let next = load(source)?;
    validate_source_delta(base, &next, range)?;
    let after = Image::rebuild(&next, source.to_str())?;
    let text = receipt(&before, &after, range, None)?;
    publish(out, &before, &after, &text)
}

/// The caller supplies the digest returned by apply (or a prior rollback).
/// Reconstruct the entire receipt from the on-disk snapshots, then publish a
/// new transaction in the opposite direction. No source file is overwritten.
pub fn rollback(bundle: &Path, expected: &str, out: &Path) -> Result<String, String> {
    let saved = read_file(&bundle.join(RECEIPT))?;
    if sha256_prefixed(&saved) != expected {
        return Err("receipt digest mismatch".into());
    }
    let fields = parse_json_object(&saved)?;
    let id = get_str(&fields, "range_id")?;
    let parent = get_opt_str(&fields, "parent_receipt")?;
    let before = Image::read(&bundle.join(BACKUP))?;
    let after = Image::read(&bundle.join(RESULT))?;
    let rebuilt = receipt(&before, &after, &id, parent.as_deref())?;
    if rebuilt.as_bytes() != saved {
        return Err("receipt does not match the executable and manifest snapshots".into());
    }
    let inverse = receipt(&after, &before, &id, Some(expected))?;
    publish(out, &after, &before, &inverse)
}
