import { FaceLandmarker, FilesetResolver } from '@mediapipe/tasks-vision';

let landmarkerPromise = null;

async function getLandmarker() {
  if (!landmarkerPromise) {
    landmarkerPromise = (async () => {
      const vision = await FilesetResolver.forVisionTasks('./wasm');
      return FaceLandmarker.createFromOptions(vision, {
        baseOptions: {
          modelAssetPath: './models/face_landmarker.task',
          delegate: 'GPU',
        },
        runningMode: 'IMAGE',
        numFaces: 1,
        minFaceDetectionConfidence: 0.25,
        minFacePresenceConfidence: 0.25,
        outputFaceBlendshapes: false,
        outputFacialTransformationMatrixes: false,
      });
    })();
  }
  return landmarkerPromise;
}

function rgbToHex(r, g, b) {
  const toHex = (n) => Math.max(0, Math.min(255, Math.round(n))).toString(16).padStart(2, '0');
  return `#${toHex(r)}${toHex(g)}${toHex(b)}`;
}

/**
 * Sample median-like average RGB around normalized landmark indices.
 */
function sampleRegionColor(ctx, width, height, landmarks, indices, radius = 3) {
  const samplesR = [];
  const samplesG = [];
  const samplesB = [];

  for (const idx of indices) {
    const pt = landmarks[idx];
    if (!pt) continue;
    const cx = Math.round(pt.x * width);
    const cy = Math.round(pt.y * height);
    const x0 = Math.max(0, cx - radius);
    const y0 = Math.max(0, cy - radius);
    const w = Math.min(width - x0, radius * 2 + 1);
    const h = Math.min(height - y0, radius * 2 + 1);
    if (w <= 0 || h <= 0) continue;

    const data = ctx.getImageData(x0, y0, w, h).data;
    for (let i = 0; i < data.length; i += 4) {
      samplesR.push(data[i]);
      samplesG.push(data[i + 1]);
      samplesB.push(data[i + 2]);
    }
  }

  if (samplesR.length === 0) return null;
  samplesR.sort((a, b) => a - b);
  samplesG.sort((a, b) => a - b);
  samplesB.sort((a, b) => a - b);
  const mid = Math.floor(samplesR.length / 2);
  return rgbToHex(samplesR[mid], samplesG[mid], samplesB[mid]);
}

/**
 * Detect face landmarks on a cropped portrait canvas, extract colors, and draw overlay.
 * @param {HTMLCanvasElement} cropCanvas
 * @param {HTMLCanvasElement} previewCanvas
 */
export async function analyzePortraitPhoto(cropCanvas, previewCanvas) {
  const landmarker = await getLandmarker();
  const result = landmarker.detect(cropCanvas);

  if (!result.faceLandmarks || result.faceLandmarks.length === 0) {
    throw new Error('No face detected here — zoom in and center the face in the oval, then try again.');
  }

  const landmarks = result.faceLandmarks[0];
  const sCtx = cropCanvas.getContext('2d', { willReadFrequently: true });
  const w = cropCanvas.width;
  const h = cropCanvas.height;

  const skinColor =
    sampleRegionColor(sCtx, w, h, landmarks, [117, 346, 151, 50, 280], 4) ||
    '#e6bfa8';
  const lipColor =
    sampleRegionColor(sCtx, w, h, landmarks, [0, 17, 37, 267, 84, 314], 2) ||
    '#b85c5c';
  const browColor =
    sampleRegionColor(sCtx, w, h, landmarks, [105, 334, 70, 300], 2) ||
    '#221c1a';

  // Draw preview + landmark mesh onto the visible preview canvas
  const pCtx = previewCanvas.getContext('2d');
  const pw = previewCanvas.width;
  const ph = previewCanvas.height;
  pCtx.clearRect(0, 0, pw, ph);
  pCtx.drawImage(cropCanvas, 0, 0, pw, ph);

  pCtx.fillStyle = 'rgba(212, 175, 55, 0.8)';
  for (let i = 0; i < landmarks.length; i += 2) {
    const pt = landmarks[i];
    pCtx.fillRect(pt.x * pw - 1, pt.y * ph - 1, 2, 2);
  }

  return {
    landmarks,
    colors: { skinColor, lipColor, browColor },
  };
}
