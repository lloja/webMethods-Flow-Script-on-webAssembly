// Smoke test for the WebAssembly build. Run with: node tests/smoke.cjs
// Needs ./build.ps1 to have produced pkg/node first.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { run, check, supportedServices, hasRegex } = require('../pkg/node/fsl_wasm.js');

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
  assert.equal(names.length, 113);
  assert.ok(names.includes('pub.math:addInts'));
  assert.ok(names.includes('pub.math:addObjects'));
  assert.ok(names.includes('pub.math:roundNumber'));
  assert.ok(names.includes('pub.date:dateTimeFormat'));
  assert.ok(names.includes('pub.hashtable:put'));
  assert.ok(names.includes('pub.xml:xmlStringToXMLNode'));
  assert.ok(names.includes('pub.json:documentToJSONString'));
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

test('pub.xml and pub.json convert XML to JSON in WebAssembly', () => {
  const convertFlow = fs.readFileSync(path.join(__dirname, '../../output/convertXML/flow.flow'), 'utf8');
  const r = JSON.parse(run(convertFlow, JSON.stringify({ xml: '<root><greeting>Hello WebAssembly</greeting></root>' })));
  assert.deepEqual(JSON.parse(r.output.output), { root: { greeting: 'Hello WebAssembly' } });
});

test('every playground sample parses and runs', () => {
  const html = fs.readFileSync(path.join(__dirname, '../../playground/index.html'), 'utf8');
  const samples = [...html.matchAll(/<script type="text\/plain" class="sample" data-name="([^"]+)" data-input='([^']+)'>([\s\S]*?)<\/script>/g)];
  assert.equal(samples.length, 4);
  for (const [, name, input, source] of samples) {
    const r = JSON.parse(run(source, JSON.stringify(JSON.parse(input))));
    assert.ok(Object.keys(r.output).length > 0, `${name} produced no output`);
  }
});

console.log(`\n${passed} smoke tests passed`);
