import {
  GAME_PRESETS,
  calculateRecommendation,
  clamp,
  cm360ToSens,
  formatSens,
  getRankTier,
  sensToCm360,
} from './sensitivity.js';
import { AimArena } from './arena.js';
import { sound } from './audio.js';

const els = {
  form: document.getElementById('setup-form'),
  gameSelect: document.getElementById('game-select'),
  dpiInput: document.getElementById('dpi-input'),
  sensInput: document.getElementById('sens-input'),
  sensLabel: document.getElementById('sens-label'),
  cm360Value: document.getElementById('cm360-value'),
  edpiValue: document.getElementById('edpi-value'),
  btnMute: document.getElementById('btn-mute'),
  btnCrosshair: document.getElementById('btn-crosshair'),
  btnOverlayStart: document.getElementById('btn-overlay-start'),
  pointerError: document.getElementById('pointer-error'),
  canvas: document.getElementById('arena-canvas'),
  hud: document.getElementById('hud'),
  hudStage: document.getElementById('hud-stage'),
  hudTimer: document.getElementById('hud-timer'),
  hudScore: document.getElementById('hud-score'),
  hudHits: document.getElementById('hud-hits'),
  hudAcc: document.getElementById('hud-acc'),
  hudSens: document.getElementById('hud-sens'),
  overlay: document.getElementById('arena-overlay'),
  idleCard: document.getElementById('idle-card'),
  resultsCard: document.getElementById('results-card'),
  resultsModeLabel: document.getElementById('results-mode-label'),
  rankPill: document.getElementById('rank-pill'),
  confidencePill: document.getElementById('confidence-pill'),
  recGameName: document.getElementById('rec-game-name'),
  recGameSens: document.getElementById('rec-game-sens'),
  recDelta: document.getElementById('rec-delta'),
  recCm360: document.getElementById('rec-cm360'),
  recIn360: document.getElementById('rec-in360'),
  recDiagnosis: document.getElementById('rec-diagnosis'),
  mBias: document.getElementById('m-bias'),
  mBiasNote: document.getElementById('m-bias-note'),
  mAcc: document.getElementById('m-acc'),
  mHits: document.getElementById('m-hits'),
  mTtk: document.getElementById('m-ttk'),
  mJitter: document.getElementById('m-jitter'),
  mTrack: document.getElementById('m-track'),
  mTrackNote: document.getElementById('m-track-note'),
  pvStatus: document.getElementById('pv-status'),
  btnClearPv: document.getElementById('btn-clear-pv'),
  pvAxesSummary: document.getElementById('pv-axes-summary'),
  radarCanvas: document.getElementById('radar-canvas'),
  vectorList: document.getElementById('vector-list'),
  nextDrillName: document.getElementById('next-drill-name'),
  nextDrillReason: document.getElementById('next-drill-reason'),
  btnNextDrill: document.getElementById('btn-next-drill'),
  convList: document.getElementById('conv-list'),
  btnApplyPv: document.getElementById('btn-apply-pv'),
  btnApplySens: document.getElementById('btn-apply-sens'),
  btnRetry: document.getElementById('btn-retry'),
  chDialog: document.getElementById('crosshair-dialog'),
  chColor: document.getElementById('ch-color'),
  chSize: document.getElementById('ch-size'),
  chSizeVal: document.getElementById('ch-size-val'),
  chGap: document.getElementById('ch-gap'),
  chGapVal: document.getElementById('ch-gap-val'),
  chDot: document.getElementById('ch-dot'),
};

let lastRecommendedCm360 = null;
let lastRecommendedVectors = null;
let activeVectorMultipliers = null;
let lastRecommendedDrillKey = 'reflex';

const arena = new AimArena(els.canvas, {
  onHudUpdate: ({ stageLabel, remainingSec, hits, score, acc }) => {
    els.hudStage.textContent = stageLabel;
    const secs = Math.ceil(remainingSec);
    const mm = String(Math.floor(secs / 60)).padStart(2, '0');
    const ss = String(secs % 60).padStart(2, '0');
    els.hudTimer.textContent = `${mm}:${ss}`;
    els.hudScore.textContent = (score ?? 0).toLocaleString();
    els.hudHits.textContent = String(hits);
    els.hudAcc.textContent = `${acc}%`;
  },
  onPointerError: (msg) => {
    if (msg) {
      els.pointerError.textContent = msg;
      els.pointerError.hidden = false;
    } else {
      els.pointerError.hidden = true;
    }
  },
  onSessionEnd: (summary) => {
    els.hud.hidden = true;
    els.overlay.hidden = false;

    const hasData = summary.flicks.length >= 3 || summary.tracking.samples >= 30;
    if (summary.aborted && !hasData) {
      els.idleCard.hidden = false;
      els.resultsCard.hidden = true;
      return;
    }

    renderResults(summary);
  },
});

function getSelectedMode() {
  const checked = document.querySelector('input[name="mode"]:checked');
  return checked ? checked.value : 'calibration';
}

function getCrosshairConfig() {
  return {
    color: els.chColor.value,
    size: Number(els.chSize.value),
    gap: Number(els.chGap.value),
    dot: els.chDot.checked,
  };
}

function syncSetup() {
  const gameKey = els.gameSelect.value;
  const preset = GAME_PRESETS[gameKey] ?? GAME_PRESETS.valorant;
  const dpi = clamp(Number(els.dpiInput.value) || 800, 100, 20000);
  const sens = Math.max(0.01, Number(els.sensInput.value) || preset.defaultSens);
  const cm360 = sensToCm360(gameKey, dpi, sens);

  els.sensLabel.textContent = gameKey === 'custom' ? 'cm / 360°' : 'Sensitivity';
  els.cm360Value.textContent = `${cm360.toFixed(1)} cm / 360°`;
  els.edpiValue.textContent = gameKey === 'custom'
    ? `${(cm360 / 2.54).toFixed(1)} in / 360°`
    : `eDPI: ${Math.round(dpi * sens)}`;
  els.hudSens.textContent = activeVectorMultipliers
    ? `${cm360.toFixed(1)} cm/360° (PV)`
    : `${cm360.toFixed(1)} cm/360°`;
  els.pvStatus.hidden = !activeVectorMultipliers;

  arena.setConfig({
    dpi,
    cm360,
    vectorMultipliers: activeVectorMultipliers,
    mode: getSelectedMode(),
    crosshair: getCrosshairConfig(),
  });

  localStorage.setItem('aimcalibrate_setup', JSON.stringify({ gameKey, dpi, sens }));

  return { gameKey, dpi, sens, cm360 };
}

function startTraining() {
  if (!els.form.reportValidity()) return;
  syncSetup();
  els.overlay.hidden = true;
  els.idleCard.hidden = true;
  els.resultsCard.hidden = true;
  els.hud.hidden = false;
  arena.startSession();
}

function renderResults(summary) {
  const { gameKey, dpi, sens, cm360 } = syncSetup();
  const preset = GAME_PRESETS[gameKey] ?? GAME_PRESETS.valorant;
  const rec = calculateRecommendation(cm360, summary);
  lastRecommendedCm360 = rec.recommendedCm360;
  lastRecommendedVectors = rec.normalizedMultipliers;
  lastRecommendedDrillKey = rec.recommendedDrill.key;

  const recGameSens = cm360ToSens(gameKey, dpi, rec.recommendedCm360);
  const sensDeltaPct = gameKey === 'custom'
    ? ((recGameSens - sens) / sens) * 100
    : ((recGameSens - sens) / sens) * 100;

  els.resultsModeLabel.textContent = summary.aborted ? 'Session Paused Early' : 'Session Complete';

  const score = summary.score ?? 0;
  const rank = getRankTier(score);
  const pbKey = `aimcalibrate_pb_${summary.mode}`;
  const prevPb = Number(localStorage.getItem(pbKey) || 0);
  const isNewPb = score > prevPb && score > 0;
  if (isNewPb) localStorage.setItem(pbKey, String(score));
  els.rankPill.textContent = `${rank.tier} · ${score.toLocaleString()}${isNewPb ? ' (PB!)' : ''}`;
  els.rankPill.style.color = rank.color;

  els.confidencePill.textContent = `${rec.confidence} Confidence`;
  els.confidencePill.classList.toggle('medium', rec.confidence !== 'High');

  els.recGameName.textContent = preset.name;
  els.recGameSens.textContent = formatSens(gameKey, recGameSens);
  const sign = sensDeltaPct >= 0 ? '+' : '';
  els.recDelta.textContent = `${sign}${sensDeltaPct.toFixed(1)}% vs current (${formatSens(gameKey, sens)})`;
  els.recCm360.textContent = `${rec.recommendedCm360.toFixed(1)} cm`;
  els.recIn360.textContent = `${(rec.recommendedCm360 / 2.54).toFixed(1)} in / 360°`;
  els.recDiagnosis.textContent = rec.diagnosis;

  const biasSign = rec.biasPct >= 0 ? '+' : '';
  els.mBias.textContent = summary.flicks.length ? `${biasSign}${rec.biasPct.toFixed(1)}%` : 'N/A';
  els.mBiasNote.textContent = !summary.flicks.length
    ? 'No flick data'
    : rec.biasPct > 4
      ? 'Overshooting'
      : rec.biasPct < -4
        ? 'Undershooting'
        : 'Well balanced';

  const acc = summary.shots > 0 ? Math.round((summary.hits / summary.shots) * 100) : 0;
  els.mAcc.textContent = summary.shots > 0 ? `${acc}%` : 'N/A';
  els.mHits.textContent = summary.shots > 0 ? `${summary.hits} / ${summary.shots} shots` : 'Tracking only';

  els.mTtk.textContent = summary.flicks.length
    ? `${Math.round(rec.avgFlickTimeMs)} + ${Math.round(rec.avgSettleTimeMs)} ms`
    : 'N/A';
  els.mJitter.textContent = !summary.flicks.length
    ? 'No flick data'
    : rec.avgJitterDeg > 0.7
      ? 'High micro-jitter'
      : 'Stable control';

  els.nextDrillName.textContent = rec.recommendedDrill.name;
  els.nextDrillReason.textContent = rec.recommendedDrill.reason;

  if (rec.trackOnTargetPct !== null) {
    els.mTrack.textContent = `${Math.round(rec.trackOnTargetPct)}%`;
    els.mTrackNote.textContent = summary.tracking.meanLeadLagDeg < -0.6
      ? 'Lagging behind'
      : summary.tracking.meanLeadLagDeg > 0.6
        ? 'Over-leading'
        : 'Balanced lead/lag';
  } else {
    els.mTrack.textContent = 'N/A';
    els.mTrackNote.textContent = 'No tracking stage';
  }

  renderConversions(dpi, rec.recommendedCm360);
  renderVectorList(rec.vectors, rec.strongestVector, rec.weakestVector);
  drawRadarChart(rec.vectors);

  els.idleCard.hidden = true;
  els.resultsCard.hidden = false;
}

function renderVectorList(vectors, strongest, weakest) {
  els.vectorList.replaceChildren();
  if (strongest && weakest) {
    els.pvAxesSummary.textContent = `Cleanest: ${strongest.key} · Tuned: ${weakest.key}`;
  }
  for (const v of vectors) {
    const item = document.createElement('div');
    item.className = 'vector-item';
    const dt = document.createElement('dt');
    dt.textContent = v.key;
    const dd = document.createElement('dd');
    dd.textContent = `${v.relativeMultiplier.toFixed(2)}×`;
    if (v.relativeMultiplier >= 1.03) dd.className = 'fast';
    else if (v.relativeMultiplier <= 0.97) dd.className = 'slow';
    item.append(dt, dd);
    els.vectorList.append(item);
  }
}

function drawRadarChart(vectors) {
  const canvas = els.radarCanvas;
  const ctx = canvas.getContext('2d');
  const w = canvas.width;
  const h = canvas.height;
  const cx = w / 2;
  const cy = h / 2;
  const maxR = Math.min(w, h) * 0.36;

  ctx.clearRect(0, 0, w, h);

  // Map multiplier range [0.7, 1.3] -> radius [0.35*maxR, maxR]
  const multToR = (m) => clamp((m - 0.65) / 0.7, 0.15, 1) * maxR;
  const baseR = multToR(1.0);

  // Reference rings
  for (const [m, color, dash] of [
    [0.8, 'rgba(71, 85, 105, 0.2)', [2, 3]],
    [1.0, 'rgba(71, 85, 105, 0.45)', []],
    [1.2, 'rgba(71, 85, 105, 0.2)', [2, 3]],
  ]) {
    ctx.save();
    ctx.strokeStyle = color;
    ctx.setLineDash(dash);
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.arc(cx, cy, multToR(m), 0, Math.PI * 2);
    ctx.stroke();
    ctx.restore();
  }

  // Axis spokes & labels (canvas Y is inverted vs screen-up N=90deg)
  ctx.font = '600 11px Inter, system-ui, sans-serif';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';

  vectors.forEach((v) => {
    const rad = (v.angleDeg * Math.PI) / 180;
    const cos = Math.cos(rad);
    const sin = -Math.sin(rad);

    ctx.strokeStyle = 'rgba(71, 85, 105, 0.22)';
    ctx.beginPath();
    ctx.moveTo(cx, cy);
    ctx.lineTo(cx + cos * maxR, cy + sin * maxR);
    ctx.stroke();

    ctx.fillStyle = '#334155';
    ctx.fillText(v.key, cx + cos * (maxR + 16), cy + sin * (maxR + 16));
  });

  // Directional profile polygon
  ctx.save();
  ctx.beginPath();
  vectors.forEach((v, idx) => {
    const rad = (v.angleDeg * Math.PI) / 180;
    const r = multToR(v.relativeMultiplier);
    const x = cx + Math.cos(rad) * r;
    const y = cy - Math.sin(rad) * r;
    if (idx === 0) ctx.moveTo(x, y);
    else ctx.lineTo(x, y);
  });
  ctx.closePath();
  ctx.fillStyle = 'rgba(14, 165, 233, 0.22)';
  ctx.fill();
  ctx.strokeStyle = '#0284c7';
  ctx.lineWidth = 2;
  ctx.stroke();

  // Dots at each vertex
  vectors.forEach((v) => {
    const rad = (v.angleDeg * Math.PI) / 180;
    const r = multToR(v.relativeMultiplier);
    const x = cx + Math.cos(rad) * r;
    const y = cy - Math.sin(rad) * r;
    ctx.fillStyle = '#0284c7';
    ctx.beginPath();
    ctx.arc(x, y, 3.2, 0, Math.PI * 2);
    ctx.fill();
  });
  ctx.restore();

  // Baseline 1.0x marker
  ctx.fillStyle = 'rgba(51, 65, 85, 0.85)';
  ctx.font = '10px monospace';
  ctx.fillText('1.0×', cx + baseR * 0.72, cy - baseR * 0.72);
}

function renderConversions(dpi, cm360) {
  els.convList.replaceChildren();
  for (const [key, preset] of Object.entries(GAME_PRESETS)) {
    if (key === 'custom') continue;
    const val = cm360ToSens(key, dpi, cm360);
    const wrap = document.createElement('div');
    wrap.className = 'conv-item';
    const dt = document.createElement('dt');
    dt.textContent = preset.name;
    const dd = document.createElement('dd');
    dd.textContent = formatSens(key, val);
    wrap.append(dt, dd);
    els.convList.append(wrap);
  }
}

els.gameSelect.addEventListener('change', () => {
  const preset = GAME_PRESETS[els.gameSelect.value] ?? GAME_PRESETS.valorant;
  els.sensInput.value = String(preset.defaultSens);
  els.sensInput.step = els.gameSelect.value === 'custom' ? '0.5' : '0.01';
  syncSetup();
});

els.dpiInput.addEventListener('input', syncSetup);
els.sensInput.addEventListener('input', syncSetup);
els.form.addEventListener('change', syncSetup);

els.form.addEventListener('submit', (e) => {
  e.preventDefault();
  startTraining();
});

els.btnOverlayStart.addEventListener('click', startTraining);
els.btnRetry.addEventListener('click', startTraining);

function applyRecommendedSens(useDirectional) {
  if (!lastRecommendedCm360) return;
  const gameKey = els.gameSelect.value;
  const dpi = clamp(Number(els.dpiInput.value) || 800, 100, 20000);
  const preset = GAME_PRESETS[gameKey] ?? GAME_PRESETS.valorant;
  const newSens = cm360ToSens(gameKey, dpi, lastRecommendedCm360);
  els.sensInput.value = newSens.toFixed(preset.decimals);
  activeVectorMultipliers = useDirectional && lastRecommendedVectors ? [...lastRecommendedVectors] : null;
  startTraining();
}

els.btnApplyPv.addEventListener('click', () => applyRecommendedSens(true));
els.btnApplySens.addEventListener('click', () => applyRecommendedSens(false));
els.btnClearPv.addEventListener('click', () => {
  activeVectorMultipliers = null;
  syncSetup();
});
els.btnNextDrill.addEventListener('click', () => {
  const radio = document.querySelector(`input[name="mode"][value="${lastRecommendedDrillKey}"]`);
  if (radio) radio.checked = true;
  startTraining();
});

els.btnMute.addEventListener('click', () => {
  sound.muted = !sound.muted;
  els.btnMute.setAttribute('aria-pressed', String(sound.muted));
  els.btnMute.textContent = sound.muted ? 'Sound: Off' : 'Sound: On';
});

els.btnCrosshair.addEventListener('click', () => {
  els.chDialog.showModal();
});

const updateCrosshairInputs = () => {
  els.chSizeVal.textContent = els.chSize.value;
  els.chGapVal.textContent = els.chGap.value;
  syncSetup();
};

els.chColor.addEventListener('input', updateCrosshairInputs);
els.chSize.addEventListener('input', updateCrosshairInputs);
els.chGap.addEventListener('input', updateCrosshairInputs);
els.chDot.addEventListener('change', updateCrosshairInputs);

try {
  const saved = JSON.parse(localStorage.getItem('aimcalibrate_setup') || 'null');
  if (saved) {
    if (saved.gameKey && GAME_PRESETS[saved.gameKey]) els.gameSelect.value = saved.gameKey;
    if (saved.dpi >= 100) els.dpiInput.value = String(saved.dpi);
    if (saved.sens >= 0.01) els.sensInput.value = String(saved.sens);
  }
} catch {}

syncSetup();
