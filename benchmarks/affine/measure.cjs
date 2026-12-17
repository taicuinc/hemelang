// Compare two Heme binaries on the same sources. Build outside the timed region.
"use strict";
const assert = require("node:assert/strict");
const {execFileSync, spawnSync} = require("node:child_process");
const {createHash} = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const {parseArgs} = require("node:util");

const {values: args} = parseArgs({options: {
  before: {type: "string"}, after: {type: "string", default: "target/release/heme"},
  rounds: {type: "string", default: "11"},
}});
const rounds = Number(args.rounds);
if (!args.before || !Number.isSafeInteger(rounds) || rounds < 1)
  throw Error("Usage: node benchmarks/affine/measure.cjs --before PATH [--after PATH] [--rounds N]");
const digest = file => createHash("sha256").update(fs.readFileSync(file)).digest("hex");
const versions = ["before", "after"];
const compilers = Object.fromEntries(versions.map(k => [k, digest(args[k])]));
const warmups = 3;
const report = {
  os: [os.platform(), os.release(), os.arch()], cpu: os.cpus()[0].model, node: process.version,
  clang: execFileSync("clang", ["--version"], {encoding:"utf8"}).split("\n")[0],
  compilers, script: digest(__filename), warmups, rounds, order: "alternating",
  sources: {}, cases: [],
};

// Literal scalar references, with independent wrapping after each source step.
function advance(steps, rounds) {
  let x = 1234;
  for (let r = 0; r < rounds; r++) {
    for (let i = 0; i < steps; i++) x = Math.imul(x, 1664525) + 1013904223 | 0;
    x ^= r;
  }
  return x;
}
function scan(n) {
  const bytes = Buffer.from("heme-lang-012345".repeat(64));
  let x = 0;
  for (let p = 0; p < n; p++) {
    for (let i = 0; i < bytes.length; i++) x = Math.imul(x, 31) + bytes[i] | 0;
    if ((p & 15) === 0) x = x + 1 | 0;
  }
  return x;
}
function range(n) {
  let x = 0;
  for (let i = 0; i < n; i++) x = x + i | 0;
  return x;
}
function weighted(n, a, b) {
  let x = 0;
  for (let i = 0; i < n; i++) x = x + Math.imul(a, i) + b | 0;
  return x;
}
function squares(lo, hi) {
  let x = 0;
  for (let i = lo; i < hi; i++) x = x + Math.imul(i, i) | 0;
  return x;
}
function arraySum(n) {
  let x = 0;
  for (let i = 0; i < n; i++) x = x + (i & 7) + 1 | 0;
  return x & 127;
}

const cases = [
  ["affine", "advance", [17, 1000001], advance],
  ["affine", "advance", [80000003, 1], advance],
  ["affine", "range_sum", [80000003], range],
  ["affine", "weighted_sum", [80000003, 1664525, 1013904223], weighted],
  ["affine", "sum_squares", [317, 80000003], squares],
  ["str_scan_argv", "scan_passes", [40001], scan],
  ["array_sum_argv", "run", [3000003], arraySum],
];

function prepare(tmp, folder, backend, version) {
  const source = path.join(__dirname, "..", folder, "bench.heme");
  const binary = path.join(tmp, [folder, backend, version].join("-"));
  report.sources[folder] = digest(source);
  execFileSync(args[version], [backend === "wasm32" ? "compile" : backend, source, "-o", binary]);
  if (backend === "llvm") return {binary};
  const module = new WebAssembly.Module(fs.readFileSync(binary));
  const imports = {};
  for (const imp of WebAssembly.Module.imports(module)) {
    // The directly called exports do not require a process argument API.
    (imports[imp.module] ??= {})[imp.name] = () => { throw Error(imp.name); };
  }
  return {binary, module, imports};
}

function sample(build, fn, params, expected, calls) {
  if (!build.module) {
    const start = process.hrtime.bigint();
    const argv = params.map(String);
    if (fn === "sum_squares") argv.push("squares");
    const child = spawnSync(build.binary, argv);
    const elapsed = Number(process.hrtime.bigint() - start);
    if (child.error) throw child.error;
    assert.equal(child.status, expected & 127, String(child.stderr));
    assert.equal(child.stdout.length + child.stderr.length, 0);
    return elapsed / 1e6;
  }
  const run = new WebAssembly.Instance(build.module, build.imports).exports[fn];
  const start = process.hrtime.bigint();
  let errors = 0;
  for (let i = 0; i < calls; i++) errors |= run(...params) ^ expected;
  const elapsed = Number(process.hrtime.bigint() - start);
  assert.equal(errors, 0, fn);
  return elapsed / calls / 1e6;
}

function median(runs) {
  const sorted = runs.slice().sort((a,b) => a-b);
  const i = Math.floor(runs.length / 2);
  return (sorted[i] + sorted[runs.length - 1 - i]) / 2;
}

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "heme-affine-"));
try {
  const builds = {};
  for (const [folder] of cases) for (const backend of ["llvm", "wasm32"]) {
    const key = folder + backend;
    builds[key] ??= Object.fromEntries(versions.map(v => [v, prepare(tmp, folder, backend, v)]));
  }
  for (const [folder, fn, params, reference] of cases) {
    const expected = reference(...params);
    for (const backend of ["llvm", "wasm32"]) {
      const build = builds[folder + backend];
      const row = {folder, fn, params, backend, expected: backend === "llvm" ? expected & 127 : expected};
      for (const v of versions) {
        // Batch fast, allocation-free exports to amortize timer resolution.
        let calls = 1;
        if (backend === "wasm32" && folder === "affine")
          while (calls < 262144 && sample(build[v], fn, params, expected, calls) * calls < 4) calls *= 2;
        row[v] = {bytes: fs.statSync(build[v].binary).size, calls, ms: []};
      }
      for (let i = 0; i < rounds + warmups; i++) {
        for (const v of (i % 2 ? versions.slice().reverse() : versions)) {
          const ms = sample(build[v], fn, params, expected, row[v].calls);
          if (i >= warmups) row[v].ms.push(ms);
        }
      }
      for (const v of versions) row[v].median_ms = median(row[v].ms);
      row.speedup = row.before.median_ms / row.after.median_ms;
      report.cases.push(row);
    }
  }
  for (const v of versions) assert.equal(digest(args[v]), compilers[v]);
  console.log(JSON.stringify(report, null, 2));
} finally {
  fs.rmSync(tmp, {recursive: true, force: true});
}
