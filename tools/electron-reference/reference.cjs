// Records reference output from the Electron MagLabel 3D app, for checking the Rust port.
//
// For each configuration in tests/reference/configs.json it drives the real Electron app's
// controls, exports the .3MF, the combined .STL and the per-part .STLs, and writes a summary
// (read-outs plus volume / area / bounding box / triangle count of every part) to
// tests/reference/electron.json. The raw exports go to a temp folder (printed at the end).
//
//   cd <MagLabel3D Electron repo>
//   npx electron <this repo>/tools/electron-reference/reference.cjs
//
// Run it from the Electron repo so `require('../main.js')` style paths resolve: the script
// loads main.js from the current working directory.
const { app, session } = require('electron');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');

const electronRepo = process.cwd();
const rustRepo = path.resolve(__dirname, '..', '..');
const configs = JSON.parse(fs.readFileSync(path.join(rustRepo, 'tests', 'reference', 'configs.json'), 'utf8'));
const outDir = fs.mkdtempSync(path.join(os.tmpdir(), 'maglabel-ref-'));
const JSZip = require(path.join(electronRepo, 'node_modules', 'jszip'));

require(path.join(electronRepo, 'main.js'));

let current = 'none';
let downloads = [];

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function parseStl(buf) {
  const n = buf.readUInt32LE(80);
  const tris = [];
  for (let i = 0; i < n; i++) {
    const o = 84 + i * 50 + 12;
    const v = [];
    for (let k = 0; k < 9; k++) v.push(buf.readFloatLE(o + k * 4));
    tris.push(v);
  }
  return tris;
}

function metrics(tris) {
  let vol = 0, area = 0;
  const min = [Infinity, Infinity, Infinity], max = [-Infinity, -Infinity, -Infinity];
  for (const t of tris) {
    const [ax, ay, az, bx, by, bz, cx, cy, cz] = t;
    vol += ax * (by * cz - bz * cy) - ay * (bx * cz - bz * cx) + az * (bx * cy - by * cx);
    const ux = bx - ax, uy = by - ay, uz = bz - az, wx = cx - ax, wy = cy - ay, wz = cz - az;
    const nx = uy * wz - uz * wy, ny = uz * wx - ux * wz, nz = ux * wy - uy * wx;
    area += Math.sqrt(nx * nx + ny * ny + nz * nz) / 2;
    for (let k = 0; k < 9; k++) {
      min[k % 3] = Math.min(min[k % 3], t[k]);
      max[k % 3] = Math.max(max[k % 3], t[k]);
    }
  }
  return { tris: tris.length, volume: vol / 6, area, min, max };
}

async function summarise3mf(file) {
  const zip = await JSZip.loadAsync(fs.readFileSync(file));
  const xml = await zip.file('3D/3dmodel.model').async('string');
  const objects = [];
  const re = /<object id="(\d+)" name="([^"]+)" type="model"( pid="1" pindex="(\d)")?>([\s\S]*?)<\/object>/g;
  let m;
  while ((m = re.exec(xml))) {
    const body = m[5];
    const verts = (body.match(/<vertex /g) || []).length;
    const tris = [];
    const tr = /<triangle v1="(\d+)" v2="(\d+)" v3="(\d+)"\/>/g;
    let t;
    while ((t = tr.exec(body))) tris.push([+t[1], +t[2], +t[3]]);
    // watertight: each directed edge exactly once, with its reverse exactly once
    const edges = new Map();
    for (const [a, b, c] of tris) for (const [p, q] of [[a, b], [b, c], [c, a]]) edges.set(p + '_' + q, (edges.get(p + '_' + q) || 0) + 1);
    let open = 0;
    for (const [k, n] of edges) {
      const [p, q] = k.split('_');
      if (n !== 1 || edges.get(q + '_' + p) !== 1) open++;
    }
    objects.push({ id: +m[1], name: m[2], pindex: m[4] === undefined ? null : +m[4], vertices: verts, triangles: tris.length, openEdges: open });
  }
  const colors = [...xml.matchAll(/<base name="([^"]+)" displaycolor="([^"]+)"\/>/g)].map((c) => [c[1], c[2]]);
  const components = [...xml.matchAll(/<component objectid="(\d+)"\/>/g)].map((c) => +c[1]);
  return { files: Object.keys(zip.files), colors, objects, components };
}

app.on('browser-window-created', (_e, win) => {
  const wc = win.webContents;
  session.defaultSession.on('will-download', (_ev, item) => {
    const dest = path.join(outDir, `${current}__${item.getFilename()}`);
    item.setSavePath(dest);
    item.once('done', (_e2, state) => downloads.push({ name: item.getFilename(), state, dest }));
  });

  wc.once('did-finish-load', async () => {
    const js = (code) => wc.executeJavaScript(code, true);
    const results = {};
    try {
      for (let i = 0; i < 100; i++) {
        const s = await js(`document.getElementById('csgStatusText')?.textContent || ''`);
        if (/Watertight|Open edges/.test(s)) break;
        await sleep(200);
      }
      for (const cfg of configs) {
        current = cfg.name;
        downloads = [];
        const p = cfg.params;
        await js(`document.getElementById('resetParamsBtn').click()`);
        await sleep(900);
        const ops = [];
        const range = (id, v) => ops.push(`(() => { const e = document.getElementById('${id}'); e.value = ${JSON.stringify(String(v))}; e.dispatchEvent(new Event('input')); })()`);
        const check = (id, v) => ops.push(`(() => { const e = document.getElementById('${id}'); e.checked = ${!!v}; e.dispatchEvent(new Event('change')); })()`);
        const click = (sel) => ops.push(`document.querySelector('${sel}').click()`);
        if ('fontIndex' in p) ops.push(`(() => { const s = document.getElementById('fontSelect'); s.selectedIndex = ${p.fontIndex}; s.dispatchEvent(new Event('change')); })()`);
        if ('text' in p) ops.push(`(() => { const e = document.getElementById('labelText'); e.value = ${JSON.stringify(p.text)}; e.dispatchEvent(new Event('input')); })()`);
        if ('textMode' in p) click(`[data-text-mode="${p.textMode}"]`);
        if ('magnetShape' in p) click(`[data-mag-shape="${p.magnetShape}"]`);
        if ('magnetMount' in p) click(`[data-mag-mount="${p.magnetMount}"]`);
        if ('magRetention' in p) click(`[data-mag-retention="${p.magRetention}"]`);
        if ('colorChangeMode' in p) click(`[data-color-mode="${p.colorChangeMode}"]`);
        for (const [key, id] of [['slantPlate', 'slantPlate'], ['enableRim', 'enableRim'], ['enableMagnets', 'enableMagnets'], ['autoMagCount', 'autoMagCount'], ['enableFaceLayer', 'enableFaceLayer']]) {
          if (key in p) check(id, p[key]);
        }
        const ranges = {
          fontSize: 'fontSize', letterSpacing: 'letterSpacing', italicSlant: 'italicSlant', textHeight: 'textHeight',
          padX: 'padX', padY: 'padY', cornerRadius: 'cornerRadius', baseThickness: 'baseThickness',
          magDiam: 'magDiam', magThickCyl: 'magThickCyl', magLen: 'magLen', magWid: 'magWid', magThickRect: 'magThickRect',
          magTol: 'magTol', magFloor: 'magFloor', faceThickness: 'faceThickness', faceBorder: 'faceBorder', manualMagCount: 'magCountSlider',
        };
        for (const [key, id] of Object.entries(ranges)) if (key in p) range(id, p[key]);
        for (const [key, id] of [['baseColor', 'baseColorPicker'], ['textColor', 'textColorPicker'], ['faceColor', 'faceColorPicker']]) {
          if (key in p) range(id, p[key]);
        }
        for (const op of ops) { await js(op); await sleep(120); }
        await sleep(900);

        const readouts = await js(`({
          status: document.getElementById('csgStatusText').textContent,
          tris: document.getElementById('polyCountText').textContent,
          dims: document.getElementById('totalDimsBadge').textContent,
          guide: [...document.querySelectorAll('#pauseGuideList > div')].map(d => d.textContent),
          legend: document.getElementById('magnetLegendText').textContent,
          baseThickness: document.getElementById('baseThicknessVal').textContent,
          magCount: document.getElementById('magCountDisplay').textContent,
          clamped: !document.getElementById('thicknessWarning').classList.contains('hidden'),
        })`);

        const wanted = ['export3mfBtn', 'exportStlBtn', 'exportBaseStlBtn'];
        const hasText = !!(p.enableRim || (('text' in p) ? p.text.trim() : 'x'));
        if (hasText) wanted.push('exportTextStlBtn');
        if (p.enableFaceLayer) wanted.push('exportFaceStlBtn');
        for (const id of wanted) { await js(`document.getElementById('${id}').click()`); await sleep(300); }
        for (let i = 0; i < 50 && downloads.length < wanted.length; i++) await sleep(200);

        const parts = {};
        let threemf = null;
        for (const d of downloads) {
          if (d.state !== 'completed') throw new Error(`${cfg.name}: download ${d.name} ${d.state}`);
          if (d.name.endsWith('.3mf')) threemf = await summarise3mf(d.dest);
          else {
            const kind = d.name.endsWith('_combined.stl') ? 'combined' : d.name.endsWith('_base_plate.stl') ? 'base'
              : d.name.endsWith('_letters.stl') ? 'text' : d.name.endsWith('_face_layer.stl') ? 'face' : d.name;
            parts[kind] = metrics(parseStl(fs.readFileSync(d.dest)));
          }
        }
        results[cfg.name] = { readouts, parts, threemf, files: downloads.map((d) => path.basename(d.dest)) };
        console.log(cfg.name, readouts.status, readouts.dims, Object.keys(parts).join(','));
      }
      const out = path.join(rustRepo, 'tests', 'reference', 'electron.json');
      fs.writeFileSync(out, JSON.stringify(results, null, 1));
      console.log('wrote', out, 'raw exports in', outDir);
      app.exit(0);
    } catch (err) {
      console.error('reference run failed:', err);
      app.exit(1);
    }
  });
});
