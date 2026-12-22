//! Host build and run commands. Explicit native/llvm commands remain available
//! for cross-compilation, IR inspection and machine-artifact operations.
use heme::compiler::ownership::Policy;
use heme::compiler::{ModuleAst, Type};
use heme::llvm::{self, LlvmTarget};
use heme::native;
use std::ffi::OsString;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::Command;

mod cache;
pub(super) mod emit;
pub(super) mod evaluate;
pub(super) mod gpu;
pub(super) mod laws;
pub(super) mod merge;
pub(super) mod policy;
pub(super) mod project;
pub(super) mod standard;

struct Scratch(PathBuf);

impl Scratch {
    fn new(parent: &Path) -> Result<Self, String> {
        let mut builder = DirBuilder::new();
        builder.mode(0o700);
        for attempt in 0..128 {
            let dir = parent.join(format!(".heme-{}-{attempt}", std::process::id()));
            match builder.create(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("cannot create {}: {e}", dir.display())),
            }
        }
        Err(format!(
            "cannot allocate a temporary directory in {}",
            parent.display()
        ))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(PartialEq, Eq, Copy, Clone)]
enum Backend {
    Native,
    Llvm,
}

#[derive(Default)]
struct Options {
    backend: Option<Backend>,
    links: Vec<PathBuf>,
    output: Option<PathBuf>,
    no_cache: bool,
}

impl Options {
    fn parse(args: &[String], run: bool) -> Result<Self, String> {
        let mut opts = Self::default();
        let mut args = args.iter();
        while let Some(flag) = args.next() {
            let mut value = || {
                args.next()
                    .filter(|s| !s.starts_with('-') && !s.is_empty())
                    .ok_or_else(|| format!("{flag} needs a value"))
            };
            match flag.as_str() {
                "--link" => opts.links.push(value()?.into()),
                "--backend" if opts.backend.is_none() => {
                    opts.backend = Some(match value()?.as_str() {
                        "native" => Backend::Native,
                        "llvm" => Backend::Llvm,
                        other => {
                            return Err(format!(
                                "unknown backend {other:?} (expected native or llvm)"
                            ));
                        }
                    });
                }
                "-o" if !run && opts.output.is_none() => opts.output = Some(value()?.into()),
                "--no-cache" if run => opts.no_cache = true,
                _ if run => {
                    return Err(format!(
                        "unexpected option {flag:?}. Pass program arguments after --"
                    ));
                }
                _ => return Err(format!("unexpected build option {flag:?}")),
            }
        }
        Ok(opts)
    }

    fn backend(&self, module: &ModuleAst) -> Result<Backend, String> {
        let native_host = cfg!(all(target_os = "linux", target_arch = "x86_64"));
        if !native_host
            && !cfg!(all(
                target_os = "macos",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))
        {
            return Err(
                "unsupported host. Use compile for WebAssembly or an explicit LLVM target".into(),
            );
        }
        let ffi = !module.foreigns.is_empty() || !self.links.is_empty();
        let default = if native_host && !ffi {
            Backend::Native
        } else {
            Backend::Llvm
        };
        let backend = self.backend.unwrap_or(default);
        if backend == Backend::Native {
            if !native_host {
                return Err(
                    "direct native produces x86-64 Linux ELF. Use --backend llvm on this host"
                        .into(),
                );
            }
            if ffi {
                return Err("foreign functions and --link require --backend llvm".into());
            }
        }
        Ok(backend)
    }
}

fn build_llvm(module: &ModuleAst, bin: &Path, opts: &Options) -> Result<(), String> {
    llvm::write_llvm_executable_for_target(module, bin, &opts.links, LlvmTarget::host())
        .map_err(|e| e.to_string())
}

fn checked(
    input: &Path,
    policy: &Policy,
) -> Result<heme::compiler::diagnostics::CheckedFile, String> {
    let file = project::checked(input, policy).map_err(|e| e.to_string())?;
    if !file.module.functions.iter().any(|f| {
        f.name == "main"
            && f.params.is_empty()
            && matches!(
                f.return_type,
                Type::I32 | Type::I64 | Type::Bool | Type::Unit
            )
    }) {
        return Err(
            "a host executable needs a parameterless main returning i32, i64, bool or unit"
                .to_string(),
        );
    }
    Ok(file)
}

fn execute(input: &Path, opts: &Options, args: &[OsString], policy: &Policy) -> Result<u8, String> {
    let dir = Scratch::new(&std::env::temp_dir())?;
    let bin = dir.0.join("program");
    let llvm = opts.backend == Some(Backend::Llvm)
        || (opts.backend.is_none() && cfg!(target_os = "macos"));
    let cache = if llvm && !opts.no_cache && opts.links.is_empty() && !policy.active() {
        cache::Cache::open(input)
    } else {
        None
    };
    if !cache.as_ref().is_some_and(|cache| cache.restore(&bin)) {
        let file = checked(input, policy)?;
        let module = &file.module;
        match opts.backend(module)? {
            Backend::Native => {
                native::write_native_executable(module, &bin).map_err(|e| e.to_string())?
            }
            Backend::Llvm => {
                build_llvm(module, &bin, opts)?;
                if let Some(cache) = cache {
                    // Never associate a binary with stale or externally supplied
                    // inputs if a file changed between the probe and the build.
                    if module.foreigns.is_empty() && file.source_digest == cache.source_digest {
                        cache.store(&bin);
                    }
                }
            }
        }
    }
    let status = Command::new(&bin)
        .arg0(input.with_extension(""))
        .args(args)
        .status()
        .map_err(|e| format!("cannot execute {}: {e}", bin.display()))?;
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(1)) as u8)
}

fn build(
    input: &Path,
    file: &heme::compiler::diagnostics::CheckedFile,
    opts: &Options,
) -> Result<u8, String> {
    let module = &file.module;
    let out = opts.output.clone().unwrap_or_else(|| {
        if input.extension().is_some() {
            input.with_extension("")
        } else {
            input.with_extension("out")
        }
    });
    emit::check_destination(&out, file, &opts.links)?;
    match opts.backend(module)? {
        Backend::Native => {
            emit::check_destination(
                &heme::artifact::sidecar_manifest_path(&out),
                file,
                &opts.links,
            )?;
            native::write_native_executable_with_manifest(module, &out, input.to_str())
                .map_err(|e| e.to_string())?
        }
        Backend::Llvm => {
            // Keep the intermediate IR private and publish a complete executable
            // in a single rename, even when replacing a running program.
            let dir = Scratch::new(out.parent().unwrap_or_else(|| Path::new(".")))?;
            let bin = dir.0.join("program");
            build_llvm(module, &bin, opts)?;
            fs::rename(bin, &out).map_err(|e| format!("cannot install {}: {e}", out.display()))?;
        }
    }
    let bytes = fs::metadata(&out).map_err(|e| e.to_string())?.len();
    println!("wrote {} ({bytes} bytes)", out.display());
    Ok(0)
}

pub(super) fn host_command(
    args: &[String],
    program_args: &[OsString],
    policy: &Policy,
) -> Result<u8, (u8, String)> {
    let run = args[0] == "run";
    let opts = Options::parse(&args[2..], run).map_err(|e| (2, e))?;
    let (entry, constraints) = project::prepare(Path::new(&args[1]), policy).map_err(|e| (1, e))?;
    let input = entry.as_path();
    let policy = &constraints;
    policy::check_links(policy, &opts.links)?;
    if run {
        execute(input, &opts, program_args, policy)
    } else {
        checked(input, policy).and_then(|file| build(input, &file, &opts))
    }
    .map_err(|e| (1, e))
}
