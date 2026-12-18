import { clamp, degreesPerCount, sampleVectorMultiplier } from './sensitivity.js';
import { sound } from './audio.js';

const DEG2RAD = Math.PI / 180;
const RAD2DEG = 180 / Math.PI;
const FOV_DEG = 103;

const STAGES = {
  calibration: [
    { key: 'bracket-slow', label: 'Stage 1/5 · Bracket 0.8×', durationSec: 16, targetCount: 10, radiusDeg: 2.2, minDist: 7, maxDist: 17, sensScale: 0.8 },
    { key: 'bracket-base', label: 'Stage 2/5 · Bracket 1.0×', durationSec: 16, targetCount: 10, radiusDeg: 2.2, minDist: 7, maxDist: 17, sensScale: 1.0 },
    { key: 'bracket-fast', label: 'Stage 3/5 · Bracket 1.2×', durationSec: 16, targetCount: 10, radiusDeg: 2.2, minDist: 7, maxDist: 17, sensScale: 1.2 },
    { key: 'reflex', label: 'Stage 4/5 · Reflex & Micro', durationSec: 18, targetCount: 14, radiusDeg: 1.85, minDist: 5, maxDist: 15, ttlMs: 800 },
    { key: 'track', label: 'Stage 5/5 · Reactive Tracking', durationSec: 14, targetCount: 1, radiusDeg: 2.2, speedDeg: 15 },
  ],
  gridshot: [
    { key: 'gridshot', label: 'Gridshot', durationSec: 30, targetCount: 999, simultaneous: 3, radiusDeg: 2.5, minDist: 5, maxDist: 16 },
  ],
  sixshot: [
    { key: 'sixshot', label: 'Sixshot', durationSec: 30, targetCount: 999, simultaneous: 6, radiusDeg: 1.15, minDist: 4, maxDist: 18 },
  ],
  reflex: [
    { key: 'reflex', label: 'Reflex Dots', durationSec: 30, targetCount: 999, radiusDeg: 2.0, minDist: 7, maxDist: 18, ttlMs: 700 },
  ],
  vector: [
    { key: 'vector', label: 'Spidershot (360°)', durationSec: 30, targetCount: 999, radiusDeg: 2.1, minDist: 12, maxDist: 14, centerReset: true },
  ],
  tracking: [
    { key: 'track', label: 'Strafetrack', durationSec: 30, targetCount: 1, radiusDeg: 2.2, speedDeg: 16 },
  ],
};

export class AimArena {
  constructor(canvas, callbacks) {
    this.canvas = canvas;
    this.ctx = canvas.getContext('2d');
    this.callbacks = callbacks;

    this.dpi = 800;
    this.cm360 = 46.6;
    this.vectorMultipliers = null;
    this.mode = 'calibration';
    this.crosshair = { color: '#0284c7', size: 8, gap: 4, dot: true };

    this.running = false;
    this.paused = false;
    this.rafId = null;

    this.yaw = 0;
    this.pitch = 0;

    this.stages = [];
    this.stageIndex = 0;
    this.stageStartTime = 0;
    this.stageHits = 0;

    this.targets = [];
    this.particles = [];
    this.sectorQueue = [];
    this.expectCenterReset = false;
    this.feedbackPopups = [];
    this.hits = 0;
    this.shots = 0;
    this.score = 0;
    this.streak = 0;
    this.flickStats = [];
    this.trackStats = { samples: 0, onTargetSamples: 0, leadLagSum: 0, sqErrSum: 0 };

    this.lastFrameTime = 0;
    this.bindEvents();
    this.resize();
  }

  bindEvents() {
    this.onMouseMove = (e) => {
      if (!this.running || document.pointerLockElement !== this.canvas) return;
      const stage = this.currentStage();
      let dpc = degreesPerCount(this.cm360, this.dpi) * (stage?.sensScale ?? 1);
      if (this.vectorMultipliers && (e.movementX !== 0 || e.movementY !== 0)) {
        const moveAngle = Math.atan2(-e.movementY, e.movementX) * RAD2DEG;
        dpc *= sampleVectorMultiplier(this.vectorMultipliers, moveAngle);
      }
      this.yaw += e.movementX * dpc;
      this.pitch = clamp(this.pitch - e.movementY * dpc, -60, 60);
      this.recordMotionSample(e.movementX * dpc, -e.movementY * dpc);
    };

    this.onMouseDown = (e) => {
      if (e.button !== 0) return;
      if (!this.running) return;
      if (document.pointerLockElement !== this.canvas) {
        this.requestLock();
        return;
      }
      this.handleShot();
    };

    this.onPointerLockChange = () => {
      const locked = document.pointerLockElement === this.canvas;
      if (!locked && this.running) {
        this.stopSession(true);
      }
    };

    this.onPointerLockError = () => {
      this.callbacks.onPointerError?.('Pointer Lock was blocked. Click the arena button to try again.');
      if (this.running) {
        this.stopSession(true);
      }
    };

    window.addEventListener('resize', () => this.resize());
    document.addEventListener('mousemove', this.onMouseMove);
    this.canvas.addEventListener('mousedown', this.onMouseDown);
    document.addEventListener('pointerlockchange', this.onPointerLockChange);
    document.addEventListener('pointerlockerror', this.onPointerLockError);
  }

  resize() {
    const rect = this.canvas.parentElement.getBoundingClientRect();
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = Math.max(320, Math.floor(rect.width * dpr));
    const h = Math.max(320, Math.floor(rect.height * dpr));
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
    }
    if (!this.running) {
      this.render();
    }
  }

  setConfig({ dpi, cm360, vectorMultipliers, mode, crosshair }) {
    if (dpi !== undefined) this.dpi = dpi;
    if (cm360 !== undefined) this.cm360 = cm360;
    if (vectorMultipliers !== undefined) this.vectorMultipliers = vectorMultipliers;
    if (mode !== undefined) this.mode = mode;
    if (crosshair !== undefined) this.crosshair = crosshair;
    if (!this.running) this.render();
  }

  requestLock() {
    this.callbacks.onPointerError?.('');
    try {
      const promise = this.canvas.requestPointerLock?.();
      if (promise && typeof promise.catch === 'function') {
        promise.catch(() => {
          this.callbacks.onPointerError?.('Could not lock pointer. Click the arena directly to start.');
        });
      }
    } catch {
      this.callbacks.onPointerError?.('Pointer Lock is not supported in this browser.');
    }
  }

  startSession() {
    this.yaw = 0;
    this.pitch = 0;
    this.hits = 0;
    this.shots = 0;
    this.score = 0;
    this.streak = 0;
    this.targets = [];
    this.particles = [];
    this.flickStats = [];
    this.trackStats = { samples: 0, onTargetSamples: 0, leadLagSum: 0, sqErrSum: 0 };
    this.feedbackPopups = [];

    this.stages = STAGES[this.mode] || STAGES.calibration;
    this.stageIndex = 0;
    this.stageHits = 0;
    this.sectorQueue = [];
    this.expectCenterReset = false;
    this.stageStartTime = performance.now();
    this.lastFrameTime = this.stageStartTime;
    this.running = true;

    this.spawnTargetForStage();
    this.requestLock();
    this.loop(performance.now());
  }

  stopSession(aborted = false) {
    this.running = false;
    if (this.rafId) {
      cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
    if (document.pointerLockElement === this.canvas) {
      document.exitPointerLock?.();
    }

    const totalSamples = this.trackStats.samples;
    const summary = {
      aborted,
      mode: this.mode,
      score: Math.round(this.score),
      hits: this.hits,
      shots: this.shots,
      flicks: this.flickStats,
      tracking: {
        samples: totalSamples,
        onTargetSamples: this.trackStats.onTargetSamples,
        meanLeadLagDeg: totalSamples ? this.trackStats.leadLagSum / totalSamples : 0,
        rmsErrorDeg: totalSamples ? Math.sqrt(this.trackStats.sqErrSum / totalSamples) : 0,
      },
    };
    this.callbacks.onSessionEnd?.(summary);
    this.render();
  }

  currentStage() {
    return this.stages[this.stageIndex];
  }

  spawnTargetForStage() {
    const stage = this.currentStage();
    const now = performance.now();

    if (stage.key === 'track') {
      this.targets = [{
        type: 'track',
        yaw: 0,
        pitch: 0,
        radiusDeg: stage.radiusDeg,
        vx: stage.speedDeg,
        vy: stage.speedDeg * 0.35,
        dirChangeAt: now + 1400,
      }];
      return;
    }

    const desiredCount = stage.simultaneous ?? 1;
    while (this.targets.length < desiredCount) {
      this.targets.push(this.createFlickTarget(stage, now));
    }
  }

  createFlickTarget(stage, now) {
    let tYaw = 0;
    let tPitch = 0;
    let isCenterResetTarget = false;

    if (stage.centerReset && this.expectCenterReset) {
      isCenterResetTarget = true;
      this.expectCenterReset = false;
    } else {
      if (!this.sectorQueue.length) {
        this.sectorQueue = [0, 45, 90, 135, 180, 225, 270, 315];
        for (let i = this.sectorQueue.length - 1; i > 0; i--) {
          const j = Math.floor(Math.random() * (i + 1));
          [this.sectorQueue[i], this.sectorQueue[j]] = [this.sectorQueue[j], this.sectorQueue[i]];
        }
      }
      const baseDeg = this.sectorQueue.pop();
      const angle = (baseDeg + (Math.random() - 0.5) * (stage.centerReset ? 8 : 22)) * DEG2RAD;
      const dist = stage.minDist + Math.random() * (stage.maxDist - stage.minDist);
      const originYaw = stage.centerReset ? 0 : this.yaw;
      const originPitch = stage.centerReset ? 0 : this.pitch;
      tYaw = clamp(originYaw + Math.cos(angle) * dist, -34, 34);
      tPitch = clamp(originPitch + Math.sin(angle) * dist * 0.72, -20, 20);
      if (stage.centerReset) this.expectCenterReset = true;
    }

    return {
      type: 'flick',
      yaw: tYaw,
      pitch: tPitch,
      radiusDeg: stage.radiusDeg,
      isCenterResetTarget,
      sensScale: stage.sensScale ?? 1,
      spawnYaw: this.yaw,
      spawnPitch: this.pitch,
      spawnTime: now,
      lastSampleTime: now,
      ttlMs: stage.ttlMs || null,
      expiresAt: stage.ttlMs ? now + stage.ttlMs : null,
      peakProgress: 0,
      peakSpeed: 0,
      ballisticProgress: null,
      ballisticStopTime: null,
      motionSamples: [],
    };
  }

  recordMotionSample(dyaw, dpitch) {
    if (!this.targets.length || this.targets[0].type !== 'flick') return;
    let t = this.targets[0];
    if (this.targets.length > 1) {
      let bestDist = Infinity;
      for (const cand of this.targets) {
        const d = this.angularDistance(this.yaw, this.pitch, cand.yaw, cand.pitch);
        if (d < bestDist) {
          bestDist = d;
          t = cand;
        }
      }
    }
    const now = performance.now();
    const dtMs = Math.max(1, now - t.lastSampleTime);
    t.lastSampleTime = now;

    const speed = Math.hypot(dyaw, dpitch) / dtMs;
    if (speed > t.peakSpeed) t.peakSpeed = speed;

    const dxT = t.yaw - t.spawnYaw;
    const dyT = t.pitch - t.spawnPitch;
    const distSq = dxT * dxT + dyT * dyT;
    if (distSq > 0.25) {
      const progress = ((this.yaw - t.spawnYaw) * dxT + (this.pitch - t.spawnPitch) * dyT) / distSq;
      if (progress > t.peakProgress) {
        t.peakProgress = progress;
      }
      if (t.ballisticProgress === null && progress > 0.25 && t.peakSpeed > 0.02 && speed < t.peakSpeed * 0.22) {
        t.ballisticProgress = progress;
        t.ballisticStopTime = now;
      }
    }
    t.motionSamples.push({ dyaw, dpitch, yaw: this.yaw, pitch: this.pitch });
    if (t.motionSamples.length > 40) {
      t.motionSamples.shift();
    }
  }

  handleShot() {
    const stage = this.currentStage();
    if (!this.targets.length || stage.key === 'track') return;

    this.shots += 1;
    let hitIndex = -1;
    let closestIndex = 0;
    let closestDist = Infinity;

    for (let i = 0; i < this.targets.length; i++) {
      const cand = this.targets[i];
      const d = this.angularDistance(this.yaw, this.pitch, cand.yaw, cand.pitch);
      if (d < closestDist) {
        closestDist = d;
        closestIndex = i;
      }
      if (d <= cand.radiusDeg && hitIndex === -1) {
        hitIndex = i;
      }
    }

    const t = hitIndex !== -1 ? this.targets[hitIndex] : this.targets[closestIndex];
    const isHit = hitIndex !== -1;

    const dxT = t.yaw - t.spawnYaw;
    const dyT = t.pitch - t.spawnPitch;
    const distSq = Math.max(0.25, dxT * dxT + dyT * dyT);
    const clickProgress = ((this.yaw - t.spawnYaw) * dxT + (this.pitch - t.spawnPitch) * dyT) / distSq;
    const clickBias = clickProgress - 1.0;
    const ballisticBias = t.ballisticProgress !== null ? (t.ballisticProgress - 1.0) : clickBias;
    const peakOvershoot = Math.max(0, t.peakProgress - 1.0);

    const effectiveBias = ballisticBias * 0.65 + clickBias * 0.2 + peakOvershoot * 0.15;
    const dirDeg = Math.atan2(dyT, dxT) * RAD2DEG;

    const jitterDeg = this.computeJitter(t.motionSamples);
    const now = performance.now();
    const ttkMs = now - t.spawnTime;
    const flickTimeMs = t.ballisticStopTime ? (t.ballisticStopTime - t.spawnTime) : ttkMs;
    const settleTimeMs = t.ballisticStopTime ? Math.max(0, now - t.ballisticStopTime) : 0;

    if (isHit) {
      this.hits += 1;
      this.stageHits += 1;
      this.streak += 1;
      const mult = Math.min(8, 1 + Math.floor(this.streak / 3));
      const speedBonus = Math.max(50, Math.round(500 - ttkMs * 0.35));
      this.score += speedBonus * mult;
      sound.hit();

      this.spawnHitParticles(t.yaw, t.pitch);

      this.flickStats.push({
        hit: true,
        dirDeg,
        sensScale: t.sensScale,
        effectiveBias: clamp(effectiveBias, -0.7, 0.7),
        ttkMs,
        flickTimeMs,
        settleTimeMs,
        jitterDeg,
      });

      const biasLabel = Math.abs(effectiveBias) > 0.08
        ? (effectiveBias > 0 ? 'OVERSHOT' : 'UNDERSHOT')
        : `+${speedBonus * mult}`;
      this.addPopup(biasLabel, effectiveBias > 0.08 ? '#d97706' : '#059669');

      this.targets.splice(hitIndex, 1);
      if (this.stageHits >= stage.targetCount) {
        this.advanceStage();
      } else {
        this.spawnTargetForStage();
      }
    } else {
      this.streak = 0;
      this.score = Math.max(0, this.score - 40);
      sound.miss();
      this.flickStats.push({
        hit: false,
        dirDeg,
        sensScale: t.sensScale,
        effectiveBias: clamp(effectiveBias, -0.7, 0.7),
        ttkMs,
        flickTimeMs,
        settleTimeMs,
        jitterDeg,
      });
      this.addPopup('MISS', '#e11d48');
    }
  }

  computeJitter(samples) {
    if (samples.length < 4) return 0;
    let reversals = 0;
    let totalPath = 0;
    for (let i = 1; i < samples.length; i++) {
      const prev = samples[i - 1];
      const curr = samples[i];
      totalPath += Math.hypot(curr.dyaw, curr.dpitch);
      if (prev.dyaw * curr.dyaw + prev.dpitch * curr.dpitch < 0) {
        reversals += 1;
      }
    }
    return reversals * 0.12 + Math.min(totalPath * 0.01, 0.4);
  }

  addPopup(text, color) {
    this.feedbackPopups.push({ text, color, born: performance.now() });
  }

  advanceStage() {
    if (this.stageIndex + 1 < this.stages.length) {
      this.stageIndex += 1;
      this.stageHits = 0;
      this.targets = [];
      this.stageStartTime = performance.now();
      sound.stageComplete();
      this.spawnTargetForStage();
    } else {
      sound.stageComplete();
      this.stopSession(false);
    }
  }

  loop(now) {
    if (!this.running) return;
    const dt = Math.min(0.05, (now - this.lastFrameTime) / 1000);
    this.lastFrameTime = now;

    const stage = this.currentStage();
    const elapsedSec = (now - this.stageStartTime) / 1000;
    const remainingSec = Math.max(0, stage.durationSec - elapsedSec);

    if (stage.key === 'track' && this.targets.length) {
      this.updateTrackingTarget(now, dt);
    } else if (this.targets.length && this.targets[0].expiresAt && now >= this.targets[0].expiresAt) {
      this.handleTargetTimeout(now);
    }

    if (remainingSec <= 0) {
      this.advanceStage();
      if (!this.running) return;
    }

    const acc = this.shots > 0 ? Math.round((this.hits / this.shots) * 100) : 100;
    this.callbacks.onHudUpdate?.({
      stageLabel: stage.label,
      remainingSec,
      hits: this.hits,
      score: Math.round(this.score),
      acc,
    });

    this.render(now);
    this.rafId = requestAnimationFrame((t) => this.loop(t));
  }

  handleTargetTimeout(now) {
    const t = this.targets.shift();
    if (!t) return;
    this.shots += 1;
    this.streak = 0;
    sound.miss();
    this.addPopup('TOO SLOW', '#e11d48');

    const dxT = t.yaw - t.spawnYaw;
    const dyT = t.pitch - t.spawnPitch;
    if (t.ballisticProgress !== null || t.peakProgress > 0.25) {
      const progress = t.ballisticProgress ?? t.peakProgress;
      this.flickStats.push({
        hit: false,
        dirDeg: Math.atan2(dyT, dxT) * RAD2DEG,
        sensScale: t.sensScale,
        effectiveBias: clamp(progress - 1.0, -0.7, 0.7),
        ttkMs: now - t.spawnTime,
        jitterDeg: this.computeJitter(t.motionSamples),
      });
    }
    this.spawnTargetForStage();
  }

  updateTrackingTarget(now, dt) {
    const t = this.targets[0];
    if (!t) return;
    if (now >= t.dirChangeAt) {
      t.vx = (Math.random() > 0.5 ? 1 : -1) * (11 + Math.random() * 8);
      t.vy = (Math.random() - 0.5) * 9;
      t.dirChangeAt = now + 700 + Math.random() * 1100;
    }

    t.yaw += t.vx * dt;
    t.pitch += t.vy * dt;

    if (t.yaw > 26 || t.yaw < -26) {
      t.yaw = clamp(t.yaw, -26, 26);
      t.vx *= -1;
    }
    if (t.pitch > 15 || t.pitch < -15) {
      t.pitch = clamp(t.pitch, -15, 15);
      t.vy *= -1;
    }

    const angErr = this.angularDistance(this.yaw, this.pitch, t.yaw, t.pitch);
    const onTarget = angErr <= t.radiusDeg;
    const speed = Math.hypot(t.vx, t.vy) || 1;
    const leadLag = ((this.yaw - t.yaw) * t.vx + (this.pitch - t.pitch) * t.vy) / speed;

    this.trackStats.samples += 1;
    if (onTarget) {
      this.trackStats.onTargetSamples += 1;
      this.score += 18;
    }
    this.trackStats.leadLagSum += clamp(leadLag, -8, 8);
    this.trackStats.sqErrSum += angErr * angErr;
  }

  spawnHitParticles(tYaw, tPitch) {
    const pt = this.project(tYaw, tPitch);
    if (!pt) return;
    const born = performance.now();
    for (let i = 0; i < 8; i++) {
      const ang = (Math.PI * 2 * i) / 8 + Math.random() * 0.4;
      const spd = 1.6 + Math.random() * 2.2;
      this.particles.push({
        x: pt.x,
        y: pt.y,
        vx: Math.cos(ang) * spd,
        vy: Math.sin(ang) * spd,
        born,
      });
    }
  }

  angularDistance(y1, p1, y2, p2) {
    const dy = (y2 - y1) * DEG2RAD;
    const p1r = p1 * DEG2RAD;
    const p2r = p2 * DEG2RAD;
    const dot = Math.sin(p1r) * Math.sin(p2r) + Math.cos(p1r) * Math.cos(p2r) * Math.cos(dy);
    return Math.acos(clamp(dot, -1, 1)) * RAD2DEG;
  }

  project(tYaw, tPitch) {
    const w = this.canvas.width;
    const h = this.canvas.height;
    const focal = (w / 2) / Math.tan((FOV_DEG * DEG2RAD) / 2);

    const ty = tYaw * DEG2RAD;
    const tp = tPitch * DEG2RAD;
    const cy = this.yaw * DEG2RAD;
    const cp = this.pitch * DEG2RAD;

    const vx = Math.cos(tp) * Math.sin(ty);
    const vy = Math.sin(tp);
    const vz = Math.cos(tp) * Math.cos(ty);

    const x1 = vx * Math.cos(cy) - vz * Math.sin(cy);
    const z1 = vx * Math.sin(cy) + vz * Math.cos(cy);
    const y2 = vy * Math.cos(cp) - z1 * Math.sin(cp);
    const z2 = vy * Math.sin(cp) + z1 * Math.cos(cp);

    if (z2 <= 0.08) return null;

    return {
      x: w / 2 + (x1 / z2) * focal,
      y: h / 2 - (y2 / z2) * focal,
      z: z2,
      focal,
    };
  }

  render(now = performance.now()) {
    const ctx = this.ctx;
    const w = this.canvas.width;
    const h = this.canvas.height;

    const bgGrad = ctx.createLinearGradient(0, 0, 0, h);
    bgGrad.addColorStop(0, '#f8fbff');
    bgGrad.addColorStop(1, '#e6effa');
    ctx.fillStyle = bgGrad;
    ctx.fillRect(0, 0, w, h);

    this.drawGrid(ctx);

    if (this.running && this.targets.length) {
      for (const t of this.targets) {
        this.drawTarget(ctx, t, now);
      }
    }

    this.drawParticles(ctx, now);
    this.drawPopups(ctx, now, w, h);
    this.drawCrosshair(ctx, w / 2, h / 2);
  }

  drawParticles(ctx, now) {
    this.particles = this.particles.filter((p) => now - p.born < 300);
    ctx.save();
    for (const p of this.particles) {
      const age = (now - p.born) / 300;
      p.x += p.vx;
      p.y += p.vy;
      ctx.globalAlpha = 1 - age;
      ctx.fillStyle = '#0ea5e9';
      ctx.beginPath();
      ctx.arc(p.x, p.y, 3 * (1 - age * 0.5), 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.restore();
  }

  drawGrid(ctx) {
    ctx.strokeStyle = 'rgba(15, 23, 42, 0.1)';
    ctx.lineWidth = 1;

    for (let az = -60; az <= 60; az += 10) {
      ctx.beginPath();
      let started = false;
      for (let el = -40; el <= 40; el += 8) {
        const pt = this.project(az, el);
        if (!pt) continue;
        if (!started) {
          ctx.moveTo(pt.x, pt.y);
          started = true;
        } else {
          ctx.lineTo(pt.x, pt.y);
        }
      }
      ctx.stroke();
    }

    for (let el = -40; el <= 40; el += 10) {
      ctx.strokeStyle = el === 0 ? 'rgba(14, 165, 233, 0.35)' : 'rgba(15, 23, 42, 0.1)';
      ctx.beginPath();
      let started = false;
      for (let az = -60; az <= 60; az += 6) {
        const pt = this.project(az, el);
        if (!pt) continue;
        if (!started) {
          ctx.moveTo(pt.x, pt.y);
          started = true;
        } else {
          ctx.lineTo(pt.x, pt.y);
        }
      }
      ctx.stroke();
    }
  }

  drawTarget(ctx, t, now = performance.now()) {
    const pt = this.project(t.yaw, t.pitch);
    if (!pt) return;

    const r = Math.max(5, (Math.tan(t.radiusDeg * DEG2RAD) / pt.z) * pt.focal);
    const isTrack = t.type === 'track';
    const onTarget = isTrack && this.angularDistance(this.yaw, this.pitch, t.yaw, t.pitch) <= t.radiusDeg;

    const coreColor = isTrack ? (onTarget ? '#10b981' : '#0ea5e9') : (t.ttlMs ? '#f59e0b' : '#0284c7');
    const rimColor = isTrack ? (onTarget ? '#047857' : '#0369a1') : (t.ttlMs ? '#b45309' : '#075985');

    ctx.save();
    ctx.shadowColor = 'rgba(15, 23, 42, 0.22)';
    ctx.shadowBlur = 12;
    ctx.shadowOffsetY = 4;

    const sphereGrad = ctx.createRadialGradient(pt.x - r * 0.3, pt.y - r * 0.3, r * 0.1, pt.x, pt.y, r);
    sphereGrad.addColorStop(0, '#ffffff');
    sphereGrad.addColorStop(0.28, coreColor);
    sphereGrad.addColorStop(1, rimColor);

    ctx.fillStyle = sphereGrad;
    ctx.beginPath();
    ctx.arc(pt.x, pt.y, r, 0, Math.PI * 2);
    ctx.fill();

    if (t.expiresAt && t.ttlMs) {
      ctx.shadowBlur = 0;
      ctx.shadowOffsetY = 0;
      const frac = clamp((t.expiresAt - now) / t.ttlMs, 0, 1);
      ctx.strokeStyle = 'rgba(217, 119, 6, 0.9)';
      ctx.lineWidth = 2.5;
      ctx.beginPath();
      ctx.arc(pt.x, pt.y, r + 5, -Math.PI / 2, -Math.PI / 2 + Math.PI * 2 * frac);
      ctx.stroke();
    }
    ctx.restore();
  }

  drawPopups(ctx, now, w, h) {
    this.feedbackPopups = this.feedbackPopups.filter((p) => now - p.born < 520);
    ctx.save();
    ctx.font = '600 13px Inter, system-ui, sans-serif';
    ctx.textAlign = 'center';
    for (const p of this.feedbackPopups) {
      const age = (now - p.born) / 520;
      ctx.globalAlpha = 1 - age;
      ctx.fillStyle = p.color;
      ctx.fillText(p.text, w / 2, h / 2 - 26 - age * 22);
    }
    ctx.restore();
  }

  drawCrosshair(ctx, cx, cy) {
    const { color, size, gap, dot } = this.crosshair;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const s = size * dpr;
    const g = gap * dpr;

    ctx.save();
    ctx.strokeStyle = color;
    ctx.fillStyle = color;
    ctx.lineWidth = Math.max(1.5, 2 * dpr);
    ctx.lineCap = 'round';

    ctx.beginPath();
    ctx.moveTo(cx - g - s, cy);
    ctx.lineTo(cx - g, cy);
    ctx.moveTo(cx + g, cy);
    ctx.lineTo(cx + g + s, cy);
    ctx.moveTo(cx, cy - g - s);
    ctx.lineTo(cx, cy - g);
    ctx.moveTo(cx, cy + g);
    ctx.lineTo(cx, cy + g + s);
    ctx.stroke();

    if (dot) {
      ctx.beginPath();
      ctx.arc(cx, cy, Math.max(1.5, 1.8 * dpr), 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.restore();
  }
}
