// A single-use worker for the seven bundled wasm32 programs. All files,
// descriptors, mappings and output buffers belong to this invocation.
(() => {
  "use strict";
  function toolWorker(withPageLimit) {
    const encoder = new TextEncoder();
    // A leading UTF-8 BOM is data for a byte-oriented utility such as hcat.
    const decoder = new TextDecoder("utf-8", {ignoreBOM:true});
    const empty = new Uint8Array();
    const encode = text => encoder.encode(text);
    const decode = data => decoder.decode(data);
    const maxOutput = 65536;
    const exited = Symbol("exit");

    function execute({name, wasm, args, stdin, files}) {
      const argv = [name, ...args].map(encode);
      const input = encode(stdin);
      if (args.length > 128 || argv.some(a => a.includes(0)) ||
          argv.reduce((n,a) => a.length + n, input.length) > 32768) {
        throw Error("Use at most 128 arguments and 32 KiB of input. Arguments cannot contain NUL.");
      }
      let api, status = 0;
      const memory = () => new DataView(api.memory.buffer);
      const bytes = (address, n) => new Uint8Array(api.memory.buffer, address, n);
      const alloc = n => api.heme_host_alloc(n) + 4;
      function string(data) {
        // Allocation can grow memory and detach existing views.
        if (data.buffer === api.memory.buffer) data = data.slice();
        const p = alloc(data.length + 5);
        memory().setUint32(p, data.length, true);
        bytes(p + 4, data.length).set(data);
        return p;
      }
      const str = p => bytes(p + 4, memory().getUint32(p, true));
      function result(data, errno = 0) {
        const address = string(data);
        const p = alloc(12);
        const view = memory();
        view.setInt32(p, 2, true);
        view.setInt32(p + 4, address, true);
        view.setInt32(p + 8, errno, true);
        return p;
      }

      // Some native tools reserve very large sparse ranges. Negative handles
      // distinguish these mappings from pointers into the Wasm heap. Commit
      // pages only on write, including for the AWK symbol and field tables.
      const mappings = new Map();
      const pageSize = 16384;
      const zero = new Uint8Array(pageSize);
      let committed = 0, handle = 0;
      function map(size) {
        if (size < 1n || size > 1073741824n || mappings.size >= 256) return 0;
        mappings.set(--handle, {size: Number(size), pages: new Map()});
        return handle;
      }
      function unmap(ptr) {
        if (!mappings.has(ptr)) return -22n;
        committed -= pageSize * mappings.get(ptr).pages.size;
        mappings.delete(ptr);
        return 0n;
      }
      function access(ptr, offset, count, source) {
        const off = Number(offset), n = Number(count);
        const m = mappings.get(ptr);
        const available = m ? m.size : api.memory.buffer.byteLength - ptr;
        if (!ptr || (!m && ptr < 0) || off < 0 || n < 0 || off + n > available ||
            n > 16777216 || !Number.isSafeInteger(off + n)) throw Error("Invalid tool memory range.");
        if (!m) {
          const data = bytes(ptr + off, n);
          if (source) data.set(source);
          return data;
        }
        let out;
        for (let done = 0; done < n;) {
          const index = Math.floor((off + done) / pageSize);
          const pos = (off + done) % pageSize;
          const size = Math.min(n - done, pageSize - pos);
          if (source && !m.pages.has(index)) {
            if (committed + pageSize > 16777216) throw Error("Tool exceeded its 16 MiB mapping limit.");
            m.pages.set(index, new Uint8Array(pageSize));
            committed += pageSize;
          }
          const page = m.pages.get(index) || zero;
          if (source) page.set(source.subarray(done, done + size), pos);
          else if (size === n) return page.subarray(pos, pos + n);
          else {
            out ??= new Uint8Array(n);
            out.set(page.subarray(pos, pos + size), done);
          }
          done += size;
        }
        return out || empty;
      }
      const store = (p, off, data) => access(p, off, data.length, data);
      const view = data => new DataView(data.buffer, data.byteOffset, data.byteLength);
      const load64 = (p, off) => view(access(p, off, 8)).getBigInt64(0, true);
      function store64(p, off, value) {
        const data = new Uint8Array(8);
        view(data).setBigInt64(0, value, true);
        store(p, off, data);
      }
      function add(p, off, delta) {
        const old = load64(p, off);
        store64(p, off, old + delta);
        return old;
      }
      function mappedString(p, offset) {
        const n = view(access(p, offset, 4)).getUint32(0, true);
        return string(access(p, offset + 4n, n));
      }

      // Only the bundled examples and this run's stdin exist. No call made
      // by a tool can open a host path, read an environment variable or fork.
      let serial = 1, nextFd = 3, written = 0;
      const root = {id: serial++, name: "", children: new Map()};
      const descriptors = new Map([[-100, {node: root}]]);
      const streams = [input, new Uint8Array(maxOutput), new Uint8Array(maxOutput)];
      streams.forEach((data, fd) => descriptors.set(fd, {node: {id: serial++, data, pipe:true}, pos:0}));
      for (const [path, content] of Object.entries(files)) {
        const parts = path.split("/");
        const name = parts.pop();
        let dir = root;
        for (const part of parts) {
          if (!dir.children.has(part)) {
            dir.children.set(part, {id:serial++, name:part, parent:dir, children:new Map()});
          }
          dir = dir.children.get(part);
        }
        dir.children.set(name, {id:serial++, name, parent:dir, data:encode(content)});
      }
      function resolve(fd, path, flags = 0) {
        if (path.includes("\0")) return {error:22};
        let node = path.startsWith("/") ? root : descriptors.get(fd)?.node;
        if (!node) return {error:9};
        if (!path && !(flags & 4096)) return {error:2};
        for (const part of path.split("/")) {
          if (!part) continue;
          if (!node.children) return {error:20};
          if (part === ".") continue;
          node = part === ".." ? node.parent || root : node.children.get(part);
          if (!node) return {error:2};
        }
        if (path.endsWith("/") && !node.children) return {error:20};
        return node;
      }
      function open(fd, path, flags) {
        if (flags & (3 | 64 | 512)) return -30n;
        const node = resolve(fd, decode(str(path)));
        if (node.error) return -BigInt(node.error);
        if ((flags & 65536) && !node.children) return -20n;
        if (nextFd > 1024) return -24n;
        descriptors.set(nextFd, {node, pos:0});
        return BigInt(nextFd++);
      }
      // Packed wasm32 sys_statx_result_type layout from src/compiler.rs.
      function stat(fd, path, flags) {
        const node = resolve(fd, path, flags);
        const p = alloc(64), mem = memory();
        mem.setInt32(p, 11, true);
        mem.setInt32(p + 20, node.error || 0, true);
        if (!node.error) {
          const mode = node.pipe ? 0x1180 : node.children ? 0x416d : 0x8124;
          const size = node.pipe ? 0 : node.children ? 4096 : node.data.length;
          mem.setBigInt64(p + 4, BigInt(Math.ceil(size / 4096) * 8), true);
          mem.setInt32(p + 12, 1, true);
          mem.setBigInt64(p + 28, BigInt(node.id), true);
          mem.setInt32(p + 36, mode, true);
          mem.setInt32(p + 48, node.children ? 2 : 1, true);
          mem.setBigInt64(p + 52, BigInt(size), true);
        }
        return p;
      }
      function dirBatch(fd, count) {
        const file = descriptors.get(fd);
        if (!file?.node.children) return result(empty, file ? 20 : 9);
        if (count < 0) return result(empty, 22);
        const data = new Uint8Array(Math.min(count, 65536)), mem = view(data);
        const children = [...file.node.children.values()];
        let pos = 0;
        while (file.pos < children.length) {
          const entry = children[file.pos];
          const name = encode(entry.name);
          const width = (19 + name.length + 1 + 7) & ~7;
          if (pos + width > data.length) {
            if (!pos) return result(empty, 22);
            break;
          }
          mem.setBigInt64(pos, BigInt(entry.id), true);
          mem.setBigInt64(pos + 8, BigInt(++file.pos), true);
          mem.setUint16(pos + 16, width, true);
          data[pos + 18] = entry.children ? 4 : 8;
          data.set(name, pos + 19);
          pos += width;
        }
        return result(data.subarray(0, pos));
      }
      function read(fd, n) {
        const file = descriptors.get(fd);
        if (!file || fd === 1 || fd === 2) return 9;
        if (file.node.children) return 21;
        if (n < 0) return 22;
        const data = file.node.data.subarray(file.pos, file.pos + n);
        file.pos += data.length;
        return data;
      }
      function write(fd, data) {
        const stream = descriptors.get(fd);
        if (!stream) return -9n;
        if (fd !== 1 && fd !== 2) return -30n;
        if ((written += data.length) > maxOutput) throw Error("Tool exceeded its 64 KiB output limit.");
        stream.node.data.set(data, stream.pos);
        stream.pos += data.length;
        return BigInt(data.length);
      }
      function seek(fd, offset, whence) {
        const f = descriptors.get(fd);
        if (!f) return -9n;
        if (f.node.pipe) return -29n;
        const pos = Number(offset) + [0, f.pos, f.node.data?.length][whence];
        if (pos < 0 || !Number.isSafeInteger(pos)) return -22n;
        f.pos = pos;
        return BigInt(pos);
      }
      function fileMap(fd, offset, size) {
        const f = descriptors.get(fd);
        if (!f?.node.data || f.node.pipe || offset < 0n || offset >= f.node.data.length) return 0;
        const p = map(size);
        if (p) store(p, 0, f.node.data.subarray(Number(offset), Number(offset + size)));
        return p;
      }

      const env = {
        arg_count: () => argv.length,
        arg: i => string(argv[i] || empty),
        clock_monotonic_ns: () => BigInt(Math.trunc(performance.now() * 1e6)),
        sys_envp_count: () => 0,
        sys_envp: () => string(empty),
        sys_parallelism: () => 1,
        sys_sched_yield() {},
        sys_exit(code) { status = code; throw exited; },
        sys_fork: () => -38n,
        sys_wait4() {
          const p = alloc(16);
          memory().setInt32(p, 3, true);
          memory().setInt32(p + 4, 10, true);
          return p;
        },
        sys_openat: open,
        sys_openat2: open,
        sys_close: fd => fd >= 3 && descriptors.delete(fd) ? 0n : -9n,
        sys_lseek: seek,
        sys_statx: (fd, p, flags) => stat(fd, decode(str(p)), flags),
        sys_statx_ptr(fd, p, flags) {
          const data = bytes(p, Math.min(4096, api.memory.buffer.byteLength - p));
          const end = data.indexOf(0);
          if (end < 0) throw Error("Unterminated directory name.");
          return stat(fd, decode(data.subarray(0, end)), flags);
        },
        sys_read_dir: dirBatch,
        sys_read(fd, n) {
          const data = read(fd, n);
          return typeof data === "number" ? result(empty, data) : result(data);
        },
        sys_read_ptr(fd, p, off, n) {
          const data = read(fd, Number(n));
          if (typeof data === "number") return -BigInt(data);
          store(p, off, data);
          return BigInt(data.length);
        },
        sys_write: (fd, p) => write(fd, str(p)),
        sys_write_ptr: (fd, p, off, n) => write(fd, access(p, off, n)),
        sys_mmap_shared: map,
        sys_mmap_private: map,
        sys_mmap_file: fileMap,
        sys_munmap: unmap,
        sys_ptr_is_null: p => p === 0,
        sys_str_ptr: (p, offset) => p + 4 + offset,
        sys_memory_str: mappedString,
        sys_atomic_add: (p, delta) => add(p, 0, delta),
        sys_atomic_add_at: add,
        sys_ptr_read_i64: load64,
        sys_ptr_write_i64: store64,
        sys_ptr_read_byte: (p, off) => access(p, off, 1)[0],
        sys_ptr_write_byte: (p, off, x) => store(p, off, Uint8Array.of(x)),
        sys_ptr_write_str: (p, off, text) => store(p, off, str(text)),
        sys_ptr_write_str_range(p, off, text, start, n) {
          store(p, off, str(text).subarray(start, start + n));
        },
        sys_ptr_count_byte(p, off, n, x) {
          let count = 0;
          for (const byte of access(p, off, n)) if (byte === x) count++;
          return BigInt(count);
        },
        sys_ptr_find_byte(p, off, n, x) {
          const found = access(p, off, n).indexOf(x);
          return found === -1 ? -1n : off + BigInt(found);
        }
      };
      const binary = Uint8Array.from(atob(wasm), c => c.charCodeAt(0));
      const module = new WebAssembly.Module(withPageLimit(binary));
      api = new WebAssembly.Instance(module, {env}).exports;
      try {
        status = api.main();
      } catch (error) {
        if (error !== exited) throw error;
      }
      const output = fd => decode(streams[fd].subarray(0, descriptors.get(fd).pos));
      return {status, stdout: output(1), stderr: output(2)};
    }
    self.onmessage = ({data}) => {
      try {
        self.postMessage(execute(data));
      } catch (error) {
        self.postMessage({error:error.message || String(error)});
      }
    };
  }

  window.hemeRunTool = async (name, args, stdin, signal) => {
    if (!Object.hasOwn(window.HEME.tools, name)) throw Error("Unknown tool.");
    await window.hemeLoad(name);
    const wasm = window.HEME.tools[name];
    if (!wasm) throw Error("The tool module could not load.");
    return window.hemeWorker(toolWorker, {name, args, stdin, wasm, files:window.HEME.files}, signal);
  };
})();
