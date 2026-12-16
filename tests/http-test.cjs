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


    console.log('\nAll HTTP invocation tests passed successfully!');
  } catch (err) {
    console.error('HTTP Test Failed:', err);
    process.exitCode = 1;
  } finally {
    server.close();
  }
});
