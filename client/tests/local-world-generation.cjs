const assert = require('node:assert/strict');
const fs = require('node:fs');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { randomBytes } = require('node:crypto');

async function localPort() {
  const listener = net.createServer();
  listener.listen(0, '127.0.0.1');
  await once(listener, 'listening');
  const { port } = listener.address();
  await new Promise(resolve => listener.close(resolve));
  return port;
}

(async () => {
  const root = path.resolve(__dirname, '../..');
  const executable = path.resolve(process.argv[2] || path.join(root, 'client/src-tauri/target/debug', process.platform === 'win32' ? 'game-server.exe' : 'game-server'));
  const expected = JSON.parse(fs.readFileSync(path.join(root, 'map_previews/natural-seed-101.json'), 'utf8')).generator;
  const port = await localPort();
  const tempRoot = fs.realpathSync(os.tmpdir());
  const temporary = fs.mkdtempSync(path.join(tempRoot, 'life-paper-local-generation-'));
  const token = randomBytes(32).toString('hex');
  const config = path.join(temporary, 'game.toml');
  fs.writeFileSync(config, `server_id = "local-singleplayer"\nhost = "127.0.0.1"\nport = ${port}\ndata_dir = "data"\n[auth]\nmode = "local"\ntoken = "${token}"\n[ai]\nenabled = false\n`);
  const child = spawn(executable, [], {
    cwd: temporary, env: { ...process.env, LIFE_PAPER_GAME_CONFIG: config },
    windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'],
  });
  let logs = '';
  let didClose = false;
  child.stdout.on('data', chunk => { logs += chunk; });
  child.stderr.on('data', chunk => { logs += chunk; });
  child.on('error', error => { logs += error.message; });
  const closed = new Promise(resolve => child.once('close', () => { didClose = true; resolve(); }));
  const api = `http://127.0.0.1:${port}/api/v1`;
  try {
    let ready = false;
    for (let attempt = 0; attempt < 100 && !didClose; attempt++) {
      try { ready = (await fetch(`${api}/game-server`)).ok; } catch {}
      if (ready) break;
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    assert(ready, `Local engine did not start: ${logs}`);
    const headers = { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' };
    const request = async (route, options) => {
      const response = await fetch(`${api}${route}`, { headers, ...options });
      const body = await response.text();
      assert.equal(response.status, 200, body);
      return JSON.parse(body).data;
    };
    for (const world_type of ['normal', 'flat']) {
      const { id } = await request('/worlds', {
        method: 'POST',
        body: JSON.stringify({
          name: `Terrain 101 ${world_type}`, level_id: 'basic',
          generation: { seed: '101', world_type, spawn_point: { x: 123, y: 456 } },
        }),
      });
      const { generator, terrain_layers } = await request(`/worlds/${id}/ground`);
      if (world_type === "normal") {
        await request("/worlds/"+id+"/resume", {method:"POST"});
        let replay;
        for (let i=0;i<40 && !replay;i++) {
          await new Promise(resolve=>setTimeout(resolve,150));
          replay=await request("/worlds/"+id+"/replay/0");
        }
        assert(replay?.tick >= 1, "Local world should record a frame");
        assert.equal(replay.ground.generator.seed,101);
        const folder = path.join(temporary,'data','worlds',id);
        assert(fs.existsSync(path.join(folder,'replay','segments','1-100.jsonl')));
        assert(fs.existsSync(path.join(folder,'organisms')));
        assert.equal((await request("/worlds/"+id+"/replay/"+replay.first)).tick,replay.first);
      }
      assert.equal(generator.seed, 101, 'Local world must use the requested seed');
      assert.deepEqual(generator.channels, expected.channels, 'Local engine must use the tuned noise defaults');
      assert.equal(generator.nutrients_share_moisture_noise, true);
      assert.equal(generator.biome_rules, expected.biome_rules);
      assert.equal(terrain_layers.length > 0, world_type === 'flat');
      assert.equal(generator.area == null, world_type === 'normal');
    }
    const [victim, keep] = await request('/worlds')
    const renamed = await fetch(api+"/worlds/"+keep.id+"/rename-local", { method:"POST",headers,body:JSON.stringify({name:"新名称"}) })
    assert.equal(renamed.status,204)
    assert.equal((await request("/worlds")).find(w=>w.id===keep.id).name,"新名称")
    assert.equal(JSON.parse(fs.readFileSync(path.join(temporary,"data","worlds",keep.id,"world.json"),"utf8")).name,"新名称")
    const removed = await fetch(api+'/worlds/'+victim.id+'/delete-local', {method:'POST', headers})
    assert.equal(removed.status,204)
    assert.deepEqual((await request('/worlds')).map(w=>w.id),[keep.id])
    assert(!fs.existsSync(path.join(temporary,'data','worlds',victim.id)))
    assert(!fs.existsSync(path.join(temporary,'data','worlds',victim.id,'replay')))
    console.log(`PASS: ${executable} creates both local world types with the requested seed and tuned noise.`);
  } finally {
    if (!didClose) {
      child.kill();
      await closed;
    }
    const resolved = fs.realpathSync(temporary);
    if (path.dirname(resolved) === tempRoot && path.basename(resolved).startsWith('life-paper-local-generation-')) {
      fs.rmSync(resolved, { recursive: true, force: true });
    }
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
