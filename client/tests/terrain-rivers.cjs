const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const { PNG } = require(process.env.PNG_MODULE || 'pngjs');
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');

(async () => {
  const browser = await chromium.launch({ channel: 'msedge', headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 512, height: 512 } });
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
    await page.route('**/favicon.ico', route => route.fulfill({ status: 204 }));
    await page.goto(process.env.WORLD_TEST_URL || 'http://127.0.0.1:1422/');
    const cases = ['5497002083695546437', '101', '247', '999'].flatMap(seed => ['natural', 'bands', 'loops', 'ridges'].map(shape => ({ seed, shape })));
    cases.push({ seed: '101', shape: 'natural', slopeRegression: true });
    cases.push({ seed: '5497002083695546437', shape: 'natural', octaveSettings: [[2.25, 0.65, 4], [1.5, 1.25, 3]] });
    for (const shape of ['slope', 'directional-slope']) {
      cases.push({ seed: '5497002083695546437', shape });
      cases.push({ seed: '247', shape, octaveSettings: [[2.25, 0.65, 4]] });
    }
    const v3 = 'height_moisture_water_bands_v3';
    const v4 = 'height_moisture_water_bands_v4';
    for (const [height, humidity, biomeRules] of [
      [50, 98, 'height_moisture_water_bands'], [50, 99, 'height_moisture_water_bands_v2'],
      [30, 70, v3], [30, 71, v3], [30, 98, v3], [30, 99, v3], [31, 80, v3], [31, 99, v3], [96, 99, v3],
      [30, 71, v4], [30, 80, v4], [30, 81, v4], [30, 99, v4], [31, 80, v4], [31, 81, v4], [96, 99, v4],
    ]) {
      cases.push({ seed: '101', shape: 'natural', height, humidity, biomeRules });
    }
    for (const { seed, shape, octaveSettings, height, humidity, biomeRules, slopeRegression } of cases) {
      const data = JSON.parse(fs.readFileSync(path.join(__dirname, '../../map_previews', `${shape}-seed-${seed}.json`), 'utf8'));
      octaveSettings?.forEach(([frequency_multiplier, amplitude_multiplier, octaves], i) => {
        Object.assign(data.generator.channels[i], { frequency_multiplier, amplitude_multiplier, octaves });
      });
      if (biomeRules) {
        data.generator.biome_rules = biomeRules;
        Object.assign(data.generator.channels[0], { variation_percent: 0, bias_percent: height - 50 });
        Object.assign(data.generator.channels[1], { variation_percent: 0, bias_percent: humidity - 50 });
      }
      if (slopeRegression) {
        Object.assign(data.generator.channels[0], { variation_percent: 0, bias_percent: 0 });
        Object.assign(data.generator.channels[1], {
          scale_x_px: 8500, scale_y_px: 8500, variation_percent: 160, bias_percent: 18,
          shape: 'slope', frequency_multiplier: 4, amplitude_multiplier: 0.2, octaves: 2,
        });
      }
      const expected = await page.evaluate(async data => {
        window.testRenderer?.dispose();
        window.testMaterial?.dispose();
        const source = await (await fetch('/src/rendering/terrainMaterial.js')).text();
        const threePath = source.match(/from\s+["']([^"']*three[^"']*)["']/)[1];
        const THREE = await import(threePath);
        const { createTerrainMaterial } = await import('/src/rendering/terrainMaterial.js');
        const { createTerrainSampler, terrainKeys } = await import('/src/rendering/terrain.js');
        const colors = ['#984c32', '#2288dd', '#aabc51', '#226644', '#82b452', '#77cccc', '#999999'];
        data.terrains = terrainKeys.map((id, i) => ({ id, visual: { color: colors[i] } }));
        const renderer = new THREE.WebGLRenderer({ antialias: false, preserveDrawingBuffer: true });
        renderer.setSize(512, 512); renderer.setPixelRatio(1);
        document.body.style.margin = '0'; document.body.replaceChildren(renderer.domElement);
        const scene = new THREE.Scene();
        const camera = new THREE.OrthographicCamera(-5000, 5000, 5000, -5000, .1, 100);
        camera.position.set(5000, -5000, 10); camera.lookAt(5000, -5000, 0);
        const material = createTerrainMaterial(data);
        const mesh = new THREE.Mesh(new THREE.PlaneGeometry(10000, 10000), material);
        mesh.position.set(5000, -5000, 0); scene.add(mesh); renderer.render(scene, camera);
        window.testRenderer = renderer; window.testMaterial = material;
        const sample = createTerrainSampler(data);
        const palette = Object.fromEntries(terrainKeys.map((key, i) => [key, parseInt(colors[i].slice(1), 16)]));
        const pixels = [];
        for (let y = 1; y < 512; y += 3) for (let x = 1; x < 512; x += 3) {
          pixels.push(palette[sample(Math.floor((x + .5) * 10000 / 512), Math.floor((y + .5) * 10000 / 512)).key]);
        }
        return pixels;
      }, data);
      const png = PNG.sync.read(await page.locator('canvas').screenshot());
      let matches = 0, cursor = 0;
      for (let y = 1; y < 512; y += 3) for (let x = 1; x < 512; x += 3) {
        const color = expected[cursor++], offset = (y * 512 + x) * 4;
        if ([color >> 16, (color >> 8) & 255, color & 255].every((c, i) => Math.abs(c - png.data[offset + i]) <= 1)) matches++;
      }
      const label = `${shape} seed ${seed}${octaveSettings ? ' with multiple octaves' : ''}${slopeRegression ? ' with the reported slope settings' : ''}${biomeRules ? ` ${biomeRules} at height ${height}%, humidity ${humidity}%` : ''}`;
      assert(matches / expected.length > .999, `Contour GPU/CPU mismatch ${label}: ${matches}/${expected.length}`);
      console.log(`PASS: ${label}, GPU matches CPU at ${matches}/${expected.length} pixels`);
    }
    assert.deepEqual(errors, []);
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
