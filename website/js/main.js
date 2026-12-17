(() => {
  "use strict";
  const id = name => document.getElementById(name);
  // The files in website/ are templates. Point people at the built copy.
  if (!window.HEME && document.body.classList.contains("home")) {
    const note = document.createElement("p");
    note.className = "unbuilt";
    note.innerHTML = "This is the website <b>source</b>, so the live examples can’t run. Build it with <code>python3 website/build.py</code> and open <code>target/website/index.html</code>.";
    document.body.prepend(note);
  }
  const menu = id("toggle-menu");
  function openMenu(open) {
    menu.setAttribute("aria-expanded", String(open));
    id("links").classList.toggle("open", open);
    menu.querySelector("use").setAttribute("href", open ? "#close" : "#menu");
  }
  menu.addEventListener("click", () => openMenu(menu.getAttribute("aria-expanded") !== "true"));
  document.addEventListener("click", e => {
    if (!menu.contains(e.target)) openMenu(false);
  });
  document.addEventListener("keydown", e => {
    if (e.key === "Escape" && menu.getAttribute("aria-expanded") === "true") {
      openMenu(false);
      menu.focus();
    }
  });
  document.addEventListener("focusin", e => {
    if (!e.target.closest(".mast")) openMenu(false);
  });
  matchMedia("(max-width: 760px)").addEventListener("change", () => openMenu(false));
  // Give the fixed header a backdrop once content passes beneath it.
  const mast = document.querySelector(".mast");
  const markScroll = () => mast.classList.toggle("scrolled", window.scrollY > 8);
  window.addEventListener("scroll", markScroll, {passive:true});
  markScroll();

  const keywords = new Set("fn type pub if else while for in let mut with return match enum break continue import foreign as true false".split(" "));
  const types = new Set("i32 i64 f32 f64 str ptr bool unit console args fs memory".split(" "));
  const tokens = /#[^\n]*|"""[\s\S]*?(?:"""|$)|"(?:\\.|[^"\\\n])*"?|\b[a-zA-Z_][a-zA-Z_0-9]*\b|\b(?:0x[0-9a-fA-F]+(?:i64)?|\d+(?:\.\d+)?(?:[eE][+-]?\d+)?(?:f32|f64|i64)?)\b/g;
  function highlight(node, source) {
    const fragment = document.createDocumentFragment();
    let last = 0;
    for (const m of source.matchAll(tokens)) {
      const value = m[0];
      let style = "";
      if (value[0] === "#") style = "comment";
      else if (value[0] === '"') style = "str";
      else if (keywords.has(value)) style = "kw";
      else if (types.has(value) || /^[A-Z]/.test(value)) style = "typ";
      else if (/^\d/.test(value)) style = "num";
      else if (source[m.index + value.length] === "(") style = "call";
      if (!style) continue;
      fragment.append(source.slice(last, m.index));
      const span = document.createElement("span");
      span.className = style;
      span.textContent = value;
      fragment.append(span);
      last = m.index + value.length;
    }
    fragment.append(source.slice(last));
    node.replaceChildren(fragment);
  }
  document.querySelectorAll("code[data-heme]").forEach(el => highlight(el, el.textContent));
  document.querySelectorAll(".guide pre > code").forEach(el => {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "icon-btn";
    button.dataset.copy = el.id;
    button.setAttribute("aria-label", "Copy code");
    button.title = "Copy code";
    button.innerHTML = '<svg class="i"><use href="#copy"/></svg>';
    el.parentNode.dataset.lang = el.hasAttribute("data-heme") ? "heme" : "shell";
    el.parentNode.append(button);
  });
  const links = [...document.querySelectorAll(".guide aside a")];
  if (links.length) {
    const sections = links.map(link => id(link.hash.slice(1)));
    function updateSection() {
      let current = 0;
      sections.forEach((section, i) => {
        if (section.getBoundingClientRect().top <= innerHeight * .35) current = i;
      });
      if (window.scrollY + innerHeight > document.documentElement.scrollHeight - 24) current = sections.length - 1;
      links.forEach((link, i) => {
        if (i === current) link.setAttribute("aria-current", "location");
        else link.removeAttribute("aria-current");
      });
    }
    window.addEventListener("scroll", updateSection, {passive:true});
    updateSection();
  }
  window.hemeHighlight = highlight;

  // Classic scripts work in a local file as well as over HTTP. Share in-flight
  // requests and allow a failed load to be retried on the next interaction.
  const loading = new Map();
  window.hemeLoad = part => {
    if (loading.has(part)) return loading.get(part);
    const asset = part === "compiler" ? "js/compiler.js" :
      Object.hasOwn(window.HEME.tools, part) ? "js/" + part + ".js" : "js/source-data.js";
    const request = new Promise((resolve, reject) => {
      const script = document.createElement("script");
      script.src = asset;
      script.onload = resolve;
      script.onerror = () => {
        loading.delete(part);
        script.remove();
        reject(Error("Could not load " + asset + ". Check that you extracted the whole website and try again."));
      };
      document.head.append(script);
    });
    loading.set(part, request);
    return request;
  };

  let toastTimer;
  async function copy(value, button) {
    const ok = () => {
      const icon = button.querySelector("use");
      icon.setAttribute("href", "#check");
      clearTimeout(button.restore);
      button.restore = setTimeout(() => icon.setAttribute("href", "#copy"), 1500);
    };
    try {
      await navigator.clipboard.writeText(value);
      ok();
      return;
    } catch { /* Local files may not have the clipboard API. */ }
    const copyArea = document.createElement("textarea");
    copyArea.value = value;
    copyArea.setAttribute("readonly", "");
    copyArea.style.cssText = "position:fixed;top:0;left:0;opacity:0";
    (button.closest("dialog") || document.body).append(copyArea);
    copyArea.select();
    let done = false;
    try { done = document.execCommand("copy"); } catch {}
    copyArea.remove();
    button.focus({preventScroll:true});
    if (done) ok();
    else {
      const notice = id("notice");
      (button.closest("dialog") || document.body).append(notice);
      notice.textContent = "Select the text and copy it manually.";
      notice.hidden = false;
      clearTimeout(toastTimer);
      toastTimer = setTimeout(() => { notice.hidden = true; }, 3500);
    }
  }
  document.querySelectorAll("[data-copy]").forEach(button => {
    button.addEventListener("click", () => {
      const el = id(button.dataset.copy);
      copy(el.value ?? el.textContent, button);
    });
  });
  const dialog = id("source-dialog");
  if (!dialog) return;
  const nav = id("source-nav"), file = id("source-file"), jump = id("source-fn");
  const code = id("source-code"), description = id("source-description");
  const copySource = dialog.querySelector("[data-copy]");
  let generation = 0;
  function showFile(name, source, note) {
    id("source-name").textContent = name;
    description.textContent = note;
    copySource.disabled = !source;
    highlight(code, source);
    code.classList.remove("marked");
    code.scrollTop = code.scrollLeft = 0;
  }
  window.hemeSource = (name, source, note) => {
    ++generation;
    nav.hidden = true;
    showFile(name, source, note);
    dialog.showModal();
    dialog.querySelector("form button").focus();
  };
  function selectFile() {
    const {text, functions} = window.HEME.sources.files[file.value];
    jump.replaceChildren(new Option("Jump to function", ""));
    for (const [name, line] of functions) jump.add(new Option(name + " · " + line, name));
    showFile(file.value, text, functions.length + (functions.length === 1 ? " function" : " functions") +
      " in this file · " + file.options.length + " files in this tool");
  }
  function jumpToFunction() {
    if (!jump.value) return selectFile();
    const [name, line, effects] = window.HEME.sources.files[file.value].functions[jump.selectedIndex-1];
    description.textContent = name + " · Line " + line + " · " +
      (effects.length ? "with " + effects.join(", ") : "pure");
    const style = getComputedStyle(code);
    const h = parseFloat(style.lineHeight);
    const top = (line - 1) * h;
    code.style.setProperty("--mark", (top + parseFloat(style.paddingTop)) + "px");
    code.classList.add("marked");
    code.scrollTop = Math.max(0, top - 2 * h);
    code.scrollLeft = 0;
  }
  file.addEventListener("change", selectFile);
  jump.addEventListener("change", jumpToFunction);
  window.addEventListener("resize", () => {
    if (dialog.open && !nav.hidden && jump.value) jumpToFunction();
  });
  window.hemeBrowse = async tool => {
    window.hemeSource(tool, "", "Loading source files…");
    const current = generation;
    try {
      await window.hemeLoad("source");
      if (!dialog.open || current !== generation) return;
      const names = window.HEME.sources.projects[tool];
      file.replaceChildren(...names.map(name => new Option(name, name)));
      nav.hidden = false;
      selectFile();
    } catch (error) {
      if (current === generation && dialog.open) description.textContent = error.message;
    }
  };
  dialog.addEventListener("click", e => {
    if (e.target !== dialog) return;
    const {left, top, right, bottom} = dialog.getBoundingClientRect();
    if (e.clientX < left || e.clientX > right || e.clientY < top || e.clientY > bottom) dialog.close();
  });
})();
