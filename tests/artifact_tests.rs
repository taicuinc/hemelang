use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use heme::artifact::{
    observe_elf_bytes, observe_elf_bytes_with_sidecar, observe_elf_file, serialize_embedded_metadata,
    sha256_prefixed, sidecar_manifest_path, EMBEDDED_META_SCHEMA, METADATA_SECTION_NAME, OBSERVE_SCHEMA,
};
use heme::compiler::{parse, typecheck};
use heme::native::{
    compile_native_elf, compile_native_elf_with_embedded_metadata, compile_native_elf_with_metadata,
    write_native_executable_with_manifest,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_path(name: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("heme-artifact-test-{}-{}-{n}", std::process::id(), name))
}

fn compile_checked(source: &str, source_path: Option<&str>) -> Vec<u8> {
    let module = parse(source).expect("parse failed");
    typecheck(&module).expect("typecheck failed");
    compile_native_elf_with_embedded_metadata(&module, source_path).expect("native compile failed")
}

fn build_minimal_static_elf(code: &[u8]) -> Vec<u8> {
    const PT_LOAD: u32 = 1;
    const PT_GNU_STACK: u32 = 0x6474_e551;
    const PF_X: u32 = 1;
    const PF_W: u32 = 2;
    const PF_R: u32 = 4;

    let base_vaddr = 0x400000u64;
    let phnum = 2u16;
    let code_offset = 64 + phnum as usize * 56;
    let text_filesz = (code_offset + code.len()) as u64;

    let mut out = Vec::new();
    out.extend_from_slice(b"\x7fELF");
    out.extend_from_slice(&[2, 1, 1, 0]);
    out.extend_from_slice(&[0; 8]);
    out.extend_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    out.extend_from_slice(&0x3eu16.to_le_bytes()); // EM_X86_64
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(base_vaddr + code_offset as u64).to_le_bytes());
    out.extend_from_slice(&64u64.to_le_bytes()); // e_phoff
    out.extend_from_slice(&0u64.to_le_bytes()); // e_shoff
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&64u16.to_le_bytes());
    out.extend_from_slice(&56u16.to_le_bytes());
    out.extend_from_slice(&phnum.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    // Phdr 0: PT_LOAD RX
    out.extend_from_slice(&PT_LOAD.to_le_bytes());
    out.extend_from_slice(&(PF_R | PF_X).to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&base_vaddr.to_le_bytes());
    out.extend_from_slice(&base_vaddr.to_le_bytes());
    out.extend_from_slice(&text_filesz.to_le_bytes());
    out.extend_from_slice(&text_filesz.to_le_bytes());
    out.extend_from_slice(&0x1000u64.to_le_bytes());

    // Phdr 1: PT_GNU_STACK RW
    out.extend_from_slice(&PT_GNU_STACK.to_le_bytes());
    out.extend_from_slice(&(PF_R | PF_W).to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&0x10u64.to_le_bytes());

    out.extend_from_slice(code);
    out
}

#[test]
fn observe_direct_native_multi_function_elf() {
    let source = r#"
fn double(x: i32) -> i32 {
  x + x
}

fn main() -> i32 with args {
  let n = arg_count();
  double(n) + 1
}
"#;
    let elf1 = compile_checked(source, Some("examples/double.heme"));
    let elf2 = compile_checked(source, Some("examples/double.heme"));
    assert_eq!(elf1, elf2, "direct-native ELF + embedded metadata must be deterministic");

    let obs = observe_elf_bytes(&elf1, None);
    assert!(obs.ok, "unexpected diagnostics: {:?}", obs.diagnostics);
    assert_eq!(obs.schema, OBSERVE_SCHEMA);
    assert_eq!(obs.provenance, "compiled");
    assert_eq!(obs.profile, "P2-candidate");
    assert_eq!(obs.artifact_digest, sha256_prefixed(&elf1));
    assert!(obs.loaded_image_digest.is_some());
    assert_eq!(obs.base_vaddr, Some(0x400000));

    // Metadata checks
    assert!(obs.metadata.metadata_present);
    assert_eq!(obs.metadata.metadata_source.as_deref(), Some("embedded_section"));
    assert_eq!(obs.metadata.embedded_schema.as_deref(), Some(EMBEDDED_META_SCHEMA));
    assert_eq!(obs.metadata.section_name.as_deref(), Some(METADATA_SECTION_NAME));
    assert_eq!(obs.metadata.section_loaded, Some(false));
    assert_eq!(obs.metadata.backend.as_deref(), Some("direct-native"));
    assert_eq!(obs.metadata.target.as_deref(), Some("linux-x86_64"));
    assert_eq!(obs.metadata.abi.as_deref(), Some("heme-sysv-r15-v1"));
    assert_eq!(obs.metadata.source_path.as_deref(), Some("examples/double.heme"));
    assert_eq!(obs.metadata.function_count, Some(2));

    // Entry point & envelope
    let ep = obs.entry_point.as_ref().expect("entry point missing");
    assert_eq!(ep.file_offset, Some(64 + 3 * 56));
    assert_eq!(ep.vaddr, 0x400000 + 64 + 3 * 56);
    let env = obs.envelope.as_ref().expect("envelope missing");
    assert_eq!(env.entry_length, 43);
    assert!(env.digest.starts_with("sha256:"));

    // Segments: RX text, RW heap, PT_GNU_STACK
    assert_eq!(obs.segments.len(), 3);
    assert_eq!(obs.segments[0].permissions, "R-X");
    assert_eq!(obs.segments[1].permissions, "RW-");
    assert_eq!(obs.segments[2].type_name, "PT_GNU_STACK");
    assert_eq!(obs.segments[2].permissions, "RW-");

    // Executable ranges & function range candidates
    assert_eq!(obs.executable_ranges.len(), 1);
    assert_eq!(obs.range_candidates.len(), 2);

    let r_double = obs.range_candidates.iter().find(|r| r.range_id == "fn:double").unwrap();
    let r_main = obs.range_candidates.iter().find(|r| r.range_id == "fn:main").unwrap();
    assert_eq!(r_double.boundary_source, "embedded_metadata");
    assert_eq!(r_double.provenance, "compiled");
    assert_eq!(r_double.profile, "P2-candidate");
    assert!(r_double.slotted);
    let double_capacity = r_double.capacity_bytes.expect("slotted function missing capacity");
    assert!(double_capacity > r_double.used_bytes);
    assert_eq!(double_capacity % 16, 0);
    let double_slack = double_capacity - r_double.used_bytes;
    let expected_capacity = std::cmp::max(16, (r_double.used_bytes + 8 + 15) & !15);
    assert_eq!(double_capacity, expected_capacity);
    assert_eq!(r_double.slack_bytes, Some(double_slack));
    assert!((8..=23).contains(&double_slack));
    let padding_start = (r_double.file_offset + r_double.used_bytes) as usize;
    let padding_end = (r_double.file_offset + double_capacity) as usize;
    assert!(elf1[padding_start..padding_end]
        .iter()
        .all(|&b| b == 0xcc));
    assert!(r_double.used_bytes > 0);
    assert_eq!(r_double.param_count, Some(1));
    assert_eq!(r_double.return_type.as_deref(), Some("i32"));
    assert!(r_double.effects.is_empty());
    assert_eq!(
        r_double.digest,
        sha256_prefixed(
            &elf1[r_double.file_offset as usize..(r_double.file_offset + double_capacity) as usize]
        )
    );
    assert_eq!(r_double.trap_padding.total_bytes, double_capacity);
    assert_eq!(r_double.trap_padding.trailing_int3_bytes, double_slack);
    assert!(r_double.trap_padding.trap_padded_slots_detected);
    assert_eq!(r_main.effects, vec!["args".to_string()]);
    assert_eq!(r_main.file_offset, r_double.file_offset + double_capacity);

    // JSON serialization check
    let compact = obs.to_json(false);
    let pretty = obs.to_json(true);
    assert!(compact.contains("\"schema\":\"heme-artifact-observe-v1\""));
    assert!(compact.contains("\"embedded_schema\":\"heme-artifact-meta-v1\""));
    assert!(pretty.contains('\n'));
}

#[test]
fn observe_direct_native_with_rodata_effects_and_ud2_bounds_traps() {
    let source = r#"
fn main() -> i32 with console {
  let mut xs = array(2, 10);
  xs[1] = 32;
  print("ok");
  xs[0] + xs[1]
}
"#;
    let module = parse(source).unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("rodata-ud2");
    let embedded_elf = compile_native_elf_with_embedded_metadata(&module, None).unwrap();
    fs::write(&path, &embedded_elf).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(perms.mode() | 0o111);
        fs::set_permissions(&path, perms).unwrap();
    }

    let elf = fs::read(&path).unwrap();
    let obs = observe_elf_bytes(&elf, None);
    assert!(obs.ok, "unexpected diagnostics: {:?}", obs.diagnostics);
    assert_eq!(obs.segments.len(), 4, "expected RX, R rodata, RW heap, PT_GNU_STACK");
    assert_eq!(obs.segments[1].permissions, "R--");
    assert!(obs.trap_padding.ud2_sequences > 0, "expected ud2 bounds-check traps in array indexing");
    assert!(
        obs.trap_padding.trap_padded_slots_detected,
        "fixed-capacity slots should expose 0xCC trap padding"
    );

    // Confirm binary still executes identically with embedded non-loaded metadata
    if cfg!(target_os = "linux") {
        let out = Command::new(&path).output().unwrap();
        assert_eq!(out.status.code(), Some(42));
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ok");
    }

    // Confirm readelf sees non-loaded .heme.artifact section if available
    if let Ok(re) = Command::new("readelf").arg("-SW").arg(&path).output() {
        assert!(re.status.success());
        let txt = String::from_utf8_lossy(&re.stdout);
        assert!(txt.contains(".heme.artifact"), "readelf -SW missing .heme.artifact:\n{txt}");
    }

    let _ = fs::remove_file(&path);
}

#[test]
fn observe_stripped_elf_preserves_loaded_digest_and_falls_back_cleanly() {
    let module = parse("fn main() -> i32 { 42 }\n").unwrap();
    typecheck(&module).unwrap();
    let full_elf = compile_native_elf_with_embedded_metadata(&module, None).unwrap();
    let full_obs = observe_elf_bytes(&full_elf, None);
    assert!(full_obs.ok);
    assert!(full_obs.metadata.metadata_present);

    // Direct compile_native_elf produces minimal metadata-less static ELF (291 bytes for folded fn)
    let stripped = compile_native_elf(&module).unwrap();

    let stripped_obs = observe_elf_bytes(&stripped, None);
    assert!(stripped_obs.ok, "stripped W^X static ELF should still be ok: {:?}", stripped_obs.diagnostics);
    assert_eq!(stripped_obs.provenance, "unknown");
    assert_eq!(stripped_obs.profile, "unknown");
    assert!(!stripped_obs.metadata.metadata_present);
    assert_eq!(
        stripped_obs.executable_ranges[0].digest, full_obs.executable_ranges[0].digest,
        "non-loaded metadata must not affect executable code digest"
    );
    assert_ne!(stripped_obs.artifact_digest, full_obs.artifact_digest);
    assert_eq!(stripped_obs.range_candidates.len(), 1);
    assert_eq!(stripped_obs.range_candidates[0].boundary_source, "elf_text_segment");
    assert_eq!(stripped_obs.range_candidates[0].range_id, "text:0");
    assert!(stripped_obs
        .limitations
        .iter()
        .any(|l| l.contains("no .heme.artifact metadata section present")));
}

#[test]
fn observe_trap_padding_statistics_detects_int3_runs_and_ud2() {
    // Minimal code: xor eax,eax; ud2; ret; followed by 16x 0xCC trap padding
    let mut code = vec![0x31, 0xc0, 0x0f, 0x0b, 0xc3];
    code.extend(std::iter::repeat(0xccu8).take(16));
    let elf = build_minimal_static_elf(&code);
    let obs = observe_elf_bytes(&elf, None);
    assert!(obs.ok, "unexpected diagnostics: {:?}", obs.diagnostics);
    assert_eq!(obs.trap_padding.total_bytes, 21);
    assert_eq!(obs.trap_padding.int3_bytes, 16);
    assert_eq!(obs.trap_padding.trailing_int3_bytes, 16);
    assert_eq!(obs.trap_padding.int3_runs, 1);
    assert_eq!(obs.trap_padding.max_int3_run, 16);
    assert_eq!(obs.trap_padding.ud2_sequences, 1);
    assert!(obs.trap_padding.trap_padded_slots_detected);
}

#[test]
fn reject_rwx_pt_load_segment() {
    let mut elf = compile_checked("fn main() -> i32 { 7 }\n", None);
    // Phdr 0 starts at offset 64; p_flags is at +4..+8
    elf[64 + 4..64 + 8].copy_from_slice(&7u32.to_le_bytes()); // PF_R | PF_W | PF_X
    let obs = observe_elf_bytes(&elf, None);
    assert!(!obs.ok);
    assert_eq!(obs.profile, "unknown");
    assert!(obs.diagnostics.iter().any(|d| d.code == "wx-violation"));
}

#[test]
fn reject_dynamic_et_dyn_pt_dynamic_and_pt_interp() {
    let mut elf = build_minimal_static_elf(&[0xc3]);
    // Set e_type = ET_DYN (3)
    elf[16..18].copy_from_slice(&3u16.to_le_bytes());
    // Rewrite Phdr 1 (offset 64 + 56) to PT_DYNAMIC (2)
    let ph1 = 64 + 56;
    elf[ph1..ph1 + 4].copy_from_slice(&2u32.to_le_bytes());
    let obs = observe_elf_bytes(&elf, None);
    assert!(!obs.ok);
    assert!(obs.diagnostics.iter().any(|d| d.code == "dynamic-elf-type"));
    assert!(obs.diagnostics.iter().any(|d| d.code == "dynamic-segment-present"));
    assert!(obs.diagnostics.iter().any(|d| d.code == "missing-gnu-stack"));

    // Rewrite Phdr 1 to PT_INTERP (3)
    elf[ph1..ph1 + 4].copy_from_slice(&3u32.to_le_bytes());
    let obs2 = observe_elf_bytes(&elf, None);
    assert!(!obs2.ok);
    assert!(obs2.diagnostics.iter().any(|d| d.code == "dynamic-interp-present"));
}

#[test]
fn reject_missing_and_executable_gnu_stack() {
    let mut elf = compile_checked("fn main() -> i32 { 1 }\n", None);
    // Phdr 2 is PT_GNU_STACK (for program with no rodata). Set e_phnum from 3 to 2.
    elf[56..58].copy_from_slice(&2u16.to_le_bytes());
    let obs = observe_elf_bytes(&elf, None);
    assert!(!obs.ok);
    assert_eq!(obs.profile, "unknown");
    assert!(obs.diagnostics.iter().any(|d| d.code == "missing-gnu-stack"));

    // Restore e_phnum = 3 and mark PT_GNU_STACK executable (PF_R | PF_W | PF_X = 7)
    elf[56..58].copy_from_slice(&3u16.to_le_bytes());
    let gnu_stack_flags_off = 64 + 2 * 56 + 4;
    elf[gnu_stack_flags_off..gnu_stack_flags_off + 4].copy_from_slice(&7u32.to_le_bytes());
    let obs_exec = observe_elf_bytes(&elf, None);
    assert!(!obs_exec.ok);
    assert!(obs_exec.diagnostics.iter().any(|d| d.code == "wx-violation"));
}

#[test]
fn reject_truncated_non_elf_wrong_class_and_wrong_machine() {
    let trunc = observe_elf_bytes(&[0x7f, b'E', b'L', b'F'], None);
    assert!(!trunc.ok);
    assert!(trunc.diagnostics.iter().any(|d| d.code == "elf-truncated"));

    let non_elf = observe_elf_bytes(&[0u8; 128], None);
    assert!(!non_elf.ok);
    assert!(non_elf.diagnostics.iter().any(|d| d.code == "invalid-elf-magic"));

    let mut elf32 = build_minimal_static_elf(&[0xc3]);
    elf32[4] = 1; // ELFCLASS32
    let obs32 = observe_elf_bytes(&elf32, None);
    assert!(!obs32.ok);
    assert!(obs32.diagnostics.iter().any(|d| d.code == "unsupported-elf-class"));

    let mut arm64 = build_minimal_static_elf(&[0xc3]);
    arm64[18..20].copy_from_slice(&0xb7u16.to_le_bytes()); // EM_AARCH64
    let obs_arm = observe_elf_bytes(&arm64, None);
    assert!(!obs_arm.ok);
    assert!(obs_arm.diagnostics.iter().any(|d| d.code == "unsupported-elf-machine"));
}

#[test]
fn reject_entry_outside_executable_segment_and_overlapping_loads() {
    let mut elf = compile_checked("fn main() -> i32 { 5 }\n", None);
    // Point e_entry to heap base 0x500000 (RW, not executable)
    elf[24..32].copy_from_slice(&0x500000u64.to_le_bytes());
    let obs = observe_elf_bytes(&elf, None);
    assert!(!obs.ok);
    assert!(obs.diagnostics.iter().any(|d| d.code == "entry-not-executable"));

    // Overlap RW PT_LOAD (Phdr 1) onto 0x400000
    let mut elf2 = compile_checked("fn main() -> i32 { 5 }\n", None);
    let ph1_vaddr = 64 + 56 + 16;
    elf2[ph1_vaddr..ph1_vaddr + 8].copy_from_slice(&0x400000u64.to_le_bytes());
    let obs2 = observe_elf_bytes(&elf2, None);
    assert!(!obs2.ok);
    assert!(obs2.diagnostics.iter().any(|d| d.code == "overlapping-load-segments"));
}

#[test]
fn reject_loaded_metadata_section_and_unsupported_metadata_schema() {
    let mut elf = compile_checked("fn main() -> i32 { 9 }\n", None);
    let e_shoff = u64::from_le_bytes(elf[40..48].try_into().unwrap()) as usize;
    // Section 2 is .heme.artifact; sh_flags is at +8..+16
    let sec2_flags = e_shoff + 2 * 64 + 8;
    elf[sec2_flags..sec2_flags + 8].copy_from_slice(&0x2u64.to_le_bytes()); // SHF_ALLOC
    let obs = observe_elf_bytes(&elf, None);
    assert!(!obs.ok);
    assert!(obs.diagnostics.iter().any(|d| d.code == "metadata-section-loaded"));

    // Restore sh_flags = 0 and corrupt embedded schema version
    elf[sec2_flags..sec2_flags + 8].copy_from_slice(&0u64.to_le_bytes());
    let needle = b"heme-artifact-meta-v1";
    let pos = elf.windows(needle.len()).position(|w| w == needle).unwrap();
    elf[pos + needle.len() - 1] = b'9';
    let obs_bad = observe_elf_bytes(&elf, None);
    assert!(!obs_bad.ok);
    assert!(obs_bad.diagnostics.iter().any(|d| d.code == "unsupported-metadata-schema"));
}

#[test]
fn cli_heme_artifact_observe_exit_codes_and_range_filter() {
    let heme_bin = env!("CARGO_BIN_EXE_heme");
    let src_path = temp_path("cli.heme");
    let elf_path = temp_path("cli.elf");
    let bad_path = temp_path("cli-rwx.elf");

    fs::write(
        &src_path,
        "fn helper(x: i32) -> i32 { x + 2 }\nfn main() -> i32 with args { helper(arg_count()) }\n",
    )
    .unwrap();

    // Compile via CLI `heme native`
    let build = Command::new(heme_bin)
        .args(["native", src_path.to_str().unwrap(), "-o", elf_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(build.status.success(), "heme native failed: {}", String::from_utf8_lossy(&build.stderr));

    // Observe full artifact -> exit 0
    let ok_out = Command::new(heme_bin)
        .args(["artifact", "observe", elf_path.to_str().unwrap(), "--pretty"])
        .output()
        .unwrap();
    assert_eq!(ok_out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&ok_out.stdout);
    assert!(stdout.contains("\"ok\": true"));
    assert!(stdout.contains("\"profile\": \"P2-candidate\""));
    assert!(stdout.contains("\"provenance\": \"compiled\""));
    assert!(stdout.contains("\"metadata_source\": \"sidecar_manifest\""));
    assert!(stdout.contains("\"range_id\": \"fn:helper\""));
    assert!(stdout.contains("\"range_id\": \"fn:main\""));
    assert!(stdout.contains(src_path.to_str().unwrap()));

    // Observe with --artifact and --range filter -> exit 0
    let filtered = Command::new(heme_bin)
        .args(["artifact", "observe", "--artifact", elf_path.to_str().unwrap(), "--range", "fn:helper"])
        .output()
        .unwrap();
    assert_eq!(filtered.status.code(), Some(0));
    let fstdout = String::from_utf8_lossy(&filtered.stdout);
    assert!(fstdout.contains("\"range_id\":\"fn:helper\""));
    assert!(!fstdout.contains("\"range_id\":\"fn:main\""));

    // Unknown range -> exit 1 with range-unknown diagnostic JSON
    let unknown_range = Command::new(heme_bin)
        .args(["artifact", "observe", elf_path.to_str().unwrap(), "--range", "fn:does_not_exist"])
        .output()
        .unwrap();
    assert_eq!(unknown_range.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&unknown_range.stdout).contains("\"code\":\"range-unknown\""));

    // Tampered ELF with stale sidecar -> rejects both wx-violation and sidecar-digest-mismatch
    let mut bad_bytes = fs::read(&elf_path).unwrap();
    bad_bytes[64 + 4..64 + 8].copy_from_slice(&7u32.to_le_bytes());
    fs::write(&bad_path, &bad_bytes).unwrap();
    let stale_sidecar = sidecar_manifest_path(&bad_path);
    fs::copy(sidecar_manifest_path(&elf_path), &stale_sidecar).unwrap();
    let rwx_out = Command::new(heme_bin)
        .args(["artifact", "observe", bad_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(rwx_out.status.code(), Some(1));
    let rwx_stdout = String::from_utf8_lossy(&rwx_out.stdout);
    assert!(rwx_stdout.contains("\"ok\":false"));
    assert!(rwx_stdout.contains("\"code\":\"wx-violation\""));
    assert!(rwx_stdout.contains("\"code\":\"sidecar-digest-mismatch\""));

    // Missing file -> exit 2
    let missing_out = Command::new(heme_bin)
        .args(["artifact", "observe", "/tmp/definitely-nonexistent-heme-artifact.elf"])
        .output()
        .unwrap();
    assert_eq!(missing_out.status.code(), Some(2));

    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&elf_path);
    let _ = fs::remove_file(sidecar_manifest_path(&elf_path));
    let _ = fs::remove_file(&bad_path);
    let _ = fs::remove_file(&stale_sidecar);
}

#[test]
fn sidecar_manifest_binds_to_exact_elf_digest() {
    let module = parse("fn main() -> i32 { 42 }\n").unwrap();
    typecheck(&module).unwrap();
    let path = temp_path("sidecar-bind");
    write_native_executable_with_manifest(&module, &path, Some("inline.heme")).unwrap();

    // Minimal ELF grows only by the main function's 8 bytes of deterministic slot slack.
    assert_eq!(fs::metadata(&path).unwrap().len(), 291);
    let obs = observe_elf_file(&path, None).unwrap();
    assert!(obs.ok, "unexpected diagnostics: {:?}", obs.diagnostics);
    assert_eq!(obs.metadata.metadata_source.as_deref(), Some("sidecar_manifest"));
    assert_eq!(obs.metadata.source_path.as_deref(), Some("inline.heme"));
    assert_eq!(obs.range_candidates.len(), 1);
    assert_eq!(obs.range_candidates[0].range_id, "fn:main");
    assert!(obs.range_candidates[0].slotted);
    assert_eq!(obs.range_candidates[0].capacity_bytes, Some(16));
    assert_eq!(obs.range_candidates[0].used_bytes, 8);
    assert_eq!(obs.range_candidates[0].slack_bytes, Some(8));

    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(sidecar_manifest_path(&path));
}


#[test]
fn slotted_trap_padding_counts_declared_slack_not_code_bytes() {
    let module = parse("fn main() -> i32 { 42 }\n").unwrap();
    typecheck(&module).unwrap();
    let (mut elf, mut meta) = compile_native_elf_with_metadata(&module, None).unwrap();
    let f = &meta.functions[0];
    let offset = f.file_offset as usize;
    let slack = (f.capacity_bytes.unwrap() - f.used_bytes) as usize;

    // A 0xCC byte inside the used instruction payload is not trap-padding.
    elf[offset] = 0xcc;
    meta.artifact_digest = Some(sha256_prefixed(&elf));
    let sidecar = serialize_embedded_metadata(&meta);
    let obs = observe_elf_bytes_with_sidecar(&elf, Some(&sidecar), None);
    assert!(obs.ok, "unexpected diagnostics: {:?}", obs.diagnostics);
    let range = &obs.range_candidates[0];
    assert_eq!(range.slack_bytes, Some(slack as u64));
    assert_eq!(range.trap_padding.int3_bytes, slack as u64);
    assert_eq!(range.trap_padding.trailing_int3_bytes, slack as u64);
    assert!(range.trap_padding.trap_padded_slots_detected);
    assert_eq!(obs.trap_padding.int3_bytes, slack as u64);
}

#[test]
fn reject_slotted_metadata_with_missing_or_shrunken_capacity() {
    let module = parse("fn main() -> i32 { 42 }\n").unwrap();
    typecheck(&module).unwrap();
    let (elf, meta) = compile_native_elf_with_metadata(&module, None).unwrap();
    assert!(meta.slotted);
    assert_eq!(meta.functions.len(), 1);

    let mut missing = meta.clone();
    missing.functions[0].capacity_bytes = None;
    let missing_json = serialize_embedded_metadata(&missing);
    let obs_missing = observe_elf_bytes_with_sidecar(&elf, Some(&missing_json), None);
    assert!(!obs_missing.ok);
    assert!(obs_missing.diagnostics.iter().any(|d| d.code == "invalid-slot-capacity"));

    let mut shrunken = meta.clone();
    shrunken.functions[0].capacity_bytes = Some(meta.functions[0].used_bytes - 1);
    let shrunken_json = serialize_embedded_metadata(&shrunken);
    let obs_shrunken = observe_elf_bytes_with_sidecar(&elf, Some(&shrunken_json), None);
    assert!(!obs_shrunken.ok);
    assert!(obs_shrunken.diagnostics.iter().any(|d| d.code == "invalid-slot-capacity"));
}


#[test]
fn reject_noncanonical_slot_padding_and_overlapping_ranges() {
    let module = parse("fn main() -> i32 { 42 }\n").unwrap();
    typecheck(&module).unwrap();
    let (mut elf, mut meta) = compile_native_elf_with_metadata(&module, None).unwrap();
    let f = &meta.functions[0];
    let last_slack = (f.file_offset + f.capacity_bytes.unwrap() - 1) as usize;
    elf[last_slack] = 0x90;
    meta.artifact_digest = Some(sha256_prefixed(&elf));
    let sidecar = serialize_embedded_metadata(&meta);
    let obs = observe_elf_bytes_with_sidecar(&elf, Some(&sidecar), None);
    assert!(!obs.ok);
    assert!(obs.diagnostics.iter().any(|d| d.code == "noncanonical-slot-padding"));

    let module = parse("fn id(x: i32) -> i32 { x }\nfn main() -> i32 with args { id(arg_count()) }\n").unwrap();
    typecheck(&module).unwrap();
    let (elf, mut meta) = compile_native_elf_with_metadata(&module, None).unwrap();
    assert_eq!(meta.functions.len(), 2);
    meta.functions[1].file_offset = meta.functions[0].file_offset;
    let sidecar = serialize_embedded_metadata(&meta);
    let obs = observe_elf_bytes_with_sidecar(&elf, Some(&sidecar), None);
    assert!(!obs.ok);
    assert!(obs.diagnostics.iter().any(|d| d.code == "metadata-ranges-overlap"));
}

#[test]
fn reject_deeply_nested_metadata_unbound_sidecar_page_misaligned_and_vaddr_overflow() {
    let base_elf = build_minimal_static_elf(&[0xc3]);

    // 1. Deeply nested JSON in sidecar must return a diagnostic instead of stack overflowing
    let deep_json = format!("{}{}", "[".repeat(512), "]".repeat(512));
    let obs_deep = observe_elf_bytes_with_sidecar(&base_elf, Some(deep_json.as_bytes()), None);
    assert!(!obs_deep.ok);
    assert!(obs_deep.diagnostics.iter().any(|d| d.code == "invalid-sidecar-metadata"));

    // 2. Sidecar with artifact_digest: null must be rejected as unbound
    let unbound_sidecar = br#"{"schema":"heme-artifact-meta-v1","artifact_digest":null,"target":"linux-x86_64","backend":"direct-native","abi":"heme-sysv-r15-v1","provenance":"compiled","profile_hint":"P2-candidate","source_path":null,"base_vaddr":4194304,"envelope":{"file_offset":0,"code_offset":176,"entry_offset":176,"entry_length":1},"slotted":false,"functions":[]}"#;
    let obs_unbound = observe_elf_bytes_with_sidecar(&base_elf, Some(unbound_sidecar), None);
    assert!(!obs_unbound.ok);
    assert!(obs_unbound.diagnostics.iter().any(|d| d.code == "sidecar-digest-missing"));

    // 3. Page-misaligned PT_LOAD with small p_align (0x10) must still fail segment-misaligned
    let mut mis = base_elf.clone();
    // Phdr 0: p_vaddr at 64+16, p_align at 64+48
    mis[64 + 16..64 + 24].copy_from_slice(&0x400010u64.to_le_bytes());
    mis[64 + 48..64 + 56].copy_from_slice(&0x10u64.to_le_bytes());
    let obs_mis = observe_elf_bytes(&mis, None);
    assert!(!obs_mis.ok);
    assert!(obs_mis.diagnostics.iter().any(|d| d.code == "segment-misaligned"));

    // 4. Overflowing p_vaddr + p_memsz must emit segment-vaddr-overflow
    let mut ovf = base_elf.clone();
    // Phdr 0: p_memsz at 64+40
    ovf[64 + 40..64 + 48].copy_from_slice(&u64::MAX.to_le_bytes());
    let obs_ovf = observe_elf_bytes(&ovf, None);
    assert!(!obs_ovf.ok);
    assert!(obs_ovf.diagnostics.iter().any(|d| d.code == "segment-vaddr-overflow"));
}

#[test]
fn reject_noncanonical_slot_capacity_formula() {
    let module = parse("fn main() -> i32 { 42 }\n").unwrap();
    typecheck(&module).unwrap();
    let (elf, meta) = compile_native_elf_with_metadata(&module, None).unwrap();
    let canonical_json = serialize_embedded_metadata(&meta);
    let canonical = observe_elf_bytes_with_sidecar(&elf, Some(&canonical_json), None);
    assert!(canonical.ok, "compiler-generated slot metadata must remain canonical: {:?}", canonical.diagnostics);

    let mut noncanonical = meta.clone();
    noncanonical.functions[0].used_bytes = 13;
    noncanonical.functions[0].capacity_bytes = Some(14);
    let noncanonical_json = serialize_embedded_metadata(&noncanonical);
    let obs = observe_elf_bytes_with_sidecar(&elf, Some(&noncanonical_json), None);
    assert!(!obs.ok, "used=13 capacity=14 must not be accepted");
    assert!(obs.diagnostics.iter().any(|d| d.code == "invalid-slot-capacity"));

    let mut oversized = meta.clone();
    oversized.functions[0].capacity_bytes = Some(meta.functions[0].capacity_bytes.unwrap() + 16);
    let oversized_json = serialize_embedded_metadata(&oversized);
    let obs_oversized = observe_elf_bytes_with_sidecar(&elf, Some(&oversized_json), None);
    assert!(!obs_oversized.ok);
    assert!(obs_oversized.diagnostics.iter().any(|d| d.code == "invalid-slot-capacity"));
}

#[test]
fn reject_noncanonical_slot_ordering_contiguity_and_first_position() {
    let module = parse("fn id(x: i32) -> i32 { x }\nfn main() -> i32 with args { id(arg_count()) }\n").unwrap();
    typecheck(&module).unwrap();
    let (elf, meta) = compile_native_elf_with_metadata(&module, None).unwrap();
    assert_eq!(meta.functions.len(), 2);
    let canonical_json = serialize_embedded_metadata(&meta);
    let canonical = observe_elf_bytes_with_sidecar(&elf, Some(&canonical_json), None);
    assert!(canonical.ok, "compiler-generated contiguous slots must remain canonical: {:?}", canonical.diagnostics);

    let mut first_shifted = meta.clone();
    first_shifted.functions[0].file_offset += 16;
    let first_json = serialize_embedded_metadata(&first_shifted);
    let obs_first = observe_elf_bytes_with_sidecar(&elf, Some(&first_json), None);
    assert!(!obs_first.ok);
    assert!(obs_first.diagnostics.iter().any(|d| d.code == "noncanonical-slot-layout"));

    let mut gap = meta.clone();
    gap.functions[1].file_offset += 16;
    let gap_json = serialize_embedded_metadata(&gap);
    let obs_gap = observe_elf_bytes_with_sidecar(&elf, Some(&gap_json), None);
    assert!(!obs_gap.ok);
    assert!(obs_gap.diagnostics.iter().any(|d| d.code == "noncanonical-slot-layout"));

    let mut reversed = meta.clone();
    reversed.functions.reverse();
    let reversed_json = serialize_embedded_metadata(&reversed);
    let obs_reversed = observe_elf_bytes_with_sidecar(&elf, Some(&reversed_json), None);
    assert!(!obs_reversed.ok);
    assert!(obs_reversed.diagnostics.iter().any(|d| d.code == "noncanonical-slot-layout"));

    let mut wrong_entry = meta.clone();
    wrong_entry.envelope.entry_length = 42;
    let wrong_entry_json = serialize_embedded_metadata(&wrong_entry);
    let obs_entry = observe_elf_bytes_with_sidecar(&elf, Some(&wrong_entry_json), None);
    assert!(!obs_entry.ok);
    assert!(obs_entry.diagnostics.iter().any(|d| d.code == "noncanonical-slot-layout"));

    let mut wrong_entry_offset = meta.clone();
    wrong_entry_offset.envelope.entry_offset += 1;
    let wrong_entry_offset_json = serialize_embedded_metadata(&wrong_entry_offset);
    let obs_entry_offset = observe_elf_bytes_with_sidecar(&elf, Some(&wrong_entry_offset_json), None);
    assert!(!obs_entry_offset.ok);
    assert!(obs_entry_offset.diagnostics.iter().any(|d| d.code == "noncanonical-slot-layout"));
}

#[test]
fn reject_incomplete_slotted_function_tables() {
    let module = parse("fn id(x: i32) -> i32 { x }\nfn main() -> i32 with args { id(arg_count()) }\n").unwrap();
    typecheck(&module).unwrap();
    let (elf, meta) = compile_native_elf_with_metadata(&module, None).unwrap();
    assert_eq!(meta.functions.len(), 2);
    let canonical_json = serialize_embedded_metadata(&meta);
    let canonical = observe_elf_bytes_with_sidecar(&elf, Some(&canonical_json), None);
    assert!(canonical.ok, "compiler-generated slots must remain canonical: {:?}", canonical.diagnostics);

    let mut missing_tail = meta.clone();
    missing_tail.functions.pop();
    let missing_tail_json = serialize_embedded_metadata(&missing_tail);
    let obs_tail = observe_elf_bytes_with_sidecar(&elf, Some(&missing_tail_json), None);
    assert!(!obs_tail.ok);
    assert!(obs_tail.diagnostics.iter().any(|d| d.code == "incomplete-function-table"));

    let mut cleared = meta.clone();
    cleared.functions.clear();
    let cleared_json = serialize_embedded_metadata(&cleared);
    let obs_cleared = observe_elf_bytes_with_sidecar(&elf, Some(&cleared_json), None);
    assert!(!obs_cleared.ok);
    assert!(obs_cleared.diagnostics.iter().any(|d| d.code == "incomplete-function-table"));

    let mut slotted_flag_tampered = meta.clone();
    slotted_flag_tampered.slotted = false;
    let slotted_flag_json = serialize_embedded_metadata(&slotted_flag_tampered);
    let obs_unslotted = observe_elf_bytes_with_sidecar(&elf, Some(&slotted_flag_json), None);
    assert!(!obs_unslotted.ok);
    assert!(obs_unslotted.diagnostics.iter().any(|d| d.code == "incomplete-function-table" || d.code == "noncanonical-slot-layout"));
}

#[test]
fn reject_noncanonical_location_metadata() {
    let module = parse("fn main() -> i32 { 42 }\n").unwrap();
    typecheck(&module).unwrap();
    let (elf, meta) = compile_native_elf_with_metadata(&module, None).unwrap();
    let canonical_json = serialize_embedded_metadata(&meta);
    let canonical = observe_elf_bytes_with_sidecar(&elf, Some(&canonical_json), None);
    assert!(canonical.ok, "compiler-generated location metadata must remain canonical: {:?}", canonical.diagnostics);

    let mut bad_envelope_file = meta.clone();
    bad_envelope_file.envelope.file_offset = 1;
    let json = serialize_embedded_metadata(&bad_envelope_file);
    let obs = observe_elf_bytes_with_sidecar(&elf, Some(&json), None);
    assert!(!obs.ok);
    assert!(obs.diagnostics.iter().any(|d| d.code == "noncanonical-location-metadata"));

    let mut bad_code_offset = meta.clone();
    bad_code_offset.envelope.code_offset += 1;
    let json = serialize_embedded_metadata(&bad_code_offset);
    let obs = observe_elf_bytes_with_sidecar(&elf, Some(&json), None);
    assert!(!obs.ok);
    assert!(obs.diagnostics.iter().any(|d| d.code == "noncanonical-location-metadata"));

    let mut bad_base = meta.clone();
    bad_base.base_vaddr += 1;
    let json = serialize_embedded_metadata(&bad_base);
    let obs = observe_elf_bytes_with_sidecar(&elf, Some(&json), None);
    assert!(!obs.ok);
    assert!(obs.diagnostics.iter().any(|d| d.code == "noncanonical-location-metadata"));

    let mut bad_vaddr = meta.clone();
    bad_vaddr.functions[0].vaddr += 1;
    let json = serialize_embedded_metadata(&bad_vaddr);
    let obs = observe_elf_bytes_with_sidecar(&elf, Some(&json), None);
    assert!(!obs.ok);
    assert!(obs.diagnostics.iter().any(|d| d.code == "noncanonical-location-metadata"));

    let mut bad_relative = meta.clone();
    bad_relative.functions[0].image_relative_va += 1;
    let json = serialize_embedded_metadata(&bad_relative);
    let obs = observe_elf_bytes_with_sidecar(&elf, Some(&json), None);
    assert!(!obs.ok);
    assert!(obs.diagnostics.iter().any(|d| d.code == "noncanonical-location-metadata"));

    let mut impossible_envelope = meta.clone();
    impossible_envelope.envelope.entry_length = u64::MAX;
    let json = serialize_embedded_metadata(&impossible_envelope);
    let obs = observe_elf_bytes_with_sidecar(&elf, Some(&json), None);
    assert!(!obs.ok);
    assert!(obs.diagnostics.iter().any(|d| d.code == "noncanonical-location-metadata"));
}

fn edit_fixture() -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let dir = temp_path("edit");
    fs::create_dir(&dir).unwrap();
    let base = dir.join("before.heme");
    let next = dir.join("after.heme");
    let program = dir.join("original");
    let old = "fn add(n: i32) -> i32 { n + 40 }\nfn main() -> i32 with args { add(arg_count()) }\n";
    fs::write(&base, old).unwrap();
    fs::write(&next, old.replace("40", "41")).unwrap();
    let module = parse(old).unwrap();
    typecheck(&module).unwrap();
    write_native_executable_with_manifest(&module, &program, base.to_str()).unwrap();
    (dir, base, next, program)
}

#[test]
fn source_verified_artifact_edits_are_atomic_reversible_and_digest_bound() {
    use heme::artifact::edit::{apply, rollback, verify};
    let (dir, base, next, original) = edit_fixture();
    let old = fs::read(&original).unwrap();
    let meta = fs::read(sidecar_manifest_path(&original)).unwrap();
    let bundle = dir.join("change");
    assert_eq!(verify(&original, &base).unwrap(), sha256_prefixed(&old));
    assert!(verify(&original, &next).is_err());
    let digest = apply(&original, &base, &next, "fn:add", &bundle).unwrap();
    let result = bundle.join("program");
    let receipt = fs::read(bundle.join("receipt.json")).unwrap();
    assert_eq!(sha256_prefixed(&receipt), digest);
    assert_eq!(fs::read(&original).unwrap(), old);
    assert_eq!(fs::read(sidecar_manifest_path(&original)).unwrap(), meta);
    assert_eq!(fs::read(&result).unwrap().len(), old.len());
    assert_eq!(
        verify(&result, &next).unwrap(),
        sha256_prefixed(&fs::read(&result).unwrap())
    );
    assert!(verify(&result, &base).is_err());
    let undo = dir.join("undo");
    assert!(rollback(&bundle, &sha256_prefixed(b"wrong"), &undo).is_err());
    assert!(!undo.exists());

    // Changed receipts and stale or swapped snapshots cannot be rolled back.
    for name in [
        "program",
        "previous",
        "program.heme-artifact.json",
        "previous.heme-artifact.json",
        "receipt.json",
    ] {
        let path = bundle.join(name);
        let bytes = fs::read(&path).unwrap();
        let mut corrupt = bytes.clone();
        corrupt[1] ^= 1;
        fs::write(&path, corrupt).unwrap();
        assert!(rollback(&bundle, &digest, &undo).is_err(), "{name}");
        assert!(!undo.exists());
        fs::write(&path, bytes).unwrap();
    }
    let inverse = rollback(&bundle, &digest, &undo).unwrap();
    assert_eq!(fs::read(undo.join("program")).unwrap(), old);
    assert_eq!(
        fs::read(sidecar_manifest_path(&undo.join("program"))).unwrap(),
        meta
    );
    let redo = dir.join("redo");
    rollback(&undo, &inverse, &redo).unwrap();
    assert_eq!(
        fs::read(redo.join("program")).unwrap(),
        fs::read(&result).unwrap()
    );
    if cfg!(target_os = "linux") {
        for (exe, expected) in [(&original, 41), (&result, 42), (&undo.join("program"), 41)] {
            assert_eq!(Command::new(exe).status().unwrap().code(), Some(expected));
        }
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn edit_rejects_foreign_changes_stale_sources_and_noncanonical_manifests() {
    use heme::artifact::edit::{apply, verify};
    let (dir, base, next, original) = edit_fixture();
    let out = dir.join("result");
    for (old, replacement, range) in [
        (&base, &base, "fn:add"),
        (&next, &base, "fn:add"),
        (&base, &next, "fn:main"),
        (&base, &next, "fn:missing"),
    ] {
        assert!(apply(&original, old, replacement, range, &out).is_err());
    }
    let source = fs::read_to_string(&next).unwrap();
    for bad in [
        source.replace("n + 41", "n * n + 123456"),
        source.replace("add(arg_count())", "add(arg_count()) + 1"),
        source.replace("i32 { n +", "i32 with args { n +"),
        source.replace("n: i32", "x: i32").replace("n +", "x +"),
        source.clone() + "fn hidden() -> i32 { 3 }",
        source.clone() + "this is malformed",
    ] {
        fs::write(&next, &bad).unwrap();
        assert!(
            apply(&original, &base, &next, "fn:add", &out).is_err(),
            "{bad}"
        );
        assert!(!out.exists());
    }
    fs::write(&next, source).unwrap();
    let manifest = sidecar_manifest_path(&original);
    let valid = fs::read_to_string(&manifest).unwrap();
    for bad in [
        valid.replacen('{', "{\"schema\":\"ignored\",", 1),
        valid.replacen("module_digest", "old_metadata", 1),
        valid.replacen("\"profile_hint\":\"", "\"profile_hint\":\"modified-", 1),
        valid.replacen("\"base_vaddr\":", "\"base_vaddr\":0", 1),
    ] {
        fs::write(&manifest, bad).unwrap();
        assert!(verify(&original, &base).is_err());
        assert!(apply(&original, &base, &next, "fn:add", &out).is_err());
        assert!(!out.exists());
    }
    // A matching file digest alone does not establish compiler provenance.
    fs::write(&manifest, &valid).unwrap();
    let obs = observe_elf_file(&original, Some("fn:add")).unwrap();
    let mut changed = fs::read(&original).unwrap();
    let hash = sha256_prefixed(&changed);
    changed[obs.range_candidates[0].file_offset as usize] ^= 1;
    fs::write(&manifest, valid.replace(&hash, &sha256_prefixed(&changed))).unwrap();
    fs::write(&original, changed).unwrap();
    assert!(observe_elf_file(&original, None).unwrap().ok);
    assert!(verify(&original, &base).is_err());
    assert!(!out.exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn edit_directory_publication_never_replaces_an_existing_destination() {
    use heme::artifact::edit::{apply, verify};
    let (dir, base, next, original) = edit_fixture();
    let out = dir.join("result");
    fs::create_dir(&out).unwrap();
    let publish = || apply(&original, &base, &next, "fn:add", &out);
    assert!(publish().is_err());
    fs::remove_dir(&out).unwrap();
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4).map(|_| scope.spawn(publish)).collect();
        let successful = threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(Result::is_ok)
            .count();
        assert_eq!(successful, 1);
    });
    verify(&out.join("program"), &next).unwrap();
    assert!(fs::read_dir(&dir).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".heme-edit-")
    }));
    fs::remove_dir_all(&dir).unwrap();
}
