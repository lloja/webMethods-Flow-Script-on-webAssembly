// Browser test of the playground (headless Edge or Chrome, driven over the DevTools protocol).
//
//   node tests/playground-test.cjs
//
// It starts `node server.cjs` three times on free ports, in three modes, and checks the page:
//   off    FSL_DEPLOY unset: Deploy, Undeploy and Import Bundle are disabled and say why; Export All works
//   on     FSL_DEPLOY=1: Deploy, Undeploy, Export All and Import Bundle (all or nothing, replace, cancel)
//   token  FSL_DEPLOY=1 and FSL_DEPLOY_TOKEN: a wrong or cancelled token is refused, the right one deploys
// It needs the WebAssembly package (run fsl-wasm/build.ps1 first) and a Chromium based browser. The browser is
// found in the usual places, or set FSL_BROWSER to its path. Without one the test says so and exits 0.
// Flows it deploys are named zzPg*; they are removed from output/ when the test ends.
const { spawn, spawnSync } = require('child_process');
const fs = require('fs');
const net = require('net');
const os = require('os');
const path = require('path');

const ROOT = path.resolve(__dirname, '..');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let failed = 0;
let passed = 0;
const ok = (cond, msg) => {
  console.log((cond ? 'ok - ' : 'not ok - ') + msg);
  if (cond) passed++; else failed++;
};

function findBrowser() {
  const candidates = [process.env.FSL_BROWSER];
  if (process.platform === 'win32') {
    for (const base of [process.env['ProgramFiles(x86)'], process.env.ProgramFiles, process.env.LOCALAPPDATA]) {
      if (!base) continue;
      candidates.push(path.join(base, 'Microsoft', 'Edge', 'Application', 'msedge.exe'));
      candidates.push(path.join(base, 'Google', 'Chrome', 'Application', 'chrome.exe'));
    }
  } else if (process.platform === 'darwin') {
    candidates.push('/Applications/Google Chrome.app/Contents/MacOS/Google Chrome');
    candidates.push('/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge');
  } else {
    for (const name of ['google-chrome', 'google-chrome-stable', 'chromium', 'chromium-browser', 'microsoft-edge']) {
      for (const dir of (process.env.PATH || '').split(path.delimiter)) candidates.push(path.join(dir, name));
    }
  }
  return candidates.find((c) => c && fs.existsSync(c));
}

const freePort = () => new Promise((resolve, reject) => {
  const s = net.createServer();
  s.once('error', reject);
  s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => resolve(port)); });
});

const killTree = (child) => {
  if (!child || child.exitCode !== null) return;
  if (process.platform === 'win32') spawnSync('taskkill', ['/pid', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
  else child.kill('SIGKILL');
};

const flowOf = (n) => `service ${n} (input { String a; } output { String b; }) { MAP { copy a -> b; } }`;
const BUNDLE_NAMES = ['zzPgBundleA', 'zzPgBundleB'];
const ALL_NAMES = ['zzPgDeploy', 'zzPgBundleC', ...BUNDLE_NAMES];
const cleanOutput = () => {
  for (const n of ALL_NAMES) fs.rmSync(path.join(ROOT, 'output', n), { recursive: true, force: true });
};

// Opens the playground served by a fresh server in the given mode and calls fn(page).
async function withPage(browser, mode, fn) {
  const port = await freePort();
  const dbg = await freePort();
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'fsl-pg-'));
  const env = { ...process.env, PORT: String(port) };
  delete env.FSL_DEPLOY;
  delete env.FSL_DEPLOY_TOKEN;
  if (mode !== 'off') env.FSL_DEPLOY = '1';
  if (mode === 'token') env.FSL_DEPLOY_TOKEN = 's3cret';
  const server = spawn(process.execPath, ['server.cjs'], { cwd: ROOT, env, stdio: 'ignore' });
  const edge = spawn(browser, ['--headless=new', '--disable-gpu', '--no-sandbox', '--no-first-run',
    `--remote-debugging-port=${dbg}`, '--window-size=1400,900', `--user-data-dir=${profile}`, 'about:blank'], { stdio: 'ignore' });
  let ws;
  try {
    let tabs;
    for (let i = 0; i < 50 && !tabs; i++) {
      await sleep(300);
      try {
        const list = await (await fetch(`http://127.0.0.1:${dbg}/json/list`)).json();
        if (list.some((t) => t.type === 'page')) tabs = list;
      } catch (_) { /* the browser is not ready yet */ }
    }
    if (!tabs) throw new Error('the browser did not start');
    ws = new WebSocket(tabs.find((t) => t.type === 'page').webSocketDebuggerUrl);
    await new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = reject; });
    let id = 0;
    const pending = new Map();
    const errors = [];
    ws.onmessage = (m) => {
      const d = JSON.parse(m.data);
      if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); }
      if (d.method === 'Runtime.exceptionThrown') errors.push(JSON.stringify(d.params.exceptionDetails));
    };
    const send = (method, params = {}) => new Promise((res) => {
      const i = ++id;
      pending.set(i, res);
      ws.send(JSON.stringify({ id: i, method, params }));
    });
    const ev = async (expr) => {
      const r = await send('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true });
      if (r.result.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails));
      return r.result.result.value;
    };
    await send('Runtime.enable');
    await send('Page.enable');
    await send('Page.navigate', { url: `http://127.0.0.1:${port}/playground/` });
    for (let i = 0; i < 60; i++) {
      await sleep(300);
      try { if (await ev("document.getElementById('run') && !document.getElementById('run').disabled")) break; } catch (_) { /* loading */ }
    }
    await sleep(500); // initDeploy reads /health
    const page = {
      port, ev, errors,
      byId: (idName, prop) => ev(`document.getElementById('${idName}').${prop}`),
      click: (idName) => ev(`document.getElementById('${idName}').click()`),
      result: () => ev("document.getElementById('result-view').textContent"),
      setFlow: (flow) => ev(`(() => { const f = document.getElementById('flow'); f.value = ${JSON.stringify(flow)}; f.dispatchEvent(new Event('input')); })()`),
      // Answers for window.prompt (a list, used in order) and window.confirm (true, false, or 'declineReplace' to say no only to the replace question).
      answers: (o) => ev(`window.__a = ${JSON.stringify(o)}; window.prompt = () => (window.__a.prompt.length ? window.__a.prompt.shift() : null); window.confirm = (m) => { window.__lastConfirm = m; return window.__a.confirm === 'declineReplace' ? !/Replace them/.test(m) : window.__a.confirm; };`),
      importText: async (text) => {
        await ev(`(() => { const i = document.getElementById('bundle-file'); Object.defineProperty(i, 'files', { configurable: true, value: [new File([${JSON.stringify(text)}], 'b.json')] }); i.dispatchEvent(new Event('change')); })()`);
        await sleep(1000);
      },
    };
    await fn(page);
  } finally {
    try { ws && ws.close(); } catch (_) { /* already closed */ }
    killTree(edge);
    killTree(server);
    await sleep(500);
    try { fs.rmSync(profile, { recursive: true, force: true }); } catch (_) { /* the browser may still hold it */ }
  }
}

(async () => {
  const browser = findBrowser();
  if (!browser) {
    console.log('skipped - no Edge or Chrome found (set FSL_BROWSER to the path of one)');
    return;
  }
  if (!fs.existsSync(path.join(ROOT, 'fsl-wasm', 'pkg', 'web', 'fsl_wasm.js'))) {
    console.log('FAIL: fsl-wasm/pkg/web is missing; run fsl-wasm/build.ps1 first');
    process.exit(1);
  }
  cleanOutput();
  try {
    // ---- off ------------------------------------------------------------------------------------------------
    await withPage(browser, 'off', async (p) => {
      ok((await p.byId('run', 'disabled')) === false, 'off: the WebAssembly module loaded (Run is enabled)');
      ok((await p.ev("document.querySelectorAll('#sample optgroup[label=Samples] option').length")) > 0, 'off: the samples are listed');
      ok((await p.byId('export-all', 'disabled')) === false, 'off: Export All is enabled when the page is served by server.cjs');
      for (const b of ['deploy', 'undeploy', 'import-bundle']) {
        ok((await p.byId(b, 'disabled')) === true, `off: ${b} is disabled`);
        ok(/FSL_DEPLOY=1/.test(await p.byId(b, 'title')), `off: the tooltip of ${b} names FSL_DEPLOY=1`);
      }
      ok((await p.byId('delete', 'disabled')) === true, 'off: Delete is disabled while a sample is selected');
      await p.click('run');
      await sleep(800);
      ok(!/error/i.test((await p.byId('result-view', 'className'))), 'off: running the first sample gives no error');
      ok(p.errors.length === 0, 'off: no page exceptions' + (p.errors[0] ? ': ' + p.errors[0] : ''));
    });

    // ---- on -------------------------------------------------------------------------------------------------
    await withPage(browser, 'on', async (p) => {
      for (const b of ['deploy', 'undeploy', 'import-bundle', 'export-all']) {
        ok((await p.byId(b, 'disabled')) === false, `on: ${b} is enabled`);
      }
      // Deploy, replace, bad syntax, undeploy.
      await p.answers({ prompt: [], confirm: true });
      await p.setFlow(flowOf('zzPgDeploy'));
      await p.click('deploy');
      await sleep(1000);
      ok(/Deployed 'zzPgDeploy'/.test(await p.result()), 'on: Deploy writes the flow: ' + (await p.result()).split('\n')[0]);
      ok(fs.existsSync(path.join(ROOT, 'output', 'zzPgDeploy', 'flow.flow')), 'on: output/zzPgDeploy/flow.flow exists');
      const invoked = await (await fetch(`http://127.0.0.1:${p.port}/invoke/zzPgDeploy`, {
        method: 'POST', headers: { 'content-type': 'application/json' }, body: '{"a":"hi"}',
      })).json();
      ok(JSON.stringify(invoked).includes('hi'), 'on: the deployed flow answers at /invoke/zzPgDeploy');
      await p.answers({ prompt: [], confirm: false });
      await p.click('deploy');
      await sleep(800);
      ok(/cancelled/.test(await p.result()), 'on: declining the replace cancels the deploy');
      await p.answers({ prompt: [], confirm: true });
      await p.setFlow('service bad (');
      await p.click('deploy');
      await sleep(800);
      ok(/Deploy failed \(400\)/.test(await p.result()), 'on: a flow that does not parse is refused (400)');
      await p.setFlow(flowOf('zzPgDeploy'));
      await p.click('undeploy');
      await sleep(800);
      ok(/Undeployed 'zzPgDeploy'/.test(await p.result()), 'on: Undeploy removes the flow');
      ok(!fs.existsSync(path.join(ROOT, 'output', 'zzPgDeploy')), 'on: output/zzPgDeploy is gone');

      // Export All: the page saves fsl-bundle.json (the download link is intercepted).
      await p.ev("window.__saved = null; HTMLAnchorElement.prototype.click = function () { const n = this.download; fetch(this.href).then(r => r.text()).then(t => { window.__saved = { n, t }; }); };");
      await p.click('export-all');
      await sleep(800);
      const saved = JSON.parse(await p.ev('JSON.stringify(window.__saved)'));
      ok(saved && saved.n === 'fsl-bundle.json', 'on: Export All saves fsl-bundle.json');
      const exported = JSON.parse(saved.t);
      ok(exported.format === 'fsl-bundle' && exported.flows.some((f) => f.name === 'priceOrder'), 'on: the bundle holds the deployed flows');

      // Import Bundle.
      const mk = () => JSON.stringify({ format: 'fsl-bundle', version: 1, flows: BUNDLE_NAMES.map((n) => ({ name: n, flow: flowOf(n), cases: [{ name: 'c', input: { a: 'x' }, expectedOutput: { b: 'x' } }] })) });
      await p.importText(mk());
      ok(/^Imported 2 flows: zzPgBundleA, zzPgBundleB/.test(await p.result()), 'on: Import Bundle deploys every flow: ' + (await p.result()).split('\n')[0]);
      ok(fs.existsSync(path.join(ROOT, 'output', BUNDLE_NAMES[0], 'tests', 'cases.json')), 'on: the test cases of the bundle are written');
      await p.importText(mk());
      ok(/Replaced: zzPgBundleA, zzPgBundleB/.test(await p.result()), 'on: importing again asks and replaces');
      await p.answers({ prompt: [], confirm: 'declineReplace' });
      await p.importText(mk());
      ok(/Import cancelled: nothing was written/.test(await p.result()), 'on: declining the replace cancels the import');
      await p.answers({ prompt: [], confirm: true });
      const bad = JSON.parse(mk());
      bad.flows[0].name = 'zzPgBundleC';
      bad.flows[0].flow = flowOf('zzPgBundleC');
      bad.flows[1].flow = 'service broken (';
      await p.importText(JSON.stringify(bad));
      const res = await p.result();
      ok(/Import failed \(400\)/.test(res) && /flows\[1\]:/.test(res), 'on: a bundle with one bad flow lists the error');
      ok(!fs.existsSync(path.join(ROOT, 'output', 'zzPgBundleC')), 'on: nothing is written for a refused bundle');
      await p.importText('{"hello":1}');
      ok(/not an fsl-bundle file/.test(await p.result()), 'on: a file that is not a bundle is refused by the page');
      ok(p.errors.length === 0, 'on: no page exceptions' + (p.errors[0] ? ': ' + p.errors[0] : ''));
    });

    // ---- token ----------------------------------------------------------------------------------------------
    await withPage(browser, 'token', async (p) => {
      ok((await (await fetch(`http://127.0.0.1:${p.port}/health`)).json()).deployTokenRequired === true, 'token: /health says a token is required');
      await p.setFlow(flowOf('zzPgDeploy'));
      await p.answers({ prompt: ['wrong'], confirm: true });
      await p.click('deploy');
      await sleep(800);
      ok(/Deploy failed \(401\)/.test(await p.result()), 'token: a wrong token is refused (401)');
      ok(!fs.existsSync(path.join(ROOT, 'output', 'zzPgDeploy')), 'token: nothing is written with a wrong token');
      await p.answers({ prompt: [null], confirm: true });
      await p.click('deploy');
      await sleep(800);
      ok(/Deploy failed \(401\)/.test(await p.result()), 'token: cancelling the token prompt is refused');
      await p.answers({ prompt: ['s3cret'], confirm: true });
      await p.click('deploy');
      await sleep(1000);
      ok(/Deployed 'zzPgDeploy'/.test(await p.result()), 'token: the right token deploys the flow');
      ok(fs.existsSync(path.join(ROOT, 'output', 'zzPgDeploy', 'flow.flow')), 'token: output/zzPgDeploy/flow.flow exists');
      ok(p.errors.length === 0, 'token: no page exceptions' + (p.errors[0] ? ': ' + p.errors[0] : ''));
    });
  } catch (e) {
    console.log('not ok - exception: ' + e.message);
    failed++;
  } finally {
    cleanOutput();
  }
  console.log(failed ? `\n${failed} FAILED, ${passed} passed` : `\n${passed} playground checks passed`);
  process.exit(failed ? 1 : 0);
})();
