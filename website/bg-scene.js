const THREE_URL = "https://cdn.jsdelivr.net/npm/three@0.170.0/build/three.module.min.js";

function prefersReducedMotion() {
  return window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
}

const VERTEX_SHADER = `
  varying vec2 vUv;
  void main() {
    vUv = uv;
    gl_Position = vec4(position.xy, 0.0, 1.0);
  }
`;

// Calm architectural studio light-field: soft obsidian falloff, subtle slate-blue sheen,
// and micro film-grain dithering to prevent 8-bit gradient banding.
const FRAGMENT_SHADER = `
  precision highp float;
  varying vec2 vUv;

  uniform float uTime;
  uniform vec2 uResolution;
  uniform vec2 uPointer;

  float hash(vec2 p) {
    return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453123);
  }

  float noise(vec2 p) {
    vec2 i = floor(p);
    vec2 f = fract(p);
    vec2 u = f * f * (3.0 - 2.0 * f);
    return mix(
      mix(hash(i + vec2(0.0, 0.0)), hash(i + vec2(1.0, 0.0)), u.x),
      mix(hash(i + vec2(0.0, 1.0)), hash(i + vec2(1.0, 1.0)), u.x),
      u.y
    );
  }

  float fbm(vec2 p) {
    float v = 0.0;
    float a = 0.5;
    for (int i = 0; i < 4; i++) {
      v += a * noise(p);
      p = p * 2.02 + vec2(1.7, 9.2);
      a *= 0.5;
    }
    return v;
  }

  void main() {
    float aspect = uResolution.x / max(uResolution.y, 1.0);
    vec2 uv = vUv;
    vec2 p = (uv - 0.5) * vec2(aspect, 1.0);

    vec2 ptr = (uPointer - 0.5) * vec2(aspect, 1.0) * 0.16;
    float t = uTime * 0.09;

    // Gentle drifting organic domain warp
    float n1 = fbm(p * 1.35 + vec2(t, -t * 0.55) - ptr * 0.35);
    float n2 = fbm(p * 1.85 + vec2(-t * 0.65, t * 0.4) + n1 * 0.65);

    // Top studio key-light dome centered behind the hero headline
    vec2 lightPos = vec2(0.0, 0.42) + ptr * 0.45;
    float distTop = length((p - lightPos) * vec2(0.68, 1.15));
    float keyLight = exp(-distTop * distTop * 2.15);

    // Restrained off-axis sheen band
    float sheenCoord = (p.x * 0.65 + p.y * 0.42) + sin(t * 1.4) * 0.18 + (n2 - 0.5) * 0.25;
    float sheen = exp(-sheenCoord * sheenCoord * 4.2) * smoothstep(0.0, 0.85, uv.y);

    // Obsidian palette with restrained slate-blue / cyan accent tint
    vec3 base = vec3(0.035, 0.035, 0.043);      // #09090b
    vec3 slate = vec3(0.085, 0.105, 0.155);     // cool studio slate
    vec3 cyanTint = vec3(0.14, 0.46, 0.68);     // muted sky-cyan accent
    vec3 indigo = vec3(0.12, 0.16, 0.32);       // subtle depth shadow

    vec3 col = base;
    col += slate * keyLight * (0.48 + n1 * 0.32);
    col += cyanTint * keyLight * n2 * 0.16;
    col += indigo * sheen * 0.24;
    col += cyanTint * sheen * (0.045 + n1 * 0.04);

    // Soft bottom vignette into the page canvas
    float bottomFade = smoothstep(0.0, 0.42, uv.y);
    float edgeFade = smoothstep(1.35, 0.25, length(p * vec2(0.75, 0.9)));
    col = mix(base, col, mix(0.25, 1.0, bottomFade) * mix(0.45, 1.0, edgeFade));

    // Micro grain dithering to eliminate banding on dark obsidian gradients
    float grain = (hash(gl_FragCoord.xy + fract(uTime * 17.0)) - 0.5) * (1.2 / 255.0);
    col += grain;

    gl_FragColor = vec4(col, 1.0);
  }
`;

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
      alpha: false,
      antialias: false,
      powerPreference: "low-power"
    });
  } catch {
    return;
  }

  renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 1.25));

  const scene = new THREE.Scene();
  const camera = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);

  const uniforms = {
    uTime: { value: 0 },
    uResolution: { value: new THREE.Vector2(1, 1) },
    uPointer: { value: new THREE.Vector2(0.5, 0.5) }
  };

  const quad = new THREE.Mesh(
    new THREE.PlaneGeometry(2, 2),
    new THREE.ShaderMaterial({
      uniforms,
      vertexShader: VERTEX_SHADER,
      fragmentShader: FRAGMENT_SHADER,
      depthWrite: false,
      depthTest: false
    })
  );
  scene.add(quad);

  function resize() {
    const rect = hero.getBoundingClientRect();
    const w = Math.max(1, Math.floor(rect.width));
    const h = Math.max(1, Math.floor(rect.height));
    renderer.setSize(w, h, false);
    uniforms.uResolution.value.set(w, h);
  }
  resize();
  window.addEventListener("resize", resize);

  let targetX = 0.5;
  let targetY = 0.5;
  let curX = 0.5;
  let curY = 0.5;

  hero.addEventListener("pointermove", event => {
    const rect = hero.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    targetX = Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width));
    targetY = Math.min(1, Math.max(0, 1.0 - (event.clientY - rect.top) / rect.height));
  }, { passive: true });

  hero.addEventListener("pointerleave", () => {
    targetX = 0.5;
    targetY = 0.5;
  });

  let inView = true;
  let rafId = 0;
  let running = false;
  const clock = new THREE.Clock();

  function renderFrame() {
    if (!running) return;
    uniforms.uTime.value = clock.getElapsedTime();
    curX += (targetX - curX) * 0.03;
    curY += (targetY - curY) * 0.03;
    uniforms.uPointer.value.set(curX, curY);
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
