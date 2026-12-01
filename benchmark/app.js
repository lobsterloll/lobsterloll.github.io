const els = {
  runAllBtn: document.getElementById('run-all-btn'),
  runCpuBtn: document.getElementById('run-cpu-btn'),
  runGpuBtn: document.getElementById('run-gpu-btn'),
  runNpuBtn: document.getElementById('run-npu-btn'),
  statusText: document.getElementById('status-text'),
  statusPercent: document.getElementById('status-percent'),
  progressBar: document.getElementById('progress-bar'),
  overallScore: document.getElementById('overall-score'),
  overallTier: document.getElementById('overall-tier'),
  specCores: document.getElementById('spec-cores'),
  specMemory: document.getElementById('spec-memory'),
  specGpu: document.getElementById('spec-gpu'),
  specNpu: document.getElementById('spec-npu'),
  cpuScore: document.getElementById('cpu-score'),
  cpuSingle: document.getElementById('cpu-single'),
  cpuMulti: document.getElementById('cpu-multi'),
  cpuScaling: document.getElementById('cpu-scaling'),
  cpuStatus: document.getElementById('cpu-status'),
  gpuScore: document.getElementById('gpu-score'),
  gpuCompute: document.getElementById('gpu-compute'),
  gpuRender: document.getElementById('gpu-render'),
  gpuPrecision: document.getElementById('gpu-precision'),
  gpuStatus: document.getElementById('gpu-status'),
  gpuCanvas: document.getElementById('gpu-canvas'),
  npuScore: document.getElementById('npu-score'),
  npuPath: document.getElementById('npu-path'),
  npuThroughput: document.getElementById('npu-throughput'),
  npuLatency: document.getElementById('npu-latency'),
  npuStatus: document.getElementById('npu-status'),
};

const scores = { cpu: null, gpu: null, npu: null };
let isRunning = false;

function setProgress(percent, message) {
  const clamped = Math.max(0, Math.min(100, Math.round(percent)));
  els.progressBar.value = clamped;
  els.statusPercent.textContent = `${clamped}%`;
  els.statusText.textContent = message;
}

function setButtonsDisabled(disabled) {
  els.runAllBtn.disabled = disabled;
  els.runCpuBtn.disabled = disabled;
  els.runGpuBtn.disabled = disabled;
  els.runNpuBtn.disabled = disabled;
}

function formatScore(value) {
  return Math.round(value).toLocaleString();
}

function updateOverallScore() {
  const { cpu, gpu, npu } = scores;
  if (cpu === null || gpu === null || npu === null) return;

  const composite = Math.round(cpu * 0.45 + gpu * 0.4 + npu * 0.15);
  els.overallScore.textContent = formatScore(composite);

  let tier = 'Entry-Level';
  if (composite >= 8000) tier = 'Workstation / Enthusiast';
  else if (composite >= 4500) tier = 'High Performance';
  else if (composite >= 2000) tier = 'Mainstream Laptop / PC';

  els.overallTier.textContent = `Tier: ${tier} (45% CPU · 40% GPU · 15% AI/NPU)`;
}

async function detectCapabilities() {
  const cores = navigator.hardwareConcurrency || 4;
  els.specCores.textContent = `${cores} threads`;
  els.specMemory.textContent = navigator.deviceMemory ? `${navigator.deviceMemory} GB (capped)` : 'Not exposed';

  let gpuLabel = 'WebGL2 Only';
  if ('gpu' in navigator) {
    try {
      const adapter = await navigator.gpu.requestAdapter();
      if (adapter) {
        const info = adapter.info ?? {};
        gpuLabel =
          info.description ||
          [info.vendor, info.architecture].filter(Boolean).join(' ') ||
          'WebGPU Ready';
      } else {
        gpuLabel = 'WebGPU (No Adapter)';
      }
    } catch {
      gpuLabel = 'WebGPU Unavailable';
    }
  } else {
    const gl = els.gpuCanvas.getContext('webgl2');
    if (gl) {
      const dbg = gl.getExtension('WEBGL_debug_renderer_info');
      gpuLabel = dbg ? gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) : 'WebGL2 Ready';
    } else {
      gpuLabel = '2D Canvas Fallback';
    }
  }
  els.specGpu.textContent = gpuLabel;

  let npuLabel = 'Unavailable (WebGPU/CPU fallback)';
  if ('ml' in navigator && typeof navigator.ml?.createContext === 'function') {
    try {
      await navigator.ml.createContext({ deviceType: 'npu' });
      npuLabel = 'WebNN NPU Ready';
    } catch {
      npuLabel = 'WebNN present (no NPU device)';
    }
  }
  els.specNpu.textContent = npuLabel;
}

function createAppWorker(workerFn, scriptPath) {
  if (location.protocol !== 'file:') {
    return { worker: new Worker(scriptPath), cleanup: () => {} };
  }
  const blob = new Blob([`(${workerFn.toString()})();`], { type: 'text/javascript' });
  const blobUrl = URL.createObjectURL(blob);
  return {
    worker: new Worker(blobUrl),
    cleanup: () => URL.revokeObjectURL(blobUrl),
  };
}

function runCpuWorker(durationMs) {
  return new Promise((resolve, reject) => {
    const { worker, cleanup } = createAppWorker(cpuWorkerMain, './workers/cpu-worker.js');
    worker.addEventListener('message', ({ data }) => {
      if (data.type === 'done') {
        worker.terminate();
        cleanup();
        resolve(data);
      }
    });
    worker.addEventListener('error', (err) => {
      worker.terminate();
      cleanup();
      reject(new Error(err.message || 'CPU worker error'));
    });
    worker.postMessage({ type: 'run', durationMs });
  });
}

async function benchmarkCpu(progressStart, progressSpan) {
  const threads = Math.max(1, navigator.hardwareConcurrency || 4);
  els.cpuStatus.textContent = 'Running single-core…';
  setProgress(progressStart, 'Running CPU single-core benchmark…');

  const single = await runCpuWorker(1100);
  const singleScore = single.opsPerSec * 1.2;
  els.cpuSingle.textContent = formatScore(singleScore);

  els.cpuStatus.textContent = `Running multi-core (${threads} threads)…`;
  setProgress(progressStart + progressSpan * 0.5, `Running CPU multi-core (${threads} threads)…`);

  const multiResults = await Promise.all(
    Array.from({ length: threads }, () => runCpuWorker(1100))
  );
  const totalOpsPerSec = multiResults.reduce((sum, r) => sum + r.opsPerSec, 0);
  const multiScore = totalOpsPerSec * 1.2;
  const scaling = totalOpsPerSec / Math.max(single.opsPerSec, 0.0001);
  const cpuComposite = Math.round(singleScore * 0.35 + multiScore * 0.65);

  els.cpuMulti.textContent = formatScore(multiScore);
  els.cpuScaling.textContent = `${scaling.toFixed(2)}×`;
  els.cpuScore.textContent = formatScore(cpuComposite);
  els.cpuStatus.textContent = 'Completed';
  scores.cpu = cpuComposite;
}

function runGpuWorkerTask(type) {
  return new Promise((resolve, reject) => {
    const { worker, cleanup } = createAppWorker(gpuWorkerMain, './workers/gpu-worker.js');
    worker.addEventListener('message', ({ data }) => {
      if (data.type === 'error') {
        worker.terminate();
        cleanup();
        reject(new Error(data.message));
      } else if (data.type === `${type}-done`) {
        worker.terminate();
        cleanup();
        resolve(data.result);
      }
    });
    worker.addEventListener('error', (err) => {
      worker.terminate();
      cleanup();
      reject(new Error(err.message || 'GPU worker error'));
    });
    worker.postMessage({ type });
  });
}

async function runWebGlRenderBenchmark(durationMs = 1200) {
  const canvas = els.gpuCanvas;
  const gl = canvas.getContext('webgl2', { antialias: false, powerPreference: 'high-performance' });
  if (!gl) {
    return { fps: 0, label: 'No WebGL2' };
  }

  const vsSource = `#version 300 es
    in vec2 aPos;
    out vec2 vUv;
    void main() {
      vUv = aPos * 0.5 + 0.5;
      gl_Position = vec4(aPos, 0.0, 1.0);
    }
  `;

  // Heavy procedural fragment shader to stress GPU ALU & shading throughput.
  const fsSource = `#version 300 es
    precision highp float;
    in vec2 vUv;
    uniform float uTime;
    out vec4 outColor;
    void main() {
      vec2 z = (vUv - 0.5) * 2.4;
      vec2 c = vec2(sin(uTime * 0.7) * 0.4, cos(uTime * 0.5) * 0.4);
      float iter = 0.0;
      for (int i = 0; i < 64; i++) {
        z = vec2(z.x * z.x - z.y * z.y, 2.0 * z.x * z.y) + c;
        if (dot(z, z) > 4.0) break;
        iter += 1.0;
      }
      float t = iter / 64.0;
      outColor = vec4(0.15 + 0.85 * t, 0.35 * t, 0.85 - 0.6 * t, 1.0);
    }
  `;

  const compile = (type, src) => {
    const shader = gl.createShader(type);
    gl.shaderSource(shader, src);
    gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
      throw new Error(gl.getShaderInfoLog(shader));
    }
    return shader;
  };

  const vs = compile(gl.VERTEX_SHADER, vsSource);
  const fs = compile(gl.FRAGMENT_SHADER, fsSource);
  const program = gl.createProgram();
  gl.attachShader(program, vs);
  gl.attachShader(program, fs);
  gl.linkProgram(program);
  gl.useProgram(program);

  const quad = new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]);
  const buf = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, buf);
  gl.bufferData(gl.ARRAY_BUFFER, quad, gl.STATIC_DRAW);

  const posLoc = gl.getAttribLocation(program, 'aPos');
  gl.enableVertexAttribArray(posLoc);
  gl.vertexAttribPointer(posLoc, 2, gl.FLOAT, false, 0, 0);

  const timeLoc = gl.getUniformLocation(program, 'uTime');
  gl.viewport(0, 0, canvas.width, canvas.height);

  let frames = 0;
  const start = performance.now();

  await new Promise((resolve) => {
    function frame(now) {
      const elapsed = now - start;
      gl.uniform1f(timeLoc, elapsed * 0.001);
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      frames++;
      if (elapsed < durationMs) {
        requestAnimationFrame(frame);
      } else {
        resolve();
      }
    }
    requestAnimationFrame(frame);
  });

  const actualMs = performance.now() - start;
  const fps = (frames / actualMs) * 1000;
  return { fps, label: `${fps.toFixed(1)} FPS` };
}

async function benchmarkGpu(progressStart, progressSpan) {
  els.gpuStatus.textContent = 'Running WebGPU compute…';
  setProgress(progressStart, 'Running GPU compute benchmark…');

  const compute = await runGpuWorkerTask('gpu-compute');
  els.gpuCompute.textContent = `${compute.gflops.toFixed(2)} GFLOPS (${compute.backend})`;
  els.gpuPrecision.textContent = compute.precision;

  els.gpuStatus.textContent = 'Running WebGL2 render…';
  setProgress(progressStart + progressSpan * 0.5, 'Running GPU WebGL2 render pass…');

  const render = await runWebGlRenderBenchmark(1100);
  els.gpuRender.textContent = render.label;

  const computeScore = compute.gflops * 50;
  const renderScore = render.fps * 40;
  const gpuComposite = Math.round(computeScore * 0.7 + renderScore * 0.3);

  els.gpuScore.textContent = formatScore(gpuComposite);
  els.gpuStatus.textContent = 'Completed';
  scores.gpu = gpuComposite;
}

async function benchmarkNpu(progressStart) {
  els.npuStatus.textContent = 'Running neural inference…';
  setProgress(progressStart, 'Running NPU / AI inference benchmark…');

  const result = await runGpuWorkerTask('npu-inference');
  const npuScore = Math.round(result.gops * 40);

  els.npuPath.textContent = result.path;
  els.npuThroughput.textContent = `${result.gops.toFixed(2)} GOPS`;
  els.npuLatency.textContent = `${result.latencyMs.toFixed(2)} ms`;
  els.npuScore.textContent = formatScore(npuScore);
  els.npuStatus.textContent = 'Completed';
  scores.npu = npuScore;
}

async function runSuite(mode) {
  if (isRunning) return;
  isRunning = true;
  setButtonsDisabled(true);

  try {
    if (mode === 'all') {
      await benchmarkCpu(5, 35);
      await benchmarkGpu(40, 35);
      await benchmarkNpu(75);
      updateOverallScore();
      setProgress(100, 'Full benchmark complete.');
    } else if (mode === 'cpu') {
      await benchmarkCpu(10, 80);
      updateOverallScore();
      setProgress(100, 'CPU benchmark complete.');
    } else if (mode === 'gpu') {
      await benchmarkGpu(10, 80);
      updateOverallScore();
      setProgress(100, 'GPU benchmark complete.');
    } else if (mode === 'npu') {
      await benchmarkNpu(20);
      updateOverallScore();
      setProgress(100, 'NPU / AI inference benchmark complete.');
    }
  } catch (err) {
    setProgress(0, `Error: ${err.message}`);
  } finally {
    isRunning = false;
    setButtonsDisabled(false);
  }
}

els.runAllBtn.addEventListener('click', () => runSuite('all'));
els.runCpuBtn.addEventListener('click', () => runSuite('cpu'));
els.runGpuBtn.addEventListener('click', () => runSuite('gpu'));
els.runNpuBtn.addEventListener('click', () => runSuite('npu'));

detectCapabilities();
