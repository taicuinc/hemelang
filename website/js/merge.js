(() => {
  "use strict";
  const id = name => document.getElementById(name);
  const fields = ["base", "ours", "theirs"].map(id);
  const presets = [...id("merge-examples").children];
  const initial = fields.map(t => t.defaultValue);
  const merge = id("preview-merge");
  const run = id("run-merged");
  const edit = id("edit-merged");
  const copy = document.querySelector('[data-copy="merged"]');
  const status = id("merge-status");
  const result = id("merged");
  const output = id("merge-output");
  let pending, source, example = 0, started = false;

  function show(label, text, error = false) {
    status.textContent = label;
    result.classList.toggle("error", error);
    result.textContent = text;
    result.scrollTop = 0;
    output.hidden = true;
    output.textContent = "";
    source = null;
    edit.disabled = copy.disabled = run.disabled = true;
  }
  function stop() {
    pending?.abort();
    pending = null;
    merge.textContent = "Preview merge";
    run.querySelector("span").textContent = "Run result";
    run.querySelector("use").setAttribute("href", "#play");
    edit.disabled = run.disabled = copy.disabled = source === null;
    merge.disabled = false;
  }
  async function preview() {
    started = true;
    if (pending) {
      stop();
      show("Stopped", "Preview cancelled.");
      return;
    }
    show("Merging", "Comparing definitions…");
    merge.textContent = "Stop";
    const request = pending = new AbortController();
    try {
      const branches = fields.map(t => t.value);
      if (branches.reduce((n,b) => n + b.length, 0) > 32768) {
        throw Error("All three inputs together must fit in 32 KiB.");
      }
      const data = await window.hemeJob({branches}, request.signal);
      if (pending !== request) return;
      stop();
      if (data.error) return show("Merge error", data.error, true);
      const response = data.preview;
      if (response.error) return show("Merge error", response.error, true);
      if (response.conflicts.length) {
        return show("Conflict", "Edit one branch to resolve the conflict in " +
          response.conflicts.join(", ") + ".", true);
      }
      if (!response.source) return show("Merged", "No definitions remain.");
      show("Merged", "");
      source = response.source;
      window.hemeHighlight(result, source);
      edit.disabled = copy.disabled = run.disabled = false;
    } catch (e) {
      if (pending !== request) return;
      stop();
      show("Merge error", e.message, true);
    }
  }
  async function execute() {
    if (source === null) return;
    if (pending) {
      stop();
      status.textContent = "Stopped";
      return;
    }
    const request = pending = new AbortController();
    status.textContent = "Running";
    edit.disabled = true;
    merge.disabled = true;
    output.hidden = true;
    run.querySelector("span").textContent = "Stop";
    run.querySelector("use").setAttribute("href", "#close");
    try {
      const data = await window.hemeJob({source}, request.signal);
      if (pending !== request) return;
      if (data.error) throw Error(data.error);
      status.textContent = "Executed";
      output.classList.remove("error");
      output.textContent = (data.output ? data.output + (data.output.endsWith("\n") ? "" : "\n") : "")
        + "Returned " + data.value;
    } catch (e) {
      if (pending !== request) return;
      status.textContent = "Cannot run";
      output.classList.add("error");
      output.textContent = e.message;
    } finally {
      if (pending === request) {
        stop();
        output.hidden = false;
        output.scrollTop = 0;
      }
    }
  }
  function choose(index) {
    stop();
    example = index;
    fields.forEach((field, i) => {
      field.value = index === 1 && i === 2 ? "fn main() -> i32 { 8 * 5 }" : initial[i];
    });
    presets.forEach((b,i) => b.setAttribute("aria-pressed",String(i === index)));
    preview();
  }
  presets.forEach((b,i) => b.addEventListener("click", () => choose(i)));
  fields.forEach(t => {
    t.addEventListener("input", () => {
      started = true;
      stop();
      show("Edited", "Preview the new changes.");
      presets.forEach(b => b.setAttribute("aria-pressed", "false"));
    });
    t.addEventListener("keydown", e => {
      if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
        e.preventDefault();
        preview();
      }
    });
  });
  merge.addEventListener("click", preview);
  run.addEventListener("click", execute);
  edit.addEventListener("click", () => {
    if (source !== null && !pending) window.hemeEditMerge(source);
  });
  id("reset-merge").addEventListener("click", () => choose(example));
  const observer = new IntersectionObserver(([entry]) => {
    if (!entry.isIntersecting) return;
    observer.disconnect();
    if (!started && fields.every((field,i) => field.value === initial[i])) preview();
  });
  observer.observe(id("merge"));
})();
