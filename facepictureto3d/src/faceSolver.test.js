import { describe, it, expect } from 'vitest';
import { solveFaceParams } from './faceSolver.js';

function makeSyntheticLandmarks(overrides = {}) {
  const lm = Array.from({ length: 478 }, () => ({ x: 0.5, y: 0.5, z: 0 }));

  // Neutral eye centers at x = 0.425 and 0.575 => IOD = 0.15
  lm[33] = { x: 0.39, y: 0.45, z: 0 };
  lm[133] = { x: 0.46, y: 0.45, z: 0 };
  lm[159] = { x: 0.425, y: 0.439, z: 0 };
  lm[145] = { x: 0.425, y: 0.461, z: 0 };

  lm[362] = { x: 0.54, y: 0.45, z: 0 };
  lm[263] = { x: 0.61, y: 0.45, z: 0 };
  lm[386] = { x: 0.575, y: 0.439, z: 0 };
  lm[374] = { x: 0.575, y: 0.461, z: 0 };

  // Face contour
  lm[10] = { x: 0.5, y: 0.27, z: 0 };
  lm[152] = { x: 0.5, y: 0.70, z: 0 };
  lm[234] = { x: 0.333, y: 0.48, z: 0 };
  lm[454] = { x: 0.667, y: 0.48, z: 0 };
  lm[172] = { x: 0.37, y: 0.61, z: 0 };
  lm[397] = { x: 0.63, y: 0.61, z: 0 };
  lm[149] = { x: 0.445, y: 0.68, z: 0 };
  lm[378] = { x: 0.555, y: 0.68, z: 0 };
  lm[123] = { x: 0.345, y: 0.52, z: 0 };
  lm[352] = { x: 0.655, y: 0.52, z: 0 };

  // Brows
  lm[107] = { x: 0.46, y: 0.41, z: 0 };
  lm[105] = { x: 0.425, y: 0.402, z: 0 };
  lm[70] = { x: 0.38, y: 0.41, z: 0 };
  lm[336] = { x: 0.54, y: 0.41, z: 0 };
  lm[334] = { x: 0.575, y: 0.402, z: 0 };
  lm[300] = { x: 0.62, y: 0.41, z: 0 };

  // Nose
  lm[168] = { x: 0.5, y: 0.43, z: -0.01 };
  lm[6] = { x: 0.5, y: 0.45, z: -0.015 };
  lm[197] = { x: 0.5, y: 0.49, z: -0.03 };
  lm[1] = { x: 0.5, y: 0.54, z: -0.045 };
  lm[2] = { x: 0.5, y: 0.555, z: -0.02 };
  lm[129] = { x: 0.455, y: 0.55, z: 0 };
  lm[358] = { x: 0.545, y: 0.55, z: 0 };

  // Mouth
  lm[61] = { x: 0.438, y: 0.605, z: 0 };
  lm[291] = { x: 0.562, y: 0.605, z: 0 };
  lm[0] = { x: 0.5, y: 0.588, z: 0 };
  lm[13] = { x: 0.5, y: 0.602, z: 0 };
  lm[14] = { x: 0.5, y: 0.608, z: 0 };
  lm[17] = { x: 0.5, y: 0.625, z: 0 };

  for (const [idx, pt] of Object.entries(overrides)) {
    lm[Number(idx)] = { ...lm[Number(idx)], ...pt };
  }
  return lm;
}

describe('solveFaceParams', () => {
  it('throws on invalid or incomplete landmarks', () => {
    expect(() => solveFaceParams([])).toThrow();
    expect(() => solveFaceParams(null)).toThrow();
  });

  it('produces bounded [-1, 1] parameters for a neutral synthetic face', () => {
    const { params, metrics } = solveFaceParams(makeSyntheticLandmarks());
    expect(metrics.iod).toBeGreaterThan(0.1);
    for (const val of Object.values(params)) {
      expect(val).toBeGreaterThanOrEqual(-1);
      expect(val).toBeLessThanOrEqual(1);
    }
    expect(Math.abs(params.faceWidth)).toBeLessThan(0.25);
  });

  it('increases faceWidth when cheekbones are wider', () => {
    const neutral = solveFaceParams(makeSyntheticLandmarks()).params;
    const wide = solveFaceParams(
      makeSyntheticLandmarks({
        234: { x: 0.28, y: 0.48, z: 0 },
        454: { x: 0.72, y: 0.48, z: 0 },
      })
    ).params;
    expect(wide.faceWidth).toBeGreaterThan(neutral.faceWidth);
  });

  it('is invariant to head roll in the XY plane', () => {
    const base = makeSyntheticLandmarks();
    const angle = 0.25; // ~14 degrees roll
    const cos = Math.cos(angle);
    const sin = Math.sin(angle);
    const rolled = base.map((pt) => {
      const dx = pt.x - 0.5;
      const dy = pt.y - 0.5;
      return { x: 0.5 + dx * cos - dy * sin, y: 0.5 + dx * sin + dy * cos, z: pt.z };
    });

    const pBase = solveFaceParams(base).params;
    const pRolled = solveFaceParams(rolled).params;
    expect(pRolled.faceWidth).toBeCloseTo(pBase.faceWidth, 3);
    expect(pRolled.noseWidth).toBeCloseTo(pBase.noseWidth, 3);
    expect(pRolled.mouthWidth).toBeCloseTo(pBase.mouthWidth, 3);
  });
});
