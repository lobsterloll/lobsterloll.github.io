/**
 * Face-to-Parameter Solver (Where Winds Meet-style 3D landmark -> slider translator).
 * Pure, deterministic math: normalizes 468/478 MediaPipe 3D face landmarks by head
 * roll and inter-ocular distance, extracts anatomical ratios, and maps them to
 * stylized [-1, 1] blendshape weights.
 */

function dist2D(a, b) {
  return Math.hypot(a.x - b.x, a.y - b.y);
}

function dist3D(a, b) {
  return Math.hypot(a.x - b.x, a.y - b.y, (a.z ?? 0) - (b.z ?? 0));
}

function clamp(v, min, max) {
  return Math.max(min, Math.min(max, v));
}

/**
 * Map a measured ratio relative to an anthropometric neutral mean into [-1, 1].
 */
function ratioToSlider(value, neutral, sensitivity, stylize = 0.88) {
  const raw = ((value - neutral) / sensitivity) * stylize;
  return clamp(Number(raw.toFixed(3)), -1, 1);
}

/**
 * Rotate landmarks in XY plane so the inter-ocular axis is horizontal.
 */
function alignRoll(landmarks) {
  const rEyeCenter = {
    x: (landmarks[33].x + landmarks[133].x) * 0.5,
    y: (landmarks[33].y + landmarks[133].y) * 0.5,
  };
  const lEyeCenter = {
    x: (landmarks[263].x + landmarks[362].x) * 0.5,
    y: (landmarks[263].y + landmarks[362].y) * 0.5,
  };

  const dx = lEyeCenter.x - rEyeCenter.x;
  const dy = lEyeCenter.y - rEyeCenter.y;
  const angle = Math.atan2(dy, dx);
  const cos = Math.cos(-angle);
  const sin = Math.sin(-angle);

  const cx = (rEyeCenter.x + lEyeCenter.x) * 0.5;
  const cy = (rEyeCenter.y + lEyeCenter.y) * 0.5;

  return landmarks.map((pt) => {
    const px = pt.x - cx;
    const py = pt.y - cy;
    return {
      x: px * cos - py * sin,
      y: px * sin + py * cos,
      z: pt.z ?? 0,
    };
  });
}

/**
 * Solve character creator morph parameters from MediaPipe 3D face landmarks.
 * @param {Array<{x: number, y: number, z?: number}>} rawLandmarks
 * @param {{ stylize?: number }} [options]
 * @returns {{ params: Record<string, number>, metrics: Record<string, number> }}
 */
export function solveFaceParams(rawLandmarks, options = {}) {
  if (!Array.isArray(rawLandmarks) || rawLandmarks.length < 468) {
    throw new Error('Expected at least 468 MediaPipe face landmarks');
  }

  const stylize = options.stylize ?? 0.88;
  const lm = alignRoll(rawLandmarks);

  // Reference scale: inter-pupillary / eye-center distance (IOD)
  const rEyeCenter = {
    x: (lm[33].x + lm[133].x) * 0.5,
    y: (lm[33].y + lm[133].y) * 0.5,
    z: ((lm[33].z ?? 0) + (lm[133].z ?? 0)) * 0.5,
  };
  const lEyeCenter = {
    x: (lm[263].x + lm[362].x) * 0.5,
    y: (lm[263].y + lm[362].y) * 0.5,
    z: ((lm[263].z ?? 0) + (lm[362].z ?? 0)) * 0.5,
  };

  const iod = Math.max(1e-5, dist2D(rEyeCenter, lEyeCenter));
  const eyeLineY = (rEyeCenter.y + lEyeCenter.y) * 0.5;

  // Face & Jaw proportions (normalized by IOD)
  const faceWidthRatio = dist2D(lm[234], lm[454]) / iod;
  const faceHeightRatio = dist2D(lm[10], lm[152]) / iod;
  const jawWidthRatio = dist2D(lm[172], lm[397]) / iod;
  const chinHeightRatio = Math.abs(lm[152].y - lm[17].y) / iod;
  const chinWidthRatio = dist2D(lm[149], lm[378]) / iod;
  const cheekWidthRatio = dist2D(lm[123], lm[352]) / iod;
  const cheekHeightRatio = (eyeLineY - (lm[123].y + lm[352].y) * 0.5) / iod;

  // Eye proportions
  const rEyeW = dist2D(lm[33], lm[133]);
  const lEyeW = dist2D(lm[263], lm[362]);
  const rEyeH = dist2D(lm[159], lm[145]);
  const lEyeH = dist2D(lm[386], lm[374]);
  const eyeAspectRatio = ((rEyeH / Math.max(1e-5, rEyeW)) + (lEyeH / Math.max(1e-5, lEyeW))) * 0.5;
  const innerEyeSpacingRatio = dist2D(lm[133], lm[362]) / iod;

  // Canthal tilt: outer corner higher (smaller Y in image coords) than inner corner => positive
  const rTilt = (lm[133].y - lm[33].y) / Math.max(1e-5, rEyeW);
  const lTilt = (lm[362].y - lm[263].y) / Math.max(1e-5, lEyeW);
  const canthalTilt = (rTilt + lTilt) * 0.5;

  // Eye vertical position relative to total face height
  const eyeVerticalPos = (eyeLineY - lm[10].y) / Math.max(1e-5, lm[152].y - lm[10].y);

  // Eyebrow proportions
  const browToEyeRatio =
    ((rEyeCenter.y - lm[105].y) + (lEyeCenter.y - lm[334].y)) * 0.5 / iod;
  const browArchRatio =
    (((lm[107].y + lm[70].y) * 0.5 - lm[105].y) +
      ((lm[336].y + lm[300].y) * 0.5 - lm[334].y)) *
    0.5 /
    iod;
  const browTiltRatio =
    ((lm[107].y - lm[70].y) + (lm[336].y - lm[300].y)) * 0.5 / iod;

  // Nose proportions
  const noseLengthRatio = Math.abs(lm[2].y - lm[168].y) / iod;
  const noseWidthRatio = dist2D(lm[129], lm[358]) / iod;
  const noseBridgeDepth = ((lm[168].z - lm[197].z) + (lm[6].z - lm[1].z) * 0.5) / iod;
  const noseTipLift = (lm[2].y - lm[1].y) / iod;

  // Mouth proportions
  const mouthWidthRatio = dist2D(lm[61], lm[291]) / iod;
  const lipThicknessRatio = (dist2D(lm[0], lm[13]) + dist2D(lm[14], lm[17])) / iod;
  const mouthCenterY = (lm[13].y + lm[14].y) * 0.5;
  const mouthHeightRatio = (lm[2].y - mouthCenterY) / iod; // negative when mouth is lower
  const mouthCornerTiltRatio =
    (mouthCenterY - (lm[61].y + lm[291].y) * 0.5) / iod;

  const params = {
    faceWidth: ratioToSlider(faceWidthRatio, 2.22, 0.28, stylize),
    faceLength: ratioToSlider(faceHeightRatio, 2.85, 0.35, stylize),
    jawWidth: ratioToSlider(jawWidthRatio, 1.72, 0.24, stylize),
    chinHeight: ratioToSlider(chinHeightRatio, 0.56, 0.14, stylize),
    chinWidth: ratioToSlider(chinWidthRatio, 0.72, 0.16, stylize),
    cheekboneWidth: ratioToSlider(cheekWidthRatio, 2.08, 0.25, stylize),
    cheekboneHeight: ratioToSlider(cheekHeightRatio, -0.45, 0.12, stylize),

    eyeSize: ratioToSlider(eyeAspectRatio, 0.32, 0.10, stylize),
    eyeSpacing: ratioToSlider(innerEyeSpacingRatio, 0.54, 0.10, stylize),
    eyeTilt: ratioToSlider(canthalTilt, 0.04, 0.12, stylize),
    eyeHeight: ratioToSlider(0.42 - eyeVerticalPos, 0.0, 0.08, stylize),

    browHeight: ratioToSlider(browToEyeRatio, 0.31, 0.09, stylize),
    browArch: ratioToSlider(browArchRatio, 0.06, 0.05, stylize),
    browTilt: ratioToSlider(browTiltRatio, 0.03, 0.08, stylize),

    noseLength: ratioToSlider(noseLengthRatio, 0.80, 0.14, stylize),
    noseWidth: ratioToSlider(noseWidthRatio, 0.62, 0.12, stylize),
    noseBridge: ratioToSlider(noseBridgeDepth, 0.14, 0.08, stylize),
    noseTipHeight: ratioToSlider(noseTipLift, 0.09, 0.06, stylize),

    mouthWidth: ratioToSlider(mouthWidthRatio, 0.82, 0.15, stylize),
    lipThickness: ratioToSlider(lipThicknessRatio, 0.24, 0.09, stylize),
    mouthHeight: ratioToSlider(mouthHeightRatio, -0.34, 0.08, stylize),
    mouthCornerTilt: ratioToSlider(mouthCornerTiltRatio, 0.0, 0.06, stylize),
  };

  return {
    params,
    metrics: {
      iod: Number(iod.toFixed(4)),
      faceWidthRatio: Number(faceWidthRatio.toFixed(2)),
      faceHeightRatio: Number(faceHeightRatio.toFixed(2)),
      eyeAspectRatio: Number(eyeAspectRatio.toFixed(2)),
      noseWidthRatio: Number(noseWidthRatio.toFixed(2)),
      mouthWidthRatio: Number(mouthWidthRatio.toFixed(2)),
    },
  };
}
