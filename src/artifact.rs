use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

pub mod edit;

pub const OBSERVE_SCHEMA: &str = "heme-artifact-observe-v1";
pub const EMBEDDED_META_SCHEMA: &str = "heme-artifact-meta-v1";
pub const METADATA_SECTION_NAME: &str = ".heme.artifact";
pub const SIDECAR_SUFFIX: &str = ".heme-artifact.json";

pub fn sidecar_manifest_path(elf_path: &Path) -> PathBuf {
    let mut name: OsString = elf_path.as_os_str().to_os_string();
    name.push(SIDECAR_SUFFIX);
    PathBuf::from(name)
}

const ELF_MAGIC: &[u8; 4] = b"\x7fELF";
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 0x3e;
const ELF64_EHDR_SIZE: usize = 64;
const ELF64_PHDR_SIZE: usize = 56;
const ELF64_SHDR_SIZE: usize = 64;

const PT_NULL: u32 = 0;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_NOTE: u32 = 4;
const PT_PHDR: u32 = 6;
const PT_TLS: u32 = 7;
const PT_GNU_EH_FRAME: u32 = 0x6474_e550;
const PT_GNU_STACK: u32 = 0x6474_e551;
const PT_GNU_RELRO: u32 = 0x6474_e552;

const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;

const SHF_ALLOC: u64 = 0x2;
const DIRECT_NATIVE_ENTRY_TRAMPOLINE_LEN: u64 = 43;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddedEnvelopeMeta {
    pub file_offset: u64,
    pub code_offset: u64,
    pub entry_offset: u64,
    pub entry_length: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddedFunctionMeta {
    pub range_id: String,
    pub name: String,
    pub file_offset: u64,
    pub vaddr: u64,
    pub image_relative_va: u64,
    pub used_bytes: u64,
    pub capacity_bytes: Option<u64>,
    pub def_hash: String,
    pub effects: Vec<String>,
    pub param_count: usize,
    pub return_type: String,
    pub source_start: usize,
    pub source_end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddedArtifactMetadata {
    pub schema: String,
    pub artifact_digest: Option<String>,
    pub target: String,
    pub backend: String,
    pub abi: String,
    pub provenance: String,
    pub profile_hint: String,
    pub source_path: Option<String>,
    pub module_digest: Option<String>,
    pub base_vaddr: u64,
    pub envelope: EmbeddedEnvelopeMeta,
    pub slotted: bool,
    pub functions: Vec<EmbeddedFunctionMeta>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub severity: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentInfo {
    pub index: usize,
    pub p_type: u32,
    pub type_name: String,
    pub p_flags: u32,
    pub permissions: String,
    pub p_offset: u64,
    pub p_vaddr: u64,
    pub p_paddr: u64,
    pub p_filesz: u64,
    pub p_memsz: u64,
    pub p_align: u64,
    pub digest: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutableTextRange {
    pub segment_index: usize,
    pub segment_file_offset: u64,
    pub segment_vaddr: u64,
    pub segment_size: u64,
    pub code_file_offset: u64,
    pub code_vaddr: u64,
    pub code_size: u64,
    pub digest: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrapPaddingStats {
    pub total_bytes: u64,
    pub int3_bytes: u64,
    pub trailing_int3_bytes: u64,
    pub int3_runs: u64,
    pub max_int3_run: u64,
    pub ud2_sequences: u64,
    pub trap_padded_slots_detected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceSpan {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangeCandidate {
    pub range_id: String,
    pub name: String,
    pub kind: String,
    pub boundary_source: String,
    pub file_offset: u64,
    pub vaddr: u64,
    pub image_relative_va: u64,
    pub used_bytes: u64,
    pub capacity_bytes: Option<u64>,
    pub slack_bytes: Option<u64>,
    pub slotted: bool,
    pub digest: String,
    pub provenance: String,
    pub profile: String,
    pub def_hash: Option<String>,
    pub effects: Vec<String>,
    pub param_count: Option<usize>,
    pub return_type: Option<String>,
    pub source_span: Option<SourceSpan>,
    pub trap_padding: TrapPaddingStats,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvelopeInfo {
    pub file_offset: u64,
    pub code_offset: u64,
    pub entry_offset: u64,
    pub entry_length: u64,
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceBackendMetadata {
    pub metadata_present: bool,
    pub metadata_source: Option<String>,
    pub embedded_schema: Option<String>,
    pub section_name: Option<String>,
    pub section_loaded: Option<bool>,
    pub target: Option<String>,
    pub backend: Option<String>,
    pub abi: Option<String>,
    pub source_path: Option<String>,
    pub module_digest: Option<String>,
    pub function_count: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryPointInfo {
    pub vaddr: u64,
    pub file_offset: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactObservation {
    pub schema: String,
    pub ok: bool,
    pub file_size: u64,
    pub artifact_digest: String,
    pub loaded_image_digest: Option<String>,
    pub provenance: String,
    pub profile: String,
    pub entry_point: Option<EntryPointInfo>,
    pub base_vaddr: Option<u64>,
    pub envelope: Option<EnvelopeInfo>,
    pub segments: Vec<SegmentInfo>,
    pub executable_ranges: Vec<ExecutableTextRange>,
    pub range_candidates: Vec<RangeCandidate>,
    pub trap_padding: TrapPaddingStats,
    pub metadata: SourceBackendMetadata,
    pub diagnostics: Vec<Diagnostic>,
    pub limitations: Vec<String>,
}

pub fn sha256_prefixed(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(7 + 64);
    out.push_str("sha256:");
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn json_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn serialize_embedded_metadata(meta: &EmbeddedArtifactMetadata) -> Vec<u8> {
    let mut s = String::new();
    s.push('{');
    s.push_str(&format!("\"schema\":{},", json_quote(&meta.schema)));
    match &meta.artifact_digest {
        Some(d) => s.push_str(&format!("\"artifact_digest\":{},", json_quote(d))),
        None => s.push_str("\"artifact_digest\":null,"),
    }
    s.push_str(&format!("\"target\":{},", json_quote(&meta.target)));
    s.push_str(&format!("\"backend\":{},", json_quote(&meta.backend)));
    s.push_str(&format!("\"abi\":{},", json_quote(&meta.abi)));
    s.push_str(&format!("\"provenance\":{},", json_quote(&meta.provenance)));
    s.push_str(&format!("\"profile_hint\":{},", json_quote(&meta.profile_hint)));
    if let Some(digest) = &meta.module_digest {
        s.push_str(&format!("\"module_digest\":{},", json_quote(digest)));
    }
    match &meta.source_path {
        Some(p) => s.push_str(&format!("\"source_path\":{},", json_quote(p))),
        None => s.push_str("\"source_path\":null,"),
    }
    s.push_str(&format!("\"base_vaddr\":{},", meta.base_vaddr));
    s.push_str(&format!(
        "\"envelope\":{{\"file_offset\":{},\"code_offset\":{},\"entry_offset\":{},\"entry_length\":{}}},",
        meta.envelope.file_offset,
        meta.envelope.code_offset,
        meta.envelope.entry_offset,
        meta.envelope.entry_length
    ));
    s.push_str(&format!("\"slotted\":{},", meta.slotted));
    s.push_str("\"functions\":[");
    for (i, f) in meta.functions.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push('{');
        s.push_str(&format!("\"range_id\":{},", json_quote(&f.range_id)));
        s.push_str(&format!("\"name\":{},", json_quote(&f.name)));
        s.push_str(&format!("\"file_offset\":{},", f.file_offset));
        s.push_str(&format!("\"vaddr\":{},", f.vaddr));
        s.push_str(&format!("\"image_relative_va\":{},", f.image_relative_va));
        s.push_str(&format!("\"used_bytes\":{},", f.used_bytes));
        match f.capacity_bytes {
            Some(cap) => s.push_str(&format!("\"capacity_bytes\":{cap},")),
            None => s.push_str("\"capacity_bytes\":null,"),
        }
        s.push_str(&format!("\"def_hash\":{},", json_quote(&f.def_hash)));
        s.push_str("\"effects\":[");
        for (ei, eff) in f.effects.iter().enumerate() {
            if ei > 0 {
                s.push(',');
            }
            s.push_str(&json_quote(eff));
        }
        s.push_str("],");
        s.push_str(&format!("\"param_count\":{},", f.param_count));
        s.push_str(&format!("\"return_type\":{},", json_quote(&f.return_type)));
        s.push_str(&format!("\"source_start\":{},", f.source_start));
        s.push_str(&format!("\"source_end\":{}", f.source_end));
        s.push('}');
    }
    s.push_str("]}");
    s.into_bytes()
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes(slice.try_into().ok()?))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes(slice.try_into().ok()?))
}

fn read_u64_le(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    Some(u64::from_le_bytes(slice.try_into().ok()?))
}

fn phdr_type_name(p_type: u32) -> String {
    match p_type {
        PT_NULL => "PT_NULL".into(),
        PT_LOAD => "PT_LOAD".into(),
        PT_DYNAMIC => "PT_DYNAMIC".into(),
        PT_INTERP => "PT_INTERP".into(),
        PT_NOTE => "PT_NOTE".into(),
        PT_PHDR => "PT_PHDR".into(),
        PT_TLS => "PT_TLS".into(),
        PT_GNU_EH_FRAME => "PT_GNU_EH_FRAME".into(),
        PT_GNU_STACK => "PT_GNU_STACK".into(),
        PT_GNU_RELRO => "PT_GNU_RELRO".into(),
        other => format!("PT_UNKNOWN(0x{other:x})"),
    }
}

fn format_permissions(p_flags: u32) -> String {
    let r = if (p_flags & PF_R) != 0 { 'R' } else { '-' };
    let w = if (p_flags & PF_W) != 0 { 'W' } else { '-' };
    let x = if (p_flags & PF_X) != 0 { 'X' } else { '-' };
    format!("{r}{w}{x}")
}

fn diag_error(code: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        code: code.to_string(),
        severity: "error".to_string(),
        message: message.into(),
    }
}

pub fn compute_trap_padding(bytes: &[u8], slotted: bool) -> TrapPaddingStats {
    let total_bytes = bytes.len() as u64;
    let mut int3_bytes = 0u64;
    let mut int3_runs = 0u64;
    let mut max_int3_run = 0u64;
    let mut current_run = 0u64;

    for &b in bytes {
        if b == 0xcc {
            int3_bytes += 1;
            current_run += 1;
            if current_run > max_int3_run {
                max_int3_run = current_run;
            }
        } else {
            if current_run >= 2 {
                int3_runs += 1;
            }
            current_run = 0;
        }
    }
    if current_run >= 2 {
        int3_runs += 1;
    }

    let trailing_int3_bytes = bytes.iter().rev().take_while(|&&b| b == 0xcc).count() as u64;
    let ud2_sequences = bytes.windows(2).filter(|w| *w == [0x0f, 0x0b]).count() as u64;
    let trap_padded_slots_detected = (slotted && trailing_int3_bytes > 0) || max_int3_run >= 8;

    TrapPaddingStats {
        total_bytes,
        int3_bytes,
        trailing_int3_bytes,
        int3_runs,
        max_int3_run,
        ud2_sequences,
        trap_padded_slots_detected,
    }
}

pub fn canonical_slot_capacity(used_bytes: u64) -> Option<u64> {
    let minimum_end = used_bytes.checked_add(8)?;
    let aligned = minimum_end.checked_add(15)? & !15u64;
    Some(std::cmp::max(16, aligned))
}

fn compute_slotted_trap_padding(slot_bytes: &[u8], used_bytes: u64) -> TrapPaddingStats {
    let used_len = (used_bytes as usize).min(slot_bytes.len());
    let slack = &slot_bytes[used_len..];
    let mut stats = compute_trap_padding(slack, true);
    stats.total_bytes = slot_bytes.len() as u64;
    stats.ud2_sequences = slot_bytes.windows(2).filter(|w| *w == [0x0f, 0x0b]).count() as u64;
    stats
}

pub fn observe_elf_file(path: &Path, range_filter: Option<&str>) -> std::io::Result<ArtifactObservation> {
    let bytes = fs::read(path)?;
    let sidecar_path = sidecar_manifest_path(path);
    let sidecar_bytes = if sidecar_path.is_file() {
        Some(fs::read(&sidecar_path)?)
    } else {
        None
    };
    Ok(observe_elf_bytes_with_sidecar(&bytes, sidecar_bytes.as_deref(), range_filter))
}

pub fn observe_elf_bytes(bytes: &[u8], range_filter: Option<&str>) -> ArtifactObservation {
    observe_elf_bytes_with_sidecar(bytes, None, range_filter)
}

pub fn observe_elf_bytes_with_sidecar(
    bytes: &[u8],
    sidecar_bytes: Option<&[u8]>,
    range_filter: Option<&str>,
) -> ArtifactObservation {
    let artifact_digest = sha256_prefixed(bytes);
    let file_size = bytes.len() as u64;
    let mut diagnostics = Vec::new();
    let mut limitations = vec![
        "structural observation only, without instruction decoding or proof that source produced the executable".to_string(),
    ];

    let empty_meta = SourceBackendMetadata {
        metadata_present: false,
        metadata_source: None,
        embedded_schema: None,
        section_name: None,
        section_loaded: None,
        target: None,
        backend: None,
        abi: None,
        source_path: None,
        module_digest: None,
        function_count: None,
    };

    if bytes.len() < ELF64_EHDR_SIZE {
        diagnostics.push(diag_error(
            "elf-truncated",
            format!("file is {} bytes, smaller than 64-byte ELF64 header", bytes.len()),
        ));
        return ArtifactObservation {
            schema: OBSERVE_SCHEMA.to_string(),
            ok: false,
            file_size,
            artifact_digest,
            loaded_image_digest: None,
            provenance: "unknown".to_string(),
            profile: "unknown".to_string(),
            entry_point: None,
            base_vaddr: None,
            envelope: None,
            segments: Vec::new(),
            executable_ranges: Vec::new(),
            range_candidates: Vec::new(),
            trap_padding: TrapPaddingStats::default(),
            metadata: empty_meta,
            diagnostics,
            limitations,
        };
    }

    if &bytes[0..4] != ELF_MAGIC {
        diagnostics.push(diag_error(
            "invalid-elf-magic",
            "missing ELF magic header \\x7fELF",
        ));
        return ArtifactObservation {
            schema: OBSERVE_SCHEMA.to_string(),
            ok: false,
            file_size,
            artifact_digest,
            loaded_image_digest: None,
            provenance: "unknown".to_string(),
            profile: "unknown".to_string(),
            entry_point: None,
            base_vaddr: None,
            envelope: None,
            segments: Vec::new(),
            executable_ranges: Vec::new(),
            range_candidates: Vec::new(),
            trap_padding: TrapPaddingStats::default(),
            metadata: empty_meta,
            diagnostics,
            limitations,
        };
    }

    let ei_class = bytes[4];
    let ei_data = bytes[5];
    if ei_class != ELFCLASS64 {
        diagnostics.push(diag_error(
            "unsupported-elf-class",
            format!("expected ELF64 (class 2), found class {ei_class}"),
        ));
    }
    if ei_data != ELFDATA2LSB {
        diagnostics.push(diag_error(
            "unsupported-elf-endianness",
            format!("expected little-endian ELF (data 1), found data {ei_data}"),
        ));
    }

    let e_type = read_u16_le(bytes, 16).unwrap_or(0);
    let e_machine = read_u16_le(bytes, 18).unwrap_or(0);
    let e_entry = read_u64_le(bytes, 24).unwrap_or(0);
    let e_phoff = read_u64_le(bytes, 32).unwrap_or(0);
    let e_shoff = read_u64_le(bytes, 40).unwrap_or(0);
    let e_phentsize = read_u16_le(bytes, 54).unwrap_or(0);
    let e_phnum = read_u16_le(bytes, 56).unwrap_or(0);
    let e_shentsize = read_u16_le(bytes, 58).unwrap_or(0);
    let e_shnum = read_u16_le(bytes, 60).unwrap_or(0);
    let e_shstrndx = read_u16_le(bytes, 62).unwrap_or(0);

    if e_type == ET_DYN {
        diagnostics.push(diag_error(
            "dynamic-elf-type",
            "ELF type is ET_DYN (shared object / PIE); static ET_EXEC is required",
        ));
    } else if e_type != ET_EXEC {
        diagnostics.push(diag_error(
            "unsupported-elf-type",
            format!("expected static executable ET_EXEC (2), found e_type={e_type}"),
        ));
    }

    if e_machine != EM_X86_64 {
        diagnostics.push(diag_error(
            "unsupported-elf-machine",
            format!("expected x86-64 (0x3e), found e_machine=0x{e_machine:x}"),
        ));
    }

    if ei_class != ELFCLASS64 || ei_data != ELFDATA2LSB {
        return ArtifactObservation {
            schema: OBSERVE_SCHEMA.to_string(),
            ok: false,
            file_size,
            artifact_digest,
            loaded_image_digest: None,
            provenance: "unknown".to_string(),
            profile: "unknown".to_string(),
            entry_point: None,
            base_vaddr: None,
            envelope: None,
            segments: Vec::new(),
            executable_ranges: Vec::new(),
            range_candidates: Vec::new(),
            trap_padding: TrapPaddingStats::default(),
            metadata: empty_meta,
            diagnostics,
            limitations,
        };
    }

    let mut segments = Vec::new();
    let phdr_table_end = (e_phnum as u64)
        .checked_mul(e_phentsize as u64)
        .and_then(|sz| e_phoff.checked_add(sz));

    if e_phnum == 0 || e_phentsize as usize != ELF64_PHDR_SIZE || phdr_table_end.map_or(true, |end| end > file_size) {
        diagnostics.push(diag_error(
            "invalid-phdr-table",
            format!(
                "invalid program header table (e_phoff={e_phoff}, e_phentsize={e_phentsize}, e_phnum={e_phnum}, file_size={file_size})"
            ),
        ));
    } else {
        for idx in 0..e_phnum as usize {
            let off = e_phoff as usize + idx * ELF64_PHDR_SIZE;
            let p_type = read_u32_le(bytes, off).unwrap();
            let p_flags = read_u32_le(bytes, off + 4).unwrap();
            let p_offset = read_u64_le(bytes, off + 8).unwrap();
            let p_vaddr = read_u64_le(bytes, off + 16).unwrap();
            let p_paddr = read_u64_le(bytes, off + 24).unwrap();
            let p_filesz = read_u64_le(bytes, off + 32).unwrap();
            let p_memsz = read_u64_le(bytes, off + 40).unwrap();
            let p_align = read_u64_le(bytes, off + 48).unwrap();

            let digest = if p_filesz > 0 {
                match p_offset.checked_add(p_filesz) {
                    Some(end) if end <= file_size => {
                        Some(sha256_prefixed(&bytes[p_offset as usize..end as usize]))
                    }
                    _ => None,
                }
            } else {
                None
            };

            segments.push(SegmentInfo {
                index: idx,
                p_type,
                type_name: phdr_type_name(p_type),
                p_flags,
                permissions: format_permissions(p_flags),
                p_offset,
                p_vaddr,
                p_paddr,
                p_filesz,
                p_memsz,
                p_align,
                digest,
            });
        }
    }

    // Validate segments: dynamic, W^X, PT_GNU_STACK, PT_LOAD bounds/alignment/overlap.
    let mut has_gnu_stack = false;
    let mut load_page_ranges: Vec<(usize, u64, u64)> = Vec::new();
    let mut loaded_hasher = Sha256::new();
    let mut has_valid_load = false;

    for seg in &segments {
        match seg.p_type {
            PT_INTERP => {
                diagnostics.push(diag_error(
                    "dynamic-interp-present",
                    format!("segment {} is PT_INTERP; dynamic linking is forbidden", seg.index),
                ));
            }
            PT_DYNAMIC => {
                diagnostics.push(diag_error(
                    "dynamic-segment-present",
                    format!("segment {} is PT_DYNAMIC; dynamic linking is forbidden", seg.index),
                ));
            }
            PT_GNU_STACK => {
                has_gnu_stack = true;
                if (seg.p_flags & PF_X) != 0 {
                    diagnostics.push(diag_error(
                        "wx-violation",
                        format!("segment {} (PT_GNU_STACK) sets PF_X (executable stack forbidden)", seg.index),
                    ));
                }
            }
            _ => {}
        }

        if (seg.p_flags & (PF_W | PF_X)) == (PF_W | PF_X) {
            diagnostics.push(diag_error(
                "wx-violation",
                format!(
                    "segment {} ({}) violates W^X with flags {}",
                    seg.index, seg.type_name, seg.permissions
                ),
            ));
        }

        if seg.p_type == PT_LOAD {
            let mut seg_valid = true;
            if seg.p_filesz > seg.p_memsz {
                diagnostics.push(diag_error(
                    "invalid-load-sizes",
                    format!(
                        "PT_LOAD segment {} has p_filesz ({}) > p_memsz ({})",
                        seg.index, seg.p_filesz, seg.p_memsz
                    ),
                ));
                seg_valid = false;
            }
            if seg.p_filesz > 0 {
                match seg.p_offset.checked_add(seg.p_filesz) {
                    Some(end) if end <= file_size => {}
                    _ => {
                        diagnostics.push(diag_error(
                            "segment-out-of-bounds",
                            format!(
                                "PT_LOAD segment {} file span [{}..+{}) exceeds file size {}",
                                seg.index, seg.p_offset, seg.p_filesz, file_size
                            ),
                        ));
                        seg_valid = false;
                    }
                }
            }
            if (seg.p_offset & 0xfff) != (seg.p_vaddr & 0xfff) {
                diagnostics.push(diag_error(
                    "segment-misaligned",
                    format!(
                        "PT_LOAD segment {} has p_offset % 0x1000 != p_vaddr % 0x1000",
                        seg.index
                    ),
                ));
            } else if seg.p_align > 0x1000 && seg.p_align.is_power_of_two() {
                if seg.p_offset % seg.p_align != seg.p_vaddr % seg.p_align {
                    diagnostics.push(diag_error(
                        "segment-misaligned",
                        format!(
                            "PT_LOAD segment {} has p_offset % p_align != p_vaddr % p_align",
                            seg.index
                        ),
                    ));
                }
            }

            if seg.p_memsz > 0 {
                let page_start = seg.p_vaddr & !0xfffu64;
                match seg
                    .p_vaddr
                    .checked_add(seg.p_memsz)
                    .and_then(|end| end.checked_add(0xfff))
                {
                    Some(rounded_end) => {
                        let page_end = rounded_end & !0xfffu64;
                        load_page_ranges.push((seg.index, page_start, page_end));
                    }
                    None => {
                        diagnostics.push(diag_error(
                            "segment-vaddr-overflow",
                            format!(
                                "PT_LOAD segment {} virtual range [0x{:x}..+{}) overflows u64",
                                seg.index, seg.p_vaddr, seg.p_memsz
                            ),
                        ));
                        seg_valid = false;
                    }
                }
            }

            if seg_valid {
                has_valid_load = true;
                loaded_hasher.update(seg.p_vaddr.to_le_bytes());
                loaded_hasher.update(seg.p_flags.to_le_bytes());
                loaded_hasher.update(seg.p_filesz.to_le_bytes());
                loaded_hasher.update(seg.p_memsz.to_le_bytes());
                if seg.p_filesz > 0 {
                    let s = seg.p_offset as usize;
                    let e = (seg.p_offset + seg.p_filesz) as usize;
                    loaded_hasher.update(&bytes[s..e]);
                }
            }
        }
    }

    if !segments.is_empty() && !has_gnu_stack {
        diagnostics.push(diag_error(
            "missing-gnu-stack",
            "missing PT_GNU_STACK program header (non-executable stack declaration required)",
        ));
    }

    load_page_ranges.sort_by_key(|&(_, start, _)| start);
    for pair in load_page_ranges.windows(2) {
        let (idx_a, _start_a, end_a) = pair[0];
        let (idx_b, start_b, _end_b) = pair[1];
        if start_b < end_a {
            diagnostics.push(diag_error(
                "overlapping-load-segments",
                format!(
                    "PT_LOAD segments {} and {} overlap virtual memory pages",
                    idx_a, idx_b
                ),
            ));
        }
    }

    let loaded_image_digest = if has_valid_load {
        let digest = loaded_hasher.finalize();
        let mut out = String::with_capacity(7 + 64);
        out.push_str("sha256:");
        for b in digest {
            out.push_str(&format!("{b:02x}"));
        }
        Some(out)
    } else {
        None
    };

    // Identify executable text ranges and resolve entry point.
    let mut executable_ranges = Vec::new();
    let mut entry_file_offset: Option<u64> = None;
    let mut base_vaddr: Option<u64> = None;

    for seg in &segments {
        if seg.p_type == PT_LOAD && (seg.p_flags & PF_X) != 0 {
            if base_vaddr.is_none() {
                base_vaddr = Some(seg.p_vaddr);
            }
            if seg.p_filesz > 0 {
                if let Some(seg_end) = seg.p_offset.checked_add(seg.p_filesz) {
                    if seg_end <= file_size {
                        let entry_in_seg = e_entry >= seg.p_vaddr
                            && seg.p_vaddr.checked_add(seg.p_filesz).map_or(false, |ve| e_entry < ve);
                        let (code_file_offset, code_vaddr, code_size) = if entry_in_seg {
                            let rel = e_entry - seg.p_vaddr;
                            let off = seg.p_offset + rel;
                            entry_file_offset = Some(off);
                            (off, e_entry, seg.p_filesz - rel)
                        } else {
                            (seg.p_offset, seg.p_vaddr, seg.p_filesz)
                        };
                        let code_slice = &bytes[code_file_offset as usize..(code_file_offset + code_size) as usize];
                        executable_ranges.push(ExecutableTextRange {
                            segment_index: seg.index,
                            segment_file_offset: seg.p_offset,
                            segment_vaddr: seg.p_vaddr,
                            segment_size: seg.p_filesz,
                            code_file_offset,
                            code_vaddr,
                            code_size,
                            digest: sha256_prefixed(code_slice),
                        });
                    }
                }
            }
        }
    }

    if !segments.is_empty() && executable_ranges.is_empty() {
        diagnostics.push(diag_error(
            "missing-executable-segment",
            "no valid executable PT_LOAD (PF_X) segment found",
        ));
    } else if !executable_ranges.is_empty() && entry_file_offset.is_none() {
        diagnostics.push(diag_error(
            "entry-not-executable",
            format!("entry point 0x{e_entry:x} does not fall within an executable PT_LOAD segment"),
        ));
    }

    let entry_point = Some(EntryPointInfo {
        vaddr: e_entry,
        file_offset: entry_file_offset,
    });

    // Compute overall trap-padding statistics across executable code spans.
    let mut combined_code = Vec::new();
    for er in &executable_ranges {
        let s = er.code_file_offset as usize;
        let e = (er.code_file_offset + er.code_size) as usize;
        combined_code.extend_from_slice(&bytes[s..e]);
    }
    let mut overall_trap_padding = compute_trap_padding(&combined_code, false);

    // Attempt to read embedded non-loaded .heme.artifact metadata section.
    let mut metadata = empty_meta;
    let mut parsed_embedded: Option<EmbeddedArtifactMetadata> = None;

    if e_shnum > 0 {
        let sh_table_end = (e_shnum as u64)
            .checked_mul(e_shentsize as u64)
            .and_then(|sz| e_shoff.checked_add(sz));
        if e_shentsize as usize != ELF64_SHDR_SIZE
            || sh_table_end.map_or(true, |end| end > file_size)
        {
            diagnostics.push(diag_error(
                "invalid-shdr-table",
                format!(
                    "invalid section header table (e_shoff={e_shoff}, e_shentsize={e_shentsize}, e_shnum={e_shnum}, file_size={file_size})"
                ),
            ));
        } else if (e_shstrndx as usize) < (e_shnum as usize) {
            let shstr_hdr_off = e_shoff as usize + (e_shstrndx as usize) * ELF64_SHDR_SIZE;
            let shstr_off = read_u64_le(bytes, shstr_hdr_off + 24).unwrap_or(0);
            let shstr_size = read_u64_le(bytes, shstr_hdr_off + 32).unwrap_or(0);
            if let Some(shstr_end) = shstr_off.checked_add(shstr_size) {
                if shstr_end <= file_size {
                    let shstrtab = &bytes[shstr_off as usize..shstr_end as usize];
                    for idx in 0..e_shnum as usize {
                        let sh_off = e_shoff as usize + idx * ELF64_SHDR_SIZE;
                        let sh_name = read_u32_le(bytes, sh_off).unwrap_or(0) as usize;
                        let sh_flags = read_u64_le(bytes, sh_off + 8).unwrap_or(0);
                        let sec_offset = read_u64_le(bytes, sh_off + 24).unwrap_or(0);
                        let sec_size = read_u64_le(bytes, sh_off + 32).unwrap_or(0);
                        if let Some(name) = read_cstr(shstrtab, sh_name) {
                            if name == METADATA_SECTION_NAME {
                                let is_loaded = (sh_flags & SHF_ALLOC) != 0;
                                metadata.section_name = Some(name.to_string());
                                metadata.section_loaded = Some(is_loaded);
                                if is_loaded {
                                    diagnostics.push(diag_error(
                                        "metadata-section-loaded",
                                        format!("metadata section {METADATA_SECTION_NAME} must be non-loaded (SHF_ALLOC must be 0)"),
                                    ));
                                }
                                match sec_offset.checked_add(sec_size) {
                                    Some(sec_end) if sec_end <= file_size => {
                                        let payload = &bytes[sec_offset as usize..sec_end as usize];
                                        match parse_embedded_metadata(payload) {
                                            Ok(m) => {
                                                if m.schema != EMBEDDED_META_SCHEMA {
                                                    diagnostics.push(diag_error(
                                                        "unsupported-metadata-schema",
                                                        format!(
                                                            "expected embedded metadata schema {EMBEDDED_META_SCHEMA}, found {}",
                                                            m.schema
                                                        ),
                                                    ));
                                                } else {
                                                    metadata.metadata_present = true;
                                                    metadata.metadata_source = Some("embedded_section".to_string());
                                                    metadata.embedded_schema = Some(m.schema.clone());
                                                    metadata.target = Some(m.target.clone());
                                                    metadata.backend = Some(m.backend.clone());
                                                    metadata.abi = Some(m.abi.clone());
                                                    metadata.source_path = m.source_path.clone();
                                                    metadata.module_digest = m.module_digest.clone();
                                                    metadata.function_count = Some(m.functions.len());
                                                    parsed_embedded = Some(m);
                                                }
                                            }
                                            Err(err) => {
                                                diagnostics.push(diag_error(
                                                    "invalid-embedded-metadata",
                                                    format!("failed to parse {METADATA_SECTION_NAME}: {err}"),
                                                ));
                                            }
                                        }
                                    }
                                    _ => {
                                        diagnostics.push(diag_error(
                                            "metadata-section-out-of-bounds",
                                            format!("metadata section {METADATA_SECTION_NAME} exceeds file size"),
                                        ));
                                    }
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    // If no embedded section was parsed, check optional sibling sidecar manifest.
    if parsed_embedded.is_none() {
        if let Some(sc_bytes) = sidecar_bytes {
            match parse_embedded_metadata(sc_bytes) {
                Ok(m) => {
                    if m.schema != EMBEDDED_META_SCHEMA {
                        diagnostics.push(diag_error(
                            "unsupported-metadata-schema",
                            format!(
                                "expected sidecar metadata schema {EMBEDDED_META_SCHEMA}, found {}",
                                m.schema
                            ),
                        ));
                    } else if let Some(ref expected_digest) = m.artifact_digest {
                        if expected_digest != &artifact_digest {
                            diagnostics.push(diag_error(
                                "sidecar-digest-mismatch",
                                format!(
                                    "sidecar manifest digest {expected_digest} does not match ELF digest {artifact_digest}"
                                ),
                            ));
                        } else {
                            metadata.metadata_present = true;
                            metadata.metadata_source = Some("sidecar_manifest".to_string());
                            metadata.embedded_schema = Some(m.schema.clone());
                            metadata.target = Some(m.target.clone());
                            metadata.backend = Some(m.backend.clone());
                            metadata.abi = Some(m.abi.clone());
                            metadata.source_path = m.source_path.clone();
                            metadata.module_digest = m.module_digest.clone();
                            metadata.function_count = Some(m.functions.len());
                            parsed_embedded = Some(m);
                        }
                    } else {
                        diagnostics.push(diag_error(
                            "sidecar-digest-missing",
                            "sidecar manifest must specify a non-null artifact_digest bound to the ELF",
                        ));
                    }
                }
                Err(err) => {
                    diagnostics.push(diag_error(
                        "invalid-sidecar-metadata",
                        format!("failed to parse sidecar manifest: {err}"),
                    ));
                }
            }
        }
    }

    let mut envelope: Option<EnvelopeInfo> = None;
    let mut range_candidates: Vec<RangeCandidate> = Vec::new();
    let mut provenance = "unknown".to_string();

    if let Some(ref embedded) = parsed_embedded {
        provenance = embedded.provenance.clone();
        if !embedded.slotted {
            limitations.push(
                "direct-native functions are tightly packed without fixed-capacity 0xCC-padded slots; capacity_bytes is null until slotted emission lands".to_string(),
            );
        }
        let env_end = embedded.envelope.entry_offset.checked_add(embedded.envelope.entry_length);
        if let Some(end) = env_end {
            if embedded.envelope.file_offset <= end && end <= file_size {
                let env_slice = &bytes[embedded.envelope.file_offset as usize..end as usize];
                envelope = Some(EnvelopeInfo {
                    file_offset: embedded.envelope.file_offset,
                    code_offset: embedded.envelope.code_offset,
                    entry_offset: embedded.envelope.entry_offset,
                    entry_length: embedded.envelope.entry_length,
                    digest: sha256_prefixed(env_slice),
                });
            }
        }

        let candidate_profile = if diagnostics.iter().all(|d| d.severity != "error")
            && embedded.backend == "direct-native"
            && embedded.abi == "heme-sysv-r15-v1"
        {
            embedded.profile_hint.clone()
        } else {
            "unknown".to_string()
        };

        if embedded.slotted {
            // With exact slot metadata, INT3 padding counters come only from
            // declared slack bytes rather than heuristic byte scans of live code.
            overall_trap_padding.int3_bytes = 0;
            overall_trap_padding.trailing_int3_bytes = 0;
            overall_trap_padding.int3_runs = 0;
            overall_trap_padding.max_int3_run = 0;
            overall_trap_padding.trap_padded_slots_detected = false;
        }
        let executable_end = executable_ranges
            .iter()
            .map(|er| er.segment_file_offset + er.segment_size)
            .max();
        let mut observed_extents: Vec<(u64, u64, &str)> = Vec::new();

        if embedded.backend == "direct-native" {
            if embedded.envelope.entry_length == 0 {
                diagnostics.push(diag_error(
                    "noncanonical-location-metadata",
                    "metadata envelope.entry_length must be non-zero",
                ));
            }
            match embedded
                .envelope
                .entry_offset
                .checked_add(embedded.envelope.entry_length)
            {
                Some(end) if embedded.envelope.file_offset <= end && end <= file_size => {}
                Some(end) => diagnostics.push(diag_error(
                    "noncanonical-location-metadata",
                    format!(
                        "metadata envelope span [{}..{}) is outside the artifact file size {}",
                        embedded.envelope.file_offset, end, file_size
                    ),
                )),
                None => diagnostics.push(diag_error(
                    "noncanonical-location-metadata",
                    "metadata envelope entry offset plus entry length overflows u64",
                )),
            }
            if let Some(entry_off) = entry_file_offset {
                let entry_range = executable_ranges.iter().find(|er| {
                    entry_off >= er.segment_file_offset
                        && entry_off < er.segment_file_offset + er.segment_size
                });
                if let Some(er) = entry_range {
                    if embedded.envelope.file_offset != er.segment_file_offset {
                        diagnostics.push(diag_error(
                            "noncanonical-location-metadata",
                            format!(
                                "metadata envelope.file_offset {} does not match the executable PT_LOAD file offset {}",
                                embedded.envelope.file_offset, er.segment_file_offset
                            ),
                        ));
                    }
                    if embedded.envelope.code_offset != er.code_file_offset {
                        diagnostics.push(diag_error(
                            "noncanonical-location-metadata",
                            format!(
                                "metadata envelope.code_offset {} does not match the executable code file offset {}",
                                embedded.envelope.code_offset, er.code_file_offset
                            ),
                        ));
                    }
                    match er.segment_vaddr.checked_sub(er.segment_file_offset) {
                        Some(expected_base) if expected_base == embedded.base_vaddr => {}
                        Some(expected_base) => diagnostics.push(diag_error(
                            "noncanonical-location-metadata",
                            format!(
                                "metadata base_vaddr 0x{:x} does not match ELF executable-layout base 0x{expected_base:x}",
                                embedded.base_vaddr
                            ),
                        )),
                        None => diagnostics.push(diag_error(
                            "noncanonical-location-metadata",
                            format!(
                                "executable PT_LOAD vaddr 0x{:x} cannot represent a non-negative image base for file offset {}",
                                er.segment_vaddr, er.segment_file_offset
                            ),
                        )),
                    }
                    if let Some(entry_end) = embedded
                        .envelope
                        .entry_offset
                        .checked_add(embedded.envelope.entry_length)
                    {
                        let segment_end = er.segment_file_offset + er.segment_size;
                        if entry_end > segment_end {
                            diagnostics.push(diag_error(
                                "noncanonical-location-metadata",
                                format!(
                                    "metadata envelope entry end {entry_end} exceeds executable PT_LOAD end {segment_end}"
                                ),
                            ));
                        }
                    }
                }
                if embedded.envelope.entry_offset != entry_off {
                    diagnostics.push(diag_error(
                        "noncanonical-location-metadata",
                        format!(
                            "metadata envelope.entry_offset {} does not match the ELF entry file offset {}",
                            embedded.envelope.entry_offset, entry_off
                        ),
                    ));
                }
            }
        }

        if embedded.backend == "direct-native" {
            if embedded.functions.is_empty() {
                diagnostics.push(diag_error(
                    "incomplete-function-table",
                    "direct-native artifacts require a non-empty canonical function table",
                ));
            } else {
                if embedded.envelope.entry_length != DIRECT_NATIVE_ENTRY_TRAMPOLINE_LEN {
                    diagnostics.push(diag_error(
                        "noncanonical-slot-layout",
                        format!(
                            "direct-native artifacts require the fixed {DIRECT_NATIVE_ENTRY_TRAMPOLINE_LEN}-byte _start trampoline, found entry_length {}",
                            embedded.envelope.entry_length
                        ),
                    ));
                }
                if entry_file_offset != Some(embedded.envelope.entry_offset) {
                    diagnostics.push(diag_error(
                        "noncanonical-slot-layout",
                        format!(
                            "metadata entry_offset {} does not match the ELF entry file offset {:?}",
                            embedded.envelope.entry_offset, entry_file_offset
                        ),
                    ));
                }
                match embedded
                    .envelope
                    .entry_offset
                    .checked_add(embedded.envelope.entry_length)
                {
                    Some(expected_first) => {
                        let first = &embedded.functions[0];
                        if first.file_offset != expected_first {
                            diagnostics.push(diag_error(
                                "noncanonical-slot-layout",
                                format!(
                                    "first function range {} starts at {}, not immediately after _start at {}",
                                    first.range_id, first.file_offset, expected_first
                                ),
                            ));
                        }
                    }
                    None => diagnostics.push(diag_error(
                        "noncanonical-slot-layout",
                        "entry offset plus entry length overflows u64",
                    )),
                }
                for pair in embedded.functions.windows(2) {
                    let previous = &pair[0];
                    let next = &pair[1];
                    let previous_len = if embedded.slotted {
                        previous.capacity_bytes
                    } else {
                        Some(previous.used_bytes)
                    };
                    let contiguous = previous_len
                        .and_then(|len| previous.file_offset.checked_add(len))
                        .map_or(false, |end| next.file_offset == end);
                    if !contiguous {
                        diagnostics.push(diag_error(
                            "noncanonical-slot-layout",
                            format!(
                                "function ranges {} and {} are not contiguous in metadata emission order",
                                previous.range_id, next.range_id
                            ),
                        ));
                    }
                }
                let last = embedded.functions.last().expect("non-empty function table");
                let last_len = if embedded.slotted {
                    last.capacity_bytes
                } else {
                    Some(last.used_bytes)
                };
                match last_len.and_then(|len| last.file_offset.checked_add(len)) {
                    Some(chain_end) => {
                        if Some(chain_end) != executable_end {
                            diagnostics.push(diag_error(
                                "incomplete-function-table",
                                format!(
                                    "canonical function range chain ends at {chain_end}, but executable text ends at {:?}",
                                    executable_end
                                ),
                            ));
                        }
                    }
                    None => diagnostics.push(diag_error(
                        "incomplete-function-table",
                        format!(
                            "final function range {} does not have a checked end",
                            last.range_id
                        ),
                    )),
                }
            }
        }

        for f in &embedded.functions {
            let capacity_valid = if embedded.slotted {
                f.capacity_bytes.map_or(false, |cap| {
                    canonical_slot_capacity(f.used_bytes) == Some(cap)
                })
            } else {
                f.capacity_bytes.is_none()
            };
            if !capacity_valid {
                diagnostics.push(diag_error(
                    "invalid-slot-capacity",
                    format!(
                        "metadata range {} has used_bytes {} but invalid capacity_bytes {:?}",
                        f.range_id, f.used_bytes, f.capacity_bytes
                    ),
                ));
                continue;
            }
            let observed_len = if embedded.slotted {
                f.capacity_bytes.unwrap_or(f.used_bytes)
            } else {
                f.used_bytes
            };
            let span_end = f.file_offset.checked_add(observed_len);
            let containing_range = span_end.and_then(|end| {
                if end > file_size {
                    return None;
                }
                executable_ranges.iter().find(|er| {
                    f.file_offset >= er.segment_file_offset
                        && end <= er.segment_file_offset + er.segment_size
                })
            });
            let Some(er) = containing_range else {
                diagnostics.push(diag_error(
                    "metadata-range-out-of-bounds",
                    format!(
                        "metadata range {} [{}..+{}) is outside executable PT_LOAD bounds",
                        f.range_id, f.file_offset, observed_len
                    ),
                ));
                continue;
            };
            if embedded.backend == "direct-native" {
                let expected_vaddr = f
                    .file_offset
                    .checked_sub(er.segment_file_offset)
                    .and_then(|relative| er.segment_vaddr.checked_add(relative));
                match expected_vaddr {
                    Some(expected) if expected == f.vaddr => {}
                    Some(expected) => diagnostics.push(diag_error(
                        "noncanonical-location-metadata",
                        format!(
                            "metadata range {} vaddr 0x{:x} does not match executable PT_LOAD file/vaddr mapping 0x{expected:x}",
                            f.range_id, f.vaddr
                        ),
                    )),
                    None => diagnostics.push(diag_error(
                        "noncanonical-location-metadata",
                        format!(
                            "metadata range {} file offset {} cannot be represented in its executable PT_LOAD vaddr mapping",
                            f.range_id, f.file_offset
                        ),
                    )),
                }
                if let Some(expected) = expected_vaddr {
                    match expected.checked_sub(embedded.base_vaddr) {
                        Some(expected_relative) if expected_relative == f.image_relative_va => {}
                        Some(expected_relative) => diagnostics.push(diag_error(
                            "noncanonical-location-metadata",
                            format!(
                                "metadata range {} image_relative_va 0x{:x} does not match vaddr-base_vaddr 0x{expected_relative:x}",
                                f.range_id, f.image_relative_va
                            ),
                        )),
                        None => diagnostics.push(diag_error(
                            "noncanonical-location-metadata",
                            format!(
                                "metadata range {} vaddr 0x{expected:x} is below metadata base_vaddr 0x{:x}",
                                f.range_id, embedded.base_vaddr
                            ),
                        )),
                    }
                }
            }
            if let Some(end) = span_end {
                observed_extents.push((f.file_offset, end, f.range_id.as_str()));
            }
            let slice = &bytes[f.file_offset as usize..(f.file_offset + observed_len) as usize];
            let tp = if embedded.slotted {
                compute_slotted_trap_padding(slice, f.used_bytes)
            } else {
                compute_trap_padding(slice, false)
            };
            if embedded.slotted {
                let slack_start = f.used_bytes as usize;
                if slice[slack_start..].iter().any(|&b| b != 0xcc) {
                    diagnostics.push(diag_error(
                        "noncanonical-slot-padding",
                        format!(
                            "metadata range {} has non-0xCC bytes in declared fixed-capacity slack",
                            f.range_id
                        ),
                    ));
                }
                overall_trap_padding.int3_bytes += tp.int3_bytes;
                overall_trap_padding.int3_runs += tp.int3_runs;
                overall_trap_padding.max_int3_run = overall_trap_padding
                    .max_int3_run
                    .max(tp.max_int3_run);
                if span_end == executable_end {
                    overall_trap_padding.trailing_int3_bytes = tp.trailing_int3_bytes;
                }
            }
            if tp.trap_padded_slots_detected {
                overall_trap_padding.trap_padded_slots_detected = true;
            }
            let slack_bytes = f.capacity_bytes.map(|cap| cap.saturating_sub(f.used_bytes));
            range_candidates.push(RangeCandidate {
                range_id: f.range_id.clone(),
                name: f.name.clone(),
                kind: "function".to_string(),
                boundary_source: "embedded_metadata".to_string(),
                file_offset: f.file_offset,
                vaddr: f.vaddr,
                image_relative_va: f.image_relative_va,
                used_bytes: f.used_bytes,
                capacity_bytes: f.capacity_bytes,
                slack_bytes,
                slotted: embedded.slotted,
                digest: sha256_prefixed(slice),
                provenance: embedded.provenance.clone(),
                profile: candidate_profile.clone(),
                def_hash: Some(f.def_hash.clone()),
                effects: f.effects.clone(),
                param_count: Some(f.param_count),
                return_type: Some(f.return_type.clone()),
                source_span: Some(SourceSpan {
                    start: f.source_start,
                    end: f.source_end,
                }),
                trap_padding: tp,
            });
        }

        observed_extents.sort_by_key(|(start, _, _)| *start);
        for pair in observed_extents.windows(2) {
            let (_, end, range_id) = pair[0];
            let (next_start, _, next_range_id) = pair[1];
            if next_start < end {
                diagnostics.push(diag_error(
                    "metadata-ranges-overlap",
                    format!("metadata ranges {range_id} and {next_range_id} overlap"),
                ));
            }
        }
    } else {
        limitations.push(
            "no .heme.artifact metadata section present; exact function boundaries and source/backend provenance are unavailable".to_string(),
        );
        let base = base_vaddr.unwrap_or(0);
        for (i, er) in executable_ranges.iter().enumerate() {
            let slice = &bytes[er.code_file_offset as usize..(er.code_file_offset + er.code_size) as usize];
            let tp = compute_trap_padding(slice, false);
            range_candidates.push(RangeCandidate {
                range_id: format!("text:{i}"),
                name: format!("text_segment_{i}"),
                kind: "executable_text_segment".to_string(),
                boundary_source: "elf_text_segment".to_string(),
                file_offset: er.code_file_offset,
                vaddr: er.code_vaddr,
                image_relative_va: er.code_vaddr.saturating_sub(base),
                used_bytes: er.code_size,
                capacity_bytes: None,
                slack_bytes: None,
                slotted: false,
                digest: er.digest.clone(),
                provenance: "unknown".to_string(),
                profile: "unknown".to_string(),
                def_hash: None,
                effects: Vec::new(),
                param_count: None,
                return_type: None,
                source_span: None,
                trap_padding: tp,
            });
        }
    }

    if let Some(filter) = range_filter {
        let filtered: Vec<RangeCandidate> = range_candidates
            .into_iter()
            .filter(|r| r.range_id == filter || r.name == filter)
            .collect();
        if filtered.is_empty() {
            diagnostics.push(diag_error(
                "range-unknown",
                format!("requested range {filter:?} was not found in artifact"),
            ));
        }
        range_candidates = filtered;
    }

    let has_errors = diagnostics.iter().any(|d| d.severity == "error");
    let profile = if !has_errors {
        if let Some(ref embedded) = parsed_embedded {
            if embedded.backend == "direct-native" && embedded.abi == "heme-sysv-r15-v1" {
                embedded.profile_hint.clone()
            } else {
                "unknown".to_string()
            }
        } else {
            "unknown".to_string()
        }
    } else {
        "unknown".to_string()
    };

    if has_errors {
        for r in &mut range_candidates {
            r.profile = "unknown".to_string();
        }
    }

    ArtifactObservation {
        schema: OBSERVE_SCHEMA.to_string(),
        ok: !has_errors,
        file_size,
        artifact_digest,
        loaded_image_digest,
        provenance,
        profile,
        entry_point,
        base_vaddr,
        envelope,
        segments,
        executable_ranges,
        range_candidates,
        trap_padding: overall_trap_padding,
        metadata,
        diagnostics,
        limitations,
    }
}

fn read_cstr(table: &[u8], offset: usize) -> Option<&str> {
    if offset >= table.len() {
        return None;
    }
    let rest = &table[offset..];
    let end = rest.iter().position(|&b| b == 0)?;
    std::str::from_utf8(&rest[..end]).ok()
}

// --- Minimal zero-dependency JSON parser for embedded .heme.artifact metadata ---

#[derive(Debug, Clone)]
enum JsonVal {
    Null,
    Bool(bool),
    Num(u64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(BTreeMap<String, JsonVal>),
}

const MAX_JSON_DEPTH: usize = 32;

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0, depth: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\n' | b'\r' | b'\t' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        let b = self.peek().ok_or_else(|| "unexpected end of JSON".to_string())?;
        match b {
            b'{' => self.parse_obj(),
            b'[' => self.parse_arr(),
            b'"' => self.parse_str().map(JsonVal::Str),
            b't' => self.parse_lit(b"true", JsonVal::Bool(true)),
            b'f' => self.parse_lit(b"false", JsonVal::Bool(false)),
            b'n' => self.parse_lit(b"null", JsonVal::Null),
            b'0'..=b'9' => self.parse_num(),
            other => Err(format!("unexpected JSON byte 0x{other:02x} at offset {}", self.pos)),
        }
    }

    fn parse_lit(&mut self, lit: &[u8], val: JsonVal) -> Result<JsonVal, String> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(format!("invalid JSON literal at offset {}", self.pos))
        }
    }

    fn parse_num(&mut self) -> Result<JsonVal, String> {
        let start = self.pos;
        while let Some(b'0'..=b'9') = self.peek() {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid utf8 in number".to_string())?;
        if s.len() > 1 && s.starts_with('0') {
            return Err("leading zero in metadata integer".into());
        }
        let n = s.parse::<u64>().map_err(|e| format!("invalid integer {s:?}: {e}"))?;
        Ok(JsonVal::Num(n))
    }

    fn parse_str(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err(format!("expected '\"' at offset {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                let esc = *self
                    .bytes
                    .get(self.pos)
                    .ok_or_else(|| "unterminated escape in JSON string".to_string())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hex = self
                            .bytes
                            .get(self.pos..self.pos + 4)
                            .ok_or_else(|| "truncated \\u escape".to_string())?;
                        let hs = std::str::from_utf8(hex).map_err(|_| "invalid \\u escape".to_string())?;
                        let code = u32::from_str_radix(hs, 16)
                            .map_err(|_| "invalid hex in \\u escape".to_string())?;
                        let ch = char::from_u32(code).ok_or_else(|| "invalid unicode scalar".to_string())?;
                        out.push(ch);
                        self.pos += 4;
                    }
                    _ => return Err(format!("unsupported escape \\x{esc:02x}")),
                }
            } else if b < 0x20 {
                return Err("unescaped control byte in JSON string".into());
            } else if b < 0x80 {
                out.push(b as char);
            } else {
                // Decode multi-byte UTF-8 sequence starting at self.pos - 1.
                let start = self.pos - 1;
                let rest = std::str::from_utf8(&self.bytes[start..])
                    .map_err(|_| "invalid utf8 in JSON string".to_string())?;
                let ch = rest.chars().next().ok_or_else(|| "empty utf8 char".to_string())?;
                out.push(ch);
                self.pos = start + ch.len_utf8();
            }
        }
        Err("unterminated JSON string".to_string())
    }

    fn parse_arr(&mut self) -> Result<JsonVal, String> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err(format!("JSON nesting depth exceeds maximum ({MAX_JSON_DEPTH})"));
        }
        self.depth += 1;
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(JsonVal::Arr(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(JsonVal::Arr(items));
                }
                _ => return Err(format!("expected ',' or ']' at offset {}", self.pos)),
            }
        }
    }

    fn parse_obj(&mut self) -> Result<JsonVal, String> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err(format!("JSON nesting depth exceeds maximum ({MAX_JSON_DEPTH})"));
        }
        self.depth += 1;
        self.pos += 1; // '{'
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(JsonVal::Obj(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_str()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at offset {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            if map.insert(key, val).is_some() {
                return Err("duplicate JSON field".into());
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(JsonVal::Obj(map));
                }
                _ => return Err(format!("expected ',' or '}}' at offset {}", self.pos)),
            }
        }
    }
}

fn get_str(map: &BTreeMap<String, JsonVal>, key: &str) -> Result<String, String> {
    match map.get(key) {
        Some(JsonVal::Str(s)) => Ok(s.clone()),
        _ => Err(format!("missing or non-string field {key:?}")),
    }
}

fn get_opt_str(map: &BTreeMap<String, JsonVal>, key: &str) -> Result<Option<String>, String> {
    match map.get(key) {
        Some(JsonVal::Str(s)) => Ok(Some(s.clone())),
        Some(JsonVal::Null) | None => Ok(None),
        _ => Err(format!("invalid optional string field {key:?}")),
    }
}

fn get_u64(map: &BTreeMap<String, JsonVal>, key: &str) -> Result<u64, String> {
    match map.get(key) {
        Some(JsonVal::Num(n)) => Ok(*n),
        _ => Err(format!("missing or non-integer field {key:?}")),
    }
}

fn get_opt_u64(map: &BTreeMap<String, JsonVal>, key: &str) -> Result<Option<u64>, String> {
    match map.get(key) {
        Some(JsonVal::Num(n)) => Ok(Some(*n)),
        Some(JsonVal::Null) | None => Ok(None),
        _ => Err(format!("invalid optional integer field {key:?}")),
    }
}

fn get_bool(map: &BTreeMap<String, JsonVal>, key: &str) -> Result<bool, String> {
    match map.get(key) {
        Some(JsonVal::Bool(b)) => Ok(*b),
        _ => Err(format!("missing or non-bool field {key:?}")),
    }
}

fn parse_json_object(bytes: &[u8]) -> Result<BTreeMap<String, JsonVal>, String> {
    let mut parser = JsonParser::new(bytes);
    let val = parser.parse_value()?;
    parser.skip_ws();
    if parser.pos != bytes.len() {
        return Err(format!("trailing bytes after JSON at offset {}", parser.pos));
    }
    match val {
        JsonVal::Obj(m) => Ok(m),
        _ => Err("root metadata value must be a JSON object".into()),
    }
}

fn parse_embedded_metadata(bytes: &[u8]) -> Result<EmbeddedArtifactMetadata, String> {
    let root = parse_json_object(bytes)?;
    let env_map = match root.get("envelope") {
        Some(JsonVal::Obj(m)) => m,
        _ => return Err("missing or non-object field \"envelope\"".into()),
    };
    let envelope = EmbeddedEnvelopeMeta {
        file_offset: get_u64(env_map, "file_offset")?,
        code_offset: get_u64(env_map, "code_offset")?,
        entry_offset: get_u64(env_map, "entry_offset")?,
        entry_length: get_u64(env_map, "entry_length")?,
    };

    let fn_arr = match root.get("functions") {
        Some(JsonVal::Arr(a)) => a,
        _ => return Err("missing or non-array field \"functions\"".into()),
    };
    let mut functions = Vec::with_capacity(fn_arr.len());
    for item in fn_arr {
        let fm = match item {
            JsonVal::Obj(m) => m,
            _ => return Err("function metadata entry must be an object".into()),
        };
        let effects = match fm.get("effects") {
            Some(JsonVal::Arr(arr)) => {
                let mut effs = Vec::with_capacity(arr.len());
                for e in arr {
                    match e {
                        JsonVal::Str(s) => effs.push(s.clone()),
                        _ => return Err("effect entry must be a string".into()),
                    }
                }
                effs
            }
            _ => return Err("missing or non-array field \"effects\"".into()),
        };
        functions.push(EmbeddedFunctionMeta {
            range_id: get_str(fm, "range_id")?,
            name: get_str(fm, "name")?,
            file_offset: get_u64(fm, "file_offset")?,
            vaddr: get_u64(fm, "vaddr")?,
            image_relative_va: get_u64(fm, "image_relative_va")?,
            used_bytes: get_u64(fm, "used_bytes")?,
            capacity_bytes: get_opt_u64(fm, "capacity_bytes")?,
            def_hash: get_str(fm, "def_hash")?,
            effects,
            param_count: get_u64(fm, "param_count")? as usize,
            return_type: get_str(fm, "return_type")?,
            source_start: get_u64(fm, "source_start")? as usize,
            source_end: get_u64(fm, "source_end")? as usize,
        });
    }

    Ok(EmbeddedArtifactMetadata {
        schema: get_str(&root, "schema")?,
        artifact_digest: get_opt_str(&root, "artifact_digest")?,
        target: get_str(&root, "target")?,
        backend: get_str(&root, "backend")?,
        abi: get_str(&root, "abi")?,
        provenance: get_str(&root, "provenance")?,
        profile_hint: get_str(&root, "profile_hint")?,
        source_path: get_opt_str(&root, "source_path")?,
        module_digest: get_opt_str(&root, "module_digest")?,
        base_vaddr: get_u64(&root, "base_vaddr")?,
        envelope,
        slotted: get_bool(&root, "slotted")?,
        functions,
    })
}

// --- JSON serializer for ArtifactObservation ---

struct JsonWriter {
    out: String,
    pretty: bool,
    depth: usize,
}

impl JsonWriter {
    fn new(pretty: bool) -> Self {
        Self {
            out: String::new(),
            pretty,
            depth: 0,
        }
    }

    fn nl(&mut self) {
        if self.pretty {
            self.out.push('\n');
            for _ in 0..self.depth {
                self.out.push_str("  ");
            }
        }
    }

    fn key(&mut self, name: &str, first: bool) {
        if !first {
            self.out.push(',');
        }
        self.nl();
        self.out.push_str(&json_quote(name));
        self.out.push(':');
        if self.pretty {
            self.out.push(' ');
        }
    }

    fn start_obj(&mut self) {
        self.out.push('{');
        self.depth += 1;
    }

    fn end_obj(&mut self, empty: bool) {
        self.depth -= 1;
        if !empty {
            self.nl();
        }
        self.out.push('}');
    }

    fn start_arr(&mut self) {
        self.out.push('[');
        self.depth += 1;
    }

    fn end_arr(&mut self, empty: bool) {
        self.depth -= 1;
        if !empty {
            self.nl();
        }
        self.out.push(']');
    }

    fn arr_sep(&mut self, first: bool) {
        if !first {
            self.out.push(',');
        }
        self.nl();
    }

    fn str_val(&mut self, s: &str) {
        self.out.push_str(&json_quote(s));
    }

    fn opt_str(&mut self, s: &Option<String>) {
        match s {
            Some(v) => self.str_val(v),
            None => self.out.push_str("null"),
        }
    }

    fn u64_val(&mut self, n: u64) {
        self.out.push_str(&n.to_string());
    }

    fn opt_u64(&mut self, n: Option<u64>) {
        match n {
            Some(v) => self.u64_val(v),
            None => self.out.push_str("null"),
        }
    }

    fn opt_usize(&mut self, n: Option<usize>) {
        match n {
            Some(v) => self.out.push_str(&v.to_string()),
            None => self.out.push_str("null"),
        }
    }

    fn bool_val(&mut self, b: bool) {
        self.out.push_str(if b { "true" } else { "false" });
    }

    fn opt_bool(&mut self, b: Option<bool>) {
        match b {
            Some(v) => self.bool_val(v),
            None => self.out.push_str("null"),
        }
    }

    fn write_trap_padding(&mut self, tp: &TrapPaddingStats) {
        self.start_obj();
        self.key("total_bytes", true);
        self.u64_val(tp.total_bytes);
        self.key("int3_bytes", false);
        self.u64_val(tp.int3_bytes);
        self.key("trailing_int3_bytes", false);
        self.u64_val(tp.trailing_int3_bytes);
        self.key("int3_runs", false);
        self.u64_val(tp.int3_runs);
        self.key("max_int3_run", false);
        self.u64_val(tp.max_int3_run);
        self.key("ud2_sequences", false);
        self.u64_val(tp.ud2_sequences);
        self.key("trap_padded_slots_detected", false);
        self.bool_val(tp.trap_padded_slots_detected);
        self.end_obj(false);
    }
}

impl ArtifactObservation {
    pub fn to_json(&self, pretty: bool) -> String {
        let mut w = JsonWriter::new(pretty);
        w.start_obj();
        w.key("schema", true);
        w.str_val(&self.schema);
        w.key("ok", false);
        w.bool_val(self.ok);
        w.key("file_size", false);
        w.u64_val(self.file_size);
        w.key("artifact_digest", false);
        w.str_val(&self.artifact_digest);
        w.key("loaded_image_digest", false);
        w.opt_str(&self.loaded_image_digest);
        w.key("provenance", false);
        w.str_val(&self.provenance);
        w.key("profile", false);
        w.str_val(&self.profile);

        w.key("entry_point", false);
        match &self.entry_point {
            Some(ep) => {
                w.start_obj();
                w.key("vaddr", true);
                w.u64_val(ep.vaddr);
                w.key("vaddr_hex", false);
                w.str_val(&format!("0x{:x}", ep.vaddr));
                w.key("file_offset", false);
                w.opt_u64(ep.file_offset);
                w.end_obj(false);
            }
            None => w.out.push_str("null"),
        }

        w.key("base_vaddr", false);
        w.opt_u64(self.base_vaddr);

        w.key("envelope", false);
        match &self.envelope {
            Some(env) => {
                w.start_obj();
                w.key("file_offset", true);
                w.u64_val(env.file_offset);
                w.key("code_offset", false);
                w.u64_val(env.code_offset);
                w.key("entry_offset", false);
                w.u64_val(env.entry_offset);
                w.key("entry_length", false);
                w.u64_val(env.entry_length);
                w.key("digest", false);
                w.str_val(&env.digest);
                w.end_obj(false);
            }
            None => w.out.push_str("null"),
        }

        w.key("segments", false);
        w.start_arr();
        for (i, seg) in self.segments.iter().enumerate() {
            w.arr_sep(i == 0);
            w.start_obj();
            w.key("index", true);
            w.u64_val(seg.index as u64);
            w.key("type", false);
            w.str_val(&seg.type_name);
            w.key("p_type", false);
            w.u64_val(seg.p_type as u64);
            w.key("p_flags", false);
            w.u64_val(seg.p_flags as u64);
            w.key("permissions", false);
            w.str_val(&seg.permissions);
            w.key("file_offset", false);
            w.u64_val(seg.p_offset);
            w.key("vaddr", false);
            w.u64_val(seg.p_vaddr);
            w.key("vaddr_hex", false);
            w.str_val(&format!("0x{:x}", seg.p_vaddr));
            w.key("filesz", false);
            w.u64_val(seg.p_filesz);
            w.key("memsz", false);
            w.u64_val(seg.p_memsz);
            w.key("align", false);
            w.u64_val(seg.p_align);
            w.key("digest", false);
            w.opt_str(&seg.digest);
            w.end_obj(false);
        }
        w.end_arr(self.segments.is_empty());

        w.key("executable_ranges", false);
        w.start_arr();
        for (i, er) in self.executable_ranges.iter().enumerate() {
            w.arr_sep(i == 0);
            w.start_obj();
            w.key("segment_index", true);
            w.u64_val(er.segment_index as u64);
            w.key("segment_file_offset", false);
            w.u64_val(er.segment_file_offset);
            w.key("segment_vaddr", false);
            w.u64_val(er.segment_vaddr);
            w.key("segment_size", false);
            w.u64_val(er.segment_size);
            w.key("code_file_offset", false);
            w.u64_val(er.code_file_offset);
            w.key("code_vaddr", false);
            w.u64_val(er.code_vaddr);
            w.key("code_vaddr_hex", false);
            w.str_val(&format!("0x{:x}", er.code_vaddr));
            w.key("code_size", false);
            w.u64_val(er.code_size);
            w.key("digest", false);
            w.str_val(&er.digest);
            w.end_obj(false);
        }
        w.end_arr(self.executable_ranges.is_empty());

        w.key("range_candidates", false);
        w.start_arr();
        for (i, r) in self.range_candidates.iter().enumerate() {
            w.arr_sep(i == 0);
            w.start_obj();
            w.key("range_id", true);
            w.str_val(&r.range_id);
            w.key("name", false);
            w.str_val(&r.name);
            w.key("kind", false);
            w.str_val(&r.kind);
            w.key("boundary_source", false);
            w.str_val(&r.boundary_source);
            w.key("file_offset", false);
            w.u64_val(r.file_offset);
            w.key("vaddr", false);
            w.u64_val(r.vaddr);
            w.key("vaddr_hex", false);
            w.str_val(&format!("0x{:x}", r.vaddr));
            w.key("image_relative_va", false);
            w.u64_val(r.image_relative_va);
            w.key("used_bytes", false);
            w.u64_val(r.used_bytes);
            w.key("capacity_bytes", false);
            w.opt_u64(r.capacity_bytes);
            w.key("slack_bytes", false);
            w.opt_u64(r.slack_bytes);
            w.key("slotted", false);
            w.bool_val(r.slotted);
            w.key("digest", false);
            w.str_val(&r.digest);
            w.key("provenance", false);
            w.str_val(&r.provenance);
            w.key("profile", false);
            w.str_val(&r.profile);
            w.key("def_hash", false);
            w.opt_str(&r.def_hash);
            w.key("effects", false);
            w.start_arr();
            for (ei, eff) in r.effects.iter().enumerate() {
                w.arr_sep(ei == 0);
                w.str_val(eff);
            }
            w.end_arr(r.effects.is_empty());
            w.key("param_count", false);
            w.opt_usize(r.param_count);
            w.key("return_type", false);
            w.opt_str(&r.return_type);
            w.key("source_span", false);
            match &r.source_span {
                Some(sp) => {
                    w.start_obj();
                    w.key("start", true);
                    w.u64_val(sp.start as u64);
                    w.key("end", false);
                    w.u64_val(sp.end as u64);
                    w.end_obj(false);
                }
                None => w.out.push_str("null"),
            }
            w.key("trap_padding", false);
            w.write_trap_padding(&r.trap_padding);
            w.end_obj(false);
        }
        w.end_arr(self.range_candidates.is_empty());

        w.key("trap_padding", false);
        w.write_trap_padding(&self.trap_padding);

        w.key("metadata", false);
        w.start_obj();
        w.key("metadata_present", true);
        w.bool_val(self.metadata.metadata_present);
        w.key("metadata_source", false);
        w.opt_str(&self.metadata.metadata_source);
        w.key("embedded_schema", false);
        w.opt_str(&self.metadata.embedded_schema);
        w.key("section_name", false);
        w.opt_str(&self.metadata.section_name);
        w.key("section_loaded", false);
        w.opt_bool(self.metadata.section_loaded);
        w.key("target", false);
        w.opt_str(&self.metadata.target);
        w.key("backend", false);
        w.opt_str(&self.metadata.backend);
        w.key("abi", false);
        w.opt_str(&self.metadata.abi);
        w.key("module_digest", false);
        w.opt_str(&self.metadata.module_digest);
        w.key("source_path", false);
        w.opt_str(&self.metadata.source_path);
        w.key("function_count", false);
        w.opt_usize(self.metadata.function_count);
        w.end_obj(false);

        w.key("diagnostics", false);
        w.start_arr();
        for (i, d) in self.diagnostics.iter().enumerate() {
            w.arr_sep(i == 0);
            w.start_obj();
            w.key("code", true);
            w.str_val(&d.code);
            w.key("severity", false);
            w.str_val(&d.severity);
            w.key("message", false);
            w.str_val(&d.message);
            w.end_obj(false);
        }
        w.end_arr(self.diagnostics.is_empty());

        w.key("limitations", false);
        w.start_arr();
        for (i, lim) in self.limitations.iter().enumerate() {
            w.arr_sep(i == 0);
            w.str_val(lim);
        }
        w.end_arr(self.limitations.is_empty());

        w.end_obj(false);
        w.out
    }
}
