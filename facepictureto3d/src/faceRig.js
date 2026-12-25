import * as THREE from 'three';

/**
 * Character creator slider definitions (Where Winds Meet-style parametric rig).
 * Shape sliders map to signed morph targets in [-1, 1].
 * Style sliders map to material colors / toggles.
 */
export const SLIDER_GROUPS = [
  { id: 'face', label: 'Face & Jaw' },
  { id: 'eyes', label: 'Eyes & Brows' },
  { id: 'nose', label: 'Nose' },
  { id: 'mouth', label: 'Mouth' },
  { id: 'style', label: 'Style & Skin' },
];

export const SLIDER_DEFS = [
  // Face & Jaw
  { id: 'faceWidth', label: 'Face Width', group: 'face', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'faceLength', label: 'Face Length', group: 'face', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'jawWidth', label: 'Jaw Width', group: 'face', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'chinHeight', label: 'Chin Length', group: 'face', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'chinWidth', label: 'Chin Width', group: 'face', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'cheekboneWidth', label: 'Cheekbone Width', group: 'face', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'cheekboneHeight', label: 'Cheekbone Height', group: 'face', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },

  // Eyes & Brows
  { id: 'eyeSize', label: 'Eye Size', group: 'eyes', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'eyeSpacing', label: 'Eye Spacing', group: 'eyes', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'eyeTilt', label: 'Canthal Tilt', group: 'eyes', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'eyeHeight', label: 'Eye Height', group: 'eyes', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'browHeight', label: 'Brow Height', group: 'eyes', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'browArch', label: 'Brow Arch', group: 'eyes', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'browTilt', label: 'Brow Tilt', group: 'eyes', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },

  // Nose
  { id: 'noseLength', label: 'Nose Length', group: 'nose', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'noseWidth', label: 'Nose Width', group: 'nose', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'noseBridge', label: 'Nose Bridge', group: 'nose', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'noseTipHeight', label: 'Nose Tip Lift', group: 'nose', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },

  // Mouth
  { id: 'mouthWidth', label: 'Mouth Width', group: 'mouth', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'lipThickness', label: 'Lip Fullness', group: 'mouth', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'mouthHeight', label: 'Mouth Height', group: 'mouth', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },
  { id: 'mouthCornerTilt', label: 'Mouth Corner Tilt', group: 'mouth', min: -1, max: 1, step: 0.01, default: 0, type: 'morph' },

  // Style & Skin
  { id: 'skinColor', label: 'Skin Tone', group: 'style', default: '#e6bfa8', type: 'color' },
  { id: 'lipColor', label: 'Lip Tint', group: 'style', default: '#b85c5c', type: 'color' },
  { id: 'browColor', label: 'Brow & Hair Color', group: 'style', default: '#221c1a', type: 'color' },
  { id: 'eyeColor', label: 'Iris Color', group: 'style', default: '#3d281e', type: 'color' },
  { id: 'showHair', label: 'Show Hair', group: 'style', default: true, type: 'toggle' },
];

export function createDefaultParams() {
  const params = {};
  for (const def of SLIDER_DEFS) {
    params[def.id] = def.default;
  }
  return params;
}

function gauss(d, sigma) {
  return Math.exp(-(d * d) / (2 * sigma * sigma));
}

function gauss2(dx, dy, sx, sy) {
  return Math.exp(-((dx * dx) / (2 * sx * sx) + (dy * dy) / (2 * sy * sy)));
}

function gauss3(dx, dy, dz, sx, sy, sz) {
  return Math.exp(
    -((dx * dx) / (2 * sx * sx) + (dy * dy) / (2 * sy * sy) + (dz * dz) / (2 * sz * sz))
  );
}

function smoothstep(edge0, edge1, x) {
  const t = Math.max(0, Math.min(1, (x - edge0) / (edge1 - edge0)));
  return t * t * (3 - 2 * t);
}

/**
 * Sculpt a unit sphere point into a neutral stylized human head + neck bust.
 */
function sculptBaseHead(ux, uy, uz) {
  // Base cranial proportions
  let x = ux * 0.78;
  let y = uy * 1.05;
  let z = uz * 0.88;

  // Narrow lower face / jaw taper (smooth rounded chin)
  if (y < 0.05) {
    const t = smoothstep(0.05, -0.85, y);
    const jawTaper = 1.0 - 0.10 * Math.pow(t, 1.3);
    x *= jawTaper;
    if (z > 0) {
      z *= 1.0 - 0.06 * Math.pow(t, 1.4);
    } else {
      z *= 1.0 - 0.16 * t;
    }
  }

  // Cranial vault fullness at top-back
  if (y > 0.1) {
    const topT = smoothstep(0.1, 0.85, y);
    x *= 1.0 + 0.05 * Math.sin(topT * Math.PI);
    if (z < 0) z *= 1.0 + 0.08 * Math.sin(topT * Math.PI);
  }

  // Flatten face front plane slightly for natural facial structure
  const frontMask = smoothstep(-0.1, 0.65, uz);

  // Brow ridge
  const browMask = gauss2(Math.abs(x) - 0.19, y - 0.24, 0.22, 0.075) * frontMask;
  z += 0.045 * browMask;

  // Eye sockets (orbit recess)
  const ax = Math.abs(x);
  const eyeSocket = gauss2(ax - 0.24, y - 0.11, 0.125, 0.08) * frontMask;
  z -= 0.085 * eyeSocket;

  // Subtle upper/lower eyelid rim
  const upperLid = gauss2(ax - 0.24, y - 0.165, 0.11, 0.024) * frontMask;
  const lowerLid = gauss2(ax - 0.24, y - 0.055, 0.105, 0.022) * frontMask;
  z += 0.028 * upperLid + 0.018 * lowerLid;

  // Cheekbones (zygomatic prominence)
  const cheek = gauss2(ax - 0.36, y + 0.04, 0.17, 0.13) * frontMask;
  z += 0.045 * cheek;
  x += Math.sign(x) * 0.025 * cheek;

  // Nose bridge + tip + alae (keep Y monotonic to avoid triangle folding)
  const bridge =
    gauss(x, 0.065) *
    smoothstep(0.24, 0.08, y) *
    smoothstep(-0.18, -0.05, y) *
    frontMask;
  z += 0.105 * bridge;

  const noseTip = gauss2(x, y + 0.095, 0.075, 0.065) * frontMask;
  z += 0.085 * noseTip;

  const alae = gauss2(ax - 0.088, y + 0.115, 0.05, 0.04) * frontMask;
  z += 0.045 * alae;
  x += Math.sign(x) * 0.015 * alae;

  // Philtrum & Mouth / Lips
  const philtrum = gauss2(x, y + 0.21, 0.032, 0.048) * frontMask;
  z -= 0.015 * philtrum;

  const mouthWidthMask = gauss(x, 0.165) * frontMask;
  const upperLip = gauss(y + 0.275, 0.03) * mouthWidthMask;
  const lowerLip = gauss(y + 0.34, 0.034) * mouthWidthMask;
  const mouthSeam = gauss(y + 0.308, 0.012) * mouthWidthMask;
  z += 0.055 * upperLip + 0.052 * lowerLip - 0.035 * mouthSeam;

  // Chin prominence
  const chin = gauss2(x, y + 0.61, 0.13, 0.095) * frontMask;
  z += 0.075 * chin;
  y -= 0.02 * chin;

  // Jawline angle
  const jawAngle = gauss2(ax - 0.42, y + 0.36, 0.12, 0.13) * smoothstep(-0.4, 0.4, uz);
  x += Math.sign(x) * 0.03 * jawAngle;

  // Subtle ears
  const ear = gauss3(ax - 0.75, y + 0.02, z + 0.05, 0.06, 0.14, 0.08);
  x += Math.sign(x) * 0.065 * ear;

  // Neck transition at bottom (smooth cylinder below rounded chin)
  if (uy < -0.80) {
    const neckT = smoothstep(-0.80, -1.0, uy);
    const neckTargetX = ux * 0.42;
    const neckTargetZ = uz * 0.42 - 0.08;
    x = x * (1 - neckT) + neckTargetX * neckT;
    z = z * (1 - neckT) + neckTargetZ * neckT;
    y = y - 0.22 * neckT;
  }

  return [x, y, z];
}

/**
 * Compute morph target delta [dx, dy, dz] for a given slider ID at +1.0.
 */
function computeMorphDelta(id, x, y, z) {
  const front = smoothstep(-0.15, 0.55, z);
  const ax = Math.abs(x);
  const sx = Math.sign(x);

  switch (id) {
    case 'faceWidth': {
      const m = smoothstep(-0.85, -0.2, y) * smoothstep(0.75, 0.15, y);
      return [x * 0.14 * m, 0, 0];
    }
    case 'faceLength': {
      const m = smoothstep(0.65, -0.7, y);
      return [0, -0.10 * m, 0];
    }
    case 'jawWidth': {
      const m = gauss(y + 0.40, 0.18) * smoothstep(0.05, 0.45, ax);
      return [sx * 0.12 * m, 0, 0];
    }
    case 'chinHeight': {
      const m = gauss2(x, y + 0.63, 0.22, 0.16) * front;
      return [0, -0.095 * m, 0.02 * m];
    }
    case 'chinWidth': {
      const m = gauss2(x, y + 0.61, 0.20, 0.14) * front;
      return [x * 0.32 * m, 0, 0];
    }
    case 'cheekboneWidth': {
      const m = gauss2(ax - 0.38, y + 0.04, 0.20, 0.16) * front;
      return [sx * 0.09 * m, 0, 0.03 * m];
    }
    case 'cheekboneHeight': {
      const m = gauss2(ax - 0.34, y + 0.04, 0.20, 0.16) * front;
      return [0, 0.065 * m, 0.015 * m];
    }
    case 'eyeSize': {
      const m = gauss2(ax - 0.24, y - 0.11, 0.12, 0.08) * front;
      const dy = y - 0.11;
      const dx = ax - 0.24;
      return [sx * dx * 0.22 * m, dy * 0.35 * m, 0.02 * m];
    }
    case 'eyeSpacing': {
      const m = gauss2(ax - 0.24, y - 0.11, 0.15, 0.11) * front;
      return [sx * 0.055 * m, 0, 0];
    }
    case 'eyeTilt': {
      const outer = smoothstep(0.18, 0.35, ax) * gauss(y - 0.11, 0.09) * front;
      const inner = smoothstep(0.24, 0.12, ax) * gauss(y - 0.11, 0.09) * front;
      return [0, 0.042 * outer - 0.018 * inner, 0];
    }
    case 'eyeHeight': {
      const m = gauss2(ax - 0.24, y - 0.11, 0.15, 0.10) * front;
      return [0, 0.05 * m, 0];
    }
    case 'browHeight': {
      const m = gauss2(ax - 0.22, y - 0.24, 0.20, 0.08) * front;
      return [0, 0.055 * m, 0];
    }
    case 'browArch': {
      const m = gauss2(ax - 0.24, y - 0.24, 0.11, 0.07) * front;
      return [0, 0.05 * m, 0];
    }
    case 'browTilt': {
      const outer = smoothstep(0.18, 0.36, ax) * gauss(y - 0.24, 0.08) * front;
      const inner = smoothstep(0.22, 0.10, ax) * gauss(y - 0.24, 0.08) * front;
      return [0, 0.04 * outer - 0.025 * inner, 0];
    }
    case 'noseLength': {
      const m = gauss2(x, y + 0.10, 0.14, 0.13) * front;
      return [0, -0.065 * m, 0];
    }
    case 'noseWidth': {
      const m = gauss2(x, y + 0.11, 0.15, 0.09) * front;
      return [x * 0.42 * m, 0, 0];
    }
    case 'noseBridge': {
      const m = gauss2(x, y - 0.02, 0.08, 0.16) * front;
      return [0, 0, 0.07 * m];
    }
    case 'noseTipHeight': {
      const m = gauss2(x, y + 0.11, 0.10, 0.08) * front;
      return [0, 0.048 * m, 0.045 * m];
    }
    case 'mouthWidth': {
      const m = gauss2(x, y + 0.31, 0.22, 0.09) * front;
      return [x * 0.34 * m, 0, 0];
    }
    case 'lipThickness': {
      const upper = gauss2(x, y + 0.275, 0.16, 0.04) * front;
      const lower = gauss2(x, y + 0.345, 0.16, 0.045) * front;
      return [0, 0.025 * upper - 0.03 * lower, 0.032 * (upper + lower)];
    }
    case 'mouthHeight': {
      const m = gauss2(x, y + 0.31, 0.22, 0.09) * front;
      return [0, 0.055 * m, 0];
    }
    case 'mouthCornerTilt': {
      const corner = smoothstep(0.06, 0.18, ax) * gauss(y + 0.31, 0.065) * front;
      return [0, 0.04 * corner, 0];
    }
    default:
      return [0, 0, 0];
  }
}

/**
 * Create a crisp procedural iris + pupil texture on a canvas.
 */
function createEyeTexture(irisHex) {
  const size = 256;
  const canvas = document.createElement('canvas');
  canvas.width = size;
  canvas.height = size;
  const ctx = canvas.getContext('2d');

  // Sclera base
  ctx.fillStyle = '#f2eeea';
  ctx.fillRect(0, 0, size, size);

  const cx = size / 2;
  const cy = size / 2;

  // Limbal ring + Iris
  const irisRadius = size * 0.22;
  const grad = ctx.createRadialGradient(cx, cy, irisRadius * 0.2, cx, cy, irisRadius);
  grad.addColorStop(0, irisHex);
  grad.addColorStop(0.75, irisHex);
  grad.addColorStop(1, '#181210');

  ctx.beginPath();
  ctx.arc(cx, cy, irisRadius, 0, Math.PI * 2);
  ctx.fillStyle = grad;
  ctx.fill();

  // Pupil
  ctx.beginPath();
  ctx.arc(cx, cy, irisRadius * 0.42, 0, Math.PI * 2);
  ctx.fillStyle = '#09090b';
  ctx.fill();

  // Subtle specular catchlight
  ctx.beginPath();
  ctx.arc(cx - irisRadius * 0.28, cy - irisRadius * 0.28, irisRadius * 0.14, 0, Math.PI * 2);
  ctx.fillStyle = 'rgba(255,255,255,0.85)';
  ctx.fill();

  const tex = new THREE.CanvasTexture(canvas);
  tex.colorSpace = THREE.SRGBColorSpace;
  return tex;
}

/**
 * Build the complete parametric 3D character head rig.
 */
export function createFaceRig() {
  const root = new THREE.Group();
  root.name = 'CharacterHeadRig';

  // 1. Base sculpted head geometry
  const baseSphere = new THREE.SphereGeometry(1, 96, 96);
  const posAttr = baseSphere.attributes.position;
  const vertexCount = posAttr.count;

  const basePositions = new Float32Array(vertexCount * 3);
  const lipWeights = new Float32Array(vertexCount);
  const cheekWeights = new Float32Array(vertexCount);

  for (let i = 0; i < vertexCount; i++) {
    const ux = posAttr.getX(i);
    const uy = posAttr.getY(i);
    const uz = posAttr.getZ(i);
    const [x, y, z] = sculptBaseHead(ux, uy, uz);
    basePositions[i * 3] = x;
    basePositions[i * 3 + 1] = y;
    basePositions[i * 3 + 2] = z;

    const front = smoothstep(0.3, 0.7, z);
    const lipMask =
      gauss(x, 0.135) *
      (gauss(y + 0.282, 0.028) + gauss(y + 0.338, 0.032)) *
      front;
    lipWeights[i] = Math.min(1, lipMask);

    const cheekMask = gauss2(Math.abs(x) - 0.34, y + 0.05, 0.14, 0.11) * front;
    cheekWeights[i] = Math.min(1, cheekMask * 0.28);
  }

  baseSphere.setAttribute('position', new THREE.BufferAttribute(basePositions, 3));

  // Vertex colors for skin + lip tint + subtle cheek warmth
  const colors = new Float32Array(vertexCount * 3);
  baseSphere.setAttribute('color', new THREE.BufferAttribute(colors, 3));

  // Build morph targets (pos & neg pairs for clean [0, 1] glTF export)
  const morphDefs = SLIDER_DEFS.filter((d) => d.type === 'morph');
  const morphPositions = [];
  const morphDictionary = {};

  morphDefs.forEach((def) => {
    const posArr = new Float32Array(vertexCount * 3);
    const negArr = new Float32Array(vertexCount * 3);
    for (let i = 0; i < vertexCount; i++) {
      const bx = basePositions[i * 3];
      const by = basePositions[i * 3 + 1];
      const bz = basePositions[i * 3 + 2];
      const [dx, dy, dz] = computeMorphDelta(def.id, bx, by, bz);
      posArr[i * 3] = bx + dx;
      posArr[i * 3 + 1] = by + dy;
      posArr[i * 3 + 2] = bz + dz;

      negArr[i * 3] = bx - dx;
      negArr[i * 3 + 1] = by - dy;
      negArr[i * 3 + 2] = bz - dz;
    }

    const posAttrTarget = new THREE.BufferAttribute(posArr, 3);
    posAttrTarget.name = `${def.id}_pos`;
    morphDictionary[`${def.id}_pos`] = morphPositions.length;
    morphPositions.push(posAttrTarget);

    const negAttrTarget = new THREE.BufferAttribute(negArr, 3);
    negAttrTarget.name = `${def.id}_neg`;
    morphDictionary[`${def.id}_neg`] = morphPositions.length;
    morphPositions.push(negAttrTarget);
  });

  baseSphere.morphAttributes.position = morphPositions;
  baseSphere.computeVertexNormals();

  const skinMaterial = new THREE.MeshPhysicalMaterial({
    vertexColors: true,
    roughness: 0.48,
    metalness: 0.0,
    sheen: 0.35,
    sheenRoughness: 0.65,
    sheenColor: new THREE.Color('#ffdfd0'),
    clearcoat: 0.06,
    clearcoatRoughness: 0.6,
  });

  const headMesh = new THREE.Mesh(baseSphere, skinMaterial);
  headMesh.name = 'HeadMesh';
  headMesh.morphTargetDictionary = morphDictionary;
  headMesh.updateMorphTargets();
  headMesh.castShadow = true;
  headMesh.receiveShadow = false;
  root.add(headMesh);

  // 2. Eyeballs
  const eyeGeo = new THREE.SphereGeometry(0.105, 32, 32);
  // Rotate so UV center faces +Z
  eyeGeo.rotateY(-Math.PI / 2);
  let eyeTex = createEyeTexture('#3d281e');
  const eyeMat = new THREE.MeshStandardMaterial({
    map: eyeTex,
    roughness: 0.14,
    metalness: 0.05,
  });

  const leftEye = new THREE.Mesh(eyeGeo, eyeMat);
  const rightEye = new THREE.Mesh(eyeGeo, eyeMat);
  leftEye.name = 'LeftEye';
  rightEye.name = 'RightEye';
  root.add(leftEye, rightEye);

  // 3. Eyebrows (curved sculpted strips)
  const browGeo = new THREE.CapsuleGeometry(0.018, 0.21, 8, 16);
  browGeo.rotateZ(Math.PI / 2);
  browGeo.scale(1, 0.62, 0.55);
  const browMat = new THREE.MeshStandardMaterial({
    color: new THREE.Color('#221c1a'),
    roughness: 0.78,
  });

  const leftBrow = new THREE.Mesh(browGeo, browMat);
  const rightBrow = new THREE.Mesh(browGeo, browMat);
  leftBrow.name = 'LeftBrow';
  rightBrow.name = 'RightBrow';
  root.add(leftBrow, rightBrow);

  // 4. Stylized Hair Cap (clean Wuxia-inspired top/back silhouette)
  const hairGeo = new THREE.SphereGeometry(1.055, 64, 64, 0, Math.PI * 2, 0, Math.PI * 0.62);
  const hPos = hairGeo.attributes.position;
  for (let i = 0; i < hPos.count; i++) {
    const hx = hPos.getX(i);
    const hy = hPos.getY(i);
    const hz = hPos.getZ(i);
    let nx = hx * 0.85;
    let ny = hy * 1.13 + 0.065;
    let nz = hz * 0.94 - 0.02;
    // Push hairline back from forehead center
    if (nz > 0.25 && ny < 0.62) {
      const t = smoothstep(0.25, 0.85, nz);
      nz -= 0.14 * t;
      ny += 0.06 * t;
    }
    hPos.setXYZ(i, nx, ny, nz);
  }
  hairGeo.computeVertexNormals();
  const hairMat = new THREE.MeshStandardMaterial({
    color: new THREE.Color('#221c1a'),
    roughness: 0.55,
    metalness: 0.08,
    side: THREE.DoubleSide,
  });
  const hairMesh = new THREE.Mesh(hairGeo, hairMat);
  hairMesh.name = 'HairCap';
  hairMesh.castShadow = true;
  root.add(hairMesh);

  let lastEyeColor = '#3d281e';

  function updateVertexColors(skinHex, lipHex) {
    const skin = new THREE.Color(skinHex);
    const lip = new THREE.Color(lipHex);
    const blush = new THREE.Color('#d97a72');
    const colAttr = baseSphere.attributes.color;
    const tmp = new THREE.Color();

    for (let i = 0; i < vertexCount; i++) {
      tmp.copy(skin);
      const cw = cheekWeights[i];
      if (cw > 0.001) {
        tmp.lerp(blush, cw);
      }
      const lw = lipWeights[i];
      if (lw > 0.001) {
        tmp.lerp(lip, lw * 0.72);
      }
      colAttr.setXYZ(i, tmp.r, tmp.g, tmp.b);
    }
    colAttr.needsUpdate = true;
  }

  function applyParams(params) {
    // Update morph targets
    for (const def of morphDefs) {
      const val = Math.max(-1, Math.min(1, Number(params[def.id] ?? 0)));
      const posIdx = morphDictionary[`${def.id}_pos`];
      const negIdx = morphDictionary[`${def.id}_neg`];
      headMesh.morphTargetInfluences[posIdx] = val >= 0 ? val : 0;
      headMesh.morphTargetInfluences[negIdx] = val < 0 ? -val : 0;
    }

    // Update eyeballs to match eye morphs
    const eyeSpacing = Number(params.eyeSpacing ?? 0);
    const eyeHeight = Number(params.eyeHeight ?? 0);
    const eyeSize = Number(params.eyeSize ?? 0);
    const eyeX = 0.24 + eyeSpacing * 0.048;
    const eyeY = 0.11 + eyeHeight * 0.045;
    const eyeZ = 0.755;
    const eyeScale = 1 + eyeSize * 0.16;

    leftEye.position.set(-eyeX, eyeY, eyeZ);
    rightEye.position.set(eyeX, eyeY, eyeZ);
    leftEye.scale.setScalar(eyeScale);
    rightEye.scale.setScalar(eyeScale);

    // Update eyebrows
    const browHeight = Number(params.browHeight ?? 0);
    const browArch = Number(params.browArch ?? 0);
    const browTilt = Number(params.browTilt ?? 0);
    const browY = 0.255 + browHeight * 0.05 + browArch * 0.025;
    const browX = 0.235 + eyeSpacing * 0.035;
    const browZ = 0.845;

    leftBrow.position.set(-browX, browY, browZ);
    rightBrow.position.set(browX, browY, browZ);
    leftBrow.rotation.set(0, 0.22, -browTilt * 0.22 + browArch * 0.08);
    rightBrow.rotation.set(0, -0.22, browTilt * 0.22 - browArch * 0.08);

    // Update colors & visibility
    updateVertexColors(params.skinColor || '#e6bfa8', params.lipColor || '#b85c5c');
    const browColor = params.browColor || '#221c1a';
    browMat.color.set(browColor);
    hairMat.color.set(browColor);
    hairMesh.visible = params.showHair !== false;

    const irisHex = params.eyeColor || '#3d281e';
    if (irisHex !== lastEyeColor) {
      lastEyeColor = irisHex;
      eyeTex.dispose();
      eyeTex = createEyeTexture(irisHex);
      eyeMat.map = eyeTex;
      eyeMat.needsUpdate = true;
    }
  }

  function setWireframe(enabled) {
    skinMaterial.wireframe = enabled;
    hairMat.wireframe = enabled;
  }

  applyParams(createDefaultParams());

  return {
    root,
    headMesh,
    applyParams,
    setWireframe,
  };
}
