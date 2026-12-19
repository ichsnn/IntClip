const THREE_URL = "https://cdn.jsdelivr.net/npm/three@0.170.0/build/three.module.min.js";

function prefersReducedMotion() {
  return window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
}

function createGlowTexture(THREE) {
  const size = 64;
  const sprite = document.createElement("canvas");
  sprite.width = size;
  sprite.height = size;
  const ctx = sprite.getContext("2d");
  const grad = ctx.createRadialGradient(size / 2, size / 2, 0, size / 2, size / 2, size / 2);
  grad.addColorStop(0, "rgba(255, 255, 255, 1)");
  grad.addColorStop(0.35, "rgba(255, 255, 255, 0.55)");
  grad.addColorStop(1, "rgba(255, 255, 255, 0)");
  ctx.fillStyle = grad;
  ctx.fillRect(0, 0, size, size);
  return new THREE.CanvasTexture(sprite);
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
    // Gracefully skip 3D background when offline or CDN is unreachable.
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
    // WebGL unavailable or disabled.
    return;
  }

  renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 1.75));
  const scene = new THREE.Scene();
  const camera = new THREE.PerspectiveCamera(48, 1, 0.1, 100);
  camera.position.set(0, 1.4, 8.2);
  camera.lookAt(0, -0.3, 0);

  // Subtle undulating wireframe wave plane representing smooth media streams.
  const waveGeo = new THREE.PlaneGeometry(24, 14, 44, 24);
  const waveMat = new THREE.MeshBasicMaterial({
    color: 0x38bdf8,
    wireframe: true,
    transparent: true,
    opacity: 0.28
  });
  const waveMesh = new THREE.Mesh(waveGeo, waveMat);
  waveMesh.rotation.x = -Math.PI * 0.42;
  waveMesh.position.set(0, -1.8, -1.4);
  scene.add(waveMesh);

  const waveGeo2 = new THREE.PlaneGeometry(26, 15, 34, 18);
  const waveMat2 = new THREE.MeshBasicMaterial({
    color: 0x3b82f6,
    wireframe: true,
    transparent: true,
    opacity: 0.16
  });
  const waveMesh2 = new THREE.Mesh(waveGeo2, waveMat2);
  waveMesh2.rotation.x = -Math.PI * 0.40;
  waveMesh2.position.set(0, -2.5, -2.4);
  scene.add(waveMesh2);

  const wavePos = waveGeo.attributes.position;
  const baseZ = new Float32Array(wavePos.count);
  for (let i = 0; i < wavePos.count; i++) {
    baseZ[i] = wavePos.getZ(i);
  }
  const wavePos2 = waveGeo2.attributes.position;
  const baseZ2 = new Float32Array(wavePos2.count);
  for (let i = 0; i < wavePos2.count; i++) {
    baseZ2[i] = wavePos2.getZ(i);
  }

  // Parallel drifting particles echoing parallel segment downloads.
  const particleCount = 260;
  const positions = new Float32Array(particleCount * 3);
  const colors = new Float32Array(particleCount * 3);
  const speeds = new Float32Array(particleCount);
  const palette = [
    new THREE.Color(0x3b82f6),
    new THREE.Color(0x38bdf8),
    new THREE.Color(0x22d3ee)
  ];

  for (let i = 0; i < particleCount; i++) {
    positions[i * 3] = (Math.random() - 0.5) * 20;
    positions[i * 3 + 1] = (Math.random() - 0.5) * 8;
    positions[i * 3 + 2] = (Math.random() - 0.5) * 8 - 1;
    speeds[i] = 0.008 + Math.random() * 0.018;
    const c = palette[i % palette.length];
    colors[i * 3] = c.r;
    colors[i * 3 + 1] = c.g;
    colors[i * 3 + 2] = c.b;
  }

  const pGeo = new THREE.BufferGeometry();
  pGeo.setAttribute("position", new THREE.BufferAttribute(positions, 3));
  pGeo.setAttribute("color", new THREE.BufferAttribute(colors, 3));
  const glowTex = createGlowTexture(THREE);
  const pMat = new THREE.PointsMaterial({
    size: 0.42,
    map: glowTex,
    vertexColors: true,
    transparent: true,
    opacity: 0.9,
    depthWrite: false,
    blending: THREE.AdditiveBlending
  });
  const particles = new THREE.Points(pGeo, pMat);
  scene.add(particles);

  function resize() {
    const rect = hero.getBoundingClientRect();
    const w = Math.max(1, Math.floor(rect.width));
    const h = Math.max(1, Math.floor(rect.height));
    camera.aspect = w / h;
    camera.updateProjectionMatrix();
    renderer.setSize(w, h, false);
  }
  resize();
  window.addEventListener("resize", resize);

  // Smooth mouse parallax.
  let targetX = 0;
  let targetY = 0;
  let curX = 0;
  let curY = 0;
  hero.addEventListener("pointermove", event => {
    const rect = hero.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    targetX = ((event.clientX - rect.left) / rect.width - 0.5) * 1.1;
    targetY = ((event.clientY - rect.top) / rect.height - 0.5) * 0.55;
  }, { passive: true });
  hero.addEventListener("pointerleave", () => {
    targetX = 0;
    targetY = 0;
  });

  // Pause rendering when hero is off-screen or tab is hidden.
  let inView = true;
  let rafId = 0;
  let running = false;
  const clock = new THREE.Clock();

  function renderFrame() {
    if (!running) return;
    const t = clock.getElapsedTime();

    for (let i = 0; i < wavePos.count; i++) {
      const x = wavePos.getX(i);
      const y = wavePos.getY(i);
      const z = baseZ[i] + Math.sin(x * 0.35 + t * 0.85) * 0.36 + Math.cos(y * 0.45 + t * 0.65) * 0.28;
      wavePos.setZ(i, z);
    }
    wavePos.needsUpdate = true;

    for (let i = 0; i < wavePos2.count; i++) {
      const x = wavePos2.getX(i);
      const y = wavePos2.getY(i);
      const z = baseZ2[i] + Math.cos(x * 0.3 - t * 0.6) * 0.42 + Math.sin(y * 0.38 + t * 0.5) * 0.26;
      wavePos2.setZ(i, z);
    }
    wavePos2.needsUpdate = true;

    const pArr = pGeo.attributes.position.array;
    for (let i = 0; i < particleCount; i++) {
      let x = pArr[i * 3] + speeds[i];
      if (x > 10) x = -10;
      pArr[i * 3] = x;
      pArr[i * 3 + 1] += Math.sin(t * 0.7 + i) * 0.0012;
    }
    pGeo.attributes.position.needsUpdate = true;

    curX += (targetX - curX) * 0.04;
    curY += (targetY - curY) * 0.04;
    camera.position.x = curX;
    camera.position.y = 1.4 - curY;
    camera.lookAt(0, -0.3, 0);

    renderer.render(scene, camera);
    rafId = requestAnimationFrame(renderFrame);
  }

  function updateLoopState() {
    const shouldRun = inView && !document.hidden;
    if (shouldRun && !running) {
      running = true;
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
  updateLoopState();
}

initHeroScene();
