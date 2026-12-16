const assert = require('node:assert/strict');
const fs = require('node:fs');
const http = require('node:http');
const path = require('node:path');
const server = require('../server.cjs');

const TEST_PORT = 3333;

server.listen(TEST_PORT, async () => {
  console.log(`Test server running on port ${TEST_PORT}`);

  try {
    // Test 1: Health
    const health = await fetch(`http://localhost:${TEST_PORT}/health`).then(r => r.json());
    assert.equal(health.status, 'UP');
    assert.equal(health.endpoints.check, 'POST /check');
    assert.equal(health.endpoints.openapi, 'GET /openapi.json');
    console.log('ok - GET /health');

    // Test 2: Services
    const services = await fetch(`http://localhost:${TEST_PORT}/services`).then(r => r.json());
    assert.ok(services.deployedFlowServices.includes('convertXML'));
    console.log('ok - GET /services lists convertXML');

    // Test 2b: POST /check
    const checkRes = await fetch(`http://localhost:${TEST_PORT}/check`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ flow: 'service add (input { String a; String b; } output { String sum; }) { MAP; }' })
    });
    assert.equal(checkRes.status, 200);
    const checkData = await checkRes.json();
    assert.equal(checkData.name, 'add');
    assert.deepEqual(checkData.inputs, ['a', 'b']);
    assert.deepEqual(checkData.outputs, ['sum']);
    console.log('ok - POST /check returns name, inputs, outputs');

    // Test 2c: GET /openapi.json
    const openapi = await fetch(`http://localhost:${TEST_PORT}/openapi.json`).then(r => r.json());
    assert.equal(openapi.openapi, '3.0.0');
    assert.ok(openapi.paths['/invoke/priceOrder']);
    assert.ok(openapi.paths['/check']);
    assert.ok(openapi.paths['/run']);
    console.log('ok - GET /openapi.json generates OpenAPI spec from signatures');

    // Test 3: POST /invoke/convertXML with raw XML payload
    const xmlPayload = '<invoice id="INV-999"><client>Acme Corp</client><amount>450.00</amount></invoice>';
    const res = await fetch(`http://localhost:${TEST_PORT}/invoke/convertXML`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/xml' },
      body: xmlPayload
    });

    assert.equal(res.status, 200);
    const body = await res.json();
    console.log('HTTP Response Body:', body);
    assert.ok(body.output && body.output.output);
    const parsedOutput = JSON.parse(body.output.output);
    assert.deepEqual(parsedOutput, {
      invoice: {
        '@id': 'INV-999',
        client: 'Acme Corp',
        amount: '450.00'
      }
    });
    console.log('ok - POST /invoke/convertXML with XML body returned parsed JSON');

    // Test 4: playground page and the web package it loads
    const page = await fetch(`http://localhost:${TEST_PORT}/playground`); // redirects to /playground/
    assert.ok(page.url.endsWith('/playground/'));
    assert.equal(page.status, 200);
    assert.match(page.headers.get('content-type'), /text\/html/);
    assert.match(await page.text(), /FSL WebAssembly playground/);
    const wasm = await fetch(`http://localhost:${TEST_PORT}/playground/pkg/fsl_wasm_bg.wasm`);
    assert.equal(wasm.headers.get('content-type'), 'application/wasm');
    assert.deepEqual([...new Uint8Array(await wasm.arrayBuffer()).slice(0, 4)], [0, 0x61, 0x73, 0x6d]);
    const other = await fetch(`http://localhost:${TEST_PORT}/playground/server.cjs`);
    assert.equal(other.status, 404);
    console.log('ok - GET /playground serves the page and the wasm, nothing else');

    // Test 5: the generated flows under output/
    const invoke = async (name, input) => {
      const r = await fetch(`http://localhost:${TEST_PORT}/invoke/${name}`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(input)
      });
      assert.equal(r.status, 200, `${name} returned ${r.status}`);
      return (await r.json()).output;
    };
    assert.deepEqual(await invoke('priceOrder', { prices: ['19.99', '5.01', '10'], taxRate: '0.21' }), {
      subtotal: '35.0', tax: '7.35', total: '42.35'
    });
    assert.deepEqual(await invoke('workingDaysBetween', { startDate: '2026-12-01', endDate: '2026-12-11' }), {
      workingDays: '8', calendarDays: '10'
    });
    assert.deepEqual(await invoke('splitCsvLine', { line: 'a,b,,d' }), {
      fields: ['a', 'b', 'd'], fieldCount: '3'
    });
    assert.deepEqual(await invoke('filterActiveItems', {
      items: [
        { sku: 'A', status: 'active', price: '1' },
        { sku: 'B', status: 'old', price: '2' },
        { sku: 'C', status: 'active', price: '3' }
      ]
    }), {
      activeItems: [{ sku: 'A', price: '1' }, { sku: 'C', price: '3' }],
      activeCount: '2'
    });
    console.log('ok - generated flows priceOrder, workingDaysBetween, splitCsvLine, filterActiveItems');

    // Test 6: the pub.flow response services change the HTTP reply
    const call = name => fetch(`http://localhost:${TEST_PORT}/invoke/testHttpResponse`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ case: name })
    });
    const coded = await call('1');
    assert.equal(coded.status, 201);
    assert.equal(coded.statusText, 'Made');
    assert.equal(coded.headers.get('x-a'), '1');
    assert.match(coded.headers.get('content-type'), /application\/json/);
    assert.equal((await coded.json()).output.done, 'json');
    const replaced = await call('2');
    assert.equal(replaced.status, 202);
    assert.equal(replaced.statusText, 'Taken');
    assert.equal(replaced.headers.get('x-h'), 'v');
    assert.equal(replaced.headers.get('content-type'), 'text/plain');
    assert.equal(await replaced.text(), 'hello');
    assert.equal((await call('3')).status, 500);
    console.log('ok - setResponseCode, setResponseHeader and setHTTPResponse shape the HTTP reply');

    // Test 7: POST /deploy (the playground's Deploy button) is off by default and writes output/<name>/flow.flow
    const base = `http://localhost:${TEST_PORT}`;
    const deploy = (body, headers = {}) => fetch(`${base}/deploy`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', ...headers },
      body: typeof body === 'string' ? body : JSON.stringify(body)
    });
    const flowOf = name => `service ${name} (input { String a; } output { String b; }) { MAP { copy a -> b; } }`;
    const testDir = path.join(__dirname, '..', 'output', 'zzDeployTest');
    try {
      delete process.env.FSL_DEPLOY;
      assert.equal((await fetch(`${base}/health`).then(r => r.json())).deployEnabled, false);
      const off = await deploy({ flow: flowOf('zzDeployTest') });
      assert.equal(off.status, 403);
      assert.match((await off.json()).error, /FSL_DEPLOY=1/);
      assert.equal(fs.existsSync(testDir), false);

      process.env.FSL_DEPLOY = '1';
      assert.equal((await fetch(`${base}/health`).then(r => r.json())).deployEnabled, true);
      const ok = await deploy({ flow: flowOf('zzDeployTest') });
      assert.equal(ok.status, 200);
      const done = await ok.json();
      assert.deepEqual(done, {
        deployed: 'zzDeployTest', file: 'output/zzDeployTest/flow.flow', invoke: '/invoke/zzDeployTest', replaced: false
      });
      assert.equal(fs.readFileSync(path.join(testDir, 'flow.flow'), 'utf8'), flowOf('zzDeployTest'));
      assert.equal(fs.existsSync(path.join(testDir, 'flow.flow.tmp')), false);
      assert.deepEqual(await invoke('zzDeployTest', { a: 'hi' }), { b: 'hi' });
      assert.ok((await fetch(`${base}/services`).then(r => r.json())).deployedFlowServices.includes('zzDeployTest'));

      const again = await deploy({ flow: flowOf('zzDeployTest') });
      assert.equal(again.status, 409);
      assert.equal((await again.json()).exists, true);
      const changed = `service zzDeployTest (input { String a; } output { String c; }) { MAP { copy a -> c; } }`;
      const over = await deploy({ flow: changed, overwrite: true });
      assert.equal(over.status, 200);
      assert.equal((await over.json()).replaced, true);
      assert.deepEqual(await invoke('zzDeployTest', { a: 'x' }), { c: 'x' });

      const syntax = await deploy({ flow: 'service broken (' });
      assert.equal(syntax.status, 400);
      assert.ok((await syntax.json()).error);
      assert.equal((await deploy({ flow: '   ' })).status, 400);
      assert.equal((await deploy('not json')).status, 400);
      assert.equal((await deploy({ flow: flowOf('a'.repeat(65)) })).status, 400);
      assert.equal((await deploy({ flow: flowOf('zzDeployTest') + ' '.repeat(1024 * 1024) })).status, 413);
      assert.equal((await deploy({ flow: flowOf('zzDeployTest'), overwrite: 'yes' })).status, 409);

      const foreign = await deploy({ flow: flowOf('zzDeployOther'), overwrite: true }, { Origin: 'http://evil.example' });
      assert.equal(foreign.status, 403);
      assert.equal(fs.existsSync(path.join(__dirname, '..', 'output', 'zzDeployOther')), false);
      const own = await deploy({ flow: flowOf('zzDeployTest'), overwrite: true }, { Origin: `http://localhost:${TEST_PORT}` });
      assert.equal(own.status, 200);
      console.log('ok - POST /deploy is off by default, writes the flow, refuses overwrite, bad input and other origins');
    } finally {
      delete process.env.FSL_DEPLOY;
      fs.rmSync(testDir, { recursive: true, force: true });
    }

    // Test 8: DELETE /deploy/<name> removes flow.flow (and the folder when nothing else is in it)
    const undeploy = (name, headers = {}) => fetch(`${base}/deploy/${name}`, { method: 'DELETE', headers });
    const undeployDir = path.join(__dirname, '..', 'output', 'zzUndeployTest');
    try {
      delete process.env.FSL_DEPLOY;
      fs.mkdirSync(path.join(undeployDir, 'tests'), { recursive: true });
      fs.writeFileSync(path.join(undeployDir, 'flow.flow'), flowOf('zzUndeployTest'));
      fs.writeFileSync(path.join(undeployDir, 'tests', 'cases.json'), '[]');
      const off = await undeploy('zzUndeployTest');
      assert.equal(off.status, 403);
      assert.equal(fs.existsSync(path.join(undeployDir, 'flow.flow')), true);

      process.env.FSL_DEPLOY = '1';
      assert.equal((await undeploy('zzUndeployTest', { Origin: 'http://evil.example' })).status, 403);
      assert.equal(fs.existsSync(path.join(undeployDir, 'flow.flow')), true);
      assert.equal((await undeploy('..%2Fserver')).status, 400);
      assert.equal((await undeploy('bad%20name')).status, 400);
      assert.equal((await undeploy('zzNotDeployed')).status, 404);

      const kept = await undeploy('zzUndeployTest');
      assert.equal(kept.status, 200);
      assert.deepEqual(await kept.json(), { undeployed: 'zzUndeployTest', file: 'output/zzUndeployTest/flow.flow', folderRemoved: false });
      assert.equal(fs.existsSync(path.join(undeployDir, 'flow.flow')), false);
      assert.equal(fs.existsSync(path.join(undeployDir, 'tests', 'cases.json')), true);
      assert.equal((await fetch(`${base}/invoke/zzUndeployTest`, { method: 'POST', body: '{}' })).status, 404);
      assert.equal((await undeploy('zzUndeployTest')).status, 404);

      // A flow deployed through /deploy leaves no folder behind
      assert.equal((await deploy({ flow: flowOf('zzUndeployTwo') })).status, 200);
      const gone = await undeploy('zzUndeployTwo');
      assert.deepEqual(await gone.json(), { undeployed: 'zzUndeployTwo', file: 'output/zzUndeployTwo/flow.flow', folderRemoved: true });
      assert.equal(fs.existsSync(path.join(__dirname, '..', 'output', 'zzUndeployTwo')), false);
      console.log('ok - DELETE /deploy/<name> is off by default, refuses other origins and bad names, keeps tests/, removes the folder when empty');
    } finally {
      delete process.env.FSL_DEPLOY;
      fs.rmSync(undeployDir, { recursive: true, force: true });
      fs.rmSync(path.join(__dirname, '..', 'output', 'zzUndeployTwo'), { recursive: true, force: true });
    }

    // Test 9: FSL_DEPLOY_TOKEN makes deploy and undeploy need "Authorization: Bearer <token>"
    const tokenDir = path.join(__dirname, '..', 'output', 'zzTokenTest');
    try {
      process.env.FSL_DEPLOY = '1';
      assert.equal((await fetch(`${base}/health`).then(r => r.json())).deployTokenRequired, false);
      process.env.FSL_DEPLOY_TOKEN = 's3cret-Token';
      assert.equal((await fetch(`${base}/health`).then(r => r.json())).deployTokenRequired, true);
      const bearer = t => ({ Authorization: `Bearer ${t}` });
      const none = await deploy({ flow: flowOf('zzTokenTest') });
      assert.equal(none.status, 401);
      assert.match(none.headers.get('www-authenticate'), /^Bearer/);
      assert.doesNotMatch(JSON.stringify(await none.json()), /s3cret/);
      assert.equal((await deploy({ flow: flowOf('zzTokenTest') }, bearer('wrong'))).status, 401);
      assert.equal((await deploy({ flow: flowOf('zzTokenTest') }, bearer('s3cret-Token-and-more'))).status, 401);
      assert.equal((await deploy({ flow: flowOf('zzTokenTest') }, { Authorization: 'Basic czNjcmV0LVRva2Vu' })).status, 401);
      assert.equal(fs.existsSync(tokenDir), false);
      assert.equal((await deploy({ flow: flowOf('zzTokenTest') }, bearer('s3cret-Token'))).status, 200);
      assert.equal((await undeploy('zzTokenTest')).status, 401);
      assert.equal(fs.existsSync(path.join(tokenDir, 'flow.flow')), true);
      assert.equal((await undeploy('zzTokenTest', bearer('s3cret-Token'))).status, 200);
      // an origin that does not match is still refused first
      assert.equal((await deploy({ flow: flowOf('zzTokenTest') }, { ...bearer('s3cret-Token'), Origin: 'http://evil.example' })).status, 403);
      // the token does not protect the flow routes
      assert.equal((await fetch(`${base}/check`, { method: 'POST', body: JSON.stringify({ flow: flowOf('x') }) })).status, 200);
      console.log('ok - FSL_DEPLOY_TOKEN: deploy and undeploy need the bearer token (401 otherwise); /health tells');
    } finally {
      delete process.env.FSL_DEPLOY;
      delete process.env.FSL_DEPLOY_TOKEN;
      fs.rmSync(tokenDir, { recursive: true, force: true });
    }

    // Test 10: GET /docs serves the interactive API page, which reads /openapi.json
    {
      const docsRes = await fetch(`${base}/docs`);
      assert.equal(docsRes.status, 200);
      assert.match(docsRes.headers.get('content-type'), /^text\/html/);
      const html = await docsRes.text();
      assert.match(html, /FSL API docs/);
      assert.match(html, /\/openapi\.json/);
      assert.doesNotMatch(html, /<script[^>]+src=["']https?:/i);
      assert.equal((await fetch(`${base}/docs/`)).status, 200);
      const api = await fetch(`${base}/openapi.json`).then(r => r.json());
      assert.ok(api.paths['/deploy'].post);
      assert.ok(api.paths['/deploy/{serviceName}'].delete);
      assert.equal(api.components.securitySchemes.bearerAuth.scheme, 'bearer');
      assert.equal((await fetch(`${base}/health`).then(r => r.json())).endpoints.docs, 'GET /docs');
      console.log('ok - GET /docs serves the API page (no external script); /openapi.json lists deploy and undeploy');
    }

    // Test 11: GET /export and POST /import (a JSON bundle of flows with tests/cases.json and tests/caches.json)
    const outputRoot = path.join(__dirname, '..', 'output');
    const bundleNames = ['zzBundleOne', 'zzBundleTwo', 'zzBundleThree'];
    const importPost = (body, headers = {}, query = '') => fetch(`${base}/import${query}`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', ...headers },
      body: typeof body === 'string' ? body : JSON.stringify(body)
    });
    const bundleOf = (names, extra = {}) => ({
      format: 'fsl-bundle', version: 1,
      flows: names.map(n => ({ name: n, flow: flowOf(n), cases: [{ name: 'echo', input: { a: 'x' }, expectedOutput: { b: 'x' } }] })),
      ...extra
    });
    try {
      // export lists the deployed flows with their cases; it does not need FSL_DEPLOY
      delete process.env.FSL_DEPLOY;
      const exp = await fetch(`${base}/export`);
      assert.equal(exp.status, 200);
      assert.match(exp.headers.get('content-disposition'), /attachment/);
      const exported = await exp.json();
      assert.equal(exported.format, 'fsl-bundle');
      assert.equal(exported.version, 1);
      const priceOrder = exported.flows.find(f => f.name === 'priceOrder');
      assert.equal(priceOrder.flow, fs.readFileSync(path.join(outputRoot, 'priceOrder', 'flow.flow'), 'utf8'));
      assert.ok(Array.isArray(priceOrder.cases) && priceOrder.cases.length > 0);
      assert.equal((await fetch(`${base}/export`, { headers: { Origin: 'http://evil.example' } })).status, 403);

      // import is off by default
      const offImport = await importPost(bundleOf(bundleNames));
      assert.equal(offImport.status, 403);
      assert.equal(fs.existsSync(path.join(outputRoot, 'zzBundleOne')), false);

      process.env.FSL_DEPLOY = '1';
      assert.equal((await importPost(bundleOf(bundleNames), { Origin: 'http://evil.example' })).status, 403);
      assert.equal(fs.existsSync(path.join(outputRoot, 'zzBundleOne')), false);

      // refusals write nothing: not a bundle, empty, a bad flow, a wrong name, a duplicate, bad cases
      assert.equal((await importPost('not json')).status, 400);
      assert.equal((await importPost({ flows: [] })).status, 400);
      assert.equal((await importPost(bundleOf([]))).status, 400);
      const broken = bundleOf(['zzBundleOne', 'zzBundleTwo']);
      broken.flows[1].flow = 'service broken (';
      const brokenRes = await importPost(broken);
      assert.equal(brokenRes.status, 400);
      const brokenBody = await brokenRes.json();
      assert.match(brokenBody.errors[0], /^flows\[1\]:/);
      const wrongName = bundleOf(['zzBundleOne']);
      wrongName.flows[0].name = 'zzOther';
      assert.equal((await importPost(wrongName)).status, 400);
      assert.equal((await importPost(bundleOf(['zzBundleOne', 'zzBundleOne']))).status, 400);
      const badCases = bundleOf(['zzBundleOne']);
      badCases.flows[0].cases = { not: 'an array' };
      assert.equal((await importPost(badCases)).status, 400);
      assert.equal((await importPost(bundleOf([flowOf('a').slice(0, 0) + 'a'.repeat(65)]))).status, 400);
      assert.equal(fs.existsSync(path.join(outputRoot, 'zzBundleOne')), false);
      assert.equal(fs.existsSync(path.join(outputRoot, 'zzBundleTwo')), false);

      // a good bundle: flows and tests are written, no .tmp left, the flow runs
      const caches = { zzMgr: ['zzCache'] };
      const good = bundleOf(['zzBundleOne', 'zzBundleTwo']);
      good.flows[0].caches = caches;
      const imported = await importPost(good);
      assert.equal(imported.status, 200);
      assert.deepEqual(await imported.json(), { imported: ['zzBundleOne', 'zzBundleTwo'], replaced: [], count: 2 });
      assert.equal(fs.readFileSync(path.join(outputRoot, 'zzBundleOne', 'flow.flow'), 'utf8'), flowOf('zzBundleOne'));
      assert.deepEqual(JSON.parse(fs.readFileSync(path.join(outputRoot, 'zzBundleOne', 'tests', 'cases.json'), 'utf8')), good.flows[0].cases);
      assert.deepEqual(JSON.parse(fs.readFileSync(path.join(outputRoot, 'zzBundleOne', 'tests', 'caches.json'), 'utf8')), caches);
      assert.equal(fs.existsSync(path.join(outputRoot, 'zzBundleOne', 'flow.flow.tmp')), false);
      assert.deepEqual(await invoke('zzBundleTwo', { a: 'hi' }), { b: 'hi' });

      // a flow that exists needs overwrite; one existing flow stops the whole bundle
      const mixed = bundleOf(['zzBundleThree', 'zzBundleOne']);
      const conflict = await importPost(mixed);
      assert.equal(conflict.status, 409);
      assert.deepEqual((await conflict.json()).exists, ['zzBundleOne']);
      assert.equal(fs.existsSync(path.join(outputRoot, 'zzBundleThree')), false);
      assert.equal((await importPost({ ...mixed, overwrite: 'yes' })).status, 409);
      const overwritten = await importPost(mixed, {}, '?overwrite=true');
      assert.equal(overwritten.status, 200);
      assert.deepEqual(await overwritten.json(), { imported: ['zzBundleThree', 'zzBundleOne'], replaced: ['zzBundleOne'], count: 2 });
      assert.equal((await importPost({ ...bundleOf(['zzBundleTwo']), overwrite: true })).status, 200);

      // export then import gives the same flows back
      const again = (await (await fetch(`${base}/export`)).json()).flows.find(f => f.name === 'zzBundleOne');
      // a bundle without caches leaves the caches.json of the earlier import alone
      assert.deepEqual(again, { name: 'zzBundleOne', flow: flowOf('zzBundleOne'), cases: good.flows[0].cases, caches });

      // with a token both routes need it
      process.env.FSL_DEPLOY_TOKEN = 's3cret-Token';
      assert.equal((await fetch(`${base}/export`)).status, 401);
      assert.equal((await fetch(`${base}/export`, { headers: { Authorization: 'Bearer wrong' } })).status, 401);
      assert.equal((await fetch(`${base}/export`, { headers: { Authorization: 'Bearer s3cret-Token' } })).status, 200);
      assert.equal((await importPost(bundleOf(['zzBundleThree']), {}, '?overwrite=true')).status, 401);
      assert.equal((await importPost(bundleOf(['zzBundleThree']), { Authorization: 'Bearer s3cret-Token' }, '?overwrite=true')).status, 200);
      delete process.env.FSL_DEPLOY_TOKEN;

      // too large
      const huge = await importPost('{"format":"fsl-bundle","version":1,"pad":"' + 'x'.repeat(16 * 1024 * 1024) + '"}');
      assert.equal(huge.status, 413);

      const api2 = await fetch(`${base}/openapi.json`).then(r => r.json());
      assert.ok(api2.paths['/export'].get && api2.paths['/import'].post);
      console.log('ok - GET /export and POST /import: bundle round trip, all-or-nothing validation, overwrite, token, other origins, 413');
    } finally {
      delete process.env.FSL_DEPLOY;
      delete process.env.FSL_DEPLOY_TOKEN;
      for (const n of bundleNames) fs.rmSync(path.join(outputRoot, n), { recursive: true, force: true });
    }
    // Test 12: /health numbers, FSL_CORS_ORIGIN and FSL_LOG_LEVEL
    const corsDir = path.join(outputRoot, 'zzCorsTest');
    const realLog = console.log;
    try {
      const h = await fetch(`${base}/health`).then(r => r.json());
      assert.equal(typeof h.uptimeSeconds, 'number');
      assert.ok(h.memory.rss > 0 && h.memory.heapUsed > 0);
      assert.ok(h.deployedFlows >= 5);
      assert.equal(h.deployedFlows, (await fetch(`${base}/services`).then(r => r.json())).deployedFlowServices.length);
      assert.deepEqual(h.caches, { managers: 1, caches: 1 }); // caches.json: { "TestMgr": ["TestCache"] }

      // default: any origin (the behaviour before the variable existed)
      const acao = (res) => res.headers.get('access-control-allow-origin');
      assert.equal(acao(await fetch(`${base}/health`, { headers: { Origin: 'http://a.example' } })), '*');
      assert.equal(acao(await fetch(`${base}/health`)), '*');
      process.env.FSL_CORS_ORIGIN = '*';
      assert.equal(acao(await fetch(`${base}/health`)), '*');

      // none: no CORS headers, also for the preflight
      process.env.FSL_CORS_ORIGIN = 'none';
      const noneRes = await fetch(`${base}/health`, { headers: { Origin: 'http://a.example' } });
      assert.equal(acao(noneRes), null);
      assert.equal(noneRes.headers.get('access-control-allow-methods'), null);
      assert.equal(acao(await fetch(`${base}/health`, { method: 'OPTIONS', headers: { Origin: 'http://a.example' } })), null);

      // allow list: only a listed origin is echoed back, and Vary says the answer depends on Origin
      process.env.FSL_CORS_ORIGIN = 'http://a.example, http://b.example:8080/';
      const listed = await fetch(`${base}/health`, { headers: { Origin: 'http://b.example:8080' } });
      assert.equal(acao(listed), 'http://b.example:8080');
      assert.match(listed.headers.get('vary'), /Origin/);
      assert.equal(acao(await fetch(`${base}/health`, { headers: { Origin: 'http://evil.example' } })), null);
      assert.equal(acao(await fetch(`${base}/health`)), null);
      const pre = await fetch(`${base}/health`, { method: 'OPTIONS', headers: { Origin: 'http://a.example' } });
      assert.equal(pre.status, 204);
      assert.equal(acao(pre), 'http://a.example');
      assert.equal(acao(await fetch(`${base}/health`, { method: 'OPTIONS', headers: { Origin: 'http://evil.example' } })), null);

      // CORS never opens the write routes: a listed foreign origin is still refused
      process.env.FSL_CORS_ORIGIN = 'http://a.example';
      process.env.FSL_DEPLOY = '1';
      const foreign = { Origin: 'http://a.example' };
      assert.equal((await deploy({ flow: flowOf('zzCorsTest') }, foreign)).status, 403);
      assert.equal((await undeploy('priceOrder', foreign)).status, 403);
      assert.equal((await importPost(bundleOf(['zzCorsTest']), foreign)).status, 403);
      assert.equal((await fetch(`${base}/export`, { headers: foreign })).status, 403);
      assert.equal(fs.existsSync(corsDir), false);
      assert.equal(fs.existsSync(path.join(outputRoot, 'priceOrder', 'flow.flow')), true);
      delete process.env.FSL_DEPLOY;
      delete process.env.FSL_CORS_ORIGIN;

      // logging: capture what the server writes with console.log
      const logged = [];
      const capture = () => { logged.length = 0; console.log = (...a) => { const s = a.join(' '); try { const o = JSON.parse(s); if (o && o.method) logged.push(o); } catch { /* not a log line */ } }; };
      const settle = () => new Promise(r => setTimeout(r, 50));
      const secret = 's3cret-Token';

      for (const level of [undefined, 'silent', 'verbose', '']) {
        if (level === undefined) delete process.env.FSL_LOG_LEVEL; else process.env.FSL_LOG_LEVEL = level;
        capture();
        await fetch(`${base}/health`);
        await settle();
        console.log = realLog;
        assert.equal(logged.length, 0, `FSL_LOG_LEVEL=${level} must log nothing`);
      }

      process.env.FSL_LOG_LEVEL = 'info';
      capture();
      await fetch(`${base}/health?token=${secret}`, { headers: { Authorization: `Bearer ${secret}`, Origin: 'http://a.example' } });
      await fetch(`${base}/invoke/zzNotThere`, { method: 'POST', body: '{"password":"hunter2"}' });
      await settle();
      console.log = realLog;
      assert.equal(logged.length, 2);
      assert.deepEqual(Object.keys(logged[0]), ['time', 'method', 'path', 'status', 'ms']);
      assert.equal(logged[0].method, 'GET');
      assert.equal(logged[0].path, '/health');
      assert.equal(logged[0].status, 200);
      assert.ok(Number.isFinite(logged[0].ms) && logged[0].ms >= 0);
      assert.ok(!Number.isNaN(Date.parse(logged[0].time)));
      assert.deepEqual([logged[1].method, logged[1].path, logged[1].status], ['POST', '/invoke/zzNotThere', 404]);

      process.env.FSL_LOG_LEVEL = 'DEBUG';
      capture();
      await fetch(`${base}/health?token=${secret}`, { headers: { Authorization: `Bearer ${secret}`, Origin: 'http://a.example', 'User-Agent': 'fsl-test/1' } });
      await fetch(`${base}/check`, { method: 'POST', body: JSON.stringify({ flow: flowOf('x') }) });
      await settle();
      console.log = realLog;
      assert.equal(logged.length, 2);
      assert.equal(logged[0].origin, 'http://a.example');
      assert.equal(logged[0].userAgent, 'fsl-test/1');
      assert.ok(typeof logged[0].remote === 'string');
      assert.ok(logged[1].requestBytes > 0);
      // never the query string, the token or the body
      const everything = JSON.stringify(logged);
      assert.ok(!everything.includes(secret) && !everything.includes('hunter2') && !everything.includes('?'));
      console.log('ok - /health uptime, memory, flows and caches; FSL_CORS_ORIGIN (default, none, allow list, write routes stay same-origin); FSL_LOG_LEVEL info and debug log no secrets');
    } finally {
      console.log = realLog;
      delete process.env.FSL_CORS_ORIGIN;
      delete process.env.FSL_LOG_LEVEL;
      delete process.env.FSL_DEPLOY;
      fs.rmSync(corsDir, { recursive: true, force: true });
    }



    console.log('\nAll HTTP invocation tests passed successfully!');
  } catch (err) {
    console.error('HTTP Test Failed:', err);
    process.exitCode = 1;
  } finally {
    server.close();
  }
});
