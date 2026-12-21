const THREE_URL = "https://cdn.jsdelivr.net/npm/three@0.170.0/build/three.module.min.js";

function prefersReducedMotion() {
  return window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
}

function createGlowTexture(THREE) {
  const size = 64;
  const canvas = document.createElement("canvas");
  canvas.width = size;
  canvas.height = size;
  const ctx = canvas.getContext("2d");
  const grad = ctx.createRadialGradient(size / 2, size / 2, 0, size / 2, size / 2, size / 2);
  grad.addColorStop(0, "rgba(255, 255, 255, 1)");
  grad.addColorStop(0.28, "rgba(186, 230, 253, 0.85)");
  grad.addColorStop(0.65, "rgba(56, 189, 248, 0.22)");
  grad.addColorStop(1, "rgba(56, 189, 248, 0)");
  ctx.fillStyle = grad;
  ctx.fillRect(0, 0, size, size);
  const texture = new THREE.CanvasTexture(canvas);
  texture.needsUpdate = true;
  return texture;
}

async function initHeroScene() {
  if (prefersReducedMotion()) return;
  const canvas = document.getElementById("hero-canvas");
  const hero = document.querySelector(".hero");
  if (!canvas || !hero) return;

  let THREE;
  try {
    THREE = await import(THREE_URL);
  } catch {
    return;
  }

  let renderer;
  try {
    renderer = new THREE.WebGLRenderer({
      canvas,
      alpha: true,
      antialias: true,
      powerPreference: "low-power"
    });
  } catch {
    return;
  }

  renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 1.5));
  renderer.setClearColor(0x000000, 0);

  const scene = new THREE.Scene();
  scene.fog = new THREE.FogExp2(0x09090b, 0.045);

  const camera = new THREE.PerspectiveCamera(45, 1, 0.1, 80);
  camera.position.set(0, 1.6, 16);

  const root = new THREE.Group();
  root.position.y = 0.6;
  scene.add(root);

  // 6 parallel 3D stream ribbons sweeping from left-back to right-front
  const palette = [0x3b82f6, 0x2563eb, 0x38bdf8, 0x0ea5e9, 0x22d3ee, 0x67e8f9];
  const curves = [];
  const ribbonCount = 6;
  const curveSegments = 110;
  const disposedGeometries = [];
  const disposedMaterials = [];

  for (let i = 0; i < ribbonCount; i++) {
    const lane = i - (ribbonCount - 1) / 2;
    const spreadY = lane * 1.12;
    const depthZ = -2.2 - Math.abs(lane) * 0.9;
    const arch = 1.6 - Math.abs(lane) * 0.18;

    const curve = new THREE.CatmullRomCurve3([
      new THREE.Vector3(-22, spreadY - 1.8, depthZ - 5.5),
      new THREE.Vector3(-11, spreadY + arch, depthZ - 1.4),
      new THREE.Vector3(-2, spreadY * 0.55 - 0.6, depthZ + 1.8),
      new THREE.Vector3(7, spreadY * 0.3 + arch * 0.45, depthZ + 0.6),
      new THREE.Vector3(16, spreadY * 0.15 - 0.3, depthZ - 2.4),
      new THREE.Vector3(24, spreadY * 0.08 + 0.6, depthZ - 6.2)
    ]);
    curves.push(curve);

    const pts = curve.getPoints(curveSegments);
    const geom = new THREE.BufferGeometry().setFromPoints(pts);
    const mat = new THREE.LineBasicMaterial({
      color: palette[i % palette.length],
      transparent: true,
      opacity: i === 2 || i === 3 ? 0.34 : 0.2,
      blending: THREE.AdditiveBlending,
      depthWrite: false
    });
    disposedGeometries.push(geom);
    disposedMaterials.push(mat);
    root.add(new THREE.Line(geom, mat));
  }

  // Luminous streaming packets gliding smoothly along the 6 curves
  const packetsPerCurve = 9;
  const totalPackets = ribbonCount * packetsPerCurve;
  const packetPositions = new Float32Array(totalPackets * 3);
  const packetColors = new Float32Array(totalPackets * 3);
  const packetMeta = [];
  const tmpColor = new THREE.Color();

  for (let i = 0; i < ribbonCount; i++) {
    tmpColor.setHex(palette[i % palette.length]);
    for (let j = 0; j < packetsPerCurve; j++) {
      const idx = i * packetsPerCurve + j;
      packetMeta.push({
        curveIndex: i,
        t: (j / packetsPerCurve) + Math.random() * 0.08,
        speed: 0.032 + (i % 3) * 0.011 + Math.random() * 0.014
      });
      packetColors[idx * 3] = tmpColor.r * 0.8 + 0.2;
      packetColors[idx * 3 + 1] = tmpColor.g * 0.8 + 0.2;
      packetColors[idx * 3 + 2] = tmpColor.b * 0.8 + 0.2;
    }
  }

  const glowTexture = createGlowTexture(THREE);
  const packetGeom = new THREE.BufferGeometry();
  packetGeom.setAttribute("position", new THREE.BufferAttribute(packetPositions, 3));
  packetGeom.setAttribute("color", new THREE.BufferAttribute(packetColors, 3));
  const packetMat = new THREE.PointsMaterial({
    size: 0.72,
    map: glowTexture,
    vertexColors: true,
    transparent: true,
    opacity: 0.82,
    blending: THREE.AdditiveBlending,
    depthWrite: false,
    sizeAttenuation: true
  });
  disposedGeometries.push(packetGeom);
  disposedMaterials.push(packetMat);
  const packetPoints = new THREE.Points(packetGeom, packetMat);
  root.add(packetPoints);

  // Subtle ambient depth dust particles
  const dustCount = 140;
  const dustPositions = new Float32Array(dustCount * 3);
  for (let i = 0; i < dustCount; i++) {
    dustPositions[i * 3] = (Math.random() - 0.5) * 40;
    dustPositions[i * 3 + 1] = (Math.random() - 0.5) * 18;
    dustPositions[i * 3 + 2] = (Math.random() - 0.5) * 16 - 3;
  }
  const dustGeom = new THREE.BufferGeometry();
  dustGeom.setAttribute("position", new THREE.BufferAttribute(dustPositions, 3));
  const dustMat = new THREE.PointsMaterial({
    size: 0.16,
    color: 0xbae6fd,
    map: glowTexture,
    transparent: true,
    opacity: 0.26,
    blending: THREE.AdditiveBlending,
    depthWrite: false
  });
  disposedGeometries.push(dustGeom);
  disposedMaterials.push(dustMat);
  const dust = new THREE.Points(dustGeom, dustMat);
  root.add(dust);

  const tmpPos = new THREE.Vector3();

  function resize() {
    const rect = hero.getBoundingClientRect();
    const w = Math.max(1, Math.floor(rect.width));
    const h = Math.max(1, Math.floor(rect.height));
    renderer.setSize(w, h, false);
    camera.aspect = w / h;
    camera.updateProjectionMatrix();
  }
  resize();
  window.addEventListener("resize", resize);

  let targetX = 0;
  let targetY = 0;
  let curX = 0;
  let curY = 0;
  let curScroll = 0;

  hero.addEventListener("pointermove", event => {
    const rect = hero.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    targetX = ((event.clientX - rect.left) / rect.width - 0.5) * 2;
    targetY = ((event.clientY - rect.top) / rect.height - 0.5) * 2;
  }, { passive: true });

  hero.addEventListener("pointerleave", () => {
    targetX = 0;
    targetY = 0;
  });

  let inView = true;
  let rafId = 0;
  let running = false;
  let lastTime = performance.now();

  function renderFrame(now) {
    if (!running) return;
    const dt = Math.min((now - lastTime) * 0.001, 0.05);
    lastTime = now;
    const t = now * 0.001;

    const scrollTarget = Number(window.__intclipHeroScroll || 0);
    curScroll += (scrollTarget - curScroll) * 0.08;
    curX += (targetX - curX) * 0.035;
    curY += (targetY - curY) * 0.035;

    // Gentle camera parallax + scroll-linked depth glide
    camera.position.x = curX * 1.1;
    camera.position.y = 1.6 - curY * 0.65 - curScroll * 2.2;
    camera.position.z = 16 - curScroll * 3.8;
    camera.lookAt(0, -0.2 - curScroll * 1.1, -1.5);

    // Subtle organic sway of the whole parallel stream field
    root.rotation.z = Math.sin(t * 0.18) * 0.025 + curX * 0.015;
    root.rotation.x = Math.cos(t * 0.14) * 0.02 + curScroll * 0.12;
    dust.rotation.y = t * 0.015;

    // Advance luminous packets along the 6 parallel stream curves
    for (let i = 0; i < totalPackets; i++) {
      const m = packetMeta[i];
      m.t = (m.t + dt * m.speed) % 1;
      curves[m.curveIndex].getPointAt(m.t, tmpPos);
      packetPositions[i * 3] = tmpPos.x;
      packetPositions[i * 3 + 1] = tmpPos.y;
      packetPositions[i * 3 + 2] = tmpPos.z;
    }
    packetGeom.attributes.position.needsUpdate = true;

    renderer.render(scene, camera);
    rafId = requestAnimationFrame(renderFrame);
  }

  function updateLoopState() {
    const shouldRun = inView && !document.hidden;
    if (shouldRun && !running) {
      running = true;
      lastTime = performance.now();
      rafId = requestAnimationFrame(renderFrame);
    } else if (!shouldRun && running) {
      running = false;
      cancelAnimationFrame(rafId);
    }
  }

  if ("IntersectionObserver" in window) {
    const observer = new IntersectionObserver(entries => {
      inView = entries.some(entry => entry.isIntersecting);
      updateLoopState();
    }, { threshold: 0.02 });
    observer.observe(hero);
  }
  document.addEventListener("visibilitychange", updateLoopState);
  window.addEventListener("beforeunload", () => {
    disposedGeometries.forEach(g => g.dispose());
    disposedMaterials.forEach(m => m.dispose());
    glowTexture.dispose();
    renderer.dispose();
  });

  updateLoopState();
}

initHeroScene();
