#!/usr/bin/env python3
"""Build the standalone Heme website, including the actual browser compiler."""
import argparse
from base64 import b64encode
from hashlib import sha256
from html import escape
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path[:0] = [str(HERE), str(ROOT / "scripts")]
from measurements import export_reports, export_supplements

REPORTS = ROOT / "docs" / "benchmarks" / "macos-arm64"
TARGET = ROOT / "target"
OUTPUT = TARGET / "website"
PLAYGROUND = TARGET / "playground"
TRIPLE = "wasm32-unknown-unknown"
WASM = PLAYGROUND / TRIPLE / "release" / "heme_playground.wasm"
HEME = TARGET / "release" / "heme"
TOOLS = ["hjq", "hawk", "hgrep", "hfd", "hdu", "hwc", "hcat"]
EFFECTS = dict(row.split() for row in (ROOT / "scripts/cli-effects.txt").read_text().splitlines())
EXAMPLES = {
    "Hello": HERE / "examples" / "hello.heme",
    "Effects": HERE / "examples" / "effects.heme",
    "Slices": ROOT / "examples" / "start.heme",
    "Match": HERE / "examples" / "match.heme",
    "Recursion": ROOT / "examples" / "fib.heme",
}


def encode(path):
    return b64encode(path.read_bytes()).decode("ascii")


def read(path):
    return path.read_text(encoding="utf-8")


def write(path, value):
    path.write_text(value, encoding="utf-8")


def build_compilers():
    command = ["cargo", "build", "--release", "--locked"]
    subprocess.run(command, check=True, cwd=ROOT)
    env = os.environ.copy()
    # Also cap the compiler's own Wasm memory when parsing user-supplied source.
    env["CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS"] = "-C link-arg=--max-memory=134217728"
    subprocess.run(command + ["--manifest-path", HERE / "compiler" / "Cargo.toml",
                              "--target", TRIPLE, "--target-dir", PLAYGROUND],
                   check=True, cwd=ROOT, env=env)


def tool_sources():
    """Index the files actually checked by Heme, using project-relative names."""
    modules = {}
    projects = {}
    for tool in TOOLS:
        entry = f"examples/{tool}.heme"
        checked = subprocess.check_output(
            [HEME, "check", entry, "--json", "--symbols", "--strict", "--allow", EFFECTS[tool]], cwd=ROOT
        )
        by_file = {}
        for symbol in json.loads(checked)["symbols"]:
            path = (ROOT / symbol["file"]).resolve()
            name = path.relative_to(ROOT).as_posix()
            if not name.startswith(("examples/", "lib/")) or path.suffix != ".heme":
                raise ValueError(f"Unexpected source file for {tool}: {name}")
            by_file.setdefault(name, []).append([
                symbol["name"], symbol["line"], symbol["effects"]
            ])
        if entry not in by_file:
            raise ValueError(f"Missing entry file for {tool}")
        for name, symbols in by_file.items():
            text = read(ROOT / name)
            lines = text.split("\n")
            for fn, line, _ in symbols:
                if not 1 <= line <= len(lines) or fn not in lines[line - 1]:
                    raise ValueError(f"Invalid source location for {fn} in {name}")
            source = {"text": text, "functions": sorted(symbols, key=lambda s: s[1])}
            if modules.setdefault(name, source) != source:
                raise ValueError(f"Inconsistent symbols for {name}")
        projects[tool] = [entry, *sorted(set(by_file) - {entry})]
    return {"projects": projects, "files": modules}


def compile_tools(js, catalogue):
    """Compile the same Heme files visitors can inspect and download."""
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for name, source in catalogue["files"].items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            write(path, source["text"])
        wrapper = root / "examples" / "browser.heme"
        for name in TOOLS:
            write(wrapper, f'import "{name}";\n' + read(HERE / "host.heme"))
            module = root / (name + ".wasm")
            subprocess.run([HEME, "compile", wrapper, "-o", module, "--strict",
                            "--allow", EFFECTS[name]], cwd=root, check=True)
            write(js / (name + ".js"), f'window.HEME.tools.{name}="{encode(module)}";\n')


def add_to_zip(archive, name, data, executable=False):
    entry = ZipInfo(name)
    entry.external_attr = (0o100755 if executable else 0o100644) << 16
    archive.writestr(entry, data, compress_type=ZIP_DEFLATED)


def build_source_bundle(assets, catalogue):
    files = set(catalogue["files"]) | {"examples/start.heme", "examples/fib.heme",
                                       "scripts/install_cli_tools.sh", "scripts/cli-effects.txt"}
    with ZipFile(assets / "heme-tools.zip", "w") as bundle:
        for name in sorted(files):
            add_to_zip(bundle, "heme-tools/" + name, (ROOT / name).read_bytes(),
                       executable=name.endswith(".sh"))
        add_to_zip(bundle, "heme-tools/README.md", (
            "# Heme tools\n\n"
            "These seven programs and their imports are Heme source files. "
            "Install the matching developer preview compiler first. "
            "From the extracted directory, try the following commands.\n\n"
            "```sh\nheme check examples/hgrep.heme\n"
            "heme run examples/hgrep.heme -- -n -F 'fn ' examples/fib.heme\n"
            "HEME_BIN=heme PREFIX=\"$PWD/bin\" sh scripts/install_cli_tools.sh\n"
            "./bin/hfd -e heme '' examples\n```\n\n"
            "Building all seven programs requires Clang.\n"
        ).encode("utf-8"))


def preview_downloads(assets, version):
    """Include only explicitly requested, locally built preview packages."""
    platforms = {
        "macos-arm64": "macOS · Apple silicon",
        "macos-x86_64": "macOS · Intel",
        "linux-x86_64": "Linux · x86-64",
        "source": "Source code · all platforms",
    }
    entries = []
    for target, title in platforms.items():
        stem = f"heme-{version}-preview-{target}"
        archive = TARGET / "preview" / (stem + ".tar.gz")
        checksum = archive.with_suffix(".gz.sha256")
        if not archive.exists() and not checksum.exists():
            continue
        for path in (archive, checksum):
            if path.is_symlink() or not path.is_file():
                raise ValueError(f"Expected a preview archive and checksum for {target}")
        data = archive.read_bytes()
        digest = sha256(data).hexdigest()
        expected = f"{digest}  {archive.name}\n"
        if read(checksum) != expected:
            raise ValueError(f"Checksum mismatch for {archive.name}")
        (assets / archive.name).write_bytes(data)
        write(assets / checksum.name, expected)
        if target == "source":
            verify = (
                'heme_verify_sha256() {\n'
                '  if [ "$(uname)" = Darwin ]; then\n'
                '    shasum -a 256 -c "$1"\n'
                '  else\n'
                '    sha256sum -c "$1"\n'
                '  fi\n'
                '}\nheme_verify_sha256'
            )
            install = 'heme_verify_sha256 SHA256SUMS &&\ncargo install --locked --path . --bin heme'
        else:
            verify = "shasum -a 256 -c" if target.startswith("macos-") else "sha256sum -c"
            install = './scripts/check_preview.sh &&\nexport PATH="$PWD/bin:$PATH"'
        commands = (
            f'{verify} "{checksum.name}" &&\n'
            f'tar -xzf "{archive.name}" &&\n'
            f'cd "{stem}" &&\n'
            f'{install}'
        )
        entries.append(
            f'<details class="package"><summary>{title}'
            f'<span>{len(data) / 1_000_000:.2f} MB</span></summary>'
            f'<p><a href="assets/{archive.name}" download>Download .tar.gz</a>'
            f' · <a href="assets/{checksum.name}" download>SHA-256 file</a></p>'
            f'<pre><code id="verify-{target}">{escape(commands)}</code></pre></details>'
        )
    if not entries:
        raise ValueError("Run scripts/package_preview.py before including local previews.")
    return read(HERE / "previews.html").replace("<!-- packages -->", "\n".join(entries))


def assemble(out, with_previews=False):
    js = out / "js"
    js.mkdir()
    for script in (HERE / "js").glob("*.js"):
        shutil.copyfile(script, js / script.name)
    shutil.copyfile(HERE / "style.css", out / "style.css")
    assets = out / "assets"
    assets.mkdir()
    for name in ("geist.woff2", "geist-mono.woff2", "source-serif-4.woff2", "source-serif-4-italic.woff2",
                 "SourceSerif-OFL.txt", "OFL.txt"):
        shutil.copyfile(HERE / "assets" / name, assets / name)
    shutil.copyfile(ROOT / "scripts" / "install.sh", assets / "install.sh")
    (assets / "heme-skill").mkdir()
    shutil.copyfile(HERE / "agent" / "SKILL.md", assets / "heme-skill" / "SKILL.md")
    reports = export_reports(REPORTS, assets)
    memory, archive = export_supplements(REPORTS, assets)
    for name in ("tool-changes.json", "tuning.json"):
        shutil.copyfile(REPORTS / name, assets / name)

    version = re.search(r'^version\s*=\s*"([^"]+)"', read(ROOT / "Cargo.toml"), re.M)[1]
    previews = preview_downloads(assets, version) if with_previews else ""
    examples = [{"title": title, "file": path.name, "src": read(path)}
                for title, path in EXAMPLES.items()]
    data = {
        "ink": read(HERE / "ink.heme"),
        "examples": examples,
        "tools": {name: None for name in TOOLS},
        "files": {f'examples/{example["file"]}': example["src"] for example in examples},
    }
    with tempfile.TemporaryDirectory() as temp:
        wasm = Path(temp) / "ink.wasm"
        subprocess.run([HEME, "compile", HERE / "ink.heme", "-o", wasm], check=True, cwd=ROOT)
        data["motion"] = encode(wasm)
    write(js / "data.js", "window.HEME=" + json.dumps(data, separators=(",", ":")) + ";\n")
    write(js / "samples.js", "window.HEME.benchmarks=" +
          json.dumps(reports, separators=(",", ":"), allow_nan=False) + ";\n")
    catalogue = tool_sources()
    compile_tools(js, catalogue)
    write(js / "source-data.js", "window.HEME.sources=" +
          json.dumps(catalogue, separators=(",", ":")) + ";\n")
    build_source_bundle(assets, catalogue)
    write(js / "compiler.js", 'window.HEME.compiler64="' + encode(WASM) + '";\n')
    # The pages themselves are assembled by site.heme, a Heme program. Python
    # only prepares the generated values it splices in.
    link = '<a href="#previews">Local previews</a>' if previews else ""
    values = {
        "shared": read(HERE / "shared.html"),
        "footer": read(HERE / "footer.html"),
        "version": escape(version),
        "starter": escape(examples[0]["src"]),
        "memory-rows": "\n".join(
            f'<tr><th scope="row">{escape(name)}</th><td>{before:.2f}</td><td>{after:.2f}</td></tr>'
            for name, before, after in memory),
        "blood-rows": "\n".join(
            f'<tr><th scope="row"><code>{escape(row.name)} / {escape(row.reference)}</code>'
            f' {escape(row.label)}</th><td>{row.times["Heme"]:.2f}</td>'
            f'<td>{row.times[row.reference]:.2f}</td><td>{row.ratio:.2f}×</td></tr>'
            for row in archive),
        "project": escape(read(ROOT / "examples" / "start.heme").strip()),
        "preview-link": link,
        "previews": previews,
    }
    # The mark is drawn by logo.heme with the same pen as the illustrations.
    logo = subprocess.run([HEME, "run", HERE / "logo.heme"], check=True, cwd=ROOT,
                          stdout=subprocess.PIPE).stdout.decode("utf-8")
    write(assets / "logo.svg", logo)
    values["logo"] = logo.replace('role="img" aria-label="Heme"', 'aria-hidden="true"')
    with tempfile.TemporaryDirectory() as temp:
        parts = Path(temp) / "parts"
        parts.mkdir()
        for key, value in values.items():
            write(parts / f"{key}.html", value)
        site = Path(temp) / "site"
        subprocess.run([HEME, "build", HERE / "site.heme", "-o", site], check=True, cwd=ROOT,
                       stdout=subprocess.DEVNULL)
        for path in ("index.html", "guide.html"):
            kind = "index" if path == "index.html" else "guide"
            page = subprocess.run([site, HERE / path, parts, kind], check=True, cwd=ROOT,
                                  stdout=subprocess.PIPE).stdout
            (out / path).write_bytes(page)

def portable_site():
    preview = TARGET / "preview"
    preview.mkdir(exist_ok=True)
    out = preview / "heme-website.zip"
    with tempfile.TemporaryDirectory(dir=preview) as folder:
        archive = Path(folder) / out.name
        with ZipFile(archive, "w") as z:
            for file in sorted(OUTPUT.rglob("*")):
                if file.is_file():
                    add_to_zip(z, "heme/" + file.relative_to(OUTPUT).as_posix(), file.read_bytes())
        archive.replace(out)
    print(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reuse", action="store_true",
                        help="reuse the existing native and WebAssembly compiler builds")
    parser.add_argument("--with-previews", action="store_true",
                        help="bundle local packages and checksums from target/preview")
    args = parser.parse_args()
    if not args.reuse:
        build_compilers()
    if not WASM.is_file() or not HEME.is_file():
        raise SystemExit("Build the site once without --reuse to compile Heme.")
    with tempfile.TemporaryDirectory(dir=TARGET) as folder:
        site = Path(folder) / "site"
        site.mkdir()
        assemble(site, args.with_previews)
        if OUTPUT.exists():
            shutil.rmtree(OUTPUT)
        site.rename(OUTPUT)
    print((OUTPUT / "index.html").as_uri())
    portable_site()


if __name__ == "__main__":
    main()
