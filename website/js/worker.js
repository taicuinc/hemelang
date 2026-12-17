(() => {
  "use strict";

  // The CLI emits one wasm32 memory without a maximum. Limit only the copy
  // used for execution here. The download remains byte-for-byte CLI output.
  function withPageLimit(bytes) {
    let pos = 8;
    function nextLength() {
      let n = 0, scale = 1;
      while (pos < bytes.length && scale <= 2 ** 28) {
        const byte = bytes[pos++];
        n += (byte & 127) * scale;
        if (byte < 128) return n;
        scale *= 128;
      }
      throw Error("Invalid WebAssembly length.");
    }
    while (pos < bytes.length) {
      const section = bytes[pos++];
      const length = nextLength();
      const end = pos + length;
      if (section === 5) {
        // One memory, flags=0, one- or two-byte initial page count.
        if (length > 4 || bytes[pos++] !== 1 || bytes[pos++] !== 0 ||
            nextLength() > 1024 || pos !== end) break;
        const limited = new Uint8Array(bytes.length + 2);
        limited.set(bytes.subarray(0, end));
        limited[end - length - 1] = length + 2;
        limited[end - length + 1] = 1;
        limited.set([128, 8], end); // ULEB128 for 1024 pages (64 MiB)
        limited.set(bytes.subarray(end), end + 2);
        return limited;
      }
      pos = end;
    }
    throw Error("This program's memory layout is unavailable in the playground.");
  }

  // This function runs in its own worker. It never evaluates source as JavaScript.
  function runInWorker(withPageLimit) {
    const decoder = new TextDecoder();
    const encoder = new TextEncoder();

    self.onmessage = event => {
      let step = "Compiler";
      try {
        const {compiler, source, checkOnly, branches} = event.data;
        const parts = branches?.map(text => encoder.encode(text));
        const length = parts ? parts.reduce((n, p) => n+p.length, 0) : 0;
        if (length > 32768) throw Error("All three inputs together must fit in 32 KiB.");
        const input = parts ? new Uint8Array(length) : encoder.encode(source);
        if (parts) {
          let pos = 0;
          for (const part of parts) {
            input.set(part, pos);
            pos += part.length;
          }
        }
        if (input.length > 32768) throw Error("The playground accepts up to 32 KiB of source.");
        const bytes = Uint8Array.from(atob(compiler), c => c.charCodeAt(0));
        const api = new WebAssembly.Instance(new WebAssembly.Module(bytes)).exports;
        const ptr = api.input(input.length);
        new Uint8Array(api.memory.buffer, ptr, input.length).set(input);
        if (parts) {
          api.preview_merge(parts[0].length, parts[1].length);
          const json = new Uint8Array(api.memory.buffer, api.result_ptr(), api.result_len());
          self.postMessage({preview: JSON.parse(decoder.decode(json))});
          return;
        }
        const tag = api.compile(checkOnly);
        const wasm = new Uint8Array(api.memory.buffer, api.result_ptr(), api.result_len()).slice();
        if (tag === 0) {
          const diagnostic = JSON.parse(decoder.decode(wasm));
          self.postMessage({step, error: diagnostic.message, diagnostic});
          return;
        }
        if (tag === 3) {
          self.postMessage({symbols: JSON.parse(decoder.decode(wasm)).symbols});
          return;
        }
        if (checkOnly) throw Error("The local compiler needs an update to check this program.");
        step = "Runtime";
        let instance;
        const printed = new Uint8Array(65536);
        let count = 0;
        function print(ptr) {
          const memory = instance.exports.memory.buffer;
          const n = new DataView(memory).getUint32(ptr, true);
          if (count + n > printed.length) throw Error("Output exceeded 64 KiB.");
          printed.set(new Uint8Array(memory, ptr + 4, n), count);
          count += n;
        }
        const program = new WebAssembly.Module(withPageLimit(wasm));
        instance = new WebAssembly.Instance(program, {env: {print}});
        const result = instance.exports.main();
        self.postMessage({
          output: decoder.decode(printed.subarray(0, count)),
          value: result === undefined ? "unit" : tag === 2 ? String(Boolean(result)) :
            Object.is(result, -0) ? "-0" : String(result),
          wasm: wasm.buffer
        }, [wasm.buffer]);
      } catch (error) {
        self.postMessage({error: error.message || String(error), step});
      }
    };
  }

  // Only trusted worker functions supply code. User input travels as data.
  window.hemeWorker = async (body, job, signal) => {
    if (!window.Worker || !window.WebAssembly) {
      throw Error("The playground needs WebAssembly and web workers. You can also run Heme locally with the guide.");
    }
    if (signal.aborted) throw new DOMException("Cancelled", "AbortError");
    const script = ["(", body.toString(), ")(", withPageLimit.toString(), ");"];
    const url = URL.createObjectURL(new Blob(script, {type:"text/javascript"}));
    let worker, timer, cancel;
    try {
      worker = new Worker(url);
      return await new Promise((resolve,reject) => {
        cancel = () => reject(new DOMException("Cancelled", "AbortError"));
        signal.addEventListener("abort", cancel, {once:true});
        worker.onmessage = e => resolve(e.data);
        worker.onerror = e => reject(Error(e.message || "Could not start a web worker. Check browser permissions."));
        timer = setTimeout(() => reject(new DOMException("The program exceeded the 3 second time limit.", "TimeoutError")), 3000);
        worker.postMessage(job);
      });
    } finally {
      if (cancel) signal.removeEventListener("abort", cancel);
      clearTimeout(timer);
      worker?.terminate();
      URL.revokeObjectURL(url);
    }
  };

  window.hemeJob = async (job, signal) => {
    await window.hemeLoad("compiler");
    if (!window.HEME.compiler64) throw Error("The browser compiler could not load.");
    return window.hemeWorker(runInWorker, {...job, compiler: window.HEME.compiler64}, signal);
  };
})();
