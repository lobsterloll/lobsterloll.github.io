import './style.css';
import { createFaceRig, createDefaultParams, SLIDER_DEFS, SLIDER_GROUPS } from './faceRig.js';
import { createSceneManager } from './sceneManager.js';
import { analyzePortraitPhoto } from './photoAnalyzer.js';
import { solveFaceParams } from './faceSolver.js';

const params = createDefaultParams();
let activeGroup = 'face';
let wireframeOn = false;

const canvas = document.getElementById('viewport');
const faceRig = createFaceRig();
const sceneMgr = createSceneManager(canvas, faceRig.root);

const tabBar = document.getElementById('tab-bar');
const slidersContainer = document.getElementById('sliders-container');
const statusBar = document.getElementById('status-bar');
const photoInput = document.getElementById('photo-input');
const dropZone = document.getElementById('drop-zone');
const previewCard = document.getElementById('photo-preview-card');
const previewCanvas = document.getElementById('landmark-preview');
const previewMetrics = document.getElementById('preview-metrics');
const presetInput = document.getElementById('preset-code-input');
const cropperBox = document.getElementById('cropper-box');
const cropCanvas = document.getElementById('crop-canvas');
const cropZoomInput = document.getElementById('crop-zoom');
const cropZoomVal = document.getElementById('crop-zoom-val');
const detectApplyBtn = document.getElementById('detect-apply-btn');
const changePhotoBtn = document.getElementById('change-photo-btn');
const solverModeSelect = document.getElementById('solver-mode');

let loadedImg = null;
let cropState = { zoom: 1, panX: 0, panY: 0, dragging: false, lastX: 0, lastY: 0 };

function setStatus(msg, tone = '') {
  statusBar.textContent = msg;
  statusBar.className = `status-bar ${tone}`.trim();
}

function encodePreset(p) {
  return btoa(unescape(encodeURIComponent(JSON.stringify(p))));
}

function decodePreset(code) {
  const parsed = JSON.parse(decodeURIComponent(escape(atob(code.trim()))));
  if (!parsed || typeof parsed !== 'object') throw new Error('Invalid preset');
  return parsed;
}

function syncPresetField() {
  presetInput.value = encodePreset(params);
}

function applyAll() {
  faceRig.applyParams(params);
  syncPresetField();
}

function renderTabs() {
  tabBar.innerHTML = '';
  for (const grp of SLIDER_GROUPS) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = `tab-btn${grp.id === activeGroup ? ' active' : ''}`;
    btn.textContent = grp.label;
    btn.setAttribute('role', 'tab');
    btn.setAttribute('aria-selected', String(grp.id === activeGroup));
    btn.addEventListener('click', () => {
      activeGroup = grp.id;
      renderTabs();
      renderSliders();
    });
    tabBar.appendChild(btn);
  }
}

function renderSliders() {
  slidersContainer.innerHTML = '';
  const defs = SLIDER_DEFS.filter((d) => d.group === activeGroup);

  for (const def of defs) {
    if (def.type === 'morph') {
      const row = document.createElement('div');
      row.className = 'slider-row';

      const head = document.createElement('div');
      head.className = 'slider-head';

      const label = document.createElement('label');
      label.htmlFor = `slider-${def.id}`;
      label.textContent = def.label;

      const valLabel = document.createElement('span');
      valLabel.className = 'slider-val';
      valLabel.title = 'Double-click to reset';
      valLabel.textContent = Math.round(params[def.id] * 100);

      head.append(label, valLabel);

      const input = document.createElement('input');
      input.type = 'range';
      input.id = `slider-${def.id}`;
      input.className = 'studio-range';
      input.min = String(def.min);
      input.max = String(def.max);
      input.step = String(def.step);
      input.value = String(params[def.id]);

      const syncRangeCSS = () => {
        input.style.setProperty('--attr-min', input.min);
        input.style.setProperty('--attr-max', input.max);
        input.style.setProperty('--control-value', input.value);
      };
      syncRangeCSS();

      input.addEventListener('input', () => {
        params[def.id] = parseFloat(input.value);
        valLabel.textContent = Math.round(params[def.id] * 100);
        syncRangeCSS();
        applyAll();
      });

      valLabel.addEventListener('dblclick', () => {
        params[def.id] = def.default;
        input.value = String(def.default);
        valLabel.textContent = Math.round(def.default * 100);
        syncRangeCSS();
        applyAll();
      });

      row.append(head, input);
      slidersContainer.appendChild(row);
    } else if (def.type === 'color') {
      const row = document.createElement('div');
      row.className = 'color-row';

      const label = document.createElement('label');
      label.htmlFor = `color-${def.id}`;
      label.textContent = def.label;

      const input = document.createElement('input');
      input.type = 'color';
      input.id = `color-${def.id}`;
      input.value = params[def.id];
      input.addEventListener('input', () => {
        params[def.id] = input.value;
        applyAll();
      });

      row.append(label, input);
      slidersContainer.appendChild(row);
    } else if (def.type === 'toggle') {
      const row = document.createElement('div');
      row.className = 'toggle-row';

      const label = document.createElement('label');
      label.htmlFor = `toggle-${def.id}`;
      label.textContent = def.label;

      const input = document.createElement('input');
      input.type = 'checkbox';
      input.id = `toggle-${def.id}`;
      input.checked = Boolean(params[def.id]);
      input.addEventListener('change', () => {
        params[def.id] = input.checked;
        applyAll();
      });

      row.append(label, input);
      slidersContainer.appendChild(row);
    }
  }
}

function drawCropRegion(targetCanvas, includeGuide) {
  if (!loadedImg) return;
  const ctx = targetCanvas.getContext('2d');
  const cw = targetCanvas.width;
  const ch = targetCanvas.height;
  ctx.clearRect(0, 0, cw, ch);
  ctx.fillStyle = '#0b0d12';
  ctx.fillRect(0, 0, cw, ch);

  const iw = loadedImg.naturalWidth || loadedImg.width;
  const ih = loadedImg.naturalHeight || loadedImg.height;
  const baseScale = Math.max(cw / iw, ch / ih);
  const scale = baseScale * cropState.zoom;

  const drawW = iw * scale;
  const drawH = ih * scale;
  const x = (cw - drawW) * 0.5 + cropState.panX * (cw / 220);
  const y = (ch - drawH) * 0.5 + cropState.panY * (ch / 220);
  ctx.drawImage(loadedImg, x, y, drawW, drawH);

  if (includeGuide) {
    ctx.save();
    ctx.strokeStyle = 'rgba(212, 175, 55, 0.75)';
    ctx.lineWidth = 1.5;
    ctx.setLineDash([5, 4]);
    ctx.beginPath();
    ctx.ellipse(cw * 0.5, ch * 0.5, cw * 0.28, ch * 0.37, 0, 0, Math.PI * 2);
    ctx.stroke();
    ctx.restore();
  }
}

function syncCropZoomSlider() {
  cropZoomInput.value = String(cropState.zoom);
  cropZoomVal.textContent = `${cropState.zoom.toFixed(1)}×`;
  cropZoomInput.style.setProperty('--attr-min', cropZoomInput.min);
  cropZoomInput.style.setProperty('--attr-max', cropZoomInput.max);
  cropZoomInput.style.setProperty('--control-value', cropZoomInput.value);
}

async function runDetectionOnCrop() {
  if (!loadedImg) return;
  const mode = solverModeSelect?.value || 'local';
  const offscreen = document.createElement('canvas');
  offscreen.width = 512;
  offscreen.height = 512;
  drawCropRegion(offscreen, false);

  if (mode === 'gpu') {
    setStatus('Sending cropped face to GPU Neural Server (localhost:8000)...');
    try {
      const blob = await new Promise((resolve) => offscreen.toBlob(resolve, 'image/png'));
      const form = new FormData();
      form.append('file', blob, 'face.png');
      const res = await fetch('http://localhost:8000/predict', { method: 'POST', body: form });
      if (!res.ok) throw new Error(`Server returned ${res.status}`);
      const data = await res.json();
      Object.assign(params, data.params);
      applyAll();
      renderSliders();
      setStatus(
        `GPU Neural Solver applied (${data.device}${data.checkpointLoaded ? '' : ', untrained weights'}).`,
        'success'
      );
    } catch (err) {
      setStatus(`GPU server unreachable at localhost:8000 (${err.message}).`, 'error');
    }
    return;
  }

  setStatus('Analyzing face in cropped frame...');
  try {
    const { landmarks, colors } = await analyzePortraitPhoto(offscreen, previewCanvas);
    const { params: solved, metrics } = solveFaceParams(landmarks);

    Object.assign(params, solved, colors);
    applyAll();
    renderSliders();

    previewCard.classList.remove('hidden');
    previewMetrics.textContent = `478 pts`;
    setStatus(
      `Generated! Face ratio ${metrics.faceHeightRatio}×${metrics.faceWidthRatio}. Fine-tune sliders or re-crop.`,
      'success'
    );
  } catch (err) {
    setStatus(err.message || 'Zoom in and center the face in the oval, then click Detect & Apply.', 'error');
  }
}

async function handlePhotoFile(file) {
  if (!file || !file.type.startsWith('image/')) {
    setStatus('Please select a valid PNG, JPG, or WebP image.', 'error');
    return;
  }

  const url = URL.createObjectURL(file);
  const img = new Image();

  img.onload = async () => {
    URL.revokeObjectURL(url);
    loadedImg = img;
    cropState = { zoom: 1, panX: 0, panY: 0, dragging: false, lastX: 0, lastY: 0 };
    syncCropZoomSlider();
    dropZone.classList.add('hidden');
    cropperBox.classList.remove('hidden');
    drawCropRegion(cropCanvas, true);
    await runDetectionOnCrop();
  };

  img.onerror = () => {
    URL.revokeObjectURL(url);
    setStatus('Could not load image file.', 'error');
  };

  img.src = url;
}

cropZoomInput.addEventListener('input', () => {
  cropState.zoom = parseFloat(cropZoomInput.value);
  syncCropZoomSlider();
  drawCropRegion(cropCanvas, true);
});

cropCanvas.addEventListener('wheel', (e) => {
  e.preventDefault();
  const delta = e.deltaY < 0 ? 0.18 : -0.18;
  cropState.zoom = Math.max(1, Math.min(5, Number((cropState.zoom + delta).toFixed(2))));
  syncCropZoomSlider();
  drawCropRegion(cropCanvas, true);
}, { passive: false });

cropCanvas.addEventListener('pointerdown', (e) => {
  cropState.dragging = true;
  cropState.lastX = e.clientX;
  cropState.lastY = e.clientY;
  cropCanvas.setPointerCapture(e.pointerId);
});

cropCanvas.addEventListener('pointermove', (e) => {
  if (!cropState.dragging) return;
  cropState.panX += e.clientX - cropState.lastX;
  cropState.panY += e.clientY - cropState.lastY;
  cropState.lastX = e.clientX;
  cropState.lastY = e.clientY;
  drawCropRegion(cropCanvas, true);
});

cropCanvas.addEventListener('pointerup', () => {
  cropState.dragging = false;
});

detectApplyBtn.addEventListener('click', runDetectionOnCrop);
changePhotoBtn.addEventListener('click', () => {
  photoInput.value = '';
  photoInput.click();
});

photoInput.addEventListener('change', (e) => {
  const file = e.target.files?.[0];
  if (file) handlePhotoFile(file);
});

dropZone.addEventListener('dragover', (e) => {
  e.preventDefault();
  dropZone.classList.add('drag-over');
});

dropZone.addEventListener('dragleave', () => {
  dropZone.classList.remove('drag-over');
});

dropZone.addEventListener('drop', (e) => {
  e.preventDefault();
  dropZone.classList.remove('drag-over');
  const file = e.dataTransfer?.files?.[0];
  if (file) handlePhotoFile(file);
});

// Camera & Lighting buttons
document.querySelectorAll('[data-cam]').forEach((btn) => {
  btn.addEventListener('click', () => {
    document.querySelectorAll('[data-cam]').forEach((b) => b.classList.remove('active'));
    btn.classList.add('active');
    sceneMgr.setCameraPreset(btn.dataset.cam);
  });
});

document.querySelectorAll('[data-light]').forEach((btn) => {
  btn.addEventListener('click', () => {
    document.querySelectorAll('[data-light]').forEach((b) => b.classList.remove('active'));
    btn.classList.add('active');
    sceneMgr.setLightingPreset(btn.dataset.light);
  });
});

document.getElementById('wireframe-btn').addEventListener('click', (e) => {
  wireframeOn = !wireframeOn;
  e.currentTarget.classList.toggle('active', wireframeOn);
  faceRig.setWireframe(wireframeOn);
});

// Preset & Action buttons
document.getElementById('copy-code-btn').addEventListener('click', async () => {
  try {
    await navigator.clipboard.writeText(presetInput.value);
    setStatus('Preset code copied to clipboard.', 'success');
  } catch {
    presetInput.select();
    setStatus('Preset code selected — press Ctrl+C to copy.');
  }
});

document.getElementById('apply-code-btn').addEventListener('click', () => {
  try {
    const decoded = decodePreset(presetInput.value);
    for (const def of SLIDER_DEFS) {
      if (def.id in decoded) {
        params[def.id] = decoded[def.id];
      }
    }
    applyAll();
    renderSliders();
    setStatus('Applied preset code!', 'success');
  } catch {
    setStatus('Invalid preset code.', 'error');
  }
});

document.getElementById('randomize-btn').addEventListener('click', () => {
  for (const def of SLIDER_DEFS) {
    if (def.type === 'morph') {
      params[def.id] = Number(((Math.random() * 2 - 1) * 0.65).toFixed(2));
    }
  }
  applyAll();
  renderSliders();
  setStatus('Randomized facial features.');
});

document.getElementById('reset-btn').addEventListener('click', () => {
  Object.assign(params, createDefaultParams());
  applyAll();
  renderSliders();
  setStatus('Reset to neutral base head.');
});

document.getElementById('export-glb-btn').addEventListener('click', () => {
  sceneMgr.exportGLB('custom-character-face.glb');
  setStatus('Exported custom-character-face.glb', 'success');
});

renderTabs();
renderSliders();
applyAll();
