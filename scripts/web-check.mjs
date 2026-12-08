// Run the browser build in headless Chromium with WebGPU.
//   node scripts/web-check.mjs golden                 compare the golden frames
//   node scripts/web-check.mjs bench <dir> [frames]   ms per frame for every .yggab in <dir>
// Needs scripts/build-web.sh run first, and the sibling ygg-animation checkout (samples, golden
// frames, and its puppeteer-core).
import { createServer } from 'node:http';
import { createReadStream, existsSync, readdirSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const ts = resolve(root, '../ygg-animation');
const puppeteer = createRequire(join(ts, 'package.json'))('puppeteer-core');
const [mode = 'golden', benchDir, frames = '24'] = process.argv.slice(2);

const mounts = { samples: join(ts, 'samples'), golden: join(ts, 'golden'), bench: resolve(benchDir ?? '.') };
const types = { '.js': 'text/javascript', '.wasm': 'application/wasm', '.html': 'text/html', '.png': 'image/png' };
const server = createServer((req, res) => {
  const path = decodeURIComponent(new URL(req.url, 'http://x').pathname).slice(1);
  if (path === 'blank') return res.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><body></body>');
  const [head, ...rest] = path.split('/');
  const base = mounts[head] ?? join(root, 'web');
  const file = resolve(base, mounts[head] ? rest.join('/') : path);
  if (!file.startsWith(base) || !existsSync(file)) return res.writeHead(404).end();
  res.writeHead(200, { 'content-type': types[extname(file)] ?? 'application/octet-stream' });
  createReadStream(file).pipe(res);
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));

const browser = await puppeteer.launch({
  executablePath: process.env.CHROMIUM ?? '/usr/bin/chromium',
  headless: true,
  args: ['--no-sandbox', '--enable-unsafe-webgpu', '--enable-features=Vulkan', '--use-angle=vulkan'],
  protocolTimeout: 600_000,
});
const page = await browser.newPage();
const errors = [];
page.on('pageerror', (e) => errors.push(e.message));
page.on('console', (m) => (m.type() === 'error' || m.type() === 'warning') && errors.push(m.text()));
await page.goto(`http://127.0.0.1:${server.address().port}/blank`);
const adapter = await page.evaluate(async () => {
  const a = navigator.gpu && (await navigator.gpu.requestAdapter());
  return a ? `${a.info.vendor} ${a.info.architecture} ${a.info.description}` : null;
});
console.log('WebGPU adapter:', adapter);

await page.evaluate(async () => {
  const module = await import('/pkg/ygg_web.js');
  await module.default();
  window.load = async (url) => {
    const canvas = document.createElement('canvas');
    const bytes = new Uint8Array(await (await fetch(url)).arrayBuffer());
    // The player needs a canvas before it knows the animation's size.
    const player = await module.YggPlayer.create(canvas, bytes);
    canvas.width = player.width;
    canvas.height = player.height;
    document.body.replaceChildren(canvas);
    return { canvas, player };
  };
});

if (mode === 'golden') {
  const names = readdirSync(join(ts, 'golden')).filter((f) => f.endsWith('-0.png')).map((f) => f.slice(0, -6)).sort();
  let ok = 0;
  let total = 0;
  for (const name of names) {
    const results = await page.evaluate(async (name) => {
      let loaded;
      try {
        loaded = await window.load(`/samples/${name}.yggab`);
      } catch (e) {
        if (String(e).includes('NeedsFeature')) return null; // as the native tests skip them
        throw e;
      }
      const { canvas, player } = loaded;
      const { width: w, height: h } = canvas;
      const out = [];
      const pixels = (source) => {
        const c = new OffscreenCanvas(w, h).getContext('2d', { willReadFrequently: true });
        c.fillStyle = 'rgb(128,128,128)';
        c.fillRect(0, 0, w, h);
        c.drawImage(source, 0, 0, w, h);
        return c.getImageData(0, 0, w, h).data;
      };
      for (const [k, t] of [0.05, 0.5, 0.95].entries()) {
        const golden = await createImageBitmap(await (await fetch(`/golden/${name}-${k}.png`)).blob());
        player.render(+(player.inPoint + (player.outPoint - 1 - player.inPoint) * t).toFixed(2));
        const ours = pixels(canvas); // same task as the render, while the canvas still holds it
        const want = pixels(golden);
        let bad = 0;
        for (let i = 0; i < ours.length; i += 4) {
          if (Math.max(Math.abs(ours[i] - want[i]), Math.abs(ours[i + 1] - want[i + 1]), Math.abs(ours[i + 2] - want[i + 2])) > 48) bad++;
        }
        out.push((bad / (w * h)) * 100);
        await player.finished();
      }
      player.free();
      return out;
    }, name);
    results?.forEach((bad, k) => {
      total++;
      if (bad <= 0.3) ok++;
      else console.log(`FAIL ${name}-${k}: ${bad.toFixed(3)}%`);
    });
  }
  console.log(`${ok} of ${total} golden frames within 0.3%`);
} else {
  console.log('file'.padEnd(16), 'ms/frame', '  load ms');
  for (const file of readdirSync(benchDir).filter((f) => f.endsWith('.yggab')).sort()) {
    const r = await page.evaluate(async (file, n) => {
      const t0 = performance.now();
      const { player } = await window.load(`/bench/${file}`);
      const frame = (i) => player.inPoint + ((player.outPoint - player.inPoint - 1) * i) / (n - 1);
      player.render(frame(0));
      await player.finished();
      const load = performance.now() - t0;
      const times = [];
      for (let pass = 0; pass < 4; pass++) {
        const start = performance.now();
        for (let i = 0; i < n; i++) {
          player.render(frame(i));
          await player.finished();
        }
        if (pass > 0) times.push((performance.now() - start) / n); // pass 0 warms up
      }
      player.free();
      return { ms: times.sort((a, b) => a - b)[1], load };
    }, file, Number(frames));
    console.log(file.replace('.yggab', '').padEnd(16), r.ms.toFixed(2).padStart(8), r.load.toFixed(1).padStart(9));
  }
}
if (errors.length) console.log('page errors:', [...new Set(errors)].slice(0, 6));
await browser.close();
server.close();
