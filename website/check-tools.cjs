// Node-only smoke tests for the bundled programs. Inject allocation failures
// at the Wasm import boundary without changing the browser's worker code.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

async function checkTools() {
  const root = path.resolve(__dirname,"../target/website/js");
  const sandbox = {TextEncoder, TextDecoder, atob, performance};
  sandbox.window = sandbox.self = sandbox;
  const context = vm.createContext(sandbox);
  function load(file) {
    vm.runInContext(fs.readFileSync(path.join(root,file+".js"),"utf8"), context,
      {filename:file+".js"});
  }
  load("data");
  load("tool-host");
  sandbox.hemeLoad = async name => {
    if (sandbox.HEME.tools[name] === null) load(name);
  };
  sandbox.hemeWorker = (worker, data) => {
    let result;
    sandbox.postMessage = message => { result = message; };
    worker(bytes => bytes);
    sandbox.onmessage({data});
    return result;
  };
  async function run(name, args, stdin = "", fail = 0) {
    const live = new Map();
    let calls = 0;
    sandbox.WebAssembly = {
      Module: WebAssembly.Module,
      Instance: class extends WebAssembly.Instance {
        constructor(module, {env}) {
          const imports = {...env};
          for (const kind of ["sys_mmap_shared","sys_mmap_private"]) {
            imports[kind] = size => {
              if (++calls === fail) return 0;
              const ptr = env[kind](size);
              if (ptr) live.set(ptr, size);
              return ptr;
            };
          }
          imports.sys_munmap = (ptr, size) => {
            assert(live.has(ptr), "release of unknown mapping");
            assert.equal(size,live.get(ptr), "release size");
            live.delete(ptr);
            return env.sys_munmap(ptr, size);
          };
          super(module, {env:imports});
        }
      }
    };
    const result = await sandbox.hemeRunTool(name, args, stdin);
    assert(!result.error, name+" failed: "+result.error);
    if (fail) {
      assert.equal(result.status,2);
      assert.match(result.stderr,/errno 12/);
      assert.equal(result.stdout,"");
    }
    assert.equal(live.size,0,name+" left a mapping open");
    return {...result, calls};
  }

  const count = 30;
  const roots = ["-j1","^fib\\.heme$",...Array(count).fill("examples")];
  const found = await run("hfd",roots);
  assert.equal(found.calls,2);
  assert.equal(found.status,0);
  assert.equal(found.stdout,"examples/fib.heme\n".repeat(count));
  const missing = await run("hfd",["^fib\\.heme$","missing","examples"]);
  assert.equal(missing.status,2);
  assert.equal(missing.stdout,"examples/fib.heme\n");
  const file = "examples/start.heme";
  const size = Buffer.byteLength(sandbox.HEME.files[file]);
  const summary = await run("hdu",["-b","-s",file]);
  assert.equal(summary.calls,1);
  assert.equal(summary.stdout,size+"\t"+file+"\n");
  const ranked = ["--json","-b",file];
  const report = await run("hdu",ranked);
  assert.equal(report.calls,3);
  assert.equal(JSON.parse(report.stdout).total_bytes,size);
  for (let failure = 1; failure <= found.calls; failure++) await run("hfd",roots,"",failure);
  for (let failure = 1; failure <= report.calls; failure++) await run("hdu",ranked,"",failure);

  // Exercise the 256 KiB boundary through the virtual filesystem. The
  // interactive stdin limit stays at 32 KiB.
  sandbox.HEME.files["examples/lines.bin"] = "\0\n".repeat(131073)+"tail";
  for (const [name,args,input,expected] of [
    ["hgrep",["-Eic","init|sys|[0123]xx"],"a\n".repeat(100)+"INIT\nSYs\n2XX\n4XX\n","3\n"],
    ["hgrep",["-n","-Fi","needle"],"x\n".repeat(100)+"nEeDle\nlast","101:nEeDle\n"],
    ["hawk",["{n+=$2} END{print n}"],"north 17\nsouth 25\n","42\n"],
    ["hjq",["-c","map(.n) | add"],'[{"n":17},{"n":25}]',"42\n"],
    ["hwc",["-lwc"],"north 17\nsouth 25\n","2 4 18\n"],
    ["hwc",["-l","examples/lines.bin"],"","131073 examples/lines.bin\n"],
    ["hcat",["-"],"\uFEFF🜂\0\n","\uFEFF🜂\0\n"]
  ]) {
    const result = await run(name,args,input);
    assert.equal(result.status,0,name);
    assert.equal(result.stderr,"",name);
    assert.equal(result.stdout,expected,name);
  }
  console.log("Seven tool modules, mapping lifetimes, repeated roots and allocation failures passed");
}

module.exports = checkTools;
if (require.main === module) {
  checkTools().catch(error => { console.error(error); process.exitCode = 1; });
}
