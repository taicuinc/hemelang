(() => {
  "use strict";
  const id = name => document.getElementById(name);
  const {machine, suites} = window.HEME.benchmarks;
  id("compiler-digest").textContent = window.HEME.benchmarks.sha256;
  const picker = document.querySelector(".suite-picker");
  const filter = id("bench-filter");
  const more = id("show-all");
  const chart = id("measurements");
  const tools = Array.from(id("tool-list").children, b => b.dataset.tool);
  const native = [["", "Fastest"], ["C", "C"], ["C++", "C++"], ["Rust", "Rust"]];
  const sections = {
    cli: {
      description: "Seven Heme tools, each compared with the fastest alternative measured on the same input. Open a row for commands and individual runs.",
      method: "We used the C locale, one warmup and rotating run order. Each run included writing to a temporary file. We checked output and exit status after timing, sorted unordered directory records and ignored padding in word counts. The tools implement subsets of their counterparts.",
      options: [["", "All tools"], ...tools.map(t => [t, t])]
    },
    regex: {
      description: "One worker searches a file of paths. Compare hgrep with ripgrep or switch to the same hgrep build with the search optimizations disabled.",
      method: "Each program counted matching lines with ASCII case folding, one warmup and rotating run order. We checked the count and exit status after every run. The control disables Shift-And, the alternatives filter and word-at-a-time literal search. Directory traversal is excluded.",
      options: [["rg", "ripgrep"], ["control", "Control build"]]
    },
    compiler: {
      description: "Ten compiled programs, from process startup to string operations. Compare the Heme LLVM backend with C, C++ and Rust.",
      method: "We used -O3 for Heme LLVM, C and C++ and -O for Rust. We warmed up each executable three times, interleaved the runs and checked the exit codes. Compilation time is excluded. Short programs can spend most of their time starting up.",
      options: native
    },
    scaling: {
      description: "Fibonacci and array sums at increasing input sizes. Heme memoizes Fibonacci automatically. The fastest comparison includes a C version with an explicit memo table.",
      method: "We used one warmup at each input size and balanced launch order. We checked for empty output and independently calculated the expected exit code. The individual C, C++ and Rust choices use plain recursion. Open a Fibonacci row to see both C implementations.",
      options: native
    },
    runner: {
      description: "Run the same Heme source with and without a cached executable. This measures the time saved by skipping compilation.",
      method: "Both modes launch heme run with LLVM and start a new child process. We checked status and output, warmed up each mode once and alternated their order. The first build with an empty cache is shown separately in each row.",
      options: []
    }
  };
  let suite, expanded;
  function el(tag, cls, text) {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text !== undefined) node.textContent = text;
    return node;
  }
  function compare(row) {
    const a = row.primary;
    const metrics = row.metrics;
    const chosen = suite === "cli" ? "" : filter.value;
    const b = chosen || Object.keys(metrics).filter(name => name !== a)
      .sort((x,y) => metrics[x].ms - metrics[y].ms)[0];
    return {row, a, b, ratio: metrics[b].ms / metrics[a].ms,
      noisy: metrics[a].variable || metrics[b].variable};
  }
  function samples(parent, metrics, a, b, followup = false) {
    const controls = el("div", "sample-controls");
    const label = el("label"), round = el("span"), slider = el("input");
    const pair = el("div", "sample-pair");
    const count = metrics[a].runs.length;
    slider.type = "range";
    slider.min = 1;
    slider.max = count;
    slider.value = 1;
    slider.setAttribute("aria-label", followup ? "Compare follow-up runs" : "Compare individual runs");
    label.append(round, slider);
    controls.append(label, pair);
    parent.append(controls);
    const lines = Object.entries(metrics).map(([name, stats]) => {
      const title = followup ? name + " · " + stats.ms.toFixed(2) + " ms median" : stats.title;
      const line = el("span");
      parent.append(el("pre", "", title), line);
      return {line, values: stats.runs.map(n => n.toFixed(3))};
    });
    function select() {
      const i = slider.valueAsNumber - 1;
      round.textContent = "Run " + (i + 1) + " of " + count;
      pair.replaceChildren(...[a, b].map(name =>
        el("span", "", name + " " + metrics[name].runs[i].toFixed(3) + " ms")));
      slider.setAttribute("aria-valuetext", [round, ...pair.children].map(n => n.textContent).join(", "));
      for (const {line, values} of lines) {
        const before = i ? values.slice(0, i).join(" · ") + " · " : "";
        const after = i + 1 < count ? " · " + values.slice(i + 1).join(" · ") : "";
        line.replaceChildren(before, el("mark", "", values[i]), after + " ms");
      }
    }
    slider.addEventListener("input", select);
    select();
  }
  function measurement({row, a, b, ratio, noisy}) {
    const details = el("details", "measure");
    const summary = el("summary");
    const label = el("span", "workload");
    if (row.tag) label.append(el("b", "", row.tag));
    label.append(el(suite === "regex" ? "code" : "span", "", row.label + (noisy ? " *" : "")));
    const medians = el("span", "medians");
    const maxTime = Math.max(row.metrics[a].ms, row.metrics[b].ms);
    for (const name of [a, b]) {
      const time = row.metrics[name].ms;
      const record = el("span", "record");
      const bar = el("i");
      bar.style.width = 100 * time / maxTime + "%";
      const duration = el("span", "", time.toFixed(2));
      duration.setAttribute("aria-label", time.toFixed(2) + " milliseconds");
      record.append(el("span", "", name), bar, duration);
      medians.append(record);
    }
    summary.append(label, medians, el("span", "factor " + (ratio >= 1.05 ? "win" : ratio <= .95 ? "loss" : "close"), ratio.toFixed(2) + "×"));
    const body = el("div", "measurement-detail");
    body.append(el("p", "", row.note));
    if (noisy) body.append(el("p", "", "The middle half of the runs spans more than 25% of at least one median. Treat the ranking as inconclusive."));
    samples(body, row.metrics, a, b);
    if (row.followup) {
      const values = row.followup;
      const followup = el("div", "repeat");
      const n = values[a].runs.length;
      const ratio = values[b].ms / values[a].ms;
      const wide = values[a].variable || values[b].variable;
      followup.append(el("b", "", n + "-run follow-up · " + ratio.toFixed(2) + "×"),
        el("p", "", "Same executables, commands and inputs. These runs are separate from the chart." +
          (wide ? " Times still varied widely." : "")));
      samples(followup, values, a, b, true);
      const link = el("a", "", "Download follow-up JSON");
      link.href = "assets/cli-recheck.json";
      link.download = "heme-cli-recheck-macos-arm64.json";
      followup.append(link);
      body.append(followup);
    }
    details.append(summary, body);
    return details;
  }
  function standings(rows) {
    const faster = rows.filter(r => r.ratio > 1.05).length;
    const slower = rows.filter(r => r.ratio < .95).length;
    return " led in " + faster + ", came close in " + (rows.length - faster - slower) +
      " and trailed in " + slower + ".";
  }
  function display() {
    const names = filter.value ? [filter.value] : tools;
    const rows = suites[suite].rows;
    const selected = (suite === "cli" ?
      names.flatMap(name => rows.filter(r => r.primary === name)) : rows).map(compare);
    const compact = suite === "cli" && !filter.value;
    const visible = compact && !expanded ?
      names.map(name => selected.find(r => r.a === name)) : selected;
    const n = selected.length;
    const subject = suite === "runner" ? "Cached runs" : suite === "regex" ? "hgrep" : "Heme";
    const lowerSpread = selected.filter(r => !r.noisy);
    const flagged = n - lowerSpread.length;
    const summary = id("summary");
    summary.textContent = n + (n === 1 ? " workload" : " workloads") + " · " +
      suites[suite].rounds + " runs each · Median time in ms. " + subject + standings(selected);
    if (visible.length < n) summary.append(" Showing one workload per tool.");
    if (flagged) {
      let message = "Timing variation made " + flagged +
        (flagged === 1 ? " comparison" : " comparisons") + " inconclusive.";
      if (lowerSpread.length) {
        message += " In the remaining " + lowerSpread.length + ", " + subject + standings(lowerSpread);
      }
      summary.append(el("span", "caution", message));
    }
    chart.replaceChildren(...visible.map(measurement));
    more.hidden = !compact;
    more.textContent = expanded ? "Show one per tool" : "Show all " + rows.length + " workloads";
    more.setAttribute("aria-expanded", String(expanded));
    id("variable").hidden = !visible.some(r => r.noisy);
  }
  function activate(key, tool) {
    suite = key;
    expanded = false;
    chart.dataset.suite = suite;
    for (const button of picker.children) {
      button.setAttribute("aria-pressed", String(button.dataset.suite === key));
    }
    const {description, method, options} = sections[key];
    id("test-description").textContent = description;
    id("conditions").textContent = "macOS " + machine.version + " on " + machine.architecture +
      " with " + machine.logical_cpus + " logical CPUs. All times include process startup.";
    id("method-details").textContent = method;
    for (const type of ["csv", "json"]) {
      const link = id("bench-" + type);
      link.href = "assets/" + suite + "." + type;
      link.download = "heme-" + suite + "-macos-arm64." + type;
    }
    id("filter-label").textContent = key === "cli" ? "Show" : "Compare with";
    filter.parentElement.hidden = !options.length;
    filter.replaceChildren(...options.map(([value, label]) => new Option(label, value)));
    if (tool) filter.value = tool;
    id("legend-a").textContent = key === "runner" ? "Cached" : key === "regex" ? "hgrep" : "Heme";
    id("legend-b").textContent = key === "runner" ? "Rebuilt" : "Alternative";
    display();
  }
  for (const button of picker.children) {
    button.addEventListener("click", () => activate(button.dataset.suite));
  }
  more.addEventListener("click", () => {
    expanded = !expanded;
    display();
    if (!expanded) id("benchmarks").scrollIntoView();
  });
  filter.addEventListener("change", display);
  id("tool-results").addEventListener("click", () => {
    activate("cli", id("tool-list").querySelector("[aria-pressed=true]").dataset.tool);
  });
  activate("cli");
})();
