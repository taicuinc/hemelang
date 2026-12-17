(() => {
  "use strict";
  const id = name => document.getElementById(name);
  const editor = id("editor");
  const status = id("status");
  const stdout = id("stdout");
  const run = id("run");
  const check = id("check-code");
  const goError = id("go-error");
  const download = id("wasm");
  const samples = [...window.HEME.examples];
  const bundled = samples.length;
  const save = id("save-source");
  const picker = id("local-source");
  const fileError = id("source-error");
  const lesson = id("lesson");
  const lessons = {
    "hello.heme": lesson.textContent,
    "effects.heme": "Both functions need console access. Remove the effect from greet and see how Heme reports the call to print.",
    "start.heme": "The loop reads each item in a slice. Change one of the numbers to see when the console message disappears.",
    "match.heme": "The match covers both variants. Delete the One branch to see how Heme catches a missing case.",
    "fib.heme": "Each call to fib adds the two preceding values. Change the argument in main and compare the result."
  };
  const effectSwitch = id("effect-switch");
  const withConsole = "fn greet() -> unit with console {";
  const noConsole = "fn greet() -> unit {";
  function updateLesson() {
    const sample = samples[active];
    lesson.textContent = sample.local
      ? "This file stays in your browser. Check types and effects or run it. Save .heme downloads a copy."
      : lessons[sample.file] ||
        "This draft came from a merge. Edit it here, then check or run it. The branches below stay unchanged.";
    // Display the shortcut only on the two built-in variants. Never overwrite
    // a customized program with this example.
    const omit = editor.value === sample.src.replace(withConsole, noConsole);
    effectSwitch.hidden = active >= bundled || sample.file !== "effects.heme" || (!omit && editor.value !== sample.src);
    effectSwitch.textContent = omit ? "Restore the console effect" : "Remove the console effect";
  }
  effectSwitch.addEventListener("click", () => {
    const source = samples[active].src;
    editor.value = editor.value === source ? source.replace(withConsole, noConsole) : source;
    editor.dispatchEvent(new Event("input"));
    execute();
  });
  const byteToggle = id("byte-toggle");
  let moduleBytes;
  function showModule() {
    const expanded = byteToggle.getAttribute("aria-expanded") === "true";
    const count = expanded ? Math.min(moduleBytes.length, 4096) : Math.min(moduleBytes.length, 48);
    const rows = [];
    for (let i = 0; i < count; i += 8) {
      rows.push(Array.from(moduleBytes.subarray(i, i + 8), x => x.toString(16).padStart(2,"0")).join(" "));
    }
    if (expanded && moduleBytes.length > 4096) rows.push("First 4 KiB shown");
    id("bytes").textContent = rows.join("\n");
    id("bytes").scrollTop = 0;
    id("bytes").tabIndex = expanded ? 0 : -1;
    id("module-size").textContent = (expanded ? "Less" : "Inspect") + " · " + moduleBytes.length + " B";
    id("bytecode").hidden = false;
  }
  byteToggle.addEventListener("click", () => {
    byteToggle.setAttribute("aria-expanded", String(byteToggle.getAttribute("aria-expanded") !== "true"));
    showModule();
  });
  // Keep edits when switching examples. No input leaves the page.
  const drafts = samples.map(x => x.src);
  let active = 0, pending, edited = false, fileRequest = 0;
  function clearFileRequest() {
    fileRequest++;
    fileError.hidden = true;
  }
  function clearDownload() {
    id("bytecode").hidden = true;
    byteToggle.setAttribute("aria-expanded", "false");
    moduleBytes = null;
    if (download.hasAttribute("href")) URL.revokeObjectURL(download.href);
    download.hidden = true;
    download.removeAttribute("href");
  }
  function stop() {
    pending?.abort();
    pending = null;
    check.disabled = false;
    run.querySelector("span").textContent = "Run";
    run.querySelector("use").setAttribute("href", "#play");
    run.title = "Run (Control or Command + Enter)";
    run.setAttribute("aria-pressed", "false");
  }
  function say(label, text, error = false) {
    goError.hidden = true;
    id("result-label").textContent = "Output";
    id("highlight").classList.remove("marked");
    editor.removeAttribute("aria-invalid");
    status.textContent = label;
    stdout.classList.toggle("error", error);
    stdout.textContent = text;
    stdout.scrollTop = 0;
  }
  function signature(fn) {
    const params = fn.params.map(p => p.name + ": " + p.type).join(", ");
    return "fn " + fn.name + "(" + params + ") -> " + fn.result +
      (fn.effects.length ? " with " + fn.effects.join(", ") : "  # pure");
  }
  function reportIssue(diagnostic) {
    if (!diagnostic?.line) return;
    const {line, column} = diagnostic;
    editor.setAttribute("aria-invalid", "true");
    goError.textContent = "Go to line " + line + ", byte " + column +
      (diagnostic.function ? " in " + diagnostic.function : "");
    goError.hidden = false;
    goError.dataset.line = line;
    goError.dataset.column = column;
    markIssue();
  }
  function markIssue() {
    if (goError.hidden) return;
    const style = getComputedStyle(editor);
    const y = (Number(goError.dataset.line) - 1) * parseFloat(style.lineHeight);
    id("highlight").style.setProperty("--mark", (y + parseFloat(style.paddingTop)) + "px");
    id("highlight").classList.add("marked");
  }
  window.addEventListener("resize", markIssue);
  goError.addEventListener("click", () => {
    // Heme reports 1-based UTF-8 byte columns. Textarea offsets count UTF-16.
    const line = Number(goError.dataset.line) - 1;
    const lines = editor.value.split("\n");
    const bytes = new TextEncoder().encode(lines[line]);
    const prefix = new TextDecoder().decode(bytes.subarray(0, Number(goError.dataset.column) - 1));
    const offset = lines.slice(0, line).reduce((n, s) => n + s.length + 1, prefix.length);
    editor.focus();
    editor.setSelectionRange(offset, offset);
    const h = parseFloat(getComputedStyle(editor).lineHeight);
    editor.scrollTop = Math.max(0, line * h - editor.clientHeight / 3);
    syncScroll();
  });
  async function execute(checkOnly = false) {
    clearFileRequest();
    edited = true;
    if (pending) {
      stop();
      say("Stopped", "Run cancelled.");
      return;
    }
    clearDownload();
    const request = pending = new AbortController();
    try {
      if (editor.value.length > 32768) throw Error("The playground accepts up to 32 KiB of source.");
      say("Compiling", checkOnly ? "Checking types and effects…" : "Running locally…");
      check.disabled = true;
      run.querySelector("span").textContent = "Stop";
      run.querySelector("use").setAttribute("href", "#close");
      run.title = "Stop running";
      run.setAttribute("aria-pressed", "true");
      const data = await window.hemeJob({source: editor.value, checkOnly}, request.signal);
      if (pending !== request) return;
      stop();
      if (data.error) {
        say(data.step + " error", data.error, true);
        reportIssue(data.diagnostic);
        return;
      }
      if (data.symbols) {
        say("Checked", data.symbols.map(signature).join("\n") || "No functions declared.");
        id("result-label").textContent = "Types and effects";
        return;
      }
      download.href = URL.createObjectURL(new Blob([data.wasm], {type: "application/wasm"}));
      download.download = samples[active].file.replace(/\.heme$/i, ".wasm");
      download.hidden = false;
      moduleBytes = new Uint8Array(data.wasm);
      showModule();
      say("Wasm · " + data.wasm.byteLength + " bytes",
        (data.output ? data.output + (data.output.endsWith("\n") ? "" : "\n") : "") + "Returned " + data.value);
    } catch (error) {
      if (pending !== request) return;
      stop();
      say(error.name === "TimeoutError" ? "Stopped" : "Cannot run", error.message, true);
    }
  }
  function syncScroll() {
    id("numbers").scrollTop = id("highlight").scrollTop = editor.scrollTop;
    id("highlight").scrollLeft = editor.scrollLeft;
  }
  function paint() {
    const value = editor.value;
    if (value.length > 32768) {
      id("edit").classList.remove("lit");
      id("highlight").replaceChildren();
      id("numbers").replaceChildren();
      return;
    }
    const lines = value.split("\n").length;
    id("numbers").textContent = Array.from({length: lines}, (_, i) => i + 1).join("\n") + "\n ";
    window.hemeHighlight(id("highlight"), value + "\n ");
    id("edit").classList.add("lit");
    syncScroll();
  }
  function saveLink() {
    if (save.hasAttribute("href")) URL.revokeObjectURL(save.href);
    const sample = samples[active];
    save.download = sample.file;
    // A textarea normalizes line endings. Preserve the selected bytes on
    // unchanged saves and keep a file's BOM and CRLF style after edits.
    let text = editor.value;
    if (sample.local) {
      if (text === sample.src) text = sample.original;
      else {
        if (sample.original.includes("\r\n")) text = text.replace(/\n/g, "\r\n");
        if (sample.original.startsWith("\uFEFF")) text = "\uFEFF" + text;
      }
    }
    save.href = URL.createObjectURL(new Blob([text], {type:"text/plain;charset=utf-8"}));
  }
  function choose(index, autoplay) {
    clearFileRequest();
    stop();
    active = index;
    clearDownload();
    editor.value = drafts[index];
    id("filename").title = id("filename").textContent = samples[index].file;
    saveLink();
    updateLesson();
    editor.setSelectionRange(0, 0);
    editor.scrollTop = editor.scrollLeft = 0;
    Array.from(id("examples").children).forEach((el,i) => el.setAttribute("aria-pressed", String(i === index)));
    const tabs = id("examples");
    if (tabs.scrollWidth > tabs.clientWidth) {
      const tab = tabs.children[index].getBoundingClientRect();
      const row = tabs.getBoundingClientRect();
      tabs.scrollLeft += Math.min(0, tab.left - row.left) + Math.max(0, tab.right - row.right);
    }
    paint();
    say("", "Ready to run");
    // Only automatically run the bundled examples, never a visitor's edits.
    if (autoplay && index < bundled && drafts[index] === samples[index].src) execute();
  }
  function addTab(sample, i) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = sample.title;
    if (sample.local) {
      button.className = "local-file";
      button.title = sample.title;
    }
    button.addEventListener("click", () => choose(i, true));
    id("examples").append(button);
  }
  samples.forEach(addTab);
  function selectDraft(index, sample) {
    if (index < 0) {
      index = samples.length;
      samples.push(sample);
      drafts.push(sample.src);
      addTab(sample, index);
    }
    edited = true;
    choose(index, false);
    id("edit").scrollIntoView({block:"center"});
    editor.focus({preventScroll:true});
  }
  window.hemeEditMerge = source => {
    // Keep imported files and merge results independent, even for identical text.
    const index = drafts.findIndex((text, i) => samples[i].merged && text === source);
    const n = samples.filter(s => s.merged).length + 1;
    const title = n === 1 ? "Merged" : "Merged " + n;
    const file = n === 1 ? "merged.heme" : "merged-" + n + ".heme";
    selectDraft(index, {merged:true, title, file, src:source});
  };
  async function openLocal(files) {
    const token = ++fileRequest;
    const reject = message => {
      if (token !== fileRequest) return;
      fileError.textContent = message;
      fileError.hidden = false;
    };
    const input = files[0];
    if (files.length !== 1 || !/\.heme$/i.test(input.name)) return reject("Choose one .heme file.");
    if (input.size > 32768) return reject("Choose a .heme file up to 32 KiB.");
    let original;
    try {
      const bytes = await input.arrayBuffer();
      original = new TextDecoder("utf-8", {fatal:true, ignoreBOM:true}).decode(bytes);
    } catch {
      return reject("Could not read this file. Choose UTF-8 source text.");
    }
    if (token !== fileRequest) return;
    const file = input.name.replace(/[\0-\x1f\x7f/\\\u202a-\u202e\u2066-\u2069]/g, "_");
    const src = original.replace(/^\uFEFF/, "").replace(/\r\n?/g, "\n");
    const index = samples.findIndex((s, i) => s.local && s.file === file && s.original === original && drafts[i] === src);
    const n = samples.filter(s => s.local && s.file === file).length + 1;
    selectDraft(index, {local:true, file, title:n === 1 ? file : file + " (" + n + ")", src, original});
  }
  id("open-source").addEventListener("click", () => picker.click());
  picker.addEventListener("change", () => {
    if (picker.files.length) openLocal(picker.files);
    picker.value = "";
  });
  const zone = id("edit");
  zone.addEventListener("dragover", e => {
    if (!e.dataTransfer.types.includes("Files")) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
    zone.classList.add("drop");
  });
  zone.addEventListener("dragleave", () => zone.classList.remove("drop"));
  zone.addEventListener("drop", e => {
    zone.classList.remove("drop");
    if (!e.dataTransfer.types.includes("Files")) return;
    e.preventDefault();
    openLocal(e.dataTransfer.files);
  });
  editor.addEventListener("scroll", syncScroll);
  editor.addEventListener("input", () => {
    clearFileRequest();
    edited = true;
    if (pending) stop();
    clearDownload();
    drafts[active] = editor.value;
    saveLink();
    updateLesson();
    paint();
    say("Edited", "Run to see the result.");
  });
  editor.addEventListener("keydown", e => {
    if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "s") {
      e.preventDefault();
      save.click();
    }
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
      e.preventDefault();
      execute(e.shiftKey);
    }
  });
  run.addEventListener("click", () => execute());
  check.addEventListener("click", () => execute(true));
  id("reset-code").addEventListener("click", () => {
    drafts[active] = samples[active].src;
    choose(active, true);
  });
  const requested = new URLSearchParams(window.location.search).get("example");
  choose(Math.max(0, samples.findIndex(s => s.file === requested + ".heme")), false);
  const observer = new IntersectionObserver(([entry]) => {
    if (entry.isIntersecting) {
      observer.disconnect();
      if (!edited && !pending && active < bundled) execute();
    }
  });
  observer.observe(id("edit"));
})();
