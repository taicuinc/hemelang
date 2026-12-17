// Runtime for the generated WebGPU module. The host supplies the GPUDevice.
for (const input of kernel.inputs) Object.freeze(input);
Object.freeze(kernel.inputs);
Object.freeze(kernel);
const storageType = scalar => scalar === "i32" ? Int32Array : Float32Array;
const Output = storageType(kernel.output);

function prepare(device, count, args) {
  if (!Number.isSafeInteger(count) || count < 0 || count > 0x7fffffff)
    throw new RangeError("invalid element count");
  if (args.length !== kernel.inputs.length)
    throw new TypeError("expected " + kernel.inputs.length + " arguments after count");
  const limits = device.limits;
  const maxBytes = Math.min(limits.maxStorageBufferBindingSize, limits.maxBufferSize);
  const bindings = 2 + kernel.inputs.length;
  if (count && (count * 4 > maxBytes || count * 4 + 4 > limits.maxBufferSize ||
      bindings > limits.maxStorageBuffersPerShaderStage || bindings > limits.maxBindingsPerBindGroup ||
      kernel.workgroup_size > limits.maxComputeWorkgroupSizeX ||
      kernel.workgroup_size > limits.maxComputeInvocationsPerWorkgroup ||
      Math.ceil(count / kernel.workgroup_size) > limits.maxComputeWorkgroupsPerDimension))
    throw new RangeError("dispatch exceeds device limits");
  return kernel.inputs.map(({name, scalar, array}, i) => {
    const Type = storageType(scalar);
    const value = args[i];
    if (array) {
      if (!(value instanceof Type)) throw new TypeError(name + " needs " + Type.name);
      if (value.byteLength > maxBytes || value.length > 0x7fffffff || (count && !value.length))
        throw new RangeError(name + " has an invalid buffer length");
      // Validate exactly the snapshot that will be uploaded. The caller
      // can reuse or resize its own buffer during asynchronous compilation.
      const copy = new Type(value);
      if (scalar === "f32" && !copy.every(Number.isFinite))
        throw new RangeError(name + " needs finite f32 elements");
      return copy;
    }
    if (typeof value !== "number" || (scalar === "i32" ? (value | 0) !== value :
        !Number.isFinite(Math.fround(value))))
      throw new RangeError(name + " needs a finite " + scalar);
    return new Type([value]);
  });
}

const pipelines = new WeakMap();

// Scope pushes and pops must stay synchronous. Awaiting in the middle
// would allow overlapping submissions to capture one another's errors.
async function checked(device, record) {
  let depth = 0, operation;
  const scopes = [];
  try {
    for (const type of ["validation", "out-of-memory", "internal"]) {
      device.pushErrorScope(type);
      depth++;
    }
    operation = record();
  } catch (error) {
    operation = Promise.reject(error);
  } finally {
    while (depth-- > 0) scopes.push(device.popErrorScope());
  }
  const [value, ...errors] = await Promise.all([operation, ...scopes]);
  const failure = errors.find(Boolean);
  if (failure) throw new Error(failure.message || "WebGPU operation failed");
  return value;
}

function compile(device) {
  const entries = [0, 1, ...kernel.inputs.map(x => x.binding)].map(binding => ({
    binding, visibility: GPUShaderStage.COMPUTE,
    buffer: {type: binding < 2 ? "storage" : "read-only-storage"}
  }));
  // An explicit layout keeps unused inputs in the public calling convention.
  const group = device.createBindGroupLayout({entries});
  const layout = device.createPipelineLayout({bindGroupLayouts: [group]});
  const module = device.createShaderModule({code: kernel.wgsl, label: kernel.name});
  return device.createComputePipelineAsync({
    layout, compute: {module, entryPoint: kernel.entry}
  });
}

export async function run(device, count, ...args) {
  const inputs = prepare(device, count, args);
  if (count === 0) return new Output(0);
  if (!pipelines.has(device)) {
    const ready = checked(device, () => compile(device)).catch(error => {
      pipelines.delete(device);
      throw error;
    });
    pipelines.set(device, ready);
  }
  const pipeline = await pipelines.get(device);
  const resources = [];
  function buffer(size, usage, data) {
    const obj = device.createBuffer({size, usage, mappedAtCreation: !!data});
    resources.push(obj);
    if (data) {
      new Uint8Array(obj.getMappedRange()).set(
        new Uint8Array(data.buffer, data.byteOffset, data.byteLength)
      );
      obj.unmap();
    }
    return obj;
  }
  const bytes = count * 4;
  const {STORAGE, COPY_SRC, COPY_DST, MAP_READ} = GPUBufferUsage;
  try {
    const read = await checked(device, () => {
      const out = buffer(bytes, STORAGE | COPY_SRC);
      const flags = buffer(4, STORAGE | COPY_SRC, new Uint32Array(1));
      const read = buffer(bytes + 4, MAP_READ | COPY_DST);
      const buffers = [out, flags, ...inputs.map(x => buffer(x.byteLength, STORAGE, x))];
      const group = device.createBindGroup({
        layout: pipeline.getBindGroupLayout(0),
        entries: buffers.map((buffer, binding) => ({binding, resource: {buffer}}))
      });
      const encoder = device.createCommandEncoder();
      const pass = encoder.beginComputePass();
      pass.setPipeline(pipeline);
      pass.setBindGroup(0, group);
      pass.dispatchWorkgroups(Math.ceil(count / kernel.workgroup_size));
      pass.end();
      encoder.copyBufferToBuffer(out, 0, read, 0, bytes);
      encoder.copyBufferToBuffer(flags, 0, read, bytes, 4);
      device.queue.submit([encoder.finish()]);
      return read;
    });
    await read.mapAsync(GPUMapMode.READ);
    const result = read.getMappedRange();
    const bits = new Uint32Array(result, bytes, 1)[0];
    if (bits) {
      const causes = ["index out of bounds", "integer division by zero",
                      "loop budget exhausted", "invalid float operation"];
      throw new Error(kernel.name + " failed (" + causes.filter((_, i) =>
        bits & (1 << i)).join(", ") + ")");
    }
    const values = new Output(result, 0, count);
    if (kernel.output === "f32" && !values.every(Number.isFinite))
      throw new Error(kernel.name + " returned a non-finite result");
    return values.slice();
  } finally {
    for (const obj of resources) obj.destroy();
  }
}
