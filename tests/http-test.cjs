const assert = require('node:assert/strict');
const http = require('node:http');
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

    console.log('\nAll HTTP invocation tests passed successfully!');
  } catch (err) {
    console.error('HTTP Test Failed:', err);
    process.exitCode = 1;
  } finally {
    server.close();
  }
});
