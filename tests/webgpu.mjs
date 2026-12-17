// The browser entry point accepts a generated module and a GPUDevice.
// With Node, test the calling convention even on hosts without WebGPU.
function assert(ok, detail) {
  if (!ok) throw new Error(detail);
}

async function rejects(task, message) {
  try {
    await task();
  } catch (error) {
    if (error.message.includes(message)) return;
    throw error;
  }
  throw new Error("expected error containing " + message);
}

export async function checkInterface({kernel, run}) {
  assert(kernel.name === "gpu_axpy32", "expected the axpy kernel");
  assert(Object.isFrozen(kernel) && Object.isFrozen(kernel.inputs) &&
    kernel.inputs.every(Object.isFrozen), "immutable kernel contract");
  const device = {limits: {maxStorageBufferBindingSize: 4096,
    maxBufferSize: 4096, maxComputeWorkgroupsPerDimension: 1}};
  const x = new Float32Array([1, 2, 3]);
  const empty = new Float32Array();
  const result = await run(device, 0, empty, empty, 1);
  assert(result instanceof Float32Array && result.length === 0, "empty output");
  await rejects(() => run(device, 1), "arguments");
  await rejects(() => run(device, -1, x, x, 2), "count");
  await rejects(() => run(device, 65, x, x, 2), "limits");
  await rejects(() => run(device, 1, empty, x, 2), "buffer length");
  await rejects(() => run(device, 1, new Int32Array(3), x, 2), "Float32Array");
  await rejects(() => run(device, 3, x, x, 1e100), "finite");
  await rejects(() => run(device, 3, x, new Float32Array([NaN]), 1), "finite");
  for (const key of ["maxComputeWorkgroupSizeX", "maxComputeInvocationsPerWorkgroup",
                     "maxStorageBuffersPerShaderStage", "maxBindingsPerBindGroup"]) {
    await rejects(() => run({limits: {...device.limits, [key]: 1}}, 3, x, x, 2), "limits");
  }
}

// Fault injection for the JavaScript boundary only. Shader math is checked
// separately by checkDevice, which requires a real WebGPU implementation.
async function checkCleanup({run}) {
  globalThis.GPUShaderStage ??= {COMPUTE: 4};
  globalThis.GPUBufferUsage ??= {STORAGE: 128, COPY_SRC: 4, COPY_DST: 8, MAP_READ: 1};
  globalThis.GPUMapMode ??= {READ: 1};
  const scopes = [], live = new Set();
  let attempts = 0, fault = "pipeline", scoped = null;
  const device = {
    limits: {maxStorageBufferBindingSize: 4096, maxBufferSize: 4096,
             maxComputeWorkgroupsPerDimension: 5},
    pushErrorScope(type) { scopes.push(type); },
    async popErrorScope() {
      const type = scopes.pop();
      if (scoped === type) {
        scoped = null;
        return {message: "injected " + type};
      }
      return null;
    },
    createBindGroupLayout() {}, createPipelineLayout() {}, createShaderModule() {},
    async createComputePipelineAsync() {
      attempts++;
      if (fault === "pipeline") throw new Error("injected pipeline");
      return {getBindGroupLayout() {}};
    },
    createBuffer({size}) {
      if (fault === "allocation" && live.size === 2) throw new Error("injected allocation");
      const data = new ArrayBuffer(size);
      const buffer = {
        getMappedRange: () => data,
        unmap() {},
        async mapAsync() {
          if (fault === "map") throw new Error("injected map");
          if (fault === "flags") new Uint32Array(data, size - 4)[0] = 5;
        },
        destroy() { assert(live.delete(buffer), "double destroy"); }
      };
      live.add(buffer);
      return buffer;
    },
    createBindGroup() {},
    createCommandEncoder() {
      return {
        beginComputePass: () => ({
          setPipeline() {}, setBindGroup() {}, dispatchWorkgroups() {}, end() {}
        }),
        copyBufferToBuffer() {}, finish() {}
      };
    },
    queue: {submit() { scoped = fault; }}
  };
  const x = Float32Array.of(1, 2, 3);
  const dispatch = () => run(device, 3, x, x, 2);
  for (fault of ["pipeline", "allocation", "out-of-memory", "validation", "internal", "map", "flags"]) {
    const error = fault === "flags" ? "index out of bounds, loop budget exhausted" : "injected " + fault;
    await rejects(dispatch, error);
    assert(scopes.length === 0 && live.size === 0, "leak after " + fault);
  }
  fault = "";
  await Promise.all([dispatch(), dispatch()]);
  assert(attempts === 2 && scopes.length === 0 && live.size === 0, "retry and reuse pipeline");
}

export async function checkDevice({kernel, run}, device) {
  const data = n => Float32Array.from({length: n}, (_, i) => i % 17 - 5);
  if (kernel.name === "gpu_matmul32") {
    // Integer-valued inputs keep these sums exact in binary32.
    for (const [m,k,n] of [[2,3,2], [1,1,1], [19,23,29], [64,64,64], [85,3,17]]) {
      const a = data(m*k), b = data(k*n);
      const result = await run(device, m*n, a, b, k, n);
      assert(result.length === m*n, "matrix shape");
      for (let r = 0; r < m; r++) for (let c = 0; c < n; c++) {
        let expected = 0;
        for (let i = 0; i < k; i++) expected += a[r*k+i] * b[i*n+c];
        assert(result[r*n+c] === expected, "matrix value");
      }
    }
    await rejects(() => run(device, 1, data(1), data(1), 0, 0), "integer division by zero");
    await rejects(() => run(device, 1, data(65537), data(65537), 65537, 1), "loop budget");
    return;
  }
  if (kernel.name === "gpu_transpose32") {
    for (const [m,n] of [[1,1], [29,17], [65,33]]) {
      const a = data(m*n);
      const result = await run(device, m*n, a, m, n);
      assert(result.length === m*n && result.every((v, i) =>
        v === a[(i % m)*n + Math.floor(i/m)]), "transpose");
    }
    return;
  }
  if (kernel.name === "transform") {
    const a = Int32Array.from({length: 1027}, (_, i) => Math.imul(i, 735828717));
    for (const shift of [0, 1, 17, 31, 32, 33, -1]) {
      const result = await run(device, a.length, a, shift);
      assert(result.length === a.length && result.every((v, i) => {
        const x = a[i];
        return v === (x < 0 ? (x >>> shift) | 0 : (Math.imul(x, 31) + i) ^ a.length);
      }), "integer transform");
    }
    return;
  }
  assert(kernel.name === "gpu_axpy32", "unknown test kernel");
  const sources = [1, 63, 64, 65, 257].map(n => {
    const x = Float32Array.from({length: n + 2}, (_, i) => i - 1).subarray(1, n + 1);
    const y = Float32Array.from({length: n}, (_, i) => 2 * i + 1);
    const result = run(device, n, x, y, -1.5);
    x.fill(0);
    return result.then(a => {
      assert(a.length === n && a.every((v, i) => v === 0.5 * i + 1), "wrong values");
    });
  });
  await Promise.all(sources);
  const x = new Float32Array([1, 2, 3]);
  await rejects(() => run(device, 4, x, x, 1), "index out of bounds");
}

if (globalThis.Deno && import.meta.main) {
  if (!Deno.args.length) throw new Error("pass at least one generated module");
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw new Error("WebGPU adapter required for the device check");
  const device = await adapter.requestDevice();
  try {
    for (const path of Deno.args) {
      const url = new URL("file:///");
      url.pathname = Deno.realPathSync(path);
      const mod = await import(url.href);
      if (mod.kernel.name === "gpu_axpy32") await checkInterface(mod);
      await checkDevice(mod, device);
    }
    console.log("WebGPU checks passed");
  } finally {
    device.destroy();
  }
} else if (globalThis.process?.versions?.node) {
  const {pathToFileURL} = await import("node:url");
  if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
    const mod = await import(pathToFileURL(process.argv[2]));
    await checkInterface(mod);
    await checkCleanup(mod);
    console.log("WebGPU interface checks passed");
  }
}
