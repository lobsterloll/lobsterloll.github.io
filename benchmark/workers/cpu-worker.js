function cpuWorkerMain() {
  function runIntegerMix(iterations) {
    let a = 0x12345678;
    let b = 0x9abcdef0;
    let c = 0x0fedcba9;

    for (let i = 0; i < iterations; i++) {
      a = Math.imul(a ^ (a >>> 15), 0x85ebca6b) + b;
      b = Math.imul(b ^ (b >>> 13), 0xc2b2ae35) + c;
      c = (c ^ a) >>> 0;
      c = ((c << 7) | (c >>> 25)) ^ i;
    }

    return (a ^ b ^ c) >>> 0;
  }

  function runFloatMatMul(size, passes) {
    const a = new Float64Array(size * size);
    const b = new Float64Array(size * size);
    const out = new Float64Array(size * size);

    for (let i = 0; i < a.length; i++) {
      a[i] = ((i % 97) - 48) * 0.015625;
      b[i] = ((i % 89) - 44) * 0.015625;
    }

    for (let p = 0; p < passes; p++) {
      for (let row = 0; row < size; row++) {
        const rowOffset = row * size;
        for (let col = 0; col < size; col++) {
          let sum = 0;
          for (let k = 0; k < size; k++) {
            sum += a[rowOffset + k] * b[k * size + col];
          }
          out[rowOffset + col] = sum;
        }
      }
      a[0] = out[0] * 0.0001 + 0.5;
    }

    return out[size * size - 1];
  }

  self.addEventListener('message', ({ data }) => {
    if (data.type !== 'run') return;

    const durationMs = data.durationMs ?? 1500;
    const intBatch = 250_000;
    const matSize = 48;
    const matPasses = 2;

    // Warmup so JIT compiles both loops before timing starts.
    let sink = runIntegerMix(20_000) + runFloatMatMul(matSize, 1);

    const start = performance.now();
    let batches = 0;

    while (performance.now() - start < durationMs) {
      sink += runIntegerMix(intBatch);
      sink += runFloatMatMul(matSize, matPasses);
      batches++;
    }

    const elapsedMs = performance.now() - start;
    const opsPerSec = (batches / elapsedMs) * 1000;

    self.postMessage({
      type: 'done',
      opsPerSec,
      elapsedMs,
      batches,
      sink,
    });
  });
}

if (typeof window === 'undefined') {
  cpuWorkerMain();
}
