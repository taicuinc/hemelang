use serde_json::Value;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "heme-pkg-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn exec(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_heme"))
            .current_dir(&self.0)
            .env("TMPDIR", &self.0)
            .args(args)
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let out = self.exec(args);
        assert!(out.status.success(), "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }
    fn reject(&self, args: &[&str], reason: &str) {
        let out = self.exec(args);
        assert_eq!(out.status.code(), Some(1), "{args:?} {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(reason)
                || String::from_utf8_lossy(&out.stdout).contains(reason),
            "{args:?} {out:?}"
        );
    }
    fn write(&self, path: &str, content: &str) {
        fs::write(self.0.join(path), content).unwrap();
    }
    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }
    fn link(&self, source: &str, link: &str) {
        symlink(self.0.join(source), self.0.join(link)).unwrap();
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn packages_pin_transitive_modules_and_support_relocation() {
    let s = Sandbox::new();
    fs::create_dir(s.0.join("bundle")).unwrap();
    s.ok(&["new", "bundle/app dir"]);
    for name in ["bundle/base", "bundle/calc"] {
        s.ok(&["new", name, "--lib"]);
    }
    s.write(
        "bundle/base/lib.heme",
        "import \"helper\"; fn twice(n:i32) -> i32 { plus(n,n) }",
    );
    s.write(
        "bundle/base/helper.heme",
        "fn plus(a:i32,b:i32) -> i32 { a+b }",
    );
    s.ok(&["pkg", "add", "bundle/calc", "bundle/base"]);
    s.write(
        "bundle/calc/lib.heme",
        "import \"pkg:base\"; fn result() -> i32 { twice(21) }",
    );
    s.ok(&["pkg", "add", "bundle/app dir", "bundle/calc"]);
    s.write(
        "bundle/app dir/main.heme",
        r#"import "pkg:calc";
        import "std:text";
        fn main() -> i32 with console {
            if result()==42 { print(text_repeat("ok", 2)); } 0
        }"#,
    );
    let lock = s.read("bundle/app dir/heme.lock");
    assert!(!lock.contains(&s.0.to_string_lossy().to_string()));
    fs::rename(s.0.join("bundle"), s.0.join("moved")).unwrap();
    let app = "moved/app dir";
    let tree: Value = serde_json::from_str(&s.ok(&["pkg", "tree", app, "--json"])).unwrap();
    let pins = &tree["lock"]["packages"];
    assert_eq!(pins[0]["name"], "base");
    assert_eq!(pins[1]["dependencies"][0], "base");
    assert_eq!(s.ok(&["run", app, "--locked"]), "okok");
    s.ok(&["compile", app, "--locked", "-o", "out.wasm"]);
    s.ok(&["pkg", "lock", app]);
    assert_eq!(s.read("moved/app dir/heme.lock"), lock);
    s.write(
        "moved/base/helper.heme",
        "fn plus(a:i32,b:i32) -> i32 { a+b+1 }",
    );
    for command in [
        "check",
        "build",
        "run",
        "native",
        "compile",
        "component",
        "wit",
        "llvm",
        "llvm-ir",
    ] {
        s.reject(&[command, app], "dependency graph differs");
    }
    s.reject(&["pkg", "verify", app, "--json"], "H0300");
    s.reject(
        &["check", "moved/app dir/main.heme"],
        "dependency graph differs",
    );
    s.ok(&["pkg", "lock", app]);
    s.ok(&["check", app, "--locked"]);
    assert_ne!(s.read("moved/app dir/heme.lock"), lock);
    s.ok(&["pkg", "remove", app, "calc"]);
    s.reject(&["check", app], "does not declare dependency");
}

#[test]
fn package_confinement_cycles_and_versions_are_enforced() {
    let s = Sandbox::new();
    s.ok(&["new", "app"]);
    s.ok(&["new", "math", "--lib"]);
    s.ok(&["pkg", "add", "app", "math"]);
    s.reject(&["pkg", "add", "math", "app"], "cycle");
    s.reject(&["pkg", "add", "app", "math"], "already depends");
    s.write(
        "app/main.heme",
        "import \"../math/lib\"; fn main() -> i32 {0}",
    );
    s.reject(&["check", "app"], "outside");
    s.link("math/lib.heme", "app/escape.heme");
    s.write("app/main.heme", "import \"escape\"; fn main() -> i32 {0}");
    s.reject(&["check", "app"], "outside");
    s.write(
        "app/main.heme",
        "import \"pkg:math\"; fn main() -> i32 {twice(1)}",
    );
    let manifest = s.read("math/heme.json");
    s.write("math/heme.json", &manifest.replace("0.1.0", "0.1.1"));
    s.reject(&["pkg", "verify", "app"], "expected math@0.1.0");
    s.write("math/heme.json", &manifest);
    s.reject(&["build", "app", "-o", "app/heme.lock"], "overwrite");
    s.reject(&["build", "app", "-o", "math/lib.heme"], "overwrite");
    s.reject(&["build", "app", "--link", "object.o"], "excluded");
    fs::remove_file(s.0.join("app/heme.lock")).unwrap();
    s.link("math/heme.lock", "app/heme.lock");
    let original = s.read("math/heme.lock");
    s.reject(&["pkg", "lock", "app"], "regular file");
    assert_eq!(original, s.read("math/heme.lock"));
}

#[test]
fn policies_only_narrow_and_builtins_ignore_the_working_directory() {
    let s = Sandbox::new();
    s.ok(&["new", "app"]);
    s.reject(&["check", "app", "--allow", "pure", "--json"], "H0200");
    s.write("app/main.heme", "fn main() -> i32 with fs {0}");
    s.reject(
        &["check", "app/main.heme", "--allow", "fs"],
        "outside the allowed",
    );
    s.write(
        "app/main.heme",
        "fn main() -> i32 { let a=array(1,0); let b=a; a[0] }",
    );
    s.reject(&["check", "app", "--json"], "H0210");
    s.ok(&["new", "lib", "--lib"]);
    s.write("lib/lib.heme", "fn call() -> i32 with console {0}");
    s.ok(&["pkg", "add", "app", "lib"]);
    s.write(
        "app/main.heme",
        "import \"pkg:lib\"; fn main() -> i32 with console {call()}",
    );
    s.reject(&["check", "app"], "package lib does not authorize");
    s.write("std:number", "this is not Heme");
    s.write("decimal.heme", "this is not Heme either");
    s.write("program.heme","import \"std:number\"; import \"std:decimal\"; fn main() -> i32 { i32(num_read32(\"0\",0,1)) }");
    s.ok(&["check", "program.heme", "--strict", "--allow", "pure"]);
    s.reject(&["check", "program.heme", "--locked"], "requires a project");
    s.write(
        "program.heme",
        "import \"std:../../unknown\"; fn main() -> i32 {0}",
    );
    s.reject(&["check", "program.heme"], "unknown standard module");
}

#[test]
fn package_edits_retain_shared_pins_and_can_remove_missing_directories() {
    let s = Sandbox::new();
    s.ok(&["new", "app"]);
    s.ok(&["test", "app", "--locked", "--json"]);
    for name in ["one", "two", "shared", "newlib"] {
        s.ok(&["new", name, "--lib"]);
    }
    for name in ["one", "two"] {
        s.ok(&["pkg", "add", name, "shared"]);
        s.ok(&["pkg", "add", "app", name]);
    }
    let manifest = s.read("app/heme.json");
    let lock = s.read("app/heme.lock");
    let old = s.read("shared/lib.heme");
    s.write("shared/lib.heme", "fn changed()->i32 {1}");
    s.reject(&["pkg", "add", "app", "newlib"], "dependency graph differs");
    fs::remove_dir_all(s.0.join("one")).unwrap();
    s.reject(&["pkg", "remove", "app", "one"], "dependency graph differs");
    assert_eq!(manifest, s.read("app/heme.json"));
    assert_eq!(lock, s.read("app/heme.lock"));
    s.write("shared/lib.heme", &old);
    s.ok(&["pkg", "remove", "app", "one"]);
    let remaining: Value = serde_json::from_str(&s.read("app/heme.lock")).unwrap();
    assert_eq!(remaining["packages"].as_array().unwrap().len(), 2);
    s.ok(&["pkg", "verify", "app"]);
    s.ok(&["pkg", "remove", "app", "two"]);
    fs::remove_file(s.0.join("app/heme.lock")).unwrap();
    s.reject(&["pkg", "verify", "app"], "heme.lock");
    s.ok(&["check", "app"]);
    s.reject(&["check", "app", "--locked"], "heme.lock");
}

#[test]
fn symlinked_subdirectories_stay_inside_the_project() {
    let s = Sandbox::new();
    s.ok(&["new", "app"]);
    fs::create_dir(s.0.join("outside")).unwrap();
    s.write("outside/foo.heme", "fn main()->i32 {0}");
    s.link("outside", "app/subdir");
    s.reject(&["check", "app/subdir/foo.heme"], "outside");
}

#[test]
fn artifact_commands_use_the_checked_package_graph_on_each_side() {
    let s = Sandbox::new();
    s.ok(&["new", "app"]);
    s.ok(&["new", "calc", "--lib"]);
    s.ok(&["pkg", "add", "app", "calc"]);
    let source = |n: i32| format!("import \"pkg:calc\"; fn main()->i32 {{twice({n})}}");
    s.write("app/main.heme", &source(20));
    s.write("app/next.heme", &source(21));
    s.ok(&[
        "native", "app", "--locked", "--allow", "pure", "-o", "original",
    ]);
    let verify = [
        "artifact", "verify", "original", "--source", "app", "--locked", "--allow", "pure",
    ];
    let hash = s.ok(&verify);
    assert!(hash.starts_with("sha256:"));
    assert_eq!(
        hash,
        s.ok(&[
            "artifact",
            "verify",
            "original",
            "--source",
            "app/main.heme"
        ])
    );
    let apply = [
        "artifact",
        "apply",
        "original",
        "--base",
        "app",
        "--source",
        "app/next.heme",
        "--range",
        "fn:main",
        "-o",
        "bundle",
        "--locked",
        "--allow",
        "pure",
    ];
    let library = s.read("calc/lib.heme");
    s.write(
        "calc/lib.heme",
        &format!("{library}\n# a change without a code change\n"),
    );
    s.reject(&verify, "dependency graph differs");
    s.reject(&apply, "dependency graph differs");
    assert!(!s.0.join("bundle").exists());
    s.write("calc/lib.heme", &library);
    s.write(
        "app/next.heme",
        "import \"pkg:calc\"; fn main()->i32 with console {twice(21)}",
    );
    s.reject(&apply, "outside the allowed set");
    assert!(!s.0.join("bundle").exists());
    s.write("app/next.heme", &source(21));
    s.ok(&apply);
    let next = s.ok(&[
        "artifact",
        "verify",
        "bundle/program",
        "--source",
        "app/next.heme",
        "--locked",
    ]);
    assert_ne!(hash, next);
    assert_eq!(hash, s.ok(&verify));
}
