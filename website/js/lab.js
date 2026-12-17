// The effects lab: toggle what report() declares, redraw its doors and run
// the real Heme compiler (in a Wasm worker) on the result.
(() => {
  "use strict";
  const $ = id => document.getElementById(id);
  const art = document.querySelector('[data-ink="doors"]'), code = $("lab-code"), out = $("lab-out");
  if (!art || !code || !out) return;
  const chips = [...document.querySelectorAll("[data-effect]")];
  let job = null, seen = false, run = 0;
  const declared = () => chips.filter(c => c.getAttribute("aria-pressed") === "true").map(c => c.dataset.effect);
  const source = effects => `fn report() -> i32${effects.length ? " with " + effects.join(", ") : ""} {\n  print("files: ");\n  arg_count()\n}\n`;
  function line(cls, ...parts) {
    const p = document.createElement("span");
    p.className = "line " + cls;
    p.append(...parts);
    return p;
  }
  function tag(text) { const b = document.createElement("b"); b.textContent = text; return b; }
  async function check() {
    const effects = declared(), src = source(effects), mine = ++run;
    window.hemeHighlight(code, src.trimEnd());
    art.dataset.open = effects.join(",");
    window.hemeInk?.draw(art, 1);
    if (!seen) return;
    job?.abort();
    job = new AbortController();
    out.replaceChildren(line("", "$ heme check report.heme"), line("muted", "checking in your browser…"));
    try {
      const data = await window.hemeJob({source: src, checkOnly: true}, job.signal);
      if (mine !== run) return;
      const head = line("", "$ heme check report.heme");
      if (data.error) {
        const d = data.diagnostic || {};
        out.replaceChildren(head, line("diag-err", tag("error"), ` report.heme:${d.line ?? "?"}:${d.column ?? "?"}: ${data.error}`));
        if (d.help) out.append(line("diag-help", Object.assign(document.createElement("span"), {textContent: d.code || "help"}), " " + d.help));
      } else {
        const fn = (data.symbols || [])[0];
        const sig = fn ? `fn ${fn.name}() -> ${fn.result}${fn.effects.length ? " with " + fn.effects.join(", ") : ""}` : "ok";
        out.replaceChildren(head, line("diag-ok", tag("ok"), " " + sig));
      }
    } catch (error) {
      if (mine === run && error.name !== "AbortError") out.replaceChildren(line("diag-err", tag("error"), " " + error.message));
    }
  }
  for (const chip of chips) chip.addEventListener("click", () => {
    chip.setAttribute("aria-pressed", String(chip.getAttribute("aria-pressed") !== "true"));
    check();
  });
  check();
  // Load the compiler only when the lab comes into view.
  new IntersectionObserver((entries, io) => {
    if (!entries.some(e => e.isIntersecting)) return;
    io.disconnect();
    seen = true;
    check();
  }, {rootMargin: "200px"}).observe(out);
})();
