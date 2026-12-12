const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

(async () => {
  const browser = await chromium.launch({ channel: 'msedge', headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 1440, height: 1100 }, acceptDownloads: true });
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.goto(pathToFileURL(path.join(__dirname, '../../map_previews/index.html')).href);
    await page.waitForFunction(() => window.terrainPreviewState);
    const defaults = await page.evaluate(() => window.terrainPreviewState);
    const fixture = JSON.parse(fs.readFileSync(path.join(__dirname, '../../map_previews/tuned-world.json'), 'utf8'));
    assert.deepEqual(defaults.channels, fixture.generator.channels);
    const slopeEdge = await page.evaluate(() => {
      const data = buildData();
      data.perlin_permutations = previewBundle.seeds.find(seed => seed.seed === '101').perlin_permutations;
      Object.assign(data.generator.channels[1], {
        scale_x_px: 8500, scale_y_px: 8500, variation_percent: 160, bias_percent: 18,
        shape: 'slope', frequency_multiplier: 4, amplitude_multiplier: 0.2, octaves: 2,
      });
      const sample = createTerrainSampler(data);
      return [sample(9012, 8212).moisture, sample(9012, 8237).moisture];
    });
    assert.deepEqual(slopeEdge, [88, 85], 'Derivative must cross the Perlin clamp threshold smoothly');
    assert.deepEqual(defaults.channels.map(channel => [channel.frequency_multiplier, channel.amplitude_multiplier, channel.octaves]),
      [[2, 0.2, 7], [4, 0.2, 2], [4, 0.2, 2], [1, 1, 1]], 'Starts with the tuned octave settings');
    await page.evaluate(({ seed, channels }) => {
      for (const channel of channels) {
        delete channel.frequency_multiplier;
        delete channel.amplitude_multiplier;
        delete channel.octaves;
      }
      channels[0].bias_percent += 1;
      localStorage.setItem('life-paper-noise-editor-v4', JSON.stringify({ seed, channels }));
    }, defaults);
    await page.reload();
    await page.waitForFunction(() => window.terrainPreviewState);
    const migrated = await page.evaluate(() => window.terrainPreviewState.channels);
    assert.deepEqual(migrated, defaults.channels.map((channel, i) =>
      ({ ...channel, frequency_multiplier: 1, amplitude_multiplier: 1, octaves: 1, bias_percent: channel.bias_percent + (i === 0 ? 1 : 0) })));
    await page.locator('#reset').click();
    await page.waitForFunction(bias => window.terrainPreviewState.channels[0].bias_percent === bias, defaults.channels[0].bias_percent);
    const classification = await page.evaluate(() => ({
      terrain: [[0, 60], [30, 61], [30, 70], [30, 71], [30, 80], [30, 81], [30, 98], [30, 99], [30, 100], [31, 60], [31, 80], [31, 81], [95, 99], [95, 100], [96, 98], [99, 100]].map(([h, m]) => classifyTerrain(previewBundle.generator, h, m)),
      oldTerrain: [classifyTerrain({}, 0, 70), classifyTerrain({ elevation_biomes: true }, 2, 70), classifyTerrain({ biome_rules: 'height_moisture' }, 30, 70), classifyTerrain({ biome_rules: 'height_moisture' }, 31, 90), classifyTerrain({ biome_rules: 'height_moisture_water_bands' }, 31, 95), classifyTerrain({ biome_rules: 'height_moisture_water_bands_v2' }, 31, 99), classifyTerrain({ biome_rules: 'height_moisture_water_bands_v3' }, 30, 99)],
      names: [[20, 21], [80, 81], [81, 80]].map(([temperature, nutrients]) => terrainTileName({ key: 'grassland', temperature, nutrients }, '草地')),
    }));
    assert.deepEqual(classification.terrain, ['valley', 'swamp', 'swamp', 'swamp', 'swamp', 'pond', 'pond', 'pond', 'pond', 'grassland', 'wetland', 'pond', 'pond', 'pond', 'wall', 'wall']);
    assert.deepEqual(classification.oldTerrain, ['cliff', 'pond', 'valley', 'wetland', 'wetland', 'wetland', 'valley']);
    assert.deepEqual(classification.names, ['寒冷 · 中营养 · 草地', '温暖 · 富营养 · 草地', '炎热 · 中营养 · 草地']);
    const map = page.locator('#map');
    const getView = () => page.evaluate(() => window.terrainPreviewState.view);
    await page.locator('#showScale').uncheck();
    await page.locator('#zoomOut').click();
    await page.waitForFunction(() => window.terrainPreviewState.view.span > 10000);
    const wider = await getView();
    assert.deepEqual([wider.x, wider.y], [defaults.view.x, defaults.view.y], 'Zoom keeps the world center fixed');
    const corners = await map.evaluate(canvas => {
      const ctx = canvas.getContext('2d');
      return [[0, 0], [799, 0], [0, 799], [799, 799]].map(([x, y]) => {
        const wx = Math.floor(widerWorld(x, renderedBounds.left));
        const wy = Math.floor(widerWorld(y, renderedBounds.top));
        function widerWorld(pixel, origin) { return origin + (Math.floor(pixel / 2) + .5) * renderedBounds.span / 400; }
        const terrain = createTerrainSampler(buildData())(wx, wy).key;
        return { wx, wy, pixel: Array.from(ctx.getImageData(x, y, 1, 1).data), expected: [...previewBundle.palette[terrain], 255], terrain };
      });
    });
    for (const { wx, wy, pixel, expected, terrain } of corners) {
      assert(wx < 0 || wx >= 10000);
      assert(wy < 0 || wy >= 10000);
      assert.notEqual(terrain, 'wasteland', 'Zooming out generates terrain beyond the original bounds');
      assert.deepEqual(pixel, expected, 'New terrain fills the viewport with no second scaling pass');
    }
    const checkGrid = async () => {
      await page.locator('#grid').uncheck();
      const withoutGrid = await map.evaluate(canvas => canvas.toDataURL());
      await page.locator('#grid').check();
      await map.evaluate(async (canvas, url) => {
        const image = new Image();
        image.src = url;
        await image.decode();
        const before = document.createElement('canvas');
        before.width = canvas.width; before.height = canvas.height;
        const ctx = before.getContext('2d'), actual = canvas.getContext('2d');
        ctx.drawImage(image, 0, 0);
        const { left, top, span } = renderedBounds;
        const y = Math.floor((Math.ceil(top / 1000) * 1000 + 500 - top) / span * canvas.height);
        const x = Math.floor((Math.ceil(left / 1000) * 1000 + 1000 - left) / span * canvas.width);
        const changed = (x, y) => actual.getImageData(x, y, 1, 1).data.some((value, i) => value !== ctx.getImageData(x, y, 1, 1).data[i]);
        if (!changed(x, y) && !changed(x - 1, y)) throw Error('Grid line missing at the projected world coordinate');
        if (changed(x + 10, y)) throw Error('Grid line should not affect the interior of a cell');
      }, withoutGrid);
    };
    await checkGrid();
    const bounds = await map.boundingBox();
    await page.mouse.move(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
    await page.mouse.down();
    await page.mouse.move(bounds.x + bounds.width / 2 + 97, bounds.y + bounds.height / 2 + 29);
    await page.mouse.up();
    await page.waitForFunction(x => window.terrainPreviewState.view.x < x, wider.x);
    const panned = await getView();
    assert(Math.abs(panned.x - (wider.x - 97 * wider.span / bounds.width)) < 1);
    assert(Math.abs(panned.y - (wider.y - 29 * wider.span / bounds.height)) < 1);
    await checkGrid();
    await map.hover();
    await page.mouse.wheel(0, -100);
    await page.waitForFunction(span => window.terrainPreviewState.view.span < span, panned.span);
    await page.locator('#resetView').click();
    await page.waitForFunction(view => JSON.stringify(window.terrainPreviewState.view) === JSON.stringify(view), defaults.view);
    await page.locator('#grid').uncheck();
    await page.locator('#showScale').check();
    const fields = ['height', 'moisture', 'nutrients', 'temperature'];
    const snapshots = () => page.evaluate(fields => fields.map(key => document.getElementById(`noise-${key}`).toDataURL()), fields);
    for (const [index, field] of fields.entries()) {
      const before = await snapshots();
      await page.locator(`#tab-${field}`).click();
      const bias = +(await page.locator('#number-bias_percent').inputValue()) + 5;
      await page.locator('#number-bias_percent').fill(String(bias));
      await page.waitForFunction(({ index, bias }) => window.terrainPreviewState.channels[index].bias_percent === bias, { index, bias });
      const after = await snapshots();
      for (let other = 0; other < fields.length; other++) {
        if (other === index) assert.notEqual(after[other], before[other], `${field} must change`);
        else assert.equal(after[other], before[other], `${field} must not change ${fields[other]}`);
      }
    }
    await page.locator('#tab-height').click();
    await page.locator('#number-octaves').fill('1');
    await page.waitForFunction(() => window.terrainPreviewState.channels[0].octaves === 1);
    const originalNoise = await snapshots();
    await page.locator('#number-frequency_multiplier').fill('2.25');
    await page.locator('#number-amplitude_multiplier').fill('0.65');
    await page.waitForFunction(() => {
      const { frequency_multiplier, amplitude_multiplier } = window.terrainPreviewState.channels[0];
      return frequency_multiplier === 2.25 && amplitude_multiplier === 0.65;
    });
    assert.deepEqual(await snapshots(), originalNoise, 'With one octave the multipliers have no effect');
    await page.locator('#number-octaves').fill('3');
    await page.waitForFunction(() => window.terrainPreviewState.channels[0].octaves === 3);
    const layeredNoise = await snapshots();
    assert.notEqual(layeredNoise[0], originalNoise[0], 'Additional octaves change the selected channel');
    assert.deepEqual(layeredNoise.slice(1), originalNoise.slice(1), 'Other channels keep their original settings');
    let previousShape = layeredNoise[0];
    for (const shape of ['slope', 'directional_slope']) {
      await page.locator('#shape').selectOption(shape);
      await page.waitForFunction(shape => window.terrainPreviewState.channels[0].shape === shape, shape);
      const images = await snapshots();
      assert.notEqual(images[0], previousShape, `${shape} has a distinct height field`);
      assert.deepEqual(images.slice(1), layeredNoise.slice(1), `${shape} leaves other channels unchanged`);
      previousShape = images[0];
    }
    const settings = await page.evaluate(() => window.terrainPreviewState.channels);
    await page.reload();
    await page.waitForFunction(() => window.terrainPreviewState);
    assert.deepEqual(await page.evaluate(() => window.terrainPreviewState.channels), settings, 'Edits must survive reload');
    for (const preset of ['bands', 'loops', 'ridges', 'slope', 'directional-slope']) {
      const generated = JSON.parse(fs.readFileSync(path.join(__dirname, '../../map_previews', `${preset}-seed-${defaults.seed}.json`), 'utf8'));
      await page.locator('#preset').selectOption(preset);
      await page.waitForFunction(channels => JSON.stringify(window.terrainPreviewState.channels) === JSON.stringify(channels), generated.generator.channels);
    }
    await page.locator('#seed').selectOption('247');
    await page.waitForFunction(() => window.terrainPreviewState.seed === '247');
    await page.locator('#number-frequency_multiplier').fill('2.25');
    await page.locator('#number-amplitude_multiplier').fill('0.65');
    await page.locator('#number-octaves').fill('3');
    const downloadPromise = page.waitForEvent('download');
    await page.locator('#saveConfig').click();
    const download = await downloadPromise;
    const config = JSON.parse(fs.readFileSync(await download.path(), 'utf8'));
    assert.equal(config.generator.seed, 247);
    assert.equal(config.generator.channels.length, 4);
    assert.equal(config.generator.channels[0].frequency_multiplier, 2.25);
    assert.equal(config.generator.channels[0].amplitude_multiplier, 0.65);
    assert.equal(config.generator.channels[0].octaves, 3);
    assert.equal(config.generator.channels[0].shape, 'directional_slope');
    assert.equal(config.generator.biome_rules, 'height_moisture_water_bands_v4');
    assert.equal(config.generator.nutrients_share_moisture_noise, true);
    assert.equal(config.generator.area, null);
    assert.equal(config.generator.rivers, undefined);
    const exportedImages = await snapshots();
    const reset = async () => {
      await page.locator('#reset').click();
      await page.waitForFunction(defaults => window.terrainPreviewState.seed === defaults.seed && JSON.stringify(window.terrainPreviewState.channels) === JSON.stringify(defaults.channels), defaults);
    };
    const importFile = (name, json) => page.locator('#configFile').setInputFiles({
      name, mimeType: 'application/json', buffer: Buffer.from(json),
    });
    await reset();
    const chooserPromise = page.waitForEvent('filechooser');
    await page.locator('#loadConfig').click();
    const chooser = await chooserPromise;
    await chooser.setFiles({ name: 'terrain-247.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(config)) });
    await page.waitForFunction(() => window.terrainPreviewState.seed === '247');
    assert.match(await page.locator('#importStatus').innerText(), /已导入.*terrain-247\.json/);
    assert.deepEqual(await page.evaluate(() => window.terrainPreviewState.channels), config.generator.channels);
    assert.deepEqual(await snapshots(), exportedImages, 'Import restores the original noise fields');

    await importFile('invalid.json', '{');
    await page.waitForFunction(() => document.querySelector('#importStatus').textContent.includes('导入失败'));
    assert.equal(await page.locator('#seed').inputValue(), '247');
    assert.deepEqual(await snapshots(), exportedImages, 'Invalid JSON leaves the current preview intact');

    // Perlin seed generation uses the low 32 bits, so this seed can reuse the tables for 247.
    const largeSeed = ((1n << 60n) + 247n).toString();
    const customJson = JSON.stringify(config).replace('"seed":247', `"seed":${largeSeed}`);
    await importFile('large-seed.json', customJson);
    await page.waitForFunction(seed => window.terrainPreviewState.seed === seed, largeSeed);
    assert.equal(await page.locator('#seed').inputValue(), largeSeed);
    assert.deepEqual(await snapshots(), exportedImages);
    await page.reload();
    await page.waitForFunction(seed => window.terrainPreviewState?.seed === seed, largeSeed);
    assert.equal(await page.locator('#seed').inputValue(), largeSeed);
    assert.deepEqual(await snapshots(), exportedImages, 'Imported custom seed and its tables survive reload');
    const customDownloadPromise = page.waitForEvent('download');
    await page.locator('#saveConfig').click();
    const customDownload = await customDownloadPromise;
    assert.match(fs.readFileSync(await customDownload.path(), 'utf8'), new RegExp(`"seed": ${largeSeed}[,\\s]`));

    const linkedSettings = structuredClone(config);
    linkedSettings.generator.channels[2] = { ...linkedSettings.generator.channels[1] };
    await importFile('linked-channels.json', JSON.stringify(linkedSettings));
    await page.waitForFunction(() => window.terrainPreviewState.seed === '247');
    assert.equal(await page.locator('#noise-moisture').evaluate(canvas => canvas.toDataURL()),
      await page.locator('#noise-nutrients').evaluate(canvas => canvas.toDataURL()),
      'Matching settings must produce identical moisture and nutrient thumbnails');

    await reset();
    await page.waitForTimeout(150);
    await page.locator('#map').screenshot({ path: path.join(__dirname, '../../map_previews/map-with-scale.png') });
    await page.locator('#comparison').screenshot({ path: path.join(__dirname, '../../map_previews/comparison.png') });
    const colors = await page.locator('#map').evaluate(canvas => {
      const pixels = canvas.getContext('2d').getImageData(0, 0, 800, 800).data;
      const colors = new Set();
      for (let i = 0; i < pixels.length; i += 4) colors.add(`${pixels[i]},${pixels[i + 1]},${pixels[i + 2]}`);
      return colors.size;
    });
    assert(colors >= 4, 'Map canvas must contain several terrain categories');
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 1000 });
      await page.screenshot({ path: path.join(__dirname, `../../map_previews/view-${width}.png`), fullPage: true });
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false, 'No horizontal overflow');
    }
    assert.deepEqual(errors, []);
    console.log('PASS: camera, world grid, noise controls, import/export, invalid JSON, exact seed persistence, desktop/mobile');
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
