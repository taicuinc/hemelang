# Heme website and playground

The home page, guide, compiler, tools, fonts, examples and timings can all run offline. The standalone copy makes no network requests on load. Repository links open GitHub when selected.

## Build a portable site

From the repository root, use Python 3.9 or newer, a current stable Rust toolchain with Cargo, and a C compiler for SQLite.

```sh
rustup target add wasm32-unknown-unknown
python3 website/build.py
```

Open `target/website/index.html` in a browser or extract `target/preview/heme-website.zip` and open `heme/index.html`. Keep the directory together. Some browsers restrict workers on `file:` URLs. For a local HTTP preview, run the following command and open [localhost](http://127.0.0.1:8000/).

```sh
python3 -m http.server 8000 --bind 127.0.0.1 --directory target/website
```

The builder replaces `target/website` and the ZIP. Edit the files in `website/`. After the first build, `python3 website/build.py --reuse` skips recompiling the native and browser compilers. Use a full build after changing the compiler.

To make a local distribution with downloadable binaries, build and test the [preview packages](../docs/preview.md) first. Optionally run `python3 scripts/package_preview.py --source-only` to include the compiler and website sources from this checkout. Then run `python3 website/build.py --with-previews`. This checks each available preview archive against its SHA-256 file before bundling it into the guide and offline ZIP. The default build omits the compiler source archive and native packages.

## How it works

- [site.heme](site.heme) assembles both pages. It is a Heme program: `build.py` prepares generated values (version, benchmark rows, the starter program) as parts, then runs `site.heme` to splice them into [index.html](index.html) and [guide.html](guide.html) with the shared [header](shared.html) and [footer](footer.html).
- Every illustration is drawn in the browser by [ink.js](js/ink.js) in a risograph style: overprinted flat inks, print grain, halftone dots, hatching and hand-drawn strokes. The stroke geometry (resampling, tremor and pen pressure) runs in [ink.heme](ink.heme), compiled to Wasm by the builder. The hero print replays a plate-by-plate press run unless reduced motion is set, and **Reprint** redraws it with a new seed. Section art and the benchmark charts draw when they approach the viewport. The charts are computed from the published measurements.
- The effects lab ([lab.js](js/lab.js)) toggles the effects declared by a small function, redraws its doors and checks the source with the same browser compiler as the playground.
- [agent/SKILL.md](agent/SKILL.md) is the downloadable agent skill offered in the Get started section.
- The [browser compiler](compiler/lib.rs) builds the same [frontend and wasm32 emitter](../src/compiler.rs) used by the CLI. **Check** shows the signatures and effects reported by `heme check - --symbols`. It can check a file without a `main` function. Select a diagnostic to jump to its source position.
- [play.js](js/play.js) sends each program to a fresh [worker](js/worker.js). Each run accepts a single UTF-8 source file up to 32 KiB. The only supplied capability is printing. The playground limits output to 64 KiB, compiler memory to 128 MiB, program memory to 64 MiB and elapsed time to three seconds. The downloadable module is the original compiler output. The memory cap applies to the copy used for execution.
- [Merge](js/merge.js) compares the original source and two edited branches with the [CLI merge engine](../src/codebase/merge.rs). The three inputs share a 32 KiB limit. Previewing only parses and merges. **Run result** checks the merged program and executes it in a new worker. The example never writes a database or opens imports.
- [build.py](build.py) uses `heme check --json --symbols` to index all seven programs and their imported modules. Choose **View source** to jump to a function, see its effects, or download the sources and installer together as `assets/heme-tools.zip`. The browser loads this index and the compiler independently when first needed.
- [measurements.py](measurements.py) checks the [five Apple Silicon reports](../docs/benchmarks/macos-arm64), recalculates medians and exports samples for offline browsing. Each view offers a CSV of the timed runs and a copy of the original JSON. Select a tool, switch the search baseline or compare compiled programs with C, C++ or Rust. The scaling view includes explicitly memoized C when choosing the fastest Fibonacci baseline. The cache view compares two ways to run unchanged code. Use the [benchmark instructions](../BENCHMARKS.md) to collect a new set.

When a snapshot includes `cli-recheck.json`, the site displays these additional runs inside the affected CLI rows. The original medians and rankings stay in place. The builder checks the tool hashes, environment, commands, inputs and outputs and requires a follow-up for every CLI row with a wide spread. When replacing the reports, either repeat those checks for the new snapshot or omit the optional file.

The playground keeps one draft per tab in memory. **Edit in playground** opens a clean merge as a separate draft. Editing the result leaves the three inputs unchanged. Only bundled examples run automatically. Use **Save .heme** or Command/Ctrl + S in the editor to keep the UTF-8 source before closing the page.

Choose **Open .heme** or drop a single UTF-8 file up to 32 KiB onto the editor. The playground works with an in-memory copy. Reopening a file after editing keeps both drafts. Checking a file does not follow imports. Choose **Run** to execute it. Saving an unchanged copy preserves the original bytes, including a UTF-8 BOM or CRLF line endings.

Expand a chart row and use the slider to compare the same numbered run across programs. The marks in the raw samples move with the slider. All ratios in the main chart continue to use medians. When the CLI report includes a follow-up, the original and repeat samples have independent controls.

When either program’s interquartile range exceeds 25% of its median, the summary flags the comparison as inconclusive. It also shows the counts after excluding those comparisons if any remain. The summary recalculates for the chosen comparator and tool. The separate [worker and buffer trials](../BENCHMARKS.md#worker-and-buffer-trials) are available as a JSON download in the methodology section.

## Run a tool

The **Tools** section runs the seven Heme programs in [examples](../examples). The builder compiles each program to wasm32 with one [allocation helper](host.heme). The first module loads when its editor comes into view. Switching tools loads the selected module, and the browser keeps any edited arguments and input until the page closes or reloads. Press **Run** or Command/Ctrl + Enter to run a draft. Reset restores and runs the original example.

The [argument editor](js/tools.js) separates words at whitespace, supports single and double quotes and accepts backslash escapes. It performs no shell expansion, redirection or command substitution. The copy button quotes each parsed argument and includes the standard input as a `printf` pipeline when present. The five sample paths refer to the browser's example tree. A copied command referencing one of them needs a corresponding local file.

The [tool host](js/tool-host.js) exposes read-only sample files, stdin, stdout, stderr and a subset of Heme's system calls. Each invocation gets a new worker, virtual descriptors and sparse mappings. File sizes are real UTF-8 lengths, but disk allocation and directory metadata are simulated. No process creation, host environment variables or local filesystem access is provided. Worker execution is limited to three seconds, 64 MiB of Wasm memory, 16 MiB of committed mapping pages, 128 arguments, 32 KiB of input including argument bytes and 64 KiB of combined output. Input and displayed output are UTF-8 text. Use the native packages for binary streams, real disk usage or parallel measurements.

## Additional measurements

The memory table recomputes peak resident memory medians from the raw samples for [short reads](../benchmarks/retain_reads/measure.py) and [repeated roots](../benchmarks/multi_root/measure.py). The [archived Linux table](../docs/benchmarks/linux-historical/results.md) supplies the ten Heme and Blood pairs and the downloadable CSV. Both tables stay outside the current timing suites. Run `python3 tests/benchmark_reports.py` to verify the medians, archived chart and exported data.

## Browser tests

After building, run `node website/check-tools.cjs` for a check that only needs Node.js 18 or later. It runs all seven modules, counts live mappings across repeated roots and forces each allocation in `hfd` and `hdu` to fail in turn. The browser checks below include this test.

With Node.js, Playwright and its Chromium browser available, run the checks from the repository root.

```sh
node website/check.cjs
```

The checks cover navigation, layout, editing, cancellation, compiler and execution errors, motion controls, the seven tools and the benchmark filters. They compare each example's downloadable module byte for byte with `target/release/heme compile`. The test module also exports a function that accepts an existing Playwright page.

## Fonts

[Source Serif 4](https://github.com/google/fonts/tree/main/ofl/sourceserif4) comes from Google Fonts, subset to Latin with `pyftsubset` and stored as WOFF2. [Geist and Geist Mono](https://github.com/vercel/geist-font/tree/d07fbc10040381664adb11ca590ba9402ee1914c) come from Vercel. Each build includes the [Source Serif license](assets/SourceSerif-OFL.txt) and the [Geist license](assets/OFL.txt).
