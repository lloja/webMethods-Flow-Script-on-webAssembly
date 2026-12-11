// Tests for cli.cjs
const assert = require('node:assert/strict');
const { execSync } = require('node:child_process');
const path = require('node:path');

const cli = path.join(__dirname, '../cli.cjs');

console.log('Testing cli.cjs...');

// 1. services command
const servicesOut = execSync(`node "${cli}" services`, { encoding: 'utf8' });
assert.ok(servicesOut.includes('Supported services (212 total'));
assert.ok(servicesOut.includes('pub.math:addInts'));
assert.ok(servicesOut.includes('pub.mime:createMimeData'));
console.log('ok - cli.cjs services');

// 2. check command
const checkOut = execSync(`node "${cli}" check output/convertXML/flow.flow`, { encoding: 'utf8' });
assert.ok(checkOut.includes('Flow syntax is valid'));
assert.ok(checkOut.includes('Service: convertXML'));
console.log('ok - cli.cjs check');

// 3. run command with inline JSON
const runOut = execSync(`node "${cli}" run output/splitCsvLine/flow.flow "{\\"line\\":\\"a,b,,d\\"}"`, { encoding: 'utf8' });
assert.ok(runOut.includes('Output'));
assert.ok(runOut.includes('"d"'));
console.log('ok - cli.cjs run inline JSON');

// 4. run command with --trace
const traceOut = execSync(`node "${cli}" run output/priceOrder/flow.flow "{\\"prices\\":[\\"10\\",\\"20\\"],\\"taxRate\\":\\"0.1\\"}" --trace`, { encoding: 'utf8' });
assert.ok(traceOut.includes('Execution Trace'));
assert.ok(traceOut.includes('INVOKE pub.math:addFloatList'));
console.log('ok - cli.cjs run --trace');

// 5. run command with --raw
const rawOut = execSync(`node "${cli}" run output/priceOrder/flow.flow "{\\"prices\\":[\\"10\\",\\"20\\"],\\"taxRate\\":\\"0.1\\"}" --raw`, { encoding: 'utf8' });
const parsed = JSON.parse(rawOut);
assert.equal(parsed.output.subtotal, '30.0');
console.log('ok - cli.cjs run --raw');

console.log('All CLI tests passed successfully!');
