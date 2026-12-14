// Smoke test for the WebAssembly build. Run with: node tests/smoke.cjs
// Needs ./build.ps1 to have produced pkg/node first.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { run, check, supportedServices, hasRegex, configureCaches, resetCaches } = require('../pkg/node/fsl_wasm.js');

const examples = path.join(__dirname, '../../.bob/skills/wm-integration-skills/skills/flow/examples/basic');
const flow = (rel) => fs.readFileSync(path.join(examples, rel), 'utf8');
const exec = (rel, input) => JSON.parse(run(flow(rel), JSON.stringify(input)));

let passed = 0;
function test(name, fn) {
  fn();
  passed += 1;
  console.log(`ok - ${name}`);
}

test('lists the supported services', () => {
  const names = supportedServices();
  assert.equal(names.length, 216);
  assert.ok(names.includes('pub.math:addInts'));
  assert.ok(names.includes('pub.math:addObjects'));
  assert.ok(names.includes('pub.math:roundNumber'));
  assert.ok(names.includes('pub.date:dateTimeFormat'));
  assert.ok(names.includes('pub.hashtable:put'));
  assert.ok(names.includes('pub.xml:xmlStringToXMLNode'));
  assert.ok(names.includes('pub.json:documentToJSONString'));
  assert.ok(names.includes('pub.json.schema:validate'));
  assert.ok(names.includes('pub.storage:put'));
  assert.ok(names.includes('pub.storage:get'));
  assert.ok(names.includes('pub.cache:get'));
  assert.ok(names.includes('pub.cache.lock:acquireLock'));
  assert.ok(names.includes('pub.compress:compressData'));
  assert.ok(names.includes('pub.compress:decompressData'));
  assert.ok(names.includes('pub.flow:getRetryCount'));
  assert.ok(names.includes('pub.flow:throwExceptionForRetry'));
  assert.ok(names.includes('pub.flow:getCallerIdentity'));
  assert.ok(names.includes('pub.flow:getSession'));
  assert.ok(names.includes('pub.flow:setActivityLog'));
  assert.ok(names.includes('pub.flow:setHTTPResponse'));
  assert.ok(names.includes('pub.flow:setResponseHeaders'));
  assert.ok(names.includes('pub.client:http'));
  assert.ok(!names.includes('pub.cache:search'));
});

test('pub.client:http needs a host and checks its input first', () => {
  const f = (url) => `service h (input { String url; }) { INVOKE pub.client:http { input { copy url -> url; set method = "get"; } } }`;
  assert.throws(() => run(f(''), '{"url":"ftp://x"}'), /ISS\.0086\.9005/);
  assert.throws(() => run(f(''), '{"url":"http://localhost:1/"}'), /pub\.client:http is not available/);
});

test('pub.cache keeps its contents between runs and needs declared caches', () => {
  const flowOf = (body) => `service c (output { String there; Document got; }) { ${body} }`;
  const put = flowOf(`INVOKE pub.cache:put {
    input { set cacheManagerName = "M"; set cacheName = "C"; set key = "k"; set value = { n: 7 }; }
  }`);
  const get = flowOf(`INVOKE pub.cache:get {
    input { set cacheManagerName = "M"; set cacheName = "C"; set key = "k"; }
    output { copy value -> got; }
  }`);
  configureCaches('{"M": ["C"]}');
  run(put, '{}');
  assert.deepEqual(JSON.parse(run(get, '{}')).output.got, { n: 7 });
  resetCaches();
  assert.equal(JSON.parse(run(get, '{}')).output.got ?? null, null);
  assert.throws(() => run(put.replace('"C"', '"Nope"'), '{}'), /Nope/);
  configureCaches('{"M": ["C"]}');
  assert.throws(() => configureCaches('[]'), /cache configuration/);
  assert.throws(() => configureCaches('not json'), /not valid JSON/);
  configureCaches('{}');
});

test('pub.storage stores and retrieves in-memory documents in WebAssembly', () => {
  const src = `service testStorage (output { Document retrieved; }) {
    INVOKE pub.storage:put {
      input {
        set storeName = "sessionStore";
        set key = "user-123";
        set value = { username: "Alice", role: "admin" };
      }
    }
    INVOKE pub.storage:get {
      input {
        set storeName = "sessionStore";
        set key = "user-123";
      }
      output { copy value -> retrieved; }
    }
  }`;
  const r = JSON.parse(run(src, '{}'));
  assert.deepEqual(r.output.retrieved, { username: 'Alice', role: 'admin' });
});

test('pub.json.schema:validate validates JSON against schema in WebAssembly', () => {
  const src = `service testSchema (output { String isValid; recordList errors; }) {
    INVOKE pub.json.schema:validate { }
  }`;
  const schema = JSON.stringify({
    type: 'object',
    required: ['name'],
    properties: { name: { type: 'string' }, count: { type: 'integer' } }
  });
  const validRes = JSON.parse(run(src, JSON.stringify({
    jsonString: JSON.stringify({ name: 'Widget', count: 5 }),
    schemaPath: schema
  })));
  assert.equal(validRes.output.isValid, 'true');
  assert.deepEqual(validRes.output.errors, []);

  const invalidRes = JSON.parse(run(src, JSON.stringify({
    jsonString: JSON.stringify({ count: 'five' }),
    schemaPath: schema
  })));
  assert.equal(invalidRes.output.isValid, 'false');
  assert.ok(invalidRes.output.errors.length > 0);
});

test('MAPFOREACH maps and filters array elements in WebAssembly', () => {
  const src = `service s (input { recordList people { } } output { recordList contacts { } }) {
    MAP { MAPFOREACH { inArray: "/people"; outArray: "/contacts"; condition: active == "yes";
      MAP { copy first -> name; } }; }
  }`;
  const people = [{ first: 'Ann', active: 'yes' }, { first: 'Bob', active: 'no' }];
  const r = JSON.parse(run(src, JSON.stringify({ people })));
  assert.deepEqual(r.output.contacts, [{ name: 'Ann' }]);
});

test('roundNumber rounds exactly in decimal', () => {
  const src = `service s (input { String n; } output { String r; }) {
    INVOKE pub.math:roundNumber {
      input { copy n -> num; set numberOfDigits = "2"; }
      output { copy roundedNumber -> r; }
    }
  }`;
  const r = JSON.parse(run(src, JSON.stringify({ n: '1.005' })));
  assert.equal(r.output.r, '1.01');
});

test('run() returns a trace only when asked, and takes options as JSON', () => {
  const src = `service s (output { String r; }) {
    MAP { set a = "1"; }
    INVOKE pub.math:addInts { input { copy a -> num1; set num2 = "2"; } output { copy value -> r; } }
  }`;
  const plain = JSON.parse(run(src, '{}'));
  assert.deepEqual(Object.keys(plain), ['output', 'logs']);
  assert.deepEqual(JSON.parse(run(src, '{}', '')), plain);
  assert.deepEqual(JSON.parse(run(src, '{}', '{"trace":false}')), plain);

  const traced = JSON.parse(run(src, '{}', '{"trace":true}'));
  assert.deepEqual(traced.output, plain.output);
  assert.deepEqual(traced.trace.map((t) => [t.step, t.depth]), [['MAP', 1], ['INVOKE pub.math:addInts', 1]]);
  assert.deepEqual(traced.trace[0].pipeline, { a: '1' });
  assert.equal(traced.trace[1].pipeline.r, '3');
  assert.equal(traced.traceTruncated, undefined);
  assert.throws(() => run(src, '{}', 'not json'), /options are not valid JSON/);
});
test('hasRegex() reports that the regex engine is not compiled in', () => {
  assert.equal(hasRegex(), false);
});

test('check() reports the service name and declared inputs/outputs', () => {
  const info = JSON.parse(check(flow('Math/addTwoNumbers/addTwoNumbers.flow')));
  assert.equal(info.name, 'addTwoNumbers');
  assert.deepEqual(info.inputs, ['num1', 'num2']);
  assert.deepEqual(info.outputs, ['sum']);
});

test('addTwoNumbers adds 64-bit integers', () => {
  const r = exec('Math/addTwoNumbers/addTwoNumbers.flow', { num1: '4000000000', num2: '3000000000' });
  assert.deepEqual(r.output, { sum: '7000000000' });
});

test('addTwoNumbers throws on a decimal', () => {
  assert.throws(
    () => run(flow('Math/addTwoNumbers/addTwoNumbers.flow'), '{"num1":"3.14","num2":"1"}'),
    /ServiceException/,
  );
});

test('TRY/CATCH/FINALLY returns output and debug logs', () => {
  const r = exec('FlowSteps/TRY-CATCH/tryCatchExample.flow', { dividend: '10', divisor: '0' });
  assert.equal(r.output.status, 'ERROR');
  assert.equal(r.output.errorMessage, '/ by zero');
  assert.equal(r.logs.length, 2);
});

test('SWITCH falls through to $default', () => {
  const r = exec('FlowSteps/SWITCH/routeByOrderStatus.flow', { orderStatus: 'LOST' });
  assert.equal(r.output.action, 'REVIEW');
});

test('calculateDiscount formats doubles like Java', () => {
  const r = exec('FlowSteps/MAP/calculateDiscount.flow', { originalPrice: '200', discountPercent: '10' });
  assert.deepEqual(r.output, { discountAmount: '20.0', finalPrice: '180.0' });
});

test('an infinite loop stops at the step limit instead of hanging', () => {
  assert.throws(() => run('service s { WHILE (true) { MAP; } }', '{}'), /StepLimitExceeded/);
});

test('bad input JSON and bad flow text are reported as errors', () => {
  assert.throws(() => run('service s { MAP; }', '{not json'), /not valid JSON/);
  assert.throws(() => check('service s { MAP { '), (err) => {
    return err.message.includes('ParseError') && err.message.includes(' | ') && err.message.includes('^');
  });
});

test('pub.compress compresses and decompresses bytes in WebAssembly', () => {
  const src = `service s (output { String ok; }) {
    INVOKE pub.compress:compressData {
      input {
        set compressionScheme = "gzip";
        set loadAs = "bytes";
        mapTarget { Document data { } }
        set data/string = "hello wasm";
      }
      output {
        mapSource { Document compressedData { } }
        copy compressedData/bytes -> gz;
      }
    }
    INVOKE pub.compress:decompressData {
      input {
        set compressionScheme = "gzip";
        set loadAs = "bytes";
        mapTarget { Document data { } }
        copy gz -> data/bytes;
      }
      output {
        mapSource { Document decompressedData { } }
        copy decompressedData/bytes -> rawBytes;
      }
    }
    INVOKE pub.string:bytesToString {
      input { copy rawBytes -> bytes; set encoding = "UTF-8"; }
      output { copy string -> back; }
    }
    INVOKE pub.string:compareStrings {
      input { set inString1 = "hello wasm"; copy back -> inString2; }
      output { copy isEqual -> ok; }
    }
  }`;
  const r = JSON.parse(run(src, '{}'));
  assert.equal(r.output.ok, 'true');
});

test('pub.xml and pub.json convert XML to JSON in WebAssembly', () => {
  const convertFlow = fs.readFileSync(path.join(__dirname, '../../output/convertXML/flow.flow'), 'utf8');
  const r = JSON.parse(run(convertFlow, JSON.stringify({ xml: '<root><greeting>Hello WebAssembly</greeting></root>' })));
  assert.deepEqual(JSON.parse(r.output.output), { root: { greeting: 'Hello WebAssembly' } });
});

test('every playground sample parses and runs', () => {
  const html = fs.readFileSync(path.join(__dirname, '../../playground/index.html'), 'utf8');
  const samples = [...html.matchAll(/<script type="text\/plain" class="sample" data-name="([^"]+)" data-input='([^']+)'>([\s\S]*?)<\/script>/g)];
  assert.equal(samples.length, 8);
  configureCaches('{"default": ["sessionCache"]}');
  for (const [, name, input, source] of samples) {
    const r = JSON.parse(run(source, JSON.stringify(JSON.parse(input))));
    assert.ok(Object.keys(r.output).length > 0, `${name} produced no output`);
    for (const [key, value] of Object.entries(r.output)) {
      assert.ok(value !== '' && value !== null, `${name}: output ${key} is empty`);
    }
    if (name.startsWith('MIME')) assert.match(r.output.envelope, /Hello from WebAssembly MIME!/);
  }
  resetCaches();
});

test('the pub.flow response services come back as "response" in the run result', () => {
  const flow = `service s (output { String x; }) {
    INVOKE pub.flow:setResponseCode { input { mapTarget { String responseCode; } set responseCode = "404"; } }
    MAP { mapTarget { String x; } set x = "y"; }
  }`;
  const r = JSON.parse(run(flow, '{}'));
  assert.deepEqual(r.response, { statusCode: 404, reasonPhrase: 'Not Found' });
  assert.equal(r.output.x, 'y');
  assert.equal(JSON.parse(run('service s () { MAP; }', '{}')).response, undefined);
});

console.log(`\n${passed} smoke tests passed`);
