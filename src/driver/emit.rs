//! Output handling for explicit compiler targets.
use super::Scratch;
use heme::artifact::sidecar_manifest_path;
use heme::compiler::ownership::Policy;
use heme::compiler::{WasmTarget, compile_wasm_with_target, diagnostics::CheckedFile};
use heme::component::{compile_component_with_target, generate_wit};
use heme::llvm::{LlvmTarget, compile_llvm_ir_for_target, write_llvm_executable_for_target};
use heme::native::write_native_executable_with_manifest;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub(super) fn check_destination(
    out: &Path,
    file: &CheckedFile,
    links: &[PathBuf],
) -> Result<(), String> {
    // Compare file identities, including hard links and symlinks in parent
    // directories. Publication always renames a fresh file over the old name.
    let dest = match fs::metadata(out) {
        Ok(dest) if dest.is_file() => dest,
        Ok(_) => return Err(format!("output {} is not a regular file", out.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot inspect output {}: {e}", out.display())),
    };
    for input in file.sources.iter().chain(links) {
        let meta = fs::metadata(input)
            .map_err(|e| format!("cannot inspect input {}: {e}", input.display()))?;
        if (meta.dev(), meta.ino()) == (dest.dev(), dest.ino()) {
            return Err(format!(
                "output {} would overwrite input {}",
                out.display(),
                input.display()
            ));
        }
    }
    Ok(())
}

struct Output {
    path: PathBuf,
    links: Vec<PathBuf>,
    wasm: WasmTarget,
    llvm: LlvmTarget,
}

impl Output {
    fn parse(cmd: &str, input: &Path, options: &[String]) -> Result<Self, String> {
        let mut path = None;
        let mut links = Vec::new();
        let mut target = None;
        let mut flags = options.iter();
        while let Some(flag) = flags.next() {
            let mut value = || {
                flags
                    .next()
                    .filter(|v| !v.is_empty() && !v.starts_with('-'))
                    .ok_or_else(|| format!("{flag} needs a value"))
            };
            match flag.as_str() {
                "-o" if path.is_none() => path = Some(PathBuf::from(value()?)),
                "--link" if cmd == "llvm" => links.push(PathBuf::from(value()?)),
                "--target"
                    if target.is_none()
                        && matches!(cmd, "compile" | "component" | "llvm" | "llvm-ir") =>
                {
                    target = Some(value()?.as_str());
                }
                _ => return Err(format!("unexpected or repeated {cmd} option {flag:?}")),
            }
        }
        let mut wasm = WasmTarget::Wasm32;
        let mut llvm = LlvmTarget::host();
        if let Some(t) = target {
            if matches!(cmd, "compile" | "component") {
                wasm = match t {
                    "wasm32" => WasmTarget::Wasm32,
                    "wasm64" => WasmTarget::Wasm64,
                    _ => {
                        return Err(format!(
                            "unknown wasm target {t:?} (expected wasm32 or wasm64)"
                        ));
                    }
                };
            } else {
                llvm = match t {
                    "host" => LlvmTarget::host(),
                    "linux-x86_64" => LlvmTarget::LinuxX86_64,
                    "linux-x86_64-libc" => LlvmTarget::LinuxX86_64Libc,
                    "macos-arm64" => LlvmTarget::MacOsArm64,
                    "macos-x86_64" => LlvmTarget::MacOsX86_64,
                    _ => return Err(format!("unknown LLVM target {t:?}")),
                };
            }
        }
        let path = path.unwrap_or_else(|| {
            input.with_extension(match cmd {
                "compile" => "wasm",
                "component" => "component.wasm",
                "wit" => "wit",
                "llvm-ir" => "ll",
                _ if input.extension().is_none() => "out",
                _ => "",
            })
        });
        Ok(Self {
            path,
            links,
            llvm,
            wasm,
        })
    }
}

fn install(source: &Path, out: &Path) -> Result<(), String> {
    fs::rename(source, out).map_err(|e| format!("cannot install {}: {e}", out.display()))
}

fn generate(cmd: &str, input: &str, opt: &Output, policy: &Policy) -> Result<u64, String> {
    let checked = super::project::checked(Path::new(input), policy).map_err(|e| e.to_string())?;
    let out = &opt.path;
    check_destination(out, &checked, &opt.links)?;
    let module = &checked.module;
    if cmd == "native" {
        check_destination(&sidecar_manifest_path(out), &checked, &opt.links)?;
        write_native_executable_with_manifest(module, out, Some(input))
            .map_err(|e| e.to_string())?;
    } else {
        let temp = Scratch::new(out.parent().unwrap_or_else(|| Path::new(".")))?;
        let staged = temp.0.join("output");
        if cmd == "llvm" {
            // This command deliberately retains a sibling IR file. Stage both
            // so a failed link leaves the previous executable and IR untouched.
            let ir = out.with_extension("ll");
            if ir == *out
                || (cfg!(target_os = "macos")
                    && out
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("ll")))
            {
                return Err("executable and LLVM IR need distinct paths".into());
            }
            check_destination(&ir, &checked, &opt.links)?;
            write_llvm_executable_for_target(module, &staged, &opt.links, opt.llvm)
                .map_err(|e| e.to_string())?;
            install(&staged.with_extension("ll"), &ir)?;
        } else {
            let data = match cmd {
                "compile" => compile_wasm_with_target(module, opt.wasm),
                "component" => compile_component_with_target(module, opt.wasm),
                "wit" => generate_wit(module).map(String::into_bytes),
                "llvm-ir" => compile_llvm_ir_for_target(module, opt.llvm).map(String::into_bytes),
                _ => unreachable!(),
            }
            .map_err(|e| e.to_string())?;
            fs::write(&staged, data)
                .map_err(|e| format!("failed to write {}: {e}", out.display()))?;
        }
        install(&staged, out)?;
    }
    fs::metadata(out)
        .map(|meta| meta.len())
        .map_err(|e| e.to_string())
}

pub(crate) fn command(args: &[String], policy: &Policy) -> Result<u8, (u8, String)> {
    let cmd = args[0].as_str();
    let (entry, constraints) =
        super::project::prepare(Path::new(&args[1]), policy).map_err(|e| (1, e))?;
    let policy = &constraints;
    let input = entry
        .to_str()
        .ok_or((1, "expected UTF-8 entry path".to_owned()))?;
    let opt = Output::parse(cmd, &entry, &args[2..]).map_err(|e| (2, e))?;
    super::policy::check_links(policy, &opt.links)?;
    let size = generate(cmd, input, &opt, policy).map_err(|e| (1, e))?;
    println!("wrote {} ({size} bytes)", opt.path.display());
    Ok(0)
}
