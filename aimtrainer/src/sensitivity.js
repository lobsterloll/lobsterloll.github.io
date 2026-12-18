export const GAME_PRESETS = {
  valorant: { name: 'Valorant', yaw: 0.07, defaultSens: 0.35, decimals: 3, unit: '' },
  cs2: { name: 'CS2 / Source', yaw: 0.022, defaultSens: 1.1, decimals: 2, unit: '' },
  apex: { name: 'Apex Legends', yaw: 0.022, defaultSens: 1.4, decimals: 2, unit: '' },
  overwatch: { name: 'Overwatch 2', yaw: 0.0066, defaultSens: 4.5, decimals: 2, unit: '' },
  fortnite: { name: 'Fortnite (%)', yaw: 0.005555, defaultSens: 6.5, decimals: 1, unit: '%' },
  custom: { name: 'Custom (cm/360°)', yaw: null, defaultSens: 40, decimals: 1, unit: ' cm' },
};

// 8 directional sectors ordered counter-clockwise from East (0 deg)
export const VECTOR_SECTORS = [
  { key: 'E', label: 'Right (E)', angleDeg: 0 },
  { key: 'NE', label: 'Up-Right (NE)', angleDeg: 45 },
  { key: 'N', label: 'Up (N)', angleDeg: 90 },
  { key: 'NW', label: 'Up-Left (NW)', angleDeg: 135 },
  { key: 'W', label: 'Left (W)', angleDeg: 180 },
  { key: 'SW', label: 'Down-Left (SW)', angleDeg: 225 },
  { key: 'S', label: 'Down (S)', angleDeg: 270 },
  { key: 'SE', label: 'Down-Right (SE)', angleDeg: 315 },
];

const CM_PER_INCH = 2.54;

export function clamp(val, min, max) {
  return Math.min(max, Math.max(min, val));
}

export function sensToCm360(gameKey, dpi, sens) {
  const safeDpi = Math.max(50, Number(dpi) || 800);
  const safeSens = Math.max(0.001, Number(sens) || 1);
  if (gameKey === 'custom') {
    return clamp(safeSens, 3, 150);
  }
  const preset = GAME_PRESETS[gameKey] ?? GAME_PRESETS.valorant;
  const degPerCount = safeSens * preset.yaw;
  const countsPer360 = 360 / degPerCount;
  return (countsPer360 / safeDpi) * CM_PER_INCH;
}

export function cm360ToSens(gameKey, dpi, cm360) {
  const safeDpi = Math.max(50, Number(dpi) || 800);
  const safeCm = Math.max(3, Number(cm360) || 40);
  if (gameKey === 'custom') {
    return safeCm;
  }
  const preset = GAME_PRESETS[gameKey] ?? GAME_PRESETS.valorant;
  const countsPer360 = (safeCm / CM_PER_INCH) * safeDpi;
  const degPerCount = 360 / countsPer360;
  return degPerCount / preset.yaw;
}

export function degreesPerCount(cm360, dpi) {
  const safeDpi = Math.max(50, Number(dpi) || 800);
  const safeCm = Math.max(3, Number(cm360) || 40);
  const countsPer360 = (safeCm / CM_PER_INCH) * safeDpi;
  return 360 / countsPer360;
}

export function formatSens(gameKey, sens) {
  const preset = GAME_PRESETS[gameKey] ?? GAME_PRESETS.valorant;
  return `${sens.toFixed(preset.decimals)}${preset.unit}`;
}

export function angleToSectorIndex(angleDeg) {
  const norm = ((angleDeg % 360) + 360) % 360;
  return Math.round(norm / 45) % 8;
}

/**
 * Interpolates 8-direction vector multipliers for any instantaneous movement angle.
 */
export function sampleVectorMultiplier(multipliers, angleDeg) {
  if (!multipliers || multipliers.length !== 8) return 1;
  const norm = ((angleDeg % 360) + 360) % 360;
  const exact = norm / 45;
  const i0 = Math.floor(exact) % 8;
  const i1 = (i0 + 1) % 8;
  const t = exact - Math.floor(exact);
  return multipliers[i0] * (1 - t) + multipliers[i1] * t;
}

function mean(arr) {
  if (!arr.length) return 0;
  return arr.reduce((sum, v) => sum + v, 0) / arr.length;
}

/**
 * Computes an 8-direction sensitivity profile + global cm/360 baseline
 * from ballistic flick endpoints, micro-jitter, and tracking telemetry.
 */
export function calculateRecommendation(currentCm360, stats) {
  const flicks = stats.flicks || [];
  const tracking = stats.tracking || { samples: 0, onTargetSamples: 0, meanLeadLagDeg: 0, rmsErrorDeg: 0 };

  const avgSignedBias = flicks.length ? mean(flicks.map((f) => f.effectiveBias)) : 0;
  const avgTtkMs = flicks.length ? mean(flicks.map((f) => f.ttkMs)) : 0;
  const avgFlickTimeMs = flicks.length ? mean(flicks.map((f) => f.flickTimeMs ?? f.ttkMs)) : 0;
  const avgSettleTimeMs = flicks.length ? mean(flicks.map((f) => f.settleTimeMs ?? 0)) : 0;
  const avgJitterDeg = flicks.length ? mean(flicks.map((f) => f.jitterDeg)) : 0;

  const trackOnTargetPct = tracking.samples > 0
    ? (tracking.onTargetSamples / tracking.samples) * 100
    : null;

  // Empirical bracketing: if calibration tested multiple sensScale values (e.g. 0.8x, 1.0x, 1.2x),
  // score each speed by accuracy-adjusted TTK + ballistic bias + micro-jitter.
  const bracketBuckets = new Map();
  for (const f of flicks) {
    const scale = f.sensScale ?? 1;
    if (!bracketBuckets.has(scale)) bracketBuckets.set(scale, []);
    bracketBuckets.get(scale).push(f);
  }

  let cmMultiplier;
  if (bracketBuckets.size >= 2) {
    let bestScale = 1;
    let bestScore = Infinity;
    for (const [scale, group] of bracketBuckets.entries()) {
      const hitRate = group.filter((g) => g.hit).length / group.length;
      const groupTtk = mean(group.map((g) => g.ttkMs));
      const groupJitter = mean(group.map((g) => g.jitterDeg));
      const groupAbsBias = mean(group.map((g) => Math.abs(g.effectiveBias)));
      const score = (groupTtk / Math.max(0.35, hitRate)) + groupJitter * 90 + groupAbsBias * 180;
      if (score < bestScore) {
        bestScore = score;
        bestScale = scale;
      }
    }
    // Convert best speed scale (higher scale = faster sens = lower cm/360) and refine with ballistic bias
    const bracketCmMult = 1 / bestScale;
    const fineAdjust = avgSignedBias * 0.35;
    cmMultiplier = clamp(bracketCmMult + fineAdjust, 0.65, 1.55);
  } else {
    const flickAdjust = avgSignedBias * 0.8;
    const jitterPenalty = avgJitterDeg > 0.5 ? clamp((avgJitterDeg - 0.5) * 0.12, 0, 0.12) : 0;
    const trackingAdjust = tracking.samples >= 30
      ? clamp(tracking.meanLeadLagDeg * 0.035, -0.08, 0.08)
      : 0;
    cmMultiplier = clamp(1 + flickAdjust + jitterPenalty + trackingAdjust, 0.65, 1.55);
  }

  const recommendedCm360 = clamp(currentCm360 * cmMultiplier, 8, 110);

  // Build 8-direction profile relative to the user's current sensitivity
  const buckets = Array.from({ length: 8 }, () => []);
  for (const f of flicks) {
    if (typeof f.dirDeg === 'number') {
      buckets[angleToSectorIndex(f.dirDeg)].push(f);
    }
  }

  const rawBiases = buckets.map((bucket) => (bucket.length ? mean(bucket.map((f) => f.effectiveBias)) : null));

  // Fill any empty directional sectors by circularly interpolating neighbors or falling back to global bias
  const vectors = VECTOR_SECTORS.map((sec, idx) => {
    let bias = rawBiases[idx];
    if (bias === null) {
      const prev = rawBiases[(idx + 7) % 8];
      const next = rawBiases[(idx + 1) % 8];
      if (prev !== null && next !== null) bias = (prev + next) / 2;
      else if (prev !== null) bias = prev;
      else if (next !== null) bias = next;
      else bias = avgSignedBias;
    }

    // Positive bias (overshoot) -> multiplier < 1 (slow down that axis);
    // Negative bias (undershoot) -> multiplier > 1 (speed up that axis).
    const sensMultiplier = clamp(1 / (1 + bias * 0.82), 0.72, 1.38);
    return {
      ...sec,
      samples: buckets[idx].length,
      biasPct: bias * 100,
      sensMultiplier,
    };
  });

  // Normalized multipliers relative to the new recommended baseline so average multiplier ≈ 1.0
  const avgVecMult = mean(vectors.map((v) => v.sensMultiplier)) || 1;
  const normalizedMultipliers = vectors.map((v) => clamp(v.sensMultiplier / avgVecMult, 0.75, 1.35));
  vectors.forEach((v, i) => {
    v.relativeMultiplier = normalizedMultipliers[i];
  });

  const sortedByAbsBias = [...vectors].sort((a, b) => Math.abs(a.biasPct) - Math.abs(b.biasPct));
  const strongestVector = sortedByAbsBias[0];
  const weakestVector = sortedByAbsBias[sortedByAbsBias.length - 1];

  const recommendedDrill = pickRecommendedDrill({
    avgJitterDeg,
    avgSettleTimeMs,
    avgSignedBias,
    trackOnTargetPct,
    strongestVector,
    weakestVector,
  });

  const sampleScore = flicks.length + (tracking.samples > 30 ? 8 : 0);
  const confidence = sampleScore >= 22 ? 'High' : sampleScore >= 10 ? 'Medium' : 'Low';
  const biasPct = avgSignedBias * 100;
  const diagnosis = buildDiagnosis(biasPct, avgJitterDeg, tracking, cmMultiplier, strongestVector, weakestVector);

  return {
    recommendedCm360,
    cmMultiplier,
    confidence,
    avgSignedBias,
    biasPct,
    avgTtkMs,
    avgFlickTimeMs,
    avgSettleTimeMs,
    avgJitterDeg,
    trackOnTargetPct,
    vectors,
    normalizedMultipliers,
    strongestVector,
    weakestVector,
    recommendedDrill,
    diagnosis,
  };
}

export function getRankTier(score) {
  if (score >= 45000) return { tier: 'Grandmaster', color: '#e11d48' };
  if (score >= 30000) return { tier: 'Master', color: '#9333ea' };
  if (score >= 20000) return { tier: 'Diamond', color: '#0284c7' };
  if (score >= 12000) return { tier: 'Platinum', color: '#059669' };
  if (score >= 6000) return { tier: 'Gold', color: '#d97706' };
  if (score >= 2500) return { tier: 'Silver', color: '#475569' };
  return { tier: 'Bronze', color: '#b45309' };
}

function pickRecommendedDrill({ avgJitterDeg, avgSettleTimeMs, avgSignedBias, trackOnTargetPct, strongestVector, weakestVector }) {
  if (trackOnTargetPct !== null && trackOnTargetPct < 55) {
    return { key: 'tracking', name: 'Strafetrack (30s)', reason: 'Tracking on-target % is your biggest opportunity.' };
  }
  if (avgJitterDeg > 0.65 || avgSettleTimeMs > 175) {
    return { key: 'sixshot', name: 'Sixshot (30s)', reason: 'Tiny 6-target precision drills will cut your settle time and micro-jitter.' };
  }
  if (strongestVector && weakestVector && Math.abs(weakestVector.biasPct - strongestVector.biasPct) > 8) {
    return { key: 'vector', name: 'Spidershot 360° (30s)', reason: `Equalize directional asymmetry on your ${weakestVector.key} axis.` };
  }
  if (Math.abs(avgSignedBias) > 0.08) {
    return { key: 'reflex', name: 'Reflex Dots (30s)', reason: 'Build cleaner initial ballistic stops under time pressure.' };
  }
  return { key: 'gridshot', name: 'Gridshot (30s)', reason: 'Push raw target-switching speed and rhythm.' };
}

function buildDiagnosis(biasPct, avgJitterDeg, tracking, cmMultiplier, strongest, weakest) {
  const parts = [];

  if (biasPct > 4) {
    parts.push(`Overall ballistic overshoot (+${biasPct.toFixed(1)}%) indicates your baseline sensitivity is slightly fast.`);
  } else if (biasPct < -4) {
    parts.push(`Overall ballistic undershoot (${biasPct.toFixed(1)}%) indicates your baseline sensitivity is slightly slow.`);
  } else {
    parts.push(`Overall flick distance is well balanced (${biasPct >= 0 ? '+' : ''}${biasPct.toFixed(1)}% bias).`);
  }

  if (weakest && strongest && Math.abs(weakest.biasPct - strongest.biasPct) > 5) {
    const dirNote = weakest.biasPct > 0 ? 'overshoot' : 'undershoot';
    parts.push(`Directional analysis detected asymmetry: ${strongest.key} is your cleanest axis (${strongest.biasPct >= 0 ? '+' : ''}${strongest.biasPct.toFixed(1)}%), while ${weakest.key} shows ${Math.abs(weakest.biasPct).toFixed(1)}% ${dirNote}.`);
  }

  if (tracking.samples >= 30 && Math.abs(tracking.meanLeadLagDeg) > 0.6) {
    parts.push(tracking.meanLeadLagDeg < 0
      ? 'Tracking lagged behind moving targets.'
      : 'Tracking over-corrected ahead of moving targets.');
  }

  const sensPctChange = ((1 / cmMultiplier) - 1) * 100;
  if (Math.abs(sensPctChange) >= 3) {
    parts.push(sensPctChange < 0
      ? `Recommended baseline is ~${Math.abs(sensPctChange).toFixed(0)}% slower, with per-vector scaling to equalize all 8 directions.`
      : `Recommended baseline is ~${sensPctChange.toFixed(0)}% faster, with per-vector scaling to equalize all 8 directions.`);
  }

  return parts.join(' ');
}
