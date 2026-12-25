import * as THREE from 'three';
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js';
import { GLTFExporter } from 'three/examples/jsm/exporters/GLTFExporter.js';

export function createSceneManager(canvas, headRoot) {
  const renderer = new THREE.WebGLRenderer({
    canvas,
    antialias: true,
    powerPreference: 'high-performance',
  });
  renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  renderer.toneMappingExposure = 1.05;
  renderer.shadowMap.enabled = true;
  renderer.shadowMap.type = THREE.PCFSoftShadowMap;

  const scene = new THREE.Scene();
  scene.background = new THREE.Color('#0f1117');

  const camera = new THREE.PerspectiveCamera(34, 1, 0.1, 50);
  camera.position.set(0, 0.08, 4.35);

  const controls = new OrbitControls(camera, canvas);
  controls.enableDamping = true;
  controls.dampingFactor = 0.07;
  controls.target.set(0, -0.05, 0);
  controls.minDistance = 1.8;
  controls.maxDistance = 6.5;
  controls.maxPolarAngle = Math.PI * 0.72;
  controls.minPolarAngle = Math.PI * 0.18;

  // 3-point studio lighting
  const hemiLight = new THREE.HemisphereLight('#e8eefc', '#1c1816', 0.85);
  scene.add(hemiLight);

  const keyLight = new THREE.DirectionalLight('#fff4ea', 2.2);
  keyLight.position.set(2.2, 2.5, 3.0);
  keyLight.castShadow = true;
  keyLight.shadow.mapSize.set(1024, 1024);
  scene.add(keyLight);

  const fillLight = new THREE.DirectionalLight('#c6dcff', 0.85);
  fillLight.position.set(-2.6, 0.8, 2.0);
  scene.add(fillLight);

  const rimLight = new THREE.DirectionalLight('#ffd79a', 1.15);
  rimLight.position.set(0.2, 1.8, -2.8);
  scene.add(rimLight);

  // Subtle floor disc
  const stageGeo = new THREE.CircleGeometry(1.4, 48);
  stageGeo.rotateX(-Math.PI / 2);
  const stageMat = new THREE.MeshStandardMaterial({
    color: '#171a24',
    roughness: 0.9,
    metalness: 0.1,
  });
  const stage = new THREE.Mesh(stageGeo, stageMat);
  stage.position.y = -1.25;
  stage.receiveShadow = true;
  scene.add(stage);

  scene.add(headRoot);

  function resize() {
    const parent = canvas.parentElement;
    if (!parent) return;
    const width = parent.clientWidth;
    const height = parent.clientHeight;
    if (width === 0 || height === 0) return;
    camera.aspect = width / height;
    camera.updateProjectionMatrix();
    renderer.setSize(width, height, false);
  }

  const resizeObserver = new ResizeObserver(resize);
  if (canvas.parentElement) {
    resizeObserver.observe(canvas.parentElement);
  }
  resize();

  let rafId = 0;
  function animate() {
    rafId = requestAnimationFrame(animate);
    controls.update();
    renderer.render(scene, camera);
  }
  animate();

  function setCameraPreset(preset) {
    controls.target.set(0, -0.05, 0);
    if (preset === 'front') {
      camera.position.set(0, 0.08, 4.35);
    } else if (preset === 'threeQuarter') {
      camera.position.set(2.05, 0.25, 3.75);
    } else if (preset === 'profile') {
      camera.position.set(4.25, 0.08, 0.15);
    }
    controls.update();
  }

  function setLightingPreset(preset) {
    if (preset === 'studio') {
      keyLight.color.set('#fff4ea');
      keyLight.intensity = 2.2;
      fillLight.intensity = 0.85;
      rimLight.intensity = 1.15;
      hemiLight.intensity = 0.85;
    } else if (preset === 'warm') {
      keyLight.color.set('#ffd9b3');
      keyLight.intensity = 2.4;
      fillLight.intensity = 0.65;
      rimLight.intensity = 1.5;
      hemiLight.intensity = 0.7;
    } else if (preset === 'dramatic') {
      keyLight.color.set('#fff0de');
      keyLight.intensity = 2.8;
      fillLight.intensity = 0.25;
      rimLight.intensity = 1.9;
      hemiLight.intensity = 0.35;
    }
  }

  function exportGLB(filename = 'character-face.glb') {
    const exporter = new GLTFExporter();
    exporter.parse(
      headRoot,
      (result) => {
        const blob = new Blob([result], { type: 'model/gltf-binary' });
        const url = URL.createObjectURL(blob);
        const a = document.createElement('a');
        a.href = url;
        a.download = filename;
        a.click();
        URL.revokeObjectURL(url);
      },
      (err) => {
        console.error('GLB export failed:', err);
      },
      { binary: true }
    );
  }

  function dispose() {
    cancelAnimationFrame(rafId);
    resizeObserver.disconnect();
    controls.dispose();
    renderer.dispose();
  }

  return {
    setCameraPreset,
    setLightingPreset,
    exportGLB,
    dispose,
  };
}
