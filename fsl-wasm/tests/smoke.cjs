// Smoke test for the WebAssembly build. Run with: node tests/smoke.cjs
// Needs ./build.ps1 to have produced pkg/node first.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { run, check, supportedServices, hasRegex, configureCaches, resetCaches, configureRestDescriptors } = require('../pkg/node/fsl_wasm.js');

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
  assert.equal(names.length, 268);
  assert.ok(names.includes('pub.math:addInts'));
  assert.ok(names.includes('pub.security.util:createSecureString'));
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

test('configureRestDescriptors rejects bad input and accepts an empty set', () => {
  assert.throws(() => configureRestDescriptors('not json'), /not valid JSON/);
  assert.throws(() => configureRestDescriptors('[]'), /radName/);
  configureRestDescriptors('{}');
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

const playgroundHtml = fs.readFileSync(path.join(__dirname, '../../playground/index.html'), 'utf8');
const sampleRe = /<script type="text\/plain" class="sample" data-name="([^"]+)" data-input='([^']+)'(?: data-tests='([^']+)')?>([\s\S]*?)<\/script>/g;

test('every playground sample parses and runs', () => {
  const samples = [...playgroundHtml.matchAll(sampleRe)];
  assert.equal(samples.length, 8);
  configureCaches('{"default": ["sessionCache"]}');
  for (const [, name, input, , source] of samples) {
    const r = JSON.parse(run(source, JSON.stringify(JSON.parse(input))));
    assert.ok(Object.keys(r.output).length > 0, `${name} produced no output`);
    for (const [key, value] of Object.entries(r.output)) {
      assert.ok(value !== '' && value !== null, `${name}: output ${key} is empty`);
    }
    if (name.startsWith('MIME')) assert.match(r.output.envelope, /Hello from WebAssembly MIME!/);
  }
  resetCaches();
});

// The Tests tab of the playground: its comparison code is the block between <test-runner> markers in the page.
const { runCases, diffValues } = new Function(
  /<test-runner>([\s\S]*?)\/\/ <\/test-runner>/.exec(playgroundHtml)[1] + '\nreturn { runCases, diffValues };')();

test('the playground test runner passes the sample tests and reports failures like tests/flows.cjs', () => {
  const samples = [...playgroundHtml.matchAll(sampleRe)].filter((m) => m[3]);
  assert.equal(samples.length, 3);
  for (const [, name, , tests, source] of samples) {
    const results = runCases((i) => run(source, i), JSON.parse(tests));
    assert.ok(results.length >= 2, name);
    for (const r of results) assert.ok(r.ok, `${name}: ${r.name}: ${r.lines.join(' | ')}`);
  }

  const src = 'service s (input { String a; } output { String x; }) { MAP { copy a -> x; } }';
  const go = (cases) => runCases((i) => run(src, i), cases);
  const [pass, wrongValue, extra, missing, noKey, err, nothing, order] = go([
    { name: 'p', input: { a: '1' }, expectedOutput: { x: '1' } },
    { name: 'w', input: { a: '1' }, expectedOutput: { x: '2' } },
    { input: { a: '1' }, expectedOutput: {} },
    { name: 'm', input: { a: '1' }, expectedOutput: { x: '1', y: '2' } },
    { name: 'type', input: { a: '1' }, expectedOutput: { x: 1 } },
    { name: 'e', input: { a: '1' }, expectedError: 'boom' },
    { name: 'n', input: {} },
    { name: 'o', input: { a: '1' }, expectedOutput: { x: '1' } },
  ]);
  assert.equal(pass.ok, true);
  assert.deepEqual([wrongValue.ok, wrongValue.lines], [false, ['output.x: expected "2", got "1"']]);
  assert.deepEqual([extra.name, extra.ok, extra.lines], ['case 3', false, ['output.x: not expected, got "1"']]);
  assert.deepEqual(missing.lines, ['output.y: expected "2", but it is missing']);
  assert.deepEqual(noKey.lines, ['output.x: expected 1, got "1"']);
  assert.match(err.lines[0], /Expected an error containing "boom", but the flow succeeded/);
  assert.match(nothing.lines[0], /neither "expectedOutput" nor "expectedError"/);
  assert.equal(order.ok, true);

  const bad = runCases((i) => run('service s () { INVOKE pub.math:noSuch { } }', i), [
    { name: 'wrong text', expectedError: 'zzz' },
    { name: 'right text', expectedError: 'noSuch' },
    { name: 'unexpected', expectedOutput: {} },
  ]);
  assert.deepEqual(bad.map((r) => r.ok), [false, true, false]);
  assert.match(bad[0].lines[0], /does not contain "zzz"/);
  assert.match(bad[2].lines[0], /^Unexpected error: /);

  assert.throws(() => runCases(() => '{}', { not: 'an array' }), /JSON array/);
  const diffs = [];
  diffValues({ list: [1, 2, 3], o: { a: 1 } }, { list: [1, 5], o: [] }, 'output', diffs);
  assert.deepEqual(diffs, ['output.list[1]: expected 2, got 5', 'output.list[2]: expected 3, but it is missing', 'output.o: expected {"a":1}, got []']);
  let resets = 0;
  runCases((i) => run(src, i), [{ input: { a: 'x' }, expectedOutput: { x: 'x' } }, { input: { a: 'y' }, expectedOutput: { x: 'y' } }], () => { resets += 1; });
  assert.equal(resets, 2);
});

// The flow editor of the playground: highlighting code is the block between <fsl-highlight> markers.
const { highlightFsl, fslErrorPosition, fslOffset } = new Function(
  /<fsl-highlight>([\s\S]*?)\/\/ <\/fsl-highlight>/.exec(playgroundHtml)[1] + '\nreturn { highlightFsl, fslErrorPosition, fslOffset };')();

test('the playground highlighter keeps the text, marks the tokens and reads parse error positions', () => {
  const text = (html) => html.replace(/<[^>]*>/g, '').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&');
  const span = (cls, s) => `<span class="${cls}">${s}</span>`;
  assert.equal(highlightFsl(''), '\n');
  assert.equal(
    highlightFsl('MAP { copy a -> $x; set n = "q\\"<"; } // c <b>\nString `xml` 12 pub.math:addInts'),
    `${span('tk-kw', 'MAP')} { ${span('tk-kw', 'copy')} a -&gt; ${span('tk-var', '$x')}; ${span('tk-kw', 'set')} n = `
      + `${span('tk-str', '"q\\"&lt;"')}; } ${span('tk-cm', '// c &lt;b&gt;')}\n${span('tk-type', 'String')} `
      + `${span('tk-str', '`xml`')} ${span('tk-num', '12')} ${span('tk-svc', 'pub.math:addInts')}\n`);
  // block comment, unterminated string and unterminated block comment run to the end; a word that merely contains a keyword stays plain
  assert.equal(highlightFsl('/* a\nb */ x'), `${span('tk-cm', '/* a\nb */')} x\n`);
  assert.equal(highlightFsl('"open'), `${span('tk-str', '"open')}\n`);
  assert.equal(highlightFsl('/* open'), `${span('tk-cm', '/* open')}\n`);
  assert.equal(highlightFsl('mapping copyright settle'), 'mapping copyright settle\n');
  // the text of every sample survives, and so does a long unusual one
  for (const m of playgroundHtml.matchAll(sampleRe)) assert.equal(text(highlightFsl(m[4])), m[4] + '\n');
  const odd = '<&>\u00e9\t"\\`$ // /* \u2603 */';
  assert.equal(text(highlightFsl(odd)), odd + '\n');
  assert.equal(highlightFsl('a'.repeat(300001)), 'a'.repeat(300001) + '\n');
  // parse error position: the real message of the parser
  let message = '';
  try { check('service a (input { String x; } output { String y; }) {\n  MAP {\n    copy x -> ;\n  }\n}'); } catch (e) { message = e.message; }
  assert.deepEqual(fslErrorPosition(message), { line: 3, col: 15 });
  assert.equal(fslErrorPosition('FlowException: boom'), null);
  const src = 'ab\ncde\n\nf';
  assert.deepEqual([[1, 1], [1, 2], [1, 9], [2, 3], [3, 1], [4, 1], [4, 5], [9, 1]].map(([l, c]) => fslOffset(src, l, c)), [0, 1, 2, 5, 7, 8, 9, 9]);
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
