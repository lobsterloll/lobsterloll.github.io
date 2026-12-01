function gpuWorkerMain() {
const WORKGROUP_SIZE = 64;

async function createGpuDevice({ f16 = false } = {}) {
  if (!('gpu' in navigator)) return null;
  try {
    const adapter = await navigator.gpu.requestAdapter();
    if (!adapter) return null;

    const supportsF16 = f16 && adapter.features.has('shader-f16');
    const device = await adapter.requestDevice({
      requiredFeatures: supportsF16 ? ['shader-f16'] : [],
    });

    const adapterInfo = adapter.info ?? {};
    const name =
      adapterInfo.description ||
      [adapterInfo.vendor, adapterInfo.architecture].filter(Boolean).join(' ') ||
      'WebGPU Adapter';

    return { device, supportsF16, name };
  } catch {
    return null;
  }
}

function toHalfBits(float32Values, length = float32Values.length + (float32Values.length % 2)) {
  const bits = new Uint16Array(length);
  const u32 = new Uint32Array(new Float32Array(float32Values).buffer);
  for (let i = 0; i < u32.length; i++) {
    const x = u32[i];
    const sign = (x >>> 16) & 0x8000;
    const exp = ((x >>> 23) & 0xff) - 112;
    if (exp <= 0) bits[i] = sign;
    else if (exp >= 31) bits[i] = sign | 0x7c00;
    else bits[i] = sign | (exp << 10) | ((x >>> 13) & 0x3ff);
  }
  return bits;
}

function toGpuArray(float32Values, supportsF16) {
  if (!supportsF16) return float32Values;
  const length = float32Values.length + (float32Values.length % 2);
  if (typeof Float16Array === 'function') {
    const half = new Float16Array(length);
    half.set(float32Values);
    return half;
  }
  return toHalfBits(float32Values, length);
}

function computeOnCpu(input) {
  const output = new Float32Array(input.length);
  for (let i = 0; i < input.length; i++) {
    let x = input[i];
    let v = 0;
    for (let n = 0; n < 120; n++) {
      v += (-4 * x - 0.5 * v) * 0.01;
      x += v * 0.01;
    }
    output[i] = x;
  }
  return output;
}

async function runGpuComputeBenchmark() {
  const count = 262_144; // 256K elements
  const innerLoops = 200;
  const bytes = count * 4;
  const input = new Float32Array(count);
  for (let i = 0; i < count; i++) {
    input[i] = ((i % 251) - 125) * 0.01;
  }

  const gpu = await createGpuDevice({ f16: false });
  if (gpu) {
    const { device, name } = gpu;
    let fallbackActive = false;
    const triggerFallback = () => {
      if (fallbackActive) return;
      fallbackActive = true;
      try {
        device.destroy();
      } catch {
        // Ignore destroy errors on lost device
      }
    };

    device.addEventListener('uncapturederror', triggerFallback);
    device.lost.then((info) => {
      if (info.reason !== 'destroyed') triggerFallback();
    });

    try {
      const maxBytes = Math.min(device.limits.maxBufferSize, device.limits.maxStorageBufferBindingSize);
      if (bytes > maxBytes) {
        triggerFallback();
      } else {
        const module = device.createShaderModule({
          code: `
            struct Params { count: u32, loops: u32, _pad0: u32, _pad1: u32 };
            @group(0) @binding(0) var<uniform> params: Params;
            @group(0) @binding(1) var<storage, read> inputData: array<f32>;
            @group(0) @binding(2) var<storage, read_write> outputData: array<f32>;

            @compute @workgroup_size(${WORKGROUP_SIZE})
            fn main(@builtin(global_invocation_id) id: vec3u, @builtin(num_workgroups) groups: vec3u) {
              let i = id.x + id.y * groups.x * ${WORKGROUP_SIZE}u;
              if (i >= params.count) { return; }
              var x = inputData[i];
              var v = 0.0;
              for (var n = 0u; n < params.loops; n++) {
                v += (-4.0 * x - 0.5 * v) * 0.01;
                x += v * 0.01;
              }
              outputData[i] = x;
            }
          `,
        });

        const pipeline = await device.createComputePipelineAsync({
          layout: 'auto',
          compute: { module, entryPoint: 'main' },
        });

        device.pushErrorScope('out-of-memory');
        device.pushErrorScope('validation');
        const paramsBuffer = device.createBuffer({
          size: 16,
          usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
        });
        const inputBuffer = device.createBuffer({
          size: bytes,
          usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST,
        });
        const outputBuffer = device.createBuffer({
          size: bytes,
          usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC,
        });
        const stagingBuffer = device.createBuffer({
          size: 16,
          usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST,
        });
        const valErr = await device.popErrorScope();
        const oomErr = await device.popErrorScope();
        if (valErr || oomErr) throw new Error('GPU buffer allocation failed');

        device.queue.writeBuffer(paramsBuffer, 0, new Uint32Array([count, innerLoops, 0, 0]));
        device.queue.writeBuffer(inputBuffer, 0, input);

        const bindGroup = device.createBindGroup({
          layout: pipeline.getBindGroupLayout(0),
          entries: [
            { binding: 0, resource: { buffer: paramsBuffer } },
            { binding: 1, resource: { buffer: inputBuffer } },
            { binding: 2, resource: { buffer: outputBuffer } },
          ],
        });

        const totalGroups = Math.ceil(count / WORKGROUP_SIZE);
        const groupsX = Math.min(totalGroups, device.limits.maxComputeWorkgroupsPerDimension);
        const groupsY = Math.ceil(totalGroups / groupsX);

        const dispatchOnce = async () => {
          device.pushErrorScope('validation');
          const encoder = device.createCommandEncoder();
          const pass = encoder.beginComputePass();
          pass.setPipeline(pipeline);
          pass.setBindGroup(0, bindGroup);
          pass.dispatchWorkgroups(groupsX, groupsY);
          pass.end();
          encoder.copyBufferToBuffer(outputBuffer, 0, stagingBuffer, 0, 16);
          device.queue.submit([encoder.finish()]);
          if (await device.popErrorScope()) throw new Error('GPU dispatch validation failed');
          await stagingBuffer.mapAsync(GPUMapMode.READ);
          stagingBuffer.unmap();
        };

        // Warmup pass
        await dispatchOnce();

        const passes = 12;
        const start = performance.now();
        for (let p = 0; p < passes; p++) {
          if (fallbackActive) throw new Error('GPU device lost');
          await dispatchOnce();
        }
        const elapsedMs = performance.now() - start;
        device.destroy();

        // Each element performs ~6 FLOPs per inner loop iteration
        const totalFlops = count * innerLoops * 6 * passes;
        const gflops = totalFlops / (elapsedMs * 1e6);

        return {
          backend: 'WebGPU',
          adapterName: name,
          precision: 'f32',
          gflops,
          elapsedMs,
        };
      }
    } catch {
      triggerFallback();
    }
  }

  // CPU fallback when WebGPU is unavailable or fails
  const smallInput = input.subarray(0, 32_768);
  const start = performance.now();
  const out = computeOnCpu(smallInput);
  const elapsedMs = performance.now() - start;
  const totalFlops = smallInput.length * 120 * 6;
  const gflops = totalFlops / (elapsedMs * 1e6);

  return {
    backend: 'CPU Fallback',
    adapterName: 'No WebGPU',
    precision: 'f32',
    gflops,
    elapsedMs,
    checksum: out[0],
  };
}

function denseLayerOnCpu(weights, inputVec, biasVec, inputSize, outputSize) {
  const out = new Float32Array(outputSize);
  for (let row = 0; row < outputSize; row++) {
    let sum = biasVec[row];
    const rowOffset = row * inputSize;
    for (let col = 0; col < inputSize; col++) {
      sum += weights[rowOffset + col] * inputVec[col];
    }
    out[row] = Math.max(0, sum);
  }
  return out;
}

async function tryWebNnNpu(inputSize, outputSize, weights, inputVec, biasVec) {
  if (!('ml' in navigator) || typeof navigator.ml?.createContext !== 'function') {
    return null;
  }

  try {
    const context = await navigator.ml.createContext({ deviceType: 'npu' });
    const builder = new MLGraphBuilder(context);

    const x = builder.input('x', { dataType: 'float32', dimensions: [1, inputSize] });
    const w = builder.constant({ dataType: 'float32', dimensions: [inputSize, outputSize] }, weights);
    const b = builder.constant({ dataType: 'float32', dimensions: [1, outputSize] }, biasVec);
    const mm = builder.matmul(x, w);
    const add = builder.add(mm, b);
    const out = builder.relu(add);

    const graph = await builder.build({ out });
    const inputTensor = await context.createTensor({
      dataType: 'float32',
      dimensions: [1, inputSize],
      writable: true,
    });
    const outputTensor = await context.createTensor({
      dataType: 'float32',
      dimensions: [1, outputSize],
      readable: true,
    });

    context.writeTensor(inputTensor, inputVec);
    // Warmup
    context.dispatch(graph, { x: inputTensor }, { out: outputTensor });
    await context.readTensor(outputTensor);

    const passes = 20;
    const start = performance.now();
    for (let i = 0; i < passes; i++) {
      context.dispatch(graph, { x: inputTensor }, { out: outputTensor });
    }
    await context.readTensor(outputTensor);
    const elapsedMs = performance.now() - start;

    return {
      path: 'WebNN (NPU)',
      elapsedMs,
      passes,
    };
  } catch {
    return null;
  }
}

async function runNpuInferenceBenchmark() {
  const inputSize = 512;
  const outputSize = 512;

  const weights = new Float32Array(inputSize * outputSize);
  const inputVec = new Float32Array(inputSize);
  const biasVec = new Float32Array(outputSize);

  for (let i = 0; i < weights.length; i++) {
    weights[i] = ((i % 31) - 15) * 0.01;
  }
  for (let i = 0; i < inputSize; i++) {
    inputVec[i] = ((i % 19) - 9) * 0.05;
  }
  for (let i = 0; i < outputSize; i++) {
    biasVec[i] = 0.01;
  }

  // 2 * inputSize * outputSize MAC/FLOPs per dense layer pass
  const flopsPerPass = 2 * inputSize * outputSize;

  const npuResult = await tryWebNnNpu(inputSize, outputSize, weights, inputVec, biasVec);
  if (npuResult) {
    const latencyMs = npuResult.elapsedMs / npuResult.passes;
    const gops = (flopsPerPass * npuResult.passes) / (npuResult.elapsedMs * 1e6);
    return {
      path: npuResult.path,
      gops,
      latencyMs,
    };
  }

  // Fallback 1: WebGPU dense layer inference (using f16 storage when supported)
  const gpu = await createGpuDevice({ f16: true });
  if (gpu) {
    const { device, supportsF16 } = gpu;
    try {
      const wData = toGpuArray(weights, supportsF16);
      const xData = toGpuArray(inputVec, supportsF16);
      const bData = toGpuArray(biasVec, supportsF16);
      const header = supportsF16 ? 'enable f16;\nalias wtype = f16;' : 'alias wtype = f32;';

      const module = device.createShaderModule({
        code: `
          ${header}
          struct Dims { inputSize: u32, outputSize: u32, _pad0: u32, _pad1: u32 };
          @group(0) @binding(0) var<uniform> dims: Dims;
          @group(0) @binding(1) var<storage, read> weights: array<wtype>;
          @group(0) @binding(2) var<storage, read> inputVec: array<wtype>;
          @group(0) @binding(3) var<storage, read> biasVec: array<wtype>;
          @group(0) @binding(4) var<storage, read_write> outputVec: array<f32>;

          @compute @workgroup_size(64)
          fn main(@builtin(global_invocation_id) id: vec3u) {
            let row = id.x;
            if (row >= dims.outputSize) { return; }
            var sum = f32(biasVec[row]);
            let rowOffset = row * dims.inputSize;
            for (var col = 0u; col < dims.inputSize; col++) {
              sum += f32(weights[rowOffset + col]) * f32(inputVec[col]);
            }
            outputVec[row] = max(0.0, sum);
          }
        `,
      });

      const pipeline = await device.createComputePipelineAsync({
        layout: 'auto',
        compute: { module, entryPoint: 'main' },
      });

      device.pushErrorScope('out-of-memory');
      device.pushErrorScope('validation');
      const dimsBuffer = device.createBuffer({
        size: 16,
        usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
      });
      const weightsBuffer = device.createBuffer({
        size: wData.byteLength,
        usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST,
      });
      const inputBuffer = device.createBuffer({
        size: xData.byteLength,
        usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST,
      });
      const biasBuffer = device.createBuffer({
        size: bData.byteLength,
        usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST,
      });
      const outputBuffer = device.createBuffer({
        size: outputSize * 4,
        usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC,
      });
      const stagingBuffer = device.createBuffer({
        size: outputSize * 4,
        usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST,
      });
      const valErr = await device.popErrorScope();
      const oomErr = await device.popErrorScope();
      if (valErr || oomErr) throw new Error('Inference buffer allocation failed');

      device.queue.writeBuffer(dimsBuffer, 0, new Uint32Array([inputSize, outputSize, 0, 0]));
      device.queue.writeBuffer(weightsBuffer, 0, wData);
      device.queue.writeBuffer(inputBuffer, 0, xData);
      device.queue.writeBuffer(biasBuffer, 0, bData);

      const bindGroup = device.createBindGroup({
        layout: pipeline.getBindGroupLayout(0),
        entries: [
          { binding: 0, resource: { buffer: dimsBuffer } },
          { binding: 1, resource: { buffer: weightsBuffer } },
          { binding: 2, resource: { buffer: inputBuffer } },
          { binding: 3, resource: { buffer: biasBuffer } },
          { binding: 4, resource: { buffer: outputBuffer } },
        ],
      });

      const workgroups = Math.ceil(outputSize / 64);
      const submitPasses = async (count) => {
        device.pushErrorScope('validation');
        const encoder = device.createCommandEncoder();
        for (let i = 0; i < count; i++) {
          const pass = encoder.beginComputePass();
          pass.setPipeline(pipeline);
          pass.setBindGroup(0, bindGroup);
          pass.dispatchWorkgroups(workgroups);
          pass.end();
        }
        encoder.copyBufferToBuffer(outputBuffer, 0, stagingBuffer, 0, outputSize * 4);
        device.queue.submit([encoder.finish()]);
        if (await device.popErrorScope()) throw new Error('Inference validation failed');
        await stagingBuffer.mapAsync(GPUMapMode.READ);
        stagingBuffer.unmap();
      };

      await submitPasses(1);

      const passes = 60;
      const start = performance.now();
      await submitPasses(passes);
      const elapsedMs = performance.now() - start;
      device.destroy();

      const latencyMs = elapsedMs / passes;
      const gops = (flopsPerPass * passes) / (elapsedMs * 1e6);
      return {
        path: supportsF16 ? 'WebGPU (f16)' : 'WebGPU (f32)',
        gops,
        latencyMs,
      };
    } catch {
      try {
        device.destroy();
      } catch {
        // Ignore
      }
    }
  }

  // Fallback 2: CPU dense layer inference
  const passes = 15;
  const start = performance.now();
  let out;
  for (let i = 0; i < passes; i++) {
    out = denseLayerOnCpu(weights, inputVec, biasVec, inputSize, outputSize);
  }
  const elapsedMs = performance.now() - start;
  const latencyMs = elapsedMs / passes;
  const gops = (flopsPerPass * passes) / (elapsedMs * 1e6);

  return {
    path: 'CPU Fallback',
    gops,
    latencyMs,
    checksum: out[0],
  };
}

self.addEventListener('message', async ({ data }) => {
  try {
    if (data.type === 'gpu-compute') {
      const result = await runGpuComputeBenchmark();
      self.postMessage({ type: 'gpu-compute-done', result });
    } else if (data.type === 'npu-inference') {
      const result = await runNpuInferenceBenchmark();
      self.postMessage({ type: 'npu-inference-done', result });
    }
  } catch (err) {
    self.postMessage({ type: 'error', message: err.message });
  }
});
}

if (typeof window === 'undefined') {
  gpuWorkerMain();
}
