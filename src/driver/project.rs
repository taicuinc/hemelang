//! Offline path packages. Read the declared graph into a snapshot, compare
//! every dependency with the lock, then type check those exact bytes.
//! Resolving a dependency never runs a command or downloads executable code.
use super::{Scratch, policy::effects};
use heme::compiler::{
    diagnostics::{self, CheckedFile, Diagnostic},
    ownership::Policy,
    sources::{self, Snapshot},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

const MANIFEST: &str = "heme.json";
const LOCK: &str = "heme.lock";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    name: String,
    version: String,
    entry: String,
    #[serde(default)]
    allow: Vec<String>,
    #[serde(default)]
    dependencies: Vec<Dependency>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Dependency {
    name: String,
    version: String,
    path: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lock {
    format: u32,
    packages: Vec<Pin>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    name: String,
    version: String,
    sha256: String,
    dependencies: Vec<String>,
}

impl Lock {
    fn load(root: &Path, required: bool) -> Result<Self, String> {
        let path = root.join(LOCK);
        if !required
            && fs::symlink_metadata(&path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            return Ok(Self {
                format: 1,
                packages: vec![],
            });
        }
        let lock: Self = serde_json::from_str(&read(&path)?)
            .map_err(|e| format!("invalid {}: {e}", path.display()))?;
        if lock.format != 1 || lock.packages.windows(2).any(|w| w[0].name >= w[1].name) {
            return Err(format!(
                "unsupported format, unsorted or duplicate package in {}",
                path.display()
            ));
        }
        Ok(lock)
    }

    fn matches(&self, root: &Path, expected: &Self) -> Result<(), String> {
        if self != expected {
            return Err(format!(
                "dependency graph differs from {}. Inspect the changes before using heme pkg lock",
                root.join(LOCK).display()
            ));
        }
        Ok(())
    }

    // Project the snapshot onto selected roots, including shared transitive
    // dependencies. A changed pin on any surviving path must fail the edit.
    fn retain_closure(&mut self, roots: &[Dependency]) -> Result<(), String> {
        let edges: BTreeMap<_, _> = self
            .packages
            .iter()
            .map(|p| (p.name.as_str(), &p.dependencies))
            .collect();
        let mut todo: Vec<_> = roots.iter().map(|d| d.name.as_str()).collect();
        let mut keep = BTreeSet::new();
        while let Some(name) = todo.pop() {
            if keep.insert(name.to_owned()) {
                let children = edges
                    .get(name)
                    .ok_or_else(|| format!("missing locked dependency {name}"))?;
                todo.extend(children.iter().map(String::as_str));
            }
        }
        self.packages.retain(|p| keep.contains(&p.name));
        Ok(())
    }
}

fn valid_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphabetic()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn valid_version(v: &str) -> bool {
    v.split('.').count() == 3
        && v.split('.').all(|part| {
            part.bytes().all(|b| b.is_ascii_digit())
                && part.parse::<u32>().is_ok()
                && (part.len() == 1 || !part.starts_with('0'))
        })
}

fn read(path: &Path) -> Result<String, String> {
    let error = |e: io::Error| format!("cannot read {}: {e}", path.display());
    if !fs::symlink_metadata(path).map_err(error)?.is_file() {
        return Err(format!("expected a regular file at {}", path.display()));
    }
    fs::read_to_string(path).map_err(error)
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(path).map_err(|e| format!("cannot resolve {}: {e}", path.display()))
}

fn load(root: &Path) -> Result<Manifest, String> {
    let path = root.join(MANIFEST);
    let raw = read(&path)?;
    let mut m: Manifest =
        serde_json::from_str(&raw).map_err(|e| format!("invalid {}: {e}", path.display()))?;
    if !valid_name(&m.name) || !valid_version(&m.version) {
        return Err(format!(
            "invalid package name or version in {}",
            path.display()
        ));
    }
    if Path::new(&m.entry).is_absolute() || !m.entry.ends_with(".heme") {
        return Err(format!(
            "expected a relative .heme entry in {}",
            path.display()
        ));
    }
    effects(m.allow.iter().map(String::as_str))?;
    m.dependencies.sort_by(|a, b| a.name.cmp(&b.name));
    let mut seen = BTreeSet::new();
    for d in &m.dependencies {
        if !valid_name(&d.name)
            || !seen.insert(&d.name)
            || !valid_version(&d.version)
            || d.path.is_empty()
            || Path::new(&d.path).is_absolute()
            || d.path.contains("://")
        {
            return Err(format!(
                "invalid or duplicate local dependency {:?} in {}",
                d.name,
                path.display()
            ));
        }
    }
    Ok(m)
}

fn source_path(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let resolved = canonical(path)?;
    if !resolved.starts_with(root) || resolved.extension().is_none_or(|e| e != "heme") {
        return Err(format!(
            "source {} is outside {} or lacks a .heme extension",
            path.display(),
            root.display()
        ));
    }
    for parent in resolved.ancestors().skip(1).take_while(|d| *d != root) {
        if parent.join(MANIFEST).exists() {
            return Err(format!(
                "use a pkg: import to cross the package boundary at {}",
                parent.display()
            ));
        }
    }
    Ok(resolved)
}

struct Package {
    root: PathBuf,
    entry: PathBuf,
    manifest: Manifest,
    allowed: BTreeSet<String>,
}

#[derive(Default)]
struct Graph {
    packages: BTreeMap<String, Package>,
    files: Snapshot,
    owners: BTreeMap<PathBuf, String>,
    active: BTreeSet<PathBuf>,
}

impl Graph {
    fn resolve(root: &Path, manifest: &Manifest) -> Result<Self, String> {
        let mut graph = Self::default();
        graph.visit(root.to_owned(), manifest.clone())?;
        Ok(graph)
    }

    fn visit(&mut self, root: PathBuf, m: Manifest) -> Result<(), String> {
        if self.active.len() >= 128 || !self.active.insert(root.clone()) {
            return Err(format!(
                "package cycle or excessive nesting at {}",
                root.display()
            ));
        }
        if let Some(other) = self.packages.get(&m.name) {
            if other.root != root {
                return Err(format!(
                    "dependency {} resolves to two different packages",
                    m.name
                ));
            }
            self.active.remove(&root);
            return Ok(());
        }
        let name = m.name.clone();
        let entry = source_path(&root, &root.join(&m.entry))?;
        let allowed = effects(m.allow.iter().map(String::as_str))?;
        for dep in &m.dependencies {
            let dir = canonical(&root.join(&dep.path))?;
            let child = load(&dir)?;
            if child.name != dep.name || child.version != dep.version {
                return Err(format!(
                    "expected {}@{} in {}, found {}@{}",
                    dep.name,
                    dep.version,
                    dir.display(),
                    child.name,
                    child.version
                ));
            }
            self.visit(dir, child)?;
        }
        self.active.remove(&root);
        if self.packages.contains_key(&name) {
            return Err(format!("dependency has the same package name as {name}"));
        }
        self.packages.insert(
            name.clone(),
            Package {
                root,
                entry: entry.clone(),
                manifest: m,
                allowed,
            },
        );
        // Projects may edit their application freely. Snapshot dependencies
        // while locking. Read the application when checking or compiling it.
        if !self.active.is_empty() {
            self.collect(&name, &entry)?;
        }
        Ok(())
    }

    fn collect(&mut self, name: &str, entry: &Path) -> Result<(), String> {
        let owner = &self.packages[name];
        let mut todo = vec![entry.to_owned()];
        while let Some(path) = todo.pop() {
            if let Some(previous) = self.owners.get(&path) {
                if previous != name {
                    return Err(format!("{} belongs to two packages", path.display()));
                }
                continue;
            }
            let bytes = read(&path)?;
            let imports =
                sources::imports(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            for import in imports {
                if let Some(module) = import.strip_prefix("std:") {
                    if sources::standard(module).is_none() {
                        return Err(format!("unknown standard module {import}"));
                    }
                    continue;
                }
                let resolved = if let Some(dep) = import.strip_prefix("pkg:") {
                    if !owner.manifest.dependencies.iter().any(|d| d.name == dep) {
                        return Err(format!("{name} does not declare dependency {dep}"));
                    }
                    self.packages[dep].entry.clone()
                } else {
                    if Path::new(&import).is_absolute() || import.contains(':') {
                        return Err(format!("expected a local relative import, got {import:?}"));
                    }
                    let mut dest = path.parent().unwrap().join(&import);
                    if dest.extension().is_none() {
                        dest.set_extension("heme");
                    }
                    let src = source_path(&owner.root, &dest)?;
                    todo.push(src.clone());
                    src
                };
                self.files.edges.insert((path.clone(), import), resolved);
            }
            self.owners.insert(path.clone(), name.to_owned());
            self.files.files.insert(path, bytes);
        }
        Ok(())
    }

    fn lock(&self, root: &Path) -> Lock {
        fn feed(h: &mut Sha256, bytes: &[u8]) {
            h.update((bytes.len() as u64).to_le_bytes());
            h.update(bytes);
        }
        let mut packages = vec![];
        for (name, p) in &self.packages {
            if p.root == root {
                continue;
            }
            let m = &p.manifest;
            let mut h = Sha256::new();
            h.update(b"heme-path-package-v1\0");
            feed(&mut h, &serde_json::to_vec(m).unwrap());
            let relative = |path: &Path| {
                path.strip_prefix(&p.root)
                    .unwrap()
                    .as_os_str()
                    .as_encoded_bytes()
                    .to_vec()
            };
            feed(&mut h, &relative(&p.entry));
            for (path, owner) in &self.owners {
                if owner != name {
                    continue;
                }
                h.update([0]);
                feed(&mut h, &relative(path));
                feed(&mut h, self.files.files[path].as_bytes());
            }
            // Bind the resolution of local imports as well as file bytes.
            // A symlink can change targets without changing the set of files.
            for ((path, import), resolved) in &self.files.edges {
                if self.owners[path] == *name && !import.starts_with("pkg:") {
                    h.update([1]);
                    feed(&mut h, &relative(path));
                    feed(&mut h, import.as_bytes());
                    feed(&mut h, &relative(resolved));
                }
            }
            packages.push(Pin {
                name: name.clone(),
                version: m.version.clone(),
                sha256: super::cache::hex(&h.finalize()),
                dependencies: m.dependencies.iter().map(|d| d.name.clone()).collect(),
            });
        }
        Lock {
            format: 1,
            packages,
        }
    }

    fn validate(&self, root: &Path, required: bool) -> Result<(), String> {
        let expected = Lock::load(root, required || self.packages.len() > 1)?;
        self.lock(root).matches(root, &expected)
    }
}

fn locate(input: &Path) -> Option<PathBuf> {
    if input.is_dir() {
        return Some(input.into());
    }
    // An entry symlink in a project must be confined to its own root.
    // Looking up the final target first would lose that information.
    // Walk the spelling as supplied, before following a symlink in any
    // subdirectory. Canonicalizing the parent first could skip its project.
    let full = std::env::current_dir().ok()?.join(input);
    for parent in full.ancestors().skip(1) {
        if fs::symlink_metadata(parent.join(MANIFEST)).is_ok() {
            return Some(parent.to_owned());
        }
    }
    let path = canonical(input).ok()?;
    path.ancestors()
        .skip(1)
        .find(|p| fs::symlink_metadata(p.join(MANIFEST)).is_ok())
        .map(Path::to_owned)
}

// Directory invocations use the declared entry's output name. A project
// always enforces strict checking, also when invoked by the source path.
pub(super) fn prepare(input: &Path, policy: &Policy) -> Result<(PathBuf, Policy), String> {
    let mut effective = policy.clone();
    if let Some(dir) = locate(input) {
        effective.strict = true;
        if input.is_dir() {
            let root = canonical(&dir)?;
            let entry = source_path(&root, &root.join(load(&root)?.entry))?;
            return Ok((entry, effective));
        }
    } else if policy.locked {
        return Err("--locked requires a project with heme.json".into());
    }
    Ok((input.to_owned(), effective))
}

pub(crate) fn checked(input: &Path, policy: &Policy) -> Result<CheckedFile, Diagnostic> {
    let package_error = |message: String| Diagnostic {
        file: input.into(),
        position: None,
        phase: "package",
        function: None,
        message,
    };
    let Some(dir) = locate(input) else {
        if policy.locked {
            return Err(package_error(
                "--locked requires a project with heme.json".into(),
            ));
        }
        let file = diagnostics::check_file(input)?;
        file.enforce(policy)?;
        return Ok(file);
    };
    let root = canonical(&dir).map_err(package_error)?;
    let manifest = load(&root).map_err(package_error)?;
    let mut graph = Graph::resolve(&root, &manifest).map_err(package_error)?;
    graph
        .validate(&root, policy.locked)
        .map_err(package_error)?;
    let package = &graph.packages[&manifest.name];
    let entry = if input.is_dir() {
        package.entry.clone()
    } else {
        source_path(&root, input).map_err(package_error)?
    };
    let mut allow = package.allowed.clone();
    if let Some(cli) = &policy.allow {
        allow.retain(|v| cli.contains(v));
    }
    graph
        .collect(&manifest.name, &entry)
        .map_err(package_error)?;
    let mut file = diagnostics::check_snapshot(&entry, &graph.files)?;
    file.enforce(&Policy {
        strict: true,
        allow: Some(allow),
        locked: policy.locked,
    })?;
    for (i, f) in file.module.functions.iter().enumerate() {
        let (path, pos) = file.function_origin(i);
        if let Some(name) = graph.owners.get(path) {
            let package = &graph.packages[name];
            for effect in &f.effects {
                if !package.allowed.contains(effect) {
                    return Err(Diagnostic {
                        file: path.into(),
                        position: Some(pos),
                        phase: "policy",
                        function: Some(f.name.clone()),
                        message: format!("package {name} does not authorize effect {effect}"),
                    });
                }
            }
        }
    }
    // The destination guard also protects unused pinned dependencies and
    // both metadata files. Built-in modules have no filesystem destination.
    file.sources = graph.files.files.into_keys().collect();
    for p in graph.packages.into_values() {
        file.sources.push(p.root.join(MANIFEST));
        let lock = p.root.join(LOCK);
        if lock.exists() {
            file.sources.push(lock);
        }
    }
    Ok(file)
}

fn pretty(value: &impl Serialize) -> String {
    let mut text = serde_json::to_string_pretty(value).unwrap();
    text.push('\n');
    text
}

fn publish(root: &Path, name: &str, bytes: &str, replace: bool) -> Result<(), String> {
    let dest = root.join(name);
    let tmp = Scratch::new(root)?;
    let path = tmp.0.join("new");
    let error = |e| format!("cannot write {}: {e}", dest.display());
    let mut f = fs::File::create_new(&path).map_err(error)?;
    f.write_all(bytes.as_bytes()).map_err(error)?;
    f.sync_all().map_err(error)?;
    if replace && fs::symlink_metadata(&dest).is_ok() {
        // Never replace a symlink or overwrite a user's unrelated lock file.
        let old = read(&dest)?;
        if name == LOCK {
            let prior: Lock = serde_json::from_str(&old)
                .map_err(|_| format!("refusing to overwrite unrecognized {}", dest.display()))?;
            if prior.format != 1 {
                return Err(format!("unsupported lock version in {}", dest.display()));
            }
        }
        fs::rename(&path, &dest).map_err(error)
    } else {
        fs::hard_link(&path, &dest).map_err(error)
    }
}

pub(crate) fn create(root: &Path, library: bool, json: bool) -> Result<(), String> {
    fs::create_dir(root).map_err(|e| format!("cannot create project {}: {e}", root.display()))?;
    let mut name = root
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    name = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(60)
        .collect();
    if !valid_name(&name) {
        name.insert_str(0, "pkg-");
    }
    let entry = if library { "lib.heme" } else { "main.heme" };
    let m = Manifest {
        name,
        version: "0.1.0".into(),
        entry: entry.into(),
        allow: if library {
            vec![]
        } else {
            vec!["console".into()]
        },
        dependencies: vec![],
    };
    let text = if library {
        include_str!("../../examples/library.heme")
    } else {
        include_str!("../../examples/start.heme")
    };
    let files = [
        (entry, text.to_owned()),
        (MANIFEST, pretty(&m)),
        (
            LOCK,
            pretty(&Lock {
                format: 1,
                packages: vec![],
            }),
        ),
    ];
    for (i, (file, content)) in files.iter().enumerate() {
        if let Err(e) = publish(root, file, content, false) {
            for (created, _) in &files[..i] {
                let _ = fs::remove_file(root.join(created));
            }
            let _ = fs::remove_dir(root);
            return Err(e);
        }
    }
    if json {
        println!(
            "{}",
            serde_json::json!({"ok":true,"entry":root.join(entry),"manifest":root.join(MANIFEST),"lock":root.join(LOCK),"name":m.name,"diagnostics":[]})
        );
    } else {
        println!("created {}", root.join(entry).display());
    }
    Ok(())
}

fn relative(root: &Path, dir: &Path) -> Result<String, String> {
    let same = root
        .components()
        .zip(dir.components())
        .take_while(|(a, b)| a == b)
        .count();
    let mut path = PathBuf::new();
    for _ in root.components().skip(same) {
        path.push(Component::ParentDir);
    }
    path.extend(dir.components().skip(same));
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| "dependency path must be UTF-8".to_owned())
}

fn manage(op: &str, dir: &Path, value: Option<&String>) -> Result<Lock, String> {
    let root = canonical(dir)?;
    let mut manifest = load(&root)?;
    let original = manifest.dependencies.clone();
    if op == "add" {
        let path = canonical(Path::new(value.unwrap()))?;
        let other = load(&path)?;
        if manifest.dependencies.iter().any(|d| d.name == other.name) {
            return Err(format!("already depends on {}", other.name));
        }
        manifest.dependencies.push(Dependency {
            name: other.name,
            version: other.version,
            path: relative(&root, &path)?,
        });
        manifest.dependencies.sort_by(|a, b| a.name.cmp(&b.name));
    } else if op == "remove" {
        let name = value.unwrap();
        let count = manifest.dependencies.len();
        manifest.dependencies.retain(|d| d.name != *name);
        if manifest.dependencies.len() == count {
            return Err(format!("unknown dependency {name}"));
        }
    }
    let graph = Graph::resolve(&root, &manifest)?;
    let lock = graph.lock(&root);
    if op != "lock" {
        let mut expected = Lock::load(&root, op == "verify" || !original.is_empty())?;
        if op == "remove" {
            // The removed directory may no longer exist. Check every retained
            // pin against the old lock without opening the discarded package.
            expected.retain_closure(&manifest.dependencies)?;
        }
        if op == "add" {
            let mut previous = graph.lock(&root);
            previous.retain_closure(&original)?;
            previous.matches(&root, &expected)?;
        } else {
            lock.matches(&root, &expected)?;
        }
    }
    if matches!(op, "add" | "remove" | "lock") {
        // Publish the lock first. An interrupted update can only cause a
        // mismatch. A build never adopts a changed dependency automatically.
        publish(&root, LOCK, &pretty(&lock), true)?;
        if op != "lock" {
            publish(&root, MANIFEST, &pretty(&manifest), true)?;
        }
    }
    Ok(lock)
}

pub(crate) fn command(args: &[String]) -> Result<u8, (u8, String)> {
    let json = args.last().is_some_and(|s| s == "--json");
    let args = if json { &args[..args.len() - 1] } else { args };
    let op = args.first().map(String::as_str).unwrap_or_default();
    match (op,args.len()) {
        ("add" | "remove",3) | ("lock" | "verify" | "tree",2) => (),
        _ => return Err((2,"expected heme pkg add|remove DIR PATH_OR_NAME or heme pkg lock|verify|tree DIR [--json]".into())),
    }
    match manage(op, Path::new(&args[1]), args.get(2)) {
        Ok(lock) => {
            if json {
                println!("{}", serde_json::json!({"ok":true,"lock":lock}));
            } else {
                for p in &lock.packages {
                    println!(
                        "{}@{} {} {}",
                        p.name,
                        p.version,
                        p.sha256,
                        p.dependencies.join(", ")
                    );
                }
                println!("{} pinned local package(s)", lock.packages.len());
            }
            Ok(0)
        }
        Err(e) => Err((1, e)),
    }
}
