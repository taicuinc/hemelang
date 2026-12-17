(() => {
  "use strict";
  const id = name => document.getElementById(name);
  const tools = {
    hjq: {
      icon: "M8 3H7a3 3 0 0 0-3 3v3a3 3 0 0 1-2 3 3 3 0 0 1 2 3v3a3 3 0 0 0 3 3h1M16 3h1a3 3 0 0 1 3 3v3a3 3 0 0 0 2 3 3 3 0 0 0-2 3v3a3 3 0 0 1-3 3h-1M11 12h2",
      title: "Shape JSON streams.",
      text: "Select records, transform arrays and build objects with a subset of jq. Some filters can count matches without keeping the whole input in memory.",
      args: `-c '{name, squares: [.values[] | . * .]}'`,
      stdin: '{"name":"Heme","values":[0,1,2,3]}'
    },
    hawk: {
      icon: "M3 4h18v16H3zM3 10h18M3 15h18M10 4v16M16 4v16",
      title: "Turn records into totals.",
      text: "Split text into fields and group values with an AWK subset. Independent integer sums over large files can run on multiple workers.",
      args: `-F, '{s[$1]+=$2} END{print s["a"]}'`,
      stdin: "a,1\nb,2\na,3\n"
    },
    hgrep: {
      icon: "M17 10.5a7 7 0 1 1-14 0 7 7 0 0 1 14 0ZM15 16l6 6M7 9h6m-6 3h4",
      title: "Find a line of code.",
      text: "Search a file, a pipe or an entire tree. Use literal text or byte-oriented regular expressions, then print line numbers, counts or matching paths.",
      args: `-n -F 'fn ' examples/fib.heme`,
      stdin: ""
    },
    hfd: {
      icon: "M3 6a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM3 10h18",
      title: "Find files by name.",
      text: "Narrow a search by file type, extension and depth. Combine globs or regular expressions with the ignore rules already in your project.",
      args: `-e heme '^fib\\.heme$' examples`
    },
    hdu: {
      icon: "M12 3a9 9 0 1 0 9 9h-9ZM15 2.5V9h6.5a8.5 8.5 0 0 0-6.5-6.5Z",
      title: "Measure disk usage.",
      text: "Rank directories by size, compare allocated and apparent bytes or export a JSON summary. This example reads the size of a single source file.",
      args: "-b -s examples/start.heme"
    },
    hwc: {
      icon: "M5 4v16M10 4v16M15 4v16M20 4v16M2 18 22 6",
      title: "Count text in one pass.",
      text: "Count lines, words and bytes from files or standard input. The word counter uses ASCII whitespace, and totals use 64-bit integers.",
      args: "-l examples/start.heme",
      stdin: ""
    },
    hcat: {
      icon: "M4 7h16M4 12h10M4 17h16M18 11l2 1-2 1",
      title: "Copy a stream.",
      text: "Join files and standard input with a reusable buffer. The tool detects when input and output refer to the same regular file, even through hard links.",
      args: "-",
      stdin: "north 17\nsouth 25\n"
    }
  };

  const el = (tag, cls, text) => {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text !== undefined) node.textContent = text;
    return node;
  };
  // Parse quoted words, without expansion, redirection, pipes or a shell.
  function words(line) {
    const args = [];
    let quote = "", word = "", started = false;
    for (let i = 0; i < line.length; i++) {
      const ch = line[i];
      if (ch === "\\" && quote !== "'") {
        if (++i === line.length) throw Error("Finish the escape after the backslash.");
        if (quote && !['"', "\\", "$"].includes(line[i])) word += "\\";
        word += line[i];
      } else if (quote) {
        if (ch === quote) quote = "";
        else word += ch;
      } else if (ch === "'" || ch === '"') {
        quote = ch;
      } else if (/\s/.test(ch)) {
        if (started) args.push(word);
        word = "";
        started = false;
        continue;
      } else word += ch;
      started = true;
    }
    if (quote) throw Error("Close the " + (quote === "'" ? "single" : "double") + " quote.");
    if (started) args.push(word);
    return args;
  }

  // Generate the command from argv so pasted shell syntax stays literal.
  const quoteWord = word => /^[a-zA-Z0-9_./,:@+-]+$/.test(word) ? word :
    "'" + word.replaceAll("'", "'\\''") + "'";
  const fields = [id("tool-args"), id("tool-stdin")];
  const [argsBox, inputBox] = fields;
  const output = id("shell-out"), status = id("tool-status");
  const runButton = id("run-tool"), copyButton = document.querySelector('[data-copy="command"]');
  const drafts = new Map();
  let selected = "hjq", pending, visible = false;

  function updateCopy() {
    let command = "";
    try {
      const args = words(argsBox.value);
      if (!/[\x00-\x08\x0b-\x1f\x7f]/.test(argsBox.value + inputBox.value)) {
        const prefix = inputBox.value ? "printf '%s' " + quoteWord(inputBox.value) + " | " : "";
        command = prefix + [selected,...args].map(quoteWord).join(" ");
      }
    } catch { /* An incomplete argument list cannot be copied. */ }
    id("command").textContent = command;
    copyButton.disabled = !command;
  }

  function resizeFields() {
    for (const field of fields) {
      if (field.parentElement.hidden) continue;
      field.style.height = "auto";
      field.style.height = field.scrollHeight + "px";
    }
  }
  window.addEventListener("resize", resizeFields);
  document.fonts.ready.then(resizeFields);

  function show(label, text = "", error = false) {
    status.textContent = label;
    output.textContent = text;
    output.scrollTop = 0;
    status.classList.toggle("error", error);
    output.classList.toggle("error", error);
    runButton.lastElementChild.textContent = pending ? "Stop" : "Run";
    runButton.querySelector("use").setAttribute("href", pending ? "#stop" : "#play");
    runButton.title = pending ? "Stop this run" : "Run in browser (Ctrl or ⌘ + Enter)";
  }

  function stop() {
    if (!pending) return;
    pending.abort();
    pending = null;
    show("Stopped");
  }
  async function run() {
    stop();
    const job = pending = new AbortController();
    show("Running…");
    try {
      const result = await window.hemeRunTool(selected, words(argsBox.value), inputBox.value, job.signal);
      if (job !== pending) return;
      pending = null;
      if (result.error) return show("Failed", result.error, true);
      const {stdout, stderr, status} = result;
      const separator = stdout && stderr && !stdout.endsWith("\n") ? "\n" : "";
      show("Exit " + status, stdout + separator + stderr || "No output", !!stderr);
    } catch (error) {
      if (job !== pending) return;
      pending = null;
      show("Failed", error.message, true);
    }
  }
  function edit(example) {
    id("tool-prompt").textContent = "$ " + selected;
    argsBox.value = example.args;
    inputBox.value = example.stdin ?? "";
    inputBox.parentElement.hidden = tools[selected].stdin === undefined;
    inputBox.placeholder = selected === "hwc" || selected === "hgrep" ?
      "Remove the file path to use input" : "Optional input";
    resizeFields();
    updateCopy();
    show("Ready");
  }
  for (const field of fields) {
    field.addEventListener("input", () => {
      stop();
      drafts.set(selected, {args:argsBox.value, stdin:inputBox.value});
      resizeFields();
      updateCopy();
      show("Ready");
    });
    field.addEventListener("keydown", event => {
      if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
        event.preventDefault();
        run();
      }
    });
  }
  runButton.addEventListener("click", () => pending ? stop() : run());
  id("tool-reset").addEventListener("click", () => {
    drafts.delete(selected);
    selectTool(selected);
  });
  for (const [path, source] of Object.entries(window.HEME.files)) {
    const button = el("button", "", path);
    button.type = "button";
    button.setAttribute("aria-haspopup", "dialog");
    button.addEventListener("click", () => window.hemeSource(path, source, "Read-only sample file"));
    id("tool-paths").append(button);
  }
  if (window.IntersectionObserver) {
    const observer = new IntersectionObserver(entries => {
      if (!entries.some(entry => entry.isIntersecting)) return;
      observer.disconnect();
      if (!visible && !drafts.has(selected)) run();
      visible = true;
    });
    observer.observe(id("tool-args"));
  } else visible = true;
  function selectTool(name) {
    const tool = tools[name];
    stop();
    selected = name;
    for (const button of id("tool-list").children) {
      button.setAttribute("aria-pressed", String(button.dataset.tool === name));
    }
    id("tool-name").textContent = tool.title;
    const title = id("command-title");
    title.textContent = name;
    title.dataset.size = name.length;
    if (title.animate && !document.body.classList.contains("paused")) {
      title.animate([{transform: "translateY(.08em)", opacity: .35}, {transform: "none", opacity: 1}],
        {duration:340, easing:"cubic-bezier(.18, .7, .2, 1)"});
    }
    id("tool-text").textContent = tool.text;
    edit(drafts.get(name) || tool);
    if (visible && !drafts.has(name)) run();
  }
  for (const [name, tool] of Object.entries(tools)) {
    const button = el("button");
    button.dataset.tool = name;
    button.type = "button";
    const icon = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    icon.setAttribute("viewBox", "0 0 24 24");
    icon.setAttribute("class", "i");
    icon.setAttribute("aria-hidden", "true");
    const path = document.createElementNS(icon.namespaceURI, "path");
    path.setAttribute("d", tool.icon);
    icon.append(path);
    button.append(icon, name);
    button.addEventListener("click", () => {
      visible = true;
      selectTool(name);
    });
    id("tool-list").append(button);
  }
  selectTool(selected);
  id("view-tool").addEventListener("click", () => window.hemeBrowse(selected));
})();
