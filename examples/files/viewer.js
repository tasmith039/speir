// Shows drawings and 3D files. Both take a place on the page to fill, and return a function that clears up.

const make = (tag, properties = {}, ...inside) => { const e = Object.assign(document.createElement(tag), properties); e.append(...inside); return e; };
const button = (text, onclick, label) => { const b = make('button', { type: 'button', onclick }, text); if (label) b.setAttribute('aria-label', b.title = label); return b; };

async function load(url) {
  const answer = await fetch(url);
  if (!answer.ok) throw new Error(await answer.text());
  return answer;
}

/** Drag to move, scroll or pinch to come closer, double-click to see all of it. */
export async function drawing(place, url, sheets) {
  const image = make('img', { alt: '', draggable: false });
  const stage = make('div', { className: 'stage', tabIndex: 0 }, image);
  stage.setAttribute('aria-label', 'Drawing. Use the arrow keys to move, and plus and minus to zoom');
  const tabs = make('div', { className: 'sheets', hidden: sheets.length < 2 });
  let [x, y, zoom, wide, high, all] = [0, 0, 1, 1, 1, true];
  // The browser draws the picture again at every size, so it stays sharp.
  const put = () => Object.assign(image.style, { left: `${x}px`, top: `${y}px`, width: `${wide * zoom}px`, height: `${high * zoom}px` });
  const fits = () => Math.min((stage.clientWidth - 24) / wide, (stage.clientHeight - 24) / high);
  const fit = () => { zoom = fits(); x = (stage.clientWidth - wide * zoom) / 2; y = (stage.clientHeight - high * zoom) / 2; all = true; put(); };
  const closer = (by, atX = stage.clientWidth / 2, atY = stage.clientHeight / 2) => {
    const next = Math.max(fits() / 2, Math.min(zoom * by, fits() * 80));
    x = atX - ((atX - x) * next) / zoom;
    y = atY - ((atY - y) * next) / zoom;
    zoom = next;
    all = false;
    put();
  };
  const move = (dx, dy) => { x += dx; y += dy; all = false; put(); };

  const fingers = new Map();
  const at = (e) => { const r = stage.getBoundingClientRect(); return [e.clientX - r.left, e.clientY - r.top]; };
  stage.onpointerdown = (e) => { stage.setPointerCapture(e.pointerId); fingers.set(e.pointerId, at(e)); };
  stage.onpointerup = stage.onpointercancel = (e) => fingers.delete(e.pointerId);
  stage.onpointermove = (e) => {
    const before = fingers.get(e.pointerId);
    if (!before) return;
    const now = at(e);
    const other = [...fingers].find(([id]) => id !== e.pointerId)?.[1];
    if (other) closer(Math.hypot(now[0] - other[0], now[1] - other[1]) / (Math.hypot(before[0] - other[0], before[1] - other[1]) || 1), (now[0] + other[0]) / 2, (now[1] + other[1]) / 2);
    else move(now[0] - before[0], now[1] - before[1]);
    fingers.set(e.pointerId, now);
  };
  stage.onwheel = (e) => { e.preventDefault(); closer(Math.exp(-e.deltaY * (e.ctrlKey ? 0.01 : 0.002)), ...at(e)); };
  stage.ondblclick = fit;
  stage.onkeydown = (e) => {
    const does = { '+': () => closer(1.3), '=': () => closer(1.3), '-': () => closer(1 / 1.3), 0: fit, ArrowLeft: () => move(60, 0), ArrowRight: () => move(-60, 0), ArrowUp: () => move(0, 60), ArrowDown: () => move(0, -60) }[e.key];
    if (does && !e.metaKey && !e.ctrlKey) { e.preventDefault(); does(); }
  };

  const open = async (i) => {
    [...tabs.children].forEach((b, k) => b.setAttribute('aria-pressed', k === i));
    const blob = await (await load(`${url}?sheet=${i}`)).blob();
    const before = image.src;
    image.src = URL.createObjectURL(blob);
    if (before) URL.revokeObjectURL(before);
    await image.decode();
    [wide, high] = [image.naturalWidth, image.naturalHeight];
    fit();
  };
  tabs.append(...sheets.map((s, i) => button(s, () => open(i).catch((e) => place.replaceChildren(e.message)))));
  const watch = new ResizeObserver(() => { if (all) fit(); });
  place.replaceChildren(stage, make('div', { className: 'tools' }, button('+', () => closer(1.5), 'Closer'), button('−', () => closer(1 / 1.5), 'Further away'), button('All', fit, 'See all of it')), tabs);
  await open(0);
  watch.observe(stage);
  return () => { watch.disconnect(); URL.revokeObjectURL(image.src); };
}

/** Drag to turn it, scroll or pinch to come closer, and drag with the right button or two fingers to move it. */
export async function model(place, url) {
  const [three, { OrbitControls }, data] = await Promise.all([import('three'), import('/OrbitControls.js'), load(url).then((r) => r.arrayBuffer())]);
  const length = new DataView(data).getUint32(0, true);
  const { parts, legend, plates, size } = JSON.parse(new TextDecoder().decode(new Uint8Array(data, 4, length)));
  const numbers = (Type, where) => new Type(data, 4 + length + where[0], where[1]);
  // The light is worked out with other numbers than the ones that colors are written in.
  const bright = Uint16Array.from({ length: 256 }, (_, i) => new three.Color().setRGB(i / 255, 0, 0, three.SRGBColorSpace).r * 65535);
  const print = parts.find((p) => p.layers);
  const lines = parts.every((p) => p.kind === 'lines');

  const renderer = new three.WebGLRenderer({ antialias: true });
  renderer.setPixelRatio(Math.min(devicePixelRatio, 2));
  const scene = new three.Scene();
  const night = lines || matchMedia('(prefers-color-scheme: dark)').matches; // Thin colored lines are easier to see on black.
  const dark = ({ color }) => color && [1, 3, 5].every((i) => parseInt(color.slice(i, i + 2), 16) < 64);
  scene.background = new three.Color(!night ? '#f3f3f3' : !lines && parts.some(dark) ? '#50555d' : '#191919'); // Black plastic can't be seen on black.
  const all = new three.Group();
  scene.add(all);

  const triangles = parts.reduce((n, p) => n + (p.kind === 'mesh' ? (p.index ?? p.points)[1] / (p.index ? 3 : 9) : 0), 0);
  let path;
  for (const p of parts) {
    const before = all.children.length;
    const shape = new three.BufferGeometry();
    shape.setAttribute('position', new three.BufferAttribute(numbers(Float32Array, p.points), 3));
    if (p.colors) shape.setAttribute('color', new three.BufferAttribute(Uint16Array.from(numbers(Uint8Array, p.colors), (c) => bright[c]), 3, true));
    if (p.index) shape.setIndex(new three.BufferAttribute(numbers(Uint32Array, p.index), 1));
    const color = p.colors ? '#ffffff' : p.color ?? (night ? '#a9b1bd' : '#b4bcc8');
    if (p.kind === 'lines') all.add(path = new three.LineSegments(shape, new three.LineBasicMaterial({ color, vertexColors: !!p.colors })));
    else if (p.kind === 'points') all.add(new three.Points(shape, new three.PointsMaterial({ color, vertexColors: !!p.colors, size: 2, sizeAttenuation: false })));
    else {
      if (p.smooth) shape.computeVertexNormals();
      all.add(new three.Mesh(shape, new three.MeshStandardMaterial({ color, vertexColors: !!p.colors, flatShading: !p.smooth, side: three.DoubleSide, roughness: 0.75, polygonOffset: true, polygonOffsetFactor: 1, polygonOffsetUnits: 1 })));
      if (triangles <= 150_000) all.add(new three.LineSegments(new three.EdgesGeometry(shape, 28), new three.LineBasicMaterial({ color: '#000000', transparent: true, opacity: 0.45 })));
    }
    for (const o of all.children.slice(before)) o.userData = p;
  }

  const across = ({ from, to }) => Math.hypot(...to.map((t, i) => t - from[i])) / 2 || 1;
  let far = across(size);
  const camera = new three.PerspectiveCamera(30, 1, far / 1000, far * 100);
  camera.up.set(0, 0, 1);
  const light = new three.DirectionalLight('#ffffff', 2.2);
  light.position.set(-0.6, 0.9, 1);
  camera.add(light);
  scene.add(camera, new three.HemisphereLight('#ffffff', '#8a8f98', 1.6));
  const controls = new OrbitControls(camera, renderer.domElement);
  let waiting = false;
  const draw = () => { if (waiting) return; waiting = true; requestAnimationFrame(() => { waiting = false; renderer.render(scene, camera); }); };
  controls.addEventListener('change', draw);
  const look = (x, y, z) => {
    const distance = (far / Math.sin((Math.min(30, 2 * Math.atan(Math.tan(Math.PI / 12) * camera.aspect) * 180 / Math.PI) * Math.PI) / 360)) * 1.02;
    controls.target.set(0, 0, 0);
    camera.position.set(x, y, z).normalize().multiplyScalar(distance);
    controls.update();
    draw();
  };

  const stage = make('div', { className: 'stage' }, renderer.domElement);
  renderer.domElement.setAttribute('role', 'img');
  renderer.domElement.setAttribute('aria-label', '3D view. Drag to turn it');
  const resize = () => { const [w, h] = [stage.clientWidth, stage.clientHeight]; if (!w || !h) return; camera.aspect = w / h; camera.updateProjectionMatrix(); renderer.setSize(w, h); draw(); };
  const watch = new ResizeObserver(resize);
  const start = () => look(0.75, -1.2, 0.7);
  place.replaceChildren(stage, make('div', { className: 'tools' }, button('All', start, 'See all of it'), button('Top', () => look(0, -0.0001, 1)), button('Front', () => look(0, -1, 0)), button('Side', () => look(1, 0, 0))));
  const list = make('ul', { className: 'legend' });
  const tabs = make('div', { className: 'sheets', hidden: !plates });
  place.append(list, tabs);
  /** One plate, or all of them. */
  const show = (i) => {
    const { from, to } = plates?.[i]?.size ?? size;
    all.position.set(...from.map((f, k) => -(f + to[k]) / 2));
    for (const o of all.children) o.visible = !plates?.[i] || o.userData.plate === i;
    const colors = new Set(parts.filter((p) => !plates?.[i] || p.plate === i).map((p) => p.color));
    const about = plates && [from.map((f, k) => Number((to[k] - f).toPrecision(4))).join(' × ') + ' mm', plates[i]?.facts].filter(Boolean).join(' · ');
    list.replaceChildren(...(about ? [make('li', {}, about)] : []), ...(legend ?? []).filter(({ color }) => print || colors.has(color)).map(({ name, color }) => { const dot = make('i'); dot.style.background = color; return make('li', {}, dot, name); }));
    [...tabs.children].forEach((b, k) => b.setAttribute('aria-pressed', k === i));
    far = across({ from, to });
    start();
  };
  if (plates) tabs.append(...[...plates.map((p) => p.name), 'All plates'].map((name, i) => button(name, () => show(i))));
  if (print) {
    const n = print.layers.length;
    const said = make('output', {}, `Layer ${n} of ${n}`);
    const slide = make('input', { type: 'range', min: 1, max: n, value: n, oninput: () => { path.geometry.setDrawRange(0, print.layers[slide.value - 1]); said.textContent = `Layer ${slide.value} of ${n}`; draw(); } });
    slide.setAttribute('aria-label', 'Up to which layer');
    place.append(make('label', { className: 'layers' }, slide, said));
  }
  place.classList.toggle('night', night);
  resize();
  show(0);
  watch.observe(stage);
  return () => {
    watch.disconnect();
    controls.dispose();
    all.traverse((o) => { o.geometry?.dispose(); o.material?.dispose(); });
    renderer.dispose();
    renderer.forceContextLoss();
    place.classList.remove('night');
  };
}
