// Flow test runner. Run from the repo root: node tests/flows.cjs [ServiceName ...]
// Needs fsl-wasm/build.ps1 to have produced pkg/node first.
//
// For every output/<ServiceName>/flow.flow that has output/<ServiceName>/tests/cases.json,
// each case is run through the WebAssembly runtime:
//   [{ "name": "...", "input": {...}, "expectedOutput": {...} },
//    { "name": "...", "input": {...}, "expectedError": "text the error message contains" }]
// `expectedOutput` is compared (deep equal) with the `output` of the run result.
//
// Flows that use pub.cache need cache managers and caches. Declare them in
// output/<ServiceName>/tests/caches.json as { "<cacheManagerName>": ["<cacheName>", ...] }.
// Before every case the declarations are applied again, so each case starts with empty caches.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { run, configureCaches } = require('../fsl-wasm/pkg/node/fsl_wasm.js');
const { install: installHttpClient } = require('../http-client.cjs');

installHttpClient();

const OUTPUT_DIR = path.join(__dirname, '../output');
const only = process.argv.slice(2);

function runCase(source, c) {
  let result;
  try {
    result = JSON.parse(run(source, JSON.stringify(c.input ?? {})));
  } catch (err) {
    assert.ok(c.expectedError !== undefined, `unexpected error: ${err.message}`);
    assert.ok(err.message.includes(c.expectedError), `error "${err.message}" does not contain "${c.expectedError}"`);
    return;
  }
  assert.ok(c.expectedError === undefined, `expected an error containing "${c.expectedError}" but the flow succeeded`);
  assert.deepEqual(result.output, c.expectedOutput);
}

let passed = 0;
let failed = 0;
const skipped = [];

for (const name of fs.readdirSync(OUTPUT_DIR).sort()) {
  if (only.length && !only.includes(name)) continue;
  const flowFile = path.join(OUTPUT_DIR, name, 'flow.flow');
  const casesFile = path.join(OUTPUT_DIR, name, 'tests', 'cases.json');
  if (!fs.existsSync(flowFile)) continue;
  if (!fs.existsSync(casesFile)) {
    skipped.push(name);
    continue;
  }
  const source = fs.readFileSync(flowFile, 'utf8');
  const cachesFile = path.join(OUTPUT_DIR, name, 'tests', 'caches.json');
  const caches = fs.existsSync(cachesFile) ? fs.readFileSync(cachesFile, 'utf8') : '{}';
  for (const c of JSON.parse(fs.readFileSync(casesFile, 'utf8'))) {
    try {
      configureCaches(caches);
      runCase(source, c);
      passed += 1;
      console.log(`ok - ${name}: ${c.name}`);
    } catch (err) {
      failed += 1;
      console.log(`not ok - ${name}: ${c.name}\n  ${String(err.message).split('\n').join('\n  ')}`);
    }
  }
}

if (skipped.length) console.log(`no tests/cases.json: ${skipped.join(', ')}`);
console.log(`\n${passed} passed, ${failed} failed`);
if (failed > 0 || passed === 0) process.exitCode = 1;
