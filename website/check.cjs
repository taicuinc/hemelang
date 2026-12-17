// End-to-end checks for the standalone site. Run after website/build.py.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const {execFileSync, spawnSync} = require("node:child_process");
const {createHash} = require("node:crypto");
const {pathToFileURL} = require("node:url");
const root = path.resolve(__dirname, "..");
const dist = path.join(root, "target/website");
const home = pathToFileURL(path.join(dist, "index.html")).href;
const guide = pathToFileURL(path.join(dist, "guide.html")).href;
const read = file => fs.readFileSync(path.join(root, file), "utf8");

function median(runs) {
  const sorted = [...runs].sort((a,b) => a-b);
  const mid = Math.floor(sorted.length/2);
  return sorted.length%2 ? sorted[mid] : (sorted[mid-1]+sorted[mid])/2;
}

async function checkToolSummary(page, cases) {
  function noisy({runs}) {
    if (runs.length < 4) return false;
    const times = [...runs].sort((a,b) => a-b);
    const quartile = q => {
      const i = (times.length-1)*q/4;
      const k = Math.floor(i);
      return times[k] + (times[k+1]-times[k])*(i-k);
    };
    return quartile(3)-quartile(1) > quartile(2)/4;
  }
  const comparisons = cases.map(row => {
    const primary = row.case.split("-")[0];
    const tool = row.tools[primary];
    const [peer] = Object.keys(row.tools).filter(n=>n!==primary)
      .map(n=>row.tools[n]).sort((a,b)=>median(a.runs)-median(b.runs));
    return {ratio: median(peer.runs)/median(tool.runs), exclude: noisy(tool) || noisy(peer)};
  });
  const retained = comparisons.filter(c=>!c.exclude);
  const omitted = comparisons.length-retained.length;
  const summary = await page.textContent("#summary");
  const results = [...summary.matchAll(/led in (\d+), came close in (\d+) and trailed in (\d+)/g)]
    .map(m=>m.slice(1).map(Number));
  const expected = [comparisons];
  if (omitted && retained.length) expected.push(retained);
  assert.deepEqual(results, expected.map(set=>[
    set.filter(c=>c.ratio>1.05).length, set.filter(c=>c.ratio>=.95 && c.ratio<=1.05).length,
    set.filter(c=>c.ratio<.95).length
  ]));
  assert.equal(Number(summary.match(/made (\d+) comparisons? inconclusive/)?.[1] || 0), omitted);
}

async function checkMeasurements(page) {
  let count = 0;
  for(const key of ["cli","regex","compiler","scaling","runner"]) {
    await page.click('button[data-suite="' + key + '"]');
    const source = read("docs/benchmarks/macos-arm64/"+key+".json");
    const data = JSON.parse(source);
    assert.equal(await page.textContent("#compiler-digest"), (data.env || data).compiler_sha256);
    assert.equal(read("target/website/assets/"+key+".json"), source);
    for(const type of ["csv","json"]) {
      const link = page.locator("#bench-"+type);
      assert.equal(await link.getAttribute("href"), "assets/"+key+"."+type);
      assert.equal(await link.getAttribute("download"), "heme-"+key+"-macos-arm64."+type);
    }
    let rows;
    if(key==="cli" || key==="regex") {
      rows = data.cases.map(c => Object.fromEntries(Object.entries(c.tools).map(([name,v])=>[name,v.runs])));
    } else if(key==="runner") {
      rows = data.cases.map(c=>c.runs_ms);
    } else {
      rows = Object.values(data.workloads).flat().map(c=>Object.fromEntries(
        Object.entries(c.targets).filter(([n])=>/^(C(\+\+)? |C(\+\+)?$|Rust|Heme LLVM)/.test(n))
          .map(([n,v])=>[n==="C memoized" ? "C memo" : n.split(" ")[0],v.runs_ms])
      ));
    }
    count+=rows.length;
    const csv = read("target/website/assets/"+key+".csv").trim().split(/\r?\n/);
    assert.equal(csv.length,1+rows.reduce((n,r)=>n+Object.keys(r).length,0));
    for(const row of rows) {
      for(const runs of Object.values(row)) {
        assert(csv.some(line=>line.split(",").slice(-runs.length).map(Number).join(",")===runs.join(",")));
      }
    }
    if(key==="cli") continue;
    const primary = key==="runner" ? "cached" : key==="regex" ? "hgrep" : "Heme";
    const choices = key==="regex" ? ["rg","control"] : key==="runner" ? [""] : ["","C","C++","Rust"];
    for(const peer of choices) {
      if(peer) await page.selectOption("#bench-filter", {value:peer});
      const actual = await page.locator(".measure").evaluateAll(nodes => nodes.map(el=>({
        factor: el.querySelector(".factor").textContent,
        runs: el.querySelector(".measurement-detail").textContent
      })));
      assert.equal(actual.length, rows.length);
      rows.forEach((values,i)=>{
        const ref = peer ? median(values[peer]) :
          Math.min(...Object.keys(values).filter(k=>k!==primary).map(k=>median(values[k])));
        assert.equal(actual[i].factor,(ref/median(values[primary])).toFixed(2)+"×",key+" row "+i);
        for(const runs of Object.values(values)) {
          assert(actual[i].runs.includes(runs.map(v=>v.toFixed(3)).join(" · ")));
        }
      });
    }
    assert.equal(await page.isVisible("#show-all"),false);
    await page.locator(".measure summary").first().click();
    assert(await page.locator(".measurement-detail").first().isVisible());
    const first = page.locator(".measure").first();
    const medianFactor = await first.locator(".factor").textContent();
    const slider = first.locator('input[type="range"]');
    await slider.press("End");
    const lastValues = Object.values(rows[0]).map(r => r.at(-1).toFixed(3)).sort();
    assert.deepEqual((await first.locator("mark").allTextContents()).sort(),lastValues);
    assert.match(await slider.getAttribute("aria-valuetext"), /Run (\d+) of \1, .* ms, .* ms$/);
    assert.equal(await first.locator(".factor").textContent(),medianFactor);
  }
  await page.click("#tool-results");
  assert.equal(await page.locator("[data-suite=cli][aria-pressed=true]").count(),1);
  assert.equal(await page.inputValue("#bench-filter"),await page.textContent("#command-title"));
  console.log("All five suites, "+count+" workloads, comparator changes and CSV / JSON downloads passed");
}

async function checkMerge(page, temp) {
  const wait = label => page.waitForFunction(expected =>
    document.getElementById("merge-status").textContent===expected,label);
  const fields = ["base","ours","theirs"];
  const compare = async label => {
    await wait(label);
    const branches = await Promise.all(fields.map(name => page.inputValue("#"+name)));
    fields.forEach((name,i)=>fs.writeFileSync(path.join(temp,name),branches[i]));
    const native = spawnSync(path.join(root,"target/release/heme"),
      ["merge", ...fields, "--dry-run", "--json"], {cwd:temp, encoding:"utf8"});
    const expected = JSON.parse(native.stdout);
    assert.equal(native.status,expected.ok ? 0 : 1);
    assert.equal(native.stderr,"");
    assert(!fs.existsSync(path.join(temp,".heme")));
    assert(!fs.existsSync(path.join(temp,"merged.heme")));
    const actual = await page.evaluate(async branches =>
      (await window.hemeJob({branches}, new AbortController().signal)).preview, branches);
    assert.deepEqual(actual,expected);
    const text = await page.textContent("#merged");
    if(expected.ok) assert.equal(text,expected.source);
    else if(expected.error) assert.equal(text,expected.error);
    else assert(text.includes(expected.conflicts.join(", ")));
    assert.equal(await page.isEnabled("#run-merged"),expected.ok);
    assert.equal(await page.isEnabled("#edit-merged"),expected.ok);
    assert.equal(await page.isEnabled('[data-copy="merged"]'),expected.ok);
  };
  const original = await page.inputValue("#editor");
  await page.locator("#merge").scrollIntoViewIfNeeded();
  await compare("Merged");
  await page.click("#run-merged");
  await wait("Executed");
  assert.equal(await page.textContent("#merge-output"),"Returned 42");
  await page.click("#merge-examples button:last-child");
  await compare("Conflict");
  assert.equal(await page.isVisible("#merge-output"),false);
  const update = async values => {
    for(const [i,text] of values.entries()) await page.fill("#"+fields[i],text);
    await wait("Edited");
    assert(await page.isDisabled("#run-merged"));
    assert(await page.isDisabled("#edit-merged"));
    await page.click("#preview-merge");
  };
  const base = 'import "dir\\\\prefix\\\"part";\nfn demo() -> str { let n = 4 * 5; "🜂\u001b\\0\\n\\t\\\"\\\\" }';
  await update([base,base.replace("4 *","6 *"),base.replace("* 5","* 7")]);
  await compare("Merged");
  await page.click("#run-merged");
  await wait("Cannot run");
  assert.match(await page.textContent("#merge-output"),/import/i);
  await update(["fn f() -> i32 { 1 }\nfn f() -> i32 { 2 }"]);
  await compare("Merge error");
  assert.match(await page.textContent("#merged"),/base: duplicate function f/);
  await update(["fn broken("]);
  await compare("Merge error");
  await update(["🜂".repeat(8200)]);
  await wait("Merge error");
  assert.match(await page.textContent("#merged"), /32 KiB/);
  await page.click("#merge-examples button:first-child");
  await compare("Merged");
  assert.equal(await page.inputValue("#editor"),original);
  const merged = await page.textContent("#merged");
  await page.click("#edit-merged");
  assert.equal(await page.inputValue("#editor"),merged);
  assert.equal(await page.textContent("#filename"),"merged.heme");
  assert.equal(await page.textContent("#stdout"),"Ready to run");
  assert(await page.isHidden("#wasm"));
  await page.press("#editor","Control+Enter");
  await page.waitForFunction(() => document.getElementById("stdout").textContent === "Returned 42");
  assert.equal(await page.getAttribute("#wasm","download"),"merged.wasm");
  const custom = "# café 猫\nfn main() -> i32 { 73 }\n";
  await page.fill("#editor",custom);
  const [download] = await Promise.all([page.waitForEvent("download"),page.press("#editor","Control+s")]);
  assert.equal(download.suggestedFilename(),"merged.heme");
  assert.deepEqual(fs.readFileSync(await download.path()),Buffer.from(custom));
  await download.delete();
  await page.click("#edit-merged");
  assert.equal(await page.textContent("#filename"),"merged-2.heme");
  assert.equal(await page.inputValue("#editor"),merged);
  await page.click("#edit-merged");
  assert.equal(await page.locator("#examples button").count(),7);
  await page.locator("#examples button").nth(5).click();
  assert.equal(await page.inputValue("#editor"),custom);
  assert.equal(await page.textContent("#stdout"),"Ready to run");
  await page.locator("#examples button").nth(4).click();
  assert.equal(await page.inputValue("#editor"),original);
  console.log("Merge previews match the CLI for independent edits, conflicts, escapes and diagnostics");
}

async function checkLocalFiles(page) {
  const content = "# café 猫\nfn main() -> i32 { 73 }\n";
  const original = Buffer.from("\uFEFF" + content.replaceAll("\n", "\r\n"));
  const file = {name:"effects.heme", mimeType:"text/plain", buffer:original};
  const tabs = page.locator("#examples button");
  const start = await tabs.count();
  const open = async input => {
    const [picker] = await Promise.all([page.waitForEvent("filechooser"), page.click("#open-source")]);
    await picker.setFiles(input);
  };
  const saved = async expected => {
    const [copy] = await Promise.all([page.waitForEvent("download"), page.click("#save-source")]);
    assert.equal(copy.suggestedFilename(),file.name);
    assert.deepEqual(fs.readFileSync(await copy.path()),expected);
    await copy.delete();
  };
  await open(file);
  await tabs.nth(start).waitFor();
  assert.equal(await page.inputValue("#editor"),content);
  assert.equal(await page.textContent("#stdout"),"Ready to run");
  assert(await page.isHidden("#effect-switch"));
  assert(await page.isHidden("#wasm"));
  await saved(original);
  await page.click("#run");
  await page.waitForFunction(() => document.getElementById("stdout").textContent === "Returned 73");
  assert.equal(await page.getAttribute("#wasm","download"),"effects.wasm");
  await page.fill("#editor",content.replace("73","82"));
  await saved(Buffer.from(original.toString().replace("73","82")));
  await open(file);
  await tabs.nth(start+1).waitFor();
  assert.equal(await page.inputValue("#editor"),content);
  await tabs.nth(start).click();
  assert.equal(await page.inputValue("#editor"),content.replace("73","82"));
  await tabs.nth(1).click();
  assert(await page.isVisible("#effect-switch"));
  await tabs.nth(start).click();
  for (const [bad, message] of [
    [{...file,buffer:Buffer.from([0xff,0xfe])},"UTF-8"],
    [{...file,buffer:Buffer.alloc(32769)},"32 KiB"],
    [{...file,name:"not-a-program.txt"},"one .heme"]
  ]) {
    await open(bad);
    await page.waitForFunction(text => document.getElementById("source-error").textContent.includes(text),message);
    assert(await page.isVisible("#source-error"));
    assert.equal(await page.inputValue("#editor"),content.replace("73","82"));
  }
  const dropped = await page.evaluate(value => {
    const dataTransfer = new DataTransfer();
    dataTransfer.items.add(new File([value],"effects.heme"));
    return !document.getElementById("editor").dispatchEvent(new DragEvent("drop",{bubbles:true,cancelable:true,dataTransfer}));
  },original.toString());
  assert(dropped);
  await page.waitForSelector("#source-error",{state:"hidden"});
  assert.equal(await tabs.count(),start+2);
  assert.equal(await page.inputValue("#editor"),content);
  assert.equal(await page.textContent("#stdout"),"Ready to run");
  await tabs.nth(5).click();
  assert.equal(await page.inputValue("#editor"),content);
  assert.equal(await page.textContent("#filename"),"merged.heme");
  console.log("Local file picker, drop, draft isolation, UTF-8 and CRLF round trips passed");
}

async function checkLiveTools(page) {
  const text = selector => page.locator(selector).textContent();
  const select = name => page.click('#tool-list [data-tool="' + name + '"]');
  const wait = expected => page.waitForFunction(label =>
    document.getElementById("tool-status").textContent === label, expected);
  const finished = async (expected, code = 0) => {
    await wait("Exit " + code);
    assert.equal(await text("#shell-out"), expected);
  };
  const submit = async (args, stdin, button = false) => {
    await page.fill("#tool-args",args);
    if (stdin !== undefined) await page.fill("#tool-stdin",stdin);
    assert.equal(await text("#tool-status"),"Ready");
    assert.equal(await text("#shell-out"),"");
    if (button) await page.click("#run-tool");
    else await page.press("#tool-args","Control+Enter");
  };
  const file = read("examples/start.heme");
  const expected = {
    hjq: '{"name":"Heme","squares":[0,1,4,9]}\n',
    hawk: "4\n",
    hgrep: "2:fn fib(n: i32) -> i32 {\n10:fn main() -> i32 {\n",
    hfd: "examples/fib.heme\n",
    hdu: Buffer.byteLength(file) + "\texamples/start.heme\n",
    hwc: file.split("\n").length-1 + " examples/start.heme\n",
    hcat: "north 17\nsouth 25\n"
  };
  await page.locator("#tool-args").scrollIntoViewIfNeeded();
  await finished(expected.hjq);
  const loaded = () => page.evaluate(() =>
    Object.keys(window.HEME.tools).filter(key => window.HEME.tools[key]));
  assert.deepEqual(await loaded(),["hjq"]);
  const names = Object.keys(expected);
  for (const [i,name] of names.entries()) {
    await select(name);
    await finished(expected[name]);
    assert.deepEqual(await loaded(),names.slice(0,i+1));
    assert.equal(await page.isVisible("#tool-stdin"),!["hfd","hdu"].includes(name));
  }

  await page.click("#tool-files summary");
  const paths = await page.locator("#tool-paths button").allTextContents();
  assert.equal(paths.length,5);
  await page.locator("#tool-paths button").filter({hasText:"start.heme"}).click();
  assert.equal(await text("#source-code"),file);
  await page.keyboard.press("Escape");
  await page.click("#tool-files summary");
  const literal = "l'été\n猫 <i>text</i> $HOME\n";
  await submit("-",literal,true);
  await finished(literal);
  assert.equal(await page.locator("#shell-out i").count(),0);
  assert.equal(await text("#command"),"printf '%s' 'l'\\''été\n猫 <i>text</i> $HOME\n' | hcat -");
  const bom = "\uFEFFfirst line\n";
  await submit("-",bom);
  await finished(bom);
  await submit("'examples/start.heme'","");
  await finished(file);
  await submit("/etc/passwd","");
  await wait("Exit 1");
  assert.match(await text("#shell-out"),/passwd/);
  await submit("'open");
  await wait("Failed");
  assert.match(await text("#shell-out"),/quote/);
  assert.equal(await page.isEnabled('[data-copy="command"]'),false);
  await submit("-", "é".repeat(17000));
  await wait("Failed");
  assert.match(await text("#shell-out"),/32 KiB/);
  await select("hgrep");
  await wait("Exit 0");
  await submit(`-n -F "a b"`, "a\nb\na b\n");
  await finished("3:a b\n");
  await submit("-F xyz","nothing\n");
  await finished("No output",1);
  const dense = "cat\n".repeat(40) + "_".repeat(17000) + "\n_____BEe\n" + "_".repeat(96) + "\nFox";
  await submit("-Eic 'cat|dog|bat|abc|bee|fox'", dense);
  await finished("42\n");
  await submit("-F xyz","nothing\n");
  await finished("No output",1);
  await select("hawk");
  await wait("Exit 0");
  await submit("'{total+=$2} END{print total}'", "north 17\nsouth 25\n");
  await finished("42\n");
  await submit("'{print $0 $0 $0}'", "x".repeat(23000) + "\n");
  await wait("Failed");
  assert.match(await text("#shell-out"),/64 KiB/);
  await select("hdu");
  await wait("Exit 0");
  await submit("-b --json examples/start.heme");
  await wait("Exit 0");
  assert.equal(JSON.parse(await text("#shell-out")).total_bytes,Buffer.byteLength(file));
  await select("hfd");
  await wait("Exit 0");
  await submit("'.' examples");
  await wait("Exit 0");
  assert.deepEqual((await text("#shell-out")).trim().split("\n").sort(),paths.sort());
  await select("hwc");
  await wait("Exit 0");
  await submit("-lwc","north 17\nsouth 25\n");
  await finished("2 4 18\n");
  await select("hjq");
  await wait("Exit 0");
  await submit(`-cs 'map(.count) | add'`,'{"count":11}\n{"count":31}\n');
  await finished("42\n");
  await page.locator("#run-tool").evaluate(btn => {btn.click(); btn.click();});
  assert.equal(await text("#tool-status"),"Stopped");
  await select("hgrep");
  assert.equal(await page.inputValue("#tool-args"),"-F xyz");
  assert.equal(await text("#tool-status"),"Ready");
  await page.click("#tool-reset");
  await finished(expected.hgrep);
  await select("hjq");
  await page.click("#tool-reset");
  await finished(expected.hjq);
  console.log("Seven live Wasm tools, local files, quoted arguments, UTF-8, drafts, limits and stop passed");
}


async function check(page, temp) {
  const errors = [];
  page.on("pageerror", err => errors.push(String(err)));
  page.on("console", msg => { if (msg.type() === "error") errors.push(msg.text()); });
  page.on("request", req => {
    if (/^https?:/.test(req.url())) errors.push("External request to " + req.url());
  });
  page.setDefaultTimeout(10000);
  await page.emulateMedia({reducedMotion:"reduce"});
  await page.goto(home);
  await page.evaluate(() => document.fonts.ready);
  assert(await page.evaluate(() => !window.HEME.sources && !window.HEME.compiler64));
  assert(await page.evaluate(() => Object.values(window.HEME.tools).every(item => item === null)));
  assert.equal(await page.locator("img, picture").count(), 0);
  assert(await page.evaluate(() => document.fonts.check("400 32px 'Source Serif'")));
  // The hero print is drawn by ink.heme compiled to Wasm, without a press
  // animation under reduced motion, and the section art waits until needed.
  await page.waitForFunction(() => document.querySelector('.hero [data-ink="hero"] svg'));
  assert.equal(await page.evaluate(() => window.hemeInk.engine), "wasm");
  assert.match(await page.textContent("[data-ink-time]"), /^Heme Wasm · \d+ shapes in [\d.]+ ms$/);
  assert.equal(await page.locator('.hero [data-ink="hero"] [clip-path^="url(#roll"]').count(), 0);
  assert.equal(await page.locator('[data-ink="chart-native"] svg').count(), 0);
  await page.click("#reprint");
  assert.equal(await page.locator('.hero [data-ink="hero"] svg').count(), 1);
  await page.locator('[data-ink="chart-cli"]').scrollIntoViewIfNeeded();
  await page.waitForFunction(() => document.querySelectorAll('[data-ink="chart-cli"] svg text').length > 7);
  console.log("Home, Wasm illustrations, reprint and lazy charts passed");
  const text = selector => page.locator(selector).textContent();
  const wait = async (selector, contains) => page.waitForFunction(
    ([s, expected]) => document.querySelector(s).textContent.includes(expected), [selector, contains]);
  const output = value => wait("#stdout", value);
  const samples = [
    ["website/examples/hello.heme", "Hello, Heme!\nReturned 42"],
    ["website/examples/effects.heme", "Hello, Heme!\nReturned 0"],
    ["examples/start.heme", "hello from Heme\nReturned 0"],
    ["website/examples/match.heme", "Returned 42"],
    ["examples/fib.heme", "Returned 55"]
  ];
  await page.click(".hero-copy a[href='#playground']");
  await output("Returned 42");
  for (const [index, [source, value]] of samples.entries()) {
    await page.locator("#examples button").nth(index).click();
    await output(value);
    assert.equal(await text("#stdout"), value);
    assert.equal(await page.inputValue("#editor"), read(source));
    assert.equal(await text("#highlight"), read(source) + "\n ");
    const wasm = path.join(temp, "result-" + index + ".wasm");
    execFileSync(path.join(root,"target/release/heme"), ["compile", source, "-o", wasm], {cwd:root, stdio:"pipe"});
    const downloaded = await page.evaluate(async () => {
      const response = await fetch(document.getElementById("wasm").href);
      return Array.from(new Uint8Array(await response.arrayBuffer()));
    });
    assert.deepEqual(Buffer.from(downloaded), fs.readFileSync(wasm));
    assert.match(await text("#bytes"), /^00 61 73 6d 01 00 00 00/i);
    await page.click("#byte-toggle");
    assert.equal((await text("#bytes")).replace(/\s/g,""), fs.readFileSync(wasm).toString("hex"));
    await page.click("#byte-toggle");
  }
  console.log("All five browser-compiled modules match the native CLI byte for byte");
  async function execute(source) {
    await page.fill("#editor", source);
    assert.equal(await page.isVisible("#wasm"), false);
    await page.press("#editor", "Control+Enter");
    await page.waitForFunction(() => !["Edited", "Compiling", ""].includes(document.querySelector("#status").textContent));
    return text("#stdout");
  }
  const effectError = await execute('fn main() -> i32 { print("oops"); 0 }');
  assert.match(effectError, /console/);
  assert.match(await execute('import "x"; fn main() -> i32 { 0 }'), /single file/);
  assert.match(await execute('fn main() -> i32 with fs { len(read_file("x")) }'), /read_file/);
  assert.match(await execute('fn main() -> i32 with process { sys_parallelism() }'), /sys_parallelism/);
  assert.match(await execute('fn main(n: i32) -> i32 { n }'), /no parameters/);
  assert.match(await execute('fn main() -> i64 { 9007199254740993i64 }'), /Returned 9007199254740993/);
  assert.equal(await execute("fn main() -> f32 { f32_sqrt(6.25f32) }"), "Returned 2.5");
  assert.equal(await execute("fn main() -> f64 { 10.5 / 4.0 }"), "Returned 2.625");
  assert.equal(await execute("fn main() -> bool { false }"), "Returned false");
  assert.equal(await execute("fn main() -> bool { 3 > 2 }"), "Returned true");
  const unicodeError = "fn main() -> i32 {\n" + "\n".repeat(18) + '  let s = "🐢"; print(s); 0\n}';
  assert.match(await execute(unicodeError), /requires effect console/);
  assert.equal(await text("#go-error"), "Go to line 20, byte 19 in main");
  assert.equal(await page.getAttribute("#editor", "aria-invalid"),"true");
  await page.click("#go-error");
  assert.equal(await page.evaluate(() => document.activeElement.selectionStart),unicodeError.indexOf("print"));
  assert(await page.evaluate(() => document.activeElement.scrollTop > 0));
  await page.fill("#editor", 'fn count() -> i32 with process { sys_parallelism() }\nfn double(n: i32) -> i32 { n + n }');
  assert.equal(await page.isVisible("#go-error"), false);
  await page.click("#check-code");
  await wait("#status","Checked");
  assert.equal(await text("#stdout"), "fn count() -> i32 with process\nfn double(n: i32) -> i32  # pure");
  assert.equal(await page.isVisible("#wasm"), false);
  await page.fill("#editor", 'fn main() -> i32 { while true {} 0 }');
  await page.press("#editor","Control+Shift+Enter");
  await wait("#status","Checked");
  assert.equal(await text("#stdout"), "fn main() -> i32  # pure");
  console.log("Check-only signatures, typed results and UTF-8 diagnostic navigation passed");
  assert.match(await execute('fn main() -> unit with console { print("猫 <b>&"); }'), /猫 <b>&/);
  assert.equal(await page.locator("#stdout b, #highlight b").count(), 0);
  assert.match(await execute(" ".repeat(32769)), /32 KiB/);
  assert.match(await execute('fn main() -> i32 with console { while true { print("12345678"); } 0 }'), /64 KiB/);
  const infinite = "fn main() -> i32 { while true { } 0 }";
  await page.fill("#editor",infinite);
  await page.click("#run");
  await page.click("#run");
  await output("cancelled");
  assert.match(await execute(infinite), /time limit/);
  const draft = "fn main() -> i32 { 437 }";
  assert.equal(await execute(draft), "Returned 437");
  await page.locator("#examples button").nth(1).click();
  await page.locator("#examples button").nth(4).click();
  assert.equal(await page.inputValue("#editor"), draft);
  await page.click("#reset-code");
  await output("Returned 55");
  console.log("Compiler diagnostics, i64 precision, output limits, timeout, stop, recovery and drafts passed");
  await checkMerge(page,temp);
  await checkLocalFiles(page);
  await checkLiveTools(page);

  const report = JSON.parse(read("docs/benchmarks/macos-arm64/cli.json"));
  const followPath = "docs/benchmarks/macos-arm64/cli-recheck.json";
  const followCases = new Map();
  if (fs.existsSync(path.join(root, followPath))) {
    const follow = read(followPath);
    assert.equal(read("target/website/assets/cli-recheck.json"),follow);
    for (const row of JSON.parse(follow).cases) followCases.set(row.case,row);
  }
  const names = await page.locator("#tool-list button").allTextContents();
  assert.equal(names.length,7);
  assert(await page.evaluate(() => !window.HEME.sources));
  const visited = new Set();
  for (const name of names) {
    await page.click('#tool-list [data-tool="' + name + '"]');
    assert.equal(await text("#command-title"),name);
    await page.click("#view-tool");
    await page.waitForSelector("#source-nav:visible");
    const paths = await page.locator("#source-file option").allTextContents();
    assert.equal(paths[0], "examples/" + name + ".heme");
    assert(paths.length > 1);
    for (const file of paths) {
      if (visited.has(file)) continue;
      assert.match(file, /^(examples|lib)\/(\w+\/)*\w+\.heme$/);
      visited.add(file);
      await page.selectOption("#source-file", file);
      assert.equal(await text("#source-name"), file);
      const src = read(file);
      assert.equal(await text("#source-code"), src);
      const fn = await page.locator("#source-fn option").last().getAttribute("value");
      assert(fn);
      await page.selectOption("#source-fn", fn);
      const status = await text("#source-description");
      assert.match(status, / · Line \d+ · (pure|with .+)/);
      const line = Number(status.match(/Line (\d+)/)[1]);
      assert(src.split("\n")[line-1].includes(fn));
      assert(await page.locator("#source-code").evaluate(el => {
        const top = parseFloat(el.style.getPropertyValue("--mark")) - el.scrollTop;
        return top >= 0 && top + parseFloat(getComputedStyle(el).lineHeight) <= el.clientHeight + 1;
      }), "Function offscreen in " + file);
    }
    await page.keyboard.press("Escape");
    assert.equal(await page.isVisible("dialog"),false);
    await page.click("#tool-results");
    assert.equal(await page.inputValue("#bench-filter"),name);
    const rows = report.cases.filter(r => r.case.startsWith(name+"-"));
    await checkToolSummary(page, rows);
    assert.equal(await page.locator(".measure").count(),rows.length);
    for(const [i,row] of rows.entries()) {
      const selector = ".measure:nth-child("+(i+1)+")";
      const base = Math.min(...Object.keys(row.tools).filter(n=>n!==name).map(n=>median(row.tools[n].runs)));
      const factor = base/median(row.tools[name].runs);
      assert.equal(await text(selector+" .factor"),factor.toFixed(2)+"×");
      await page.click(selector+" summary");
      assert.equal(await page.isVisible(selector+" .measurement-detail"),true);
      for (const t of Object.values(row.tools)) {
        const detail = await text(selector+" .measurement-detail");
        assert(detail.includes(t.runs.map(v=>v.toFixed(3)).join(" · ")));
      }
      const extra = page.locator(selector+" .repeat");
      const follow = followCases.get(row.case);
      assert.equal(await extra.count(),Number(!!follow));
      if (follow) {
        assert.equal(await extra.locator("a").getAttribute("href"),"assets/cli-recheck.json");
        await extra.locator('input[type="range"]').press("End");
        assert.deepEqual((await extra.locator("mark").allTextContents()).sort(),
          Object.values(follow.tools).map(t => t.runs.at(-1).toFixed(3)).sort());
        const detail = await extra.textContent();
        for (const t of Object.values(follow.tools)) {
          assert(detail.includes(t.runs.map(v=>v.toFixed(3)).join(" · ")));
        }
        followCases.delete(row.case);
      }
    }
  }
  assert.equal(visited.size, await page.evaluate(() => Object.keys(window.HEME.sources.files).length));
  assert.equal(followCases.size,0);
  console.log("All " + visited.size + " source files and function jumps passed");
  await page.selectOption("#bench-filter", {value:""});
  assert.equal(await page.locator(".measure").count(),7);
  await checkToolSummary(page, report.cases);
  await page.click("#show-all");
  assert.equal(await page.locator(".measure").count(),report.cases.length);
  await page.click("#show-all");
  await checkMeasurements(page);
  const memoryTable = page.locator("#memory-samples tbody tr");
  assert.equal(await memoryTable.count(),4);
  const historical = page.locator("#linux-archive tbody tr");
  const csv = read("target/website/assets/blood-linux-archive.csv").trim().split(/\r?\n/);
  assert.equal(csv.length,11);
  assert.equal(await historical.count(),10);
  for (const [i, line] of csv.slice(1).entries()) {
    const [revision, platform, label, a, ms, b, other] = line.split(",");
    assert.equal(revision,"a114abc");
    assert.equal(platform,"Linux x86-64 VM");
    const tr = historical.nth(i);
    assert.equal(await tr.locator("th").textContent(),a+" / "+b+" "+label);
    assert.deepEqual(await tr.locator("td").allTextContents(),
      [Number(ms).toFixed(2),Number(other).toFixed(2),(Number(other)/Number(ms)).toFixed(2)+"×"]);
  }
  for (const name of ["multi-root.json","retained-reads.json","tool-changes.json","tuning.json"]) {
    assert.equal(read("target/website/assets/"+name),read("docs/benchmarks/macos-arm64/"+name));
  }
  await page.locator("#view-ink").scrollIntoViewIfNeeded();
  await page.click("#view-ink");
  assert.equal(await page.isVisible("#source-nav"),false);
  assert.equal(await text("#source-code"),read("website/ink.heme"));
  await page.click("dialog form button");
  assert.equal(await page.isVisible("dialog"),false);
  console.log("Seven tools, source dialogs, all comparisons and sample values passed");

  const widths = [320,375,390,430,541,760,768,820,940,1024,1180,1440,1920];
  for (const url of [home,guide]) {
    await page.goto(url);
    await page.evaluate(() => document.fonts.ready);
    const skip = page.locator("a.skip");
    assert.equal(await skip.evaluate(el => getComputedStyle(el).pointerEvents), "none");
    await page.keyboard.press("Tab");
    assert(await skip.evaluate(el => el === document.activeElement && getComputedStyle(el).clipPath === "none"));
    await page.keyboard.press("Enter");
    assert.equal(await page.evaluate(() => location.hash), "#main");
    if (url === home) await page.locator(".supplement").evaluateAll(items => items.forEach(el => el.open = true));
    assert.deepEqual(await page.evaluate(() => Array.from(document.querySelectorAll("[id]"))
      .filter(e=>document.getElementById(e.id)!==e).map(e=>e.id)),[]);
    const localLinks = await page.locator("a[href]").evaluateAll(as=>as.map(a=>a.href).filter(s=>s.startsWith("file:")));
    for(const link of localLinks) {
      const url = new URL(link);
      assert(fs.existsSync(url),link+" missing");
      if (url.hash) assert(fs.readFileSync(url,"utf8").includes('id="'+url.hash.slice(1)+'"'),link+" missing id");
    }
    if (url === guide) {
      const archives = fs.readdirSync(path.join(dist,"assets")).filter(name => name.endsWith(".tar.gz"));
      assert.equal(await page.locator(".package").count(), archives.length);
      assert.equal(await page.locator('aside a[href="#previews"]').count(), Number(archives.length > 0));
      for (const name of archives) {
        const packet = page.locator(".package").filter({has:page.locator('a[href="assets/'+name+'"]')});
        await packet.locator("summary").click();
        const bytes = fs.readFileSync(path.join(dist,"assets",name));
        const checksum = createHash("sha256").update(bytes).digest("hex");
        const sha = fs.readFileSync(path.join(dist,"assets",name+".sha256"),"utf8");
        assert.equal(sha,checksum+"  "+name+"\n");
        assert((await packet.locator("pre code").textContent()).includes(name+".sha256"));
        assert.equal(await packet.locator("[download]").count(),2);
      }
      if (archives.length) console.log("Verified " + archives.length + " offline package downloads and SHA-256 files");
    }
    for (const width of widths) {
      await page.setViewportSize({width,height:850});
      const overflow = await page.evaluate(() => {
        const nodes = [...document.querySelectorAll("h1,h2,h3,.btn,.machine,.machine .bar,.merge-inputs label,.terminal,.terminal .bar,.tool-inputs label,#shell-out,.tool-list,.measure,.hero-copy,.install-pill,.snippet,.card,.chart-card,#tool-text,.package,.package summary")];
        return nodes.filter(el=>{
          const b=el.getBoundingClientRect();
          return b.left<-.5 || b.right>innerWidth+.5 || el.scrollWidth>el.clientWidth+2;
        }).map(el=>el.id||el.className||el.tagName);
      });
      assert.deepEqual(overflow,[],url + " overflow at " + width + "px " + overflow);
      assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    }
  }
  await page.setViewportSize({width:320,height:568});
  await page.goto(home);
  for (const key of ["regex","compiler","scaling","runner"]) {
    await page.click('button[data-suite="' + key + '"]');
    await page.locator(".measure summary").first().click();
    assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth &&
      [...document.querySelectorAll(".measure,.record,.chart-control,.suite-picker,.sample-controls")]
        .every(e=>e.scrollWidth<=e.clientWidth+1)), key+" table overflow");
  }
  await page.click("#view-tool");
  await page.waitForSelector("#source-nav:visible");
  await page.selectOption("#source-fn", "main");
  assert(await page.locator("dialog").evaluate(el => el.scrollWidth <= el.clientWidth &&
    el.querySelector("#source-code").clientHeight >= 100));
  await page.keyboard.press("Escape");
  await page.setViewportSize({width:390,height:844});
  await page.click("#toggle-menu");
  assert(await page.isVisible("#links"));
  await page.keyboard.press("Escape");
  assert.equal(await page.isVisible("#links"),false);
  await page.click("#toggle-menu");
  await page.click('#links [href="guide.html"]');
  await page.click('[href*="?example=effects"]');
  await output("Returned 0");
  assert.equal(await text("#filename"),"effects.heme");
  await page.click("#effect-switch");
  await wait("#status", "Compiler error");
  assert.match(await text("#stdout"), /console/);
  await page.click("#effect-switch");
  await output("Returned 0");
  console.log("Navigation, local links, guide and viewport sizes passed");
  assert.deepEqual(errors,[]);
}

module.exports = async function runCheck(page) {
  await require("./check-tools.cjs")();
  const temp = fs.mkdtempSync(path.join(os.tmpdir(),"heme-site-"));
  try {
    await check(page,temp);
  } finally {
    fs.rmSync(temp,{recursive:true,force:true});
  }
};

if (require.main===module) {
  const {chromium} = require("playwright");
  (async () => {
    const browser = await chromium.launch();
    try { await module.exports(await browser.newPage()); }
    finally { await browser.close(); }
  })().catch(e => { console.error(e); process.exitCode=1; });
}
