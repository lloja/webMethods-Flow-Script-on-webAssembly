// pub.client:restClient through the real host (http-client.cjs) and a descriptor folder (rad-loader.cjs).
// Run from the repo root after fsl-wasm/build.ps1: node tests/rest-client-test.cjs
// A local echo server runs in a child process, because the host blocks this process while it waits.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { run, configureRestDescriptors } = require('../fsl-wasm/pkg/node/fsl_wasm.js');
const { install } = require('../http-client.cjs');
const { listDescriptors, loadDescriptors, makeSync } = require('../rad-loader.cjs');

const PORT = 3995;
const HOST = `localhost:${PORT}`;
const FLOW = fs.readFileSync(path.join(__dirname, '../output/testRestClient/flow.flow'), 'utf8');
const DESCRIPTORS = path.join(__dirname, '../output/testRestClient/tests/descriptors');

function call(input) {
  const o = JSON.parse(run(FLOW, JSON.stringify({ host: HOST, scheme: 'http', radName: 'shop:orders', ...input }))).output;
  if (o.error !== undefined) return o;
  return { ...o, response: JSON.parse(o.responseJson) };
}

const checks = [
  ['rad-loader names a descriptor after its folders and file', () => {
    assert.deepEqual(listDescriptors(DESCRIPTORS).map((d) => d.radName), ['shop:orders']);
    assert.deepEqual(Object.keys(JSON.parse(loadDescriptors(DESCRIPTORS))), ['shop:orders']);
    assert.deepEqual(listDescriptors(path.join(os.tmpdir(), 'no-such-descriptor-folder')), []);
  }],
  ['rad-loader reads the folder again only when it changed', () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'rad-'));
    try {
      const seen = [];
      const sync = makeSync(dir, (text) => seen.push(Object.keys(JSON.parse(text))));
      sync();
      assert.deepEqual(seen, [], 'an empty folder is not configured');
      fs.writeFileSync(path.join(dir, 'top.json'), '{"paths":{}}');
      sync();
      sync();
      assert.deepEqual(seen, [['top']]);
      fs.mkdirSync(path.join(dir, 'a', 'b'), { recursive: true });
      fs.writeFileSync(path.join(dir, 'a', 'b', 'c.json'), '{"paths":{}}');
      fs.writeFileSync(path.join(dir, 'a', 'ignored.txt'), 'x');
      sync();
      assert.deepEqual(seen[1], ['a.b:c', 'top']);
      fs.writeFileSync(path.join(dir, 'top.json'), '{bad');
      assert.throws(() => sync(), /top\.json is not valid JSON/);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }],
  ['GET sends the query sorted and the default headers', () => {
    const o = call({ httpMethod: 'get', path: '/items', queryB: '7', queryA: 'x y', headerX: 'zz' });
    assert.equal(o.code, '200');
    assert.equal(o.phrase, 'OK');
    assert.equal(o.response.method, 'GET');
    assert.equal(o.response.url, '/items?a=x+y&b=7');
  }],
  ['Content-Type and Accept are always sent; a header parameter and auth are added', () => {
    const o = call({ httpMethod: 'get', path: '/items', headerX: 'zz', authType: 'basic', username: 'u', password: 'p' }); // HashiCorpIgnore
    const h = o.response.headers;
    assert.equal(h['content-type'], 'application/json');
    assert.equal(h.accept, 'application/json');
    assert.equal(h['x-test'], 'zz');
    assert.equal(h.authorization, 'Basic dTpw');
  }],
  ['a path parameter is trimmed and put into the path', () => {
    const o = call({ httpMethod: 'get', path: '/items/{id}', pathId: ' 42 ' });
    assert.equal(o.response.url.startsWith('/items/42'), true, o.response.url);
  }],
  ['POST sends the body as JSON with the typed number', () => {
    const o = call({ httpMethod: 'post', path: '/items', bodyName: 'pen', bodyQty: '3' });
    assert.equal(o.response.method, 'POST');
    assert.equal(o.response.body, '{"name":"pen","qty":3}');
  }],
  ['a number that is not a number is refused', () => {
    const o = call({ httpMethod: 'post', path: '/items', bodyName: 'pen', bodyQty: 'three' });
    assert.match(o.error, /NumberFormatException/);
  }],
  ['a status that the descriptor knows has no body', () => {
    const o = call({ httpMethod: 'get', path: '/status/404' });
    assert.equal(o.code, '404');
    assert.equal(o.phrase, 'Not Found');
    assert.equal(o.response, null);
  }],
  ['basePath is put in front of the path', () => {
    const o = call({ httpMethod: 'get', path: '/items', basePath: '/v1' });
    assert.equal(o.response.url, '/v1/items');
  }],
];

async function main() {
  assert.equal(install(), true);
  configureRestDescriptors(loadDescriptors(DESCRIPTORS));
  const server = spawn(process.execPath, [path.join(__dirname, 'http-echo-server.cjs'), String(PORT)], { stdio: ['ignore', 'pipe', 'inherit'] });
  try {
    await new Promise((resolve, reject) => {
      server.stdout.once('data', resolve);
      server.once('error', reject);
      server.once('exit', () => reject(new Error('the echo server stopped')));
    });
    let failed = 0;
    for (const [name, fn] of checks) {
      try {
        fn();
        console.log(`ok - ${name}`);
      } catch (e) {
        failed += 1;
        console.log(`not ok - ${name}\n  ${String(e.message).split('\n').join('\n  ')}`);
      }
    }
    console.log(`\n${checks.length - failed} passed, ${failed} failed`);
    if (failed) process.exitCode = 1;
  } finally {
    server.kill();
  }
}

main().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
