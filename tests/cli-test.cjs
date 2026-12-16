// Tests for cli.cjs
const assert = require('node:assert/strict');
const { execSync, spawn, spawnSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const cli = path.join(__dirname, '../cli.cjs');

console.log('Testing cli.cjs...');

// 1. services command
const servicesOut = execSync(`node "${cli}" services`, { encoding: 'utf8' });
assert.ok(servicesOut.includes('Supported services (238 total'));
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

// 6. test command: runs tests/cases.json of the named flows, exit code 1 on a failure
const testOut = execSync(`node "${cli}" test priceOrder`, { encoding: 'utf8' });
assert.ok(/ok - priceOrder: /.test(testOut) && testOut.includes('0 failed'));
const noCases = spawnSync(process.execPath, [cli, 'test', 'noSuchFlow'], { encoding: 'utf8' });
assert.equal(noCases.status, 1);
console.log('ok - cli.cjs test');

// 7. deploy and undeploy against a server started with FSL_DEPLOY=1 and a token
const PORT = 3471;
const NAME = 'cliTestTmp';
const TOKEN = 'cli-s3cret';
const url = `http://127.0.0.1:${PORT}`;
const dir = path.join(__dirname, '..', 'output', NAME);
const tmpFlow = path.join(__dirname, '..', '.bob', 'tmp', `${NAME}.flow`);
const flowText = `interface demo\nservice ${NAME} (\n  input { String a; }\n  output { String b; }\n) {\n  MAP { copy a -> b; }\n}\n`;
const cliRun = (args, env = {}) => spawnSync(process.execPath, [cli, ...args], { encoding: 'utf8', env: { ...process.env, FSL_DEPLOY_TOKEN: '', ...env } });

(async () => {
  const server = spawn(process.execPath, [path.join(__dirname, '..', 'server.cjs')], {
    env: { ...process.env, PORT: String(PORT), FSL_DEPLOY: '1', FSL_DEPLOY_TOKEN: TOKEN }, stdio: 'ignore'
  });
  try {
    for (let i = 0; i < 50; i++) {
      try { if ((await fetch(`${url}/health`)).ok) break; } catch (_) { /* not up yet */ }
      await new Promise((r) => setTimeout(r, 100));
    }
    fs.mkdirSync(path.dirname(tmpFlow), { recursive: true });
    fs.writeFileSync(tmpFlow, flowText);

    let r = cliRun(['deploy', tmpFlow, '--url', url]);
    assert.equal(r.status, 1);
    assert.ok(r.stderr.includes('401'), r.stderr);
    r = cliRun(['deploy', tmpFlow, '--url', url, '--token', 'wrong']);
    assert.equal(r.status, 1);
    assert.ok(r.stderr.includes('401'), r.stderr);

    r = cliRun(['deploy', tmpFlow, '--url', url], { FSL_DEPLOY_TOKEN: TOKEN });
    assert.equal(r.status, 0, r.stderr);
    assert.ok(r.stdout.includes(`Deployed '${NAME}'`) && fs.existsSync(path.join(dir, 'flow.flow')), r.stdout);
    const invoked = await (await fetch(`${url}/invoke/${NAME}`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{"a":"x"}' })).json();
    assert.equal(invoked.output.b, 'x');

    r = cliRun(['deploy', tmpFlow, '--url', url, '--token', TOKEN]);
    assert.equal(r.status, 1);
    assert.ok(r.stderr.includes('409') && r.stderr.includes('--overwrite'), r.stderr);
    r = cliRun(['deploy', tmpFlow, '--url', url, '--token', TOKEN, '--overwrite']);
    assert.equal(r.status, 0, r.stderr);
    assert.ok(r.stdout.includes(`Replaced '${NAME}'`), r.stdout);

    fs.writeFileSync(tmpFlow, 'service broken (');
    r = cliRun(['deploy', tmpFlow, '--url', url, '--token', TOKEN]);
    assert.equal(r.status, 1);
    assert.ok(r.stderr.includes('Parse Error'), r.stderr);
    r = cliRun(['deploy', tmpFlow, '--bogus']);
    assert.equal(r.status, 1);
    assert.ok(r.stderr.includes('Unknown option'), r.stderr);
    console.log('ok - cli.cjs deploy (token, 409 and --overwrite, parse error before the request)');

    r = cliRun(['undeploy', NAME, '--url', url]);
    assert.equal(r.status, 1);
    assert.ok(r.stderr.includes('401'), r.stderr);
    r = cliRun(['undeploy', NAME, '--url', url, '--token', TOKEN]);
    assert.equal(r.status, 0, r.stderr);
    assert.ok(r.stdout.includes(`Undeployed '${NAME}'`) && !fs.existsSync(dir), r.stdout);
    r = cliRun(['undeploy', NAME, '--url', url, '--token', TOKEN]);
    assert.equal(r.status, 1);
    assert.ok(r.stderr.includes('404'), r.stderr);
    r = cliRun(['undeploy', NAME, '--url', 'http://127.0.0.1:1']);
    assert.equal(r.status, 1);
    assert.ok(r.stderr.includes('Cannot reach'), r.stderr);
    console.log('ok - cli.cjs undeploy (token, 404, unreachable server)');

    console.log('All CLI tests passed successfully!');
  } catch (e) {
    console.error(e);
    process.exitCode = 1;
  } finally {
    server.kill();
    fs.rmSync(dir, { recursive: true, force: true });
    fs.rmSync(tmpFlow, { force: true });
  }
})();
