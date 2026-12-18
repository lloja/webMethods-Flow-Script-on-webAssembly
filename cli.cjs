#!/usr/bin/env node
// Standalone CLI runner for webMethods Flow Script on WebAssembly.
// Usage:
//   node cli.cjs run <flow.flow> [input.json | '{"key":"val"}'] [--trace] [--http] [--smtp] [--caches <caches.json>]
//   node cli.cjs check <flow.flow>
//   node cli.cjs services
//   node cli.cjs test [ServiceName ...]
//   node cli.cjs deploy <flow.flow> [--url <server>] [--token <token>] [--overwrite]
//   node cli.cjs undeploy <ServiceName> [--url <server>] [--token <token>]

const fs = require('node:fs');
const path = require('node:path');
const { install: installHttpClient } = require('./http-client.cjs');
const { install: installSmtpClient } = require('./smtp-client.cjs');
const { install: installFtpClient } = require('./ftp-client.cjs');
const { install: installLdapClient } = require('./ldap-client.cjs');
const { install: installFileClient } = require('./file-client.cjs');

let wasm;
try {
  wasm = require('./fsl-wasm/pkg/node/fsl_wasm.js');
} catch (e) {
  console.error('Error: WebAssembly module not found. Run fsl-wasm/build.ps1 first.');
  process.exit(1);
}

const { run, check, supportedServices, hasRegex, configureCaches, configureRestDescriptors, resetCaches } = wasm;
const { listDescriptors, loadDescriptors } = require('./rad-loader.cjs');

function printHelp() {
  console.log(`
webMethods Flow Script on WebAssembly - CLI Runner

Usage:
  node cli.cjs run <file.flow> [input] [options]   Execute a flow file
  node cli.cjs check <file.flow>                  Validate syntax & inspect signatures
  node cli.cjs services                           List all supported pub.* services
  node cli.cjs test [ServiceName ...]             Run output/<ServiceName>/tests/cases.json (all flows when no name)
  node cli.cjs deploy <file.flow> [options]       Send a flow to a running server (POST /deploy)
  node cli.cjs undeploy <ServiceName> [options]   Remove a deployed flow (DELETE /deploy/<ServiceName>)
  node cli.cjs --help                             Show this help message

Options:
  --trace             Enable step-by-step execution trace
  --raw               Print raw unformatted JSON output
  --caches <file>     Load cache configurations (defaults to ./caches.json if present)
  --descriptors <dir> Swagger 2.0 files for pub.client:restClient (defaults to ./descriptors if present);
                      descriptors/a/b.json is the radName "a:b"
  --no-http           Disallow pub.client:http (or set FSL_HTTP_CLIENT=0)
  --no-smtp           Disallow pub.client:smtp, which sends real mail (or set FSL_SMTP_CLIENT=0)
  --no-ftp            Disallow pub.client:ftp and pub.client.ftp:* (or set FSL_FTP_CLIENT=0)
  --no-ldap           Disallow pub.client.ldap:* (or set FSL_LDAP_CLIENT=0)
  --file-root <dir>   Allow pub.file:* inside this folder only (or set FSL_FILE_ROOT); off without it

Options of deploy and undeploy (the server must run with FSL_DEPLOY=1):
  --url <server>      Server address (default FSL_URL or http://localhost:3000)
  --token <token>     Deploy token (default FSL_DEPLOY_TOKEN); prefer the variable, an argument shows in process lists
  --overwrite         deploy only: replace a flow that is already deployed

Examples:
  node cli.cjs run output/priceOrder/flow.flow '{"prices":["10","20"]}'
  node cli.cjs run output/convertXML/flow.flow sample.json --trace
  node cli.cjs check output/testMime/flow.flow
  node cli.cjs test priceOrder splitCsvLine
  node cli.cjs deploy my.flow --overwrite
  node cli.cjs undeploy myService --url http://localhost:3000
`);
}

// deploy and undeploy talk to a running server.cjs; they print the server's answer and set the exit code.
function parseRemoteOptions(args) {
  const opts = { url: process.env.FSL_URL || 'http://localhost:3000', token: process.env.FSL_DEPLOY_TOKEN || '', overwrite: false, rest: [] };
  for (let i = 0; i < args.length; i++) {
    if (args[i] === '--url' && i + 1 < args.length) opts.url = args[++i];
    else if (args[i] === '--token' && i + 1 < args.length) opts.token = args[++i];
    else if (args[i] === '--overwrite') opts.overwrite = true;
    else if (args[i].startsWith('--')) throw new Error(`Unknown option: ${args[i]}`);
    else opts.rest.push(args[i]);
  }
  opts.url = opts.url.replace(/\/+$/, '');
  return opts;
}

async function remoteCall(opts, method, route, body) {
  const headers = {};
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  if (opts.token) headers.Authorization = `Bearer ${opts.token}`;
  let res;
  try {
    res = await fetch(opts.url + route, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  } catch (e) {
    throw new Error(`Cannot reach ${opts.url}: ${e.cause && e.cause.message ? e.cause.message : e.message}`);
  }
  const text = await res.text();
  let json = {};
  try { json = JSON.parse(text); } catch (_) { json = { error: text.slice(0, 200) }; }
  return { status: res.status, json };
}

async function remoteDeploy(args) {
  const opts = parseRemoteOptions(args);
  const flowPath = opts.rest[0];
  if (!flowPath) throw new Error('Missing flow file path. Usage: node cli.cjs deploy <file.flow> [--url <server>] [--token <token>] [--overwrite]');
  if (!fs.existsSync(flowPath)) throw new Error(`Flow file not found: ${flowPath}`);
  const flow = fs.readFileSync(flowPath, 'utf8');
  try {
    check(flow); // same parser as the server: fail before the request
  } catch (e) {
    throw new Error(`Parse Error:\n${e.message}`);
  }
  const { status, json } = await remoteCall(opts, 'POST', '/deploy', { flow, overwrite: opts.overwrite });
  if (status !== 200) {
    const hint = status === 409 ? ' Use --overwrite to replace it.' : '';
    throw new Error(`Deploy failed (${status}): ${json.error || 'no error text'}${hint}`);
  }
  console.log(`✓ ${json.replaced ? 'Replaced' : 'Deployed'} '${json.deployed}' (${json.file}). Call it with: POST ${opts.url}${json.invoke}`);
}

async function remoteUndeploy(args) {
  const opts = parseRemoteOptions(args);
  const name = opts.rest[0];
  if (!name) throw new Error('Missing service name. Usage: node cli.cjs undeploy <ServiceName> [--url <server>] [--token <token>]');
  const { status, json } = await remoteCall(opts, 'DELETE', `/deploy/${encodeURIComponent(name)}`);
  if (status !== 200) throw new Error(`Undeploy failed (${status}): ${json.error || 'no error text'}`);
  console.log(`✓ Undeployed '${json.undeployed}' (${json.file})${json.folderRemoved ? ', folder removed' : ''}.`);
}

function loadJsonOrText(arg) {
  if (!arg) return {};
  let trimmed = arg.trim();
  if ((trimmed.startsWith("'") && trimmed.endsWith("'")) || (trimmed.startsWith('"') && trimmed.endsWith('"') && (trimmed.includes('{') || trimmed.includes('[')))) {
    trimmed = trimmed.slice(1, -1).trim();
  }
  if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
    try {
      return JSON.parse(trimmed);
    } catch (e) {
      try {
        const relaxed = trimmed.replace(/'/g, '"');
        return JSON.parse(relaxed);
      } catch (_) {}
      throw new Error(`Invalid JSON argument: ${e.message}\nHint: Windows PowerShell 5.1 removes the double quotes inside '...'. Escape them ('{\\"a\\":\\"b\\"}') or pass a JSON file instead.`);
    }
  }
  if (fs.existsSync(arg)) {
    const content = fs.readFileSync(arg, 'utf8');
    try {
      return JSON.parse(content);
    } catch (e) {
      throw new Error(`File '${arg}' contains invalid JSON: ${e.message}`);
    }
  }
  throw new Error(`Input argument is neither valid inline JSON nor an existing file path: ${arg}`);
}

function setupCaches(customPath) {
  const cacheFile = customPath || (fs.existsSync('caches.json') ? 'caches.json' : null);
  if (cacheFile && fs.existsSync(cacheFile)) {
    try {
      const config = fs.readFileSync(cacheFile, 'utf8');
      configureCaches(config);
    } catch (e) {
      console.warn(`Warning: Failed to load caches from ${cacheFile}: ${e.message}`);
    }
  }
}

function setupDescriptors(customDir) {
  const dir = customDir || 'descriptors';
  if (!listDescriptors(dir).length) return;
  try {
    configureRestDescriptors(loadDescriptors(dir));
  } catch (e) {
    console.warn(`Warning: Failed to load REST descriptors from ${dir}: ${e.message}`);
  }
}

function main() {
  const args = process.argv.slice(2);
  if (!args.length || args.includes('-h') || args.includes('--help')) {
    printHelp();
    process.exit(0);
  }

  const cmd = args[0];

  if (cmd === 'services') {
    const list = supportedServices();
    console.log(`Supported services (${list.length} total, regex: ${hasRegex() ? 'enabled' : 'disabled'}):\n`);
    list.sort().forEach((s) => console.log(`  ${s}`));
    process.exit(0);
  }

  if (cmd === 'test') {
    // Same runner as `node tests/flows.cjs`; it prints one line per case and exits 1 on a failure.
    const r = require('node:child_process').spawnSync(process.execPath, [path.join(__dirname, 'tests', 'flows.cjs'), ...args.slice(1)], { stdio: 'inherit' });
    process.exit(r.status === null ? 1 : r.status);
  }

  if (cmd === 'deploy' || cmd === 'undeploy') {
    (cmd === 'deploy' ? remoteDeploy : remoteUndeploy)(args.slice(1)).then(
      () => process.exit(0),
      (e) => { console.error(`✗ ${e.message}`); process.exit(1); }
    );
    return;
  }

  if (cmd === 'check') {
    const flowPath = args[1];
    if (!flowPath) {
      console.error('Error: Missing flow file path. Usage: node cli.cjs check <file.flow>');
      process.exit(1);
    }
    if (!fs.existsSync(flowPath)) {
      console.error(`Error: Flow file not found: ${flowPath}`);
      process.exit(1);
    }
    try {
      const source = fs.readFileSync(flowPath, 'utf8');
      const info = JSON.parse(check(source));
      console.log(`✓ Flow syntax is valid.`);
      console.log(`  Service: ${info.name}`);
      console.log(`  Inputs:  ${info.inputs && info.inputs.length ? info.inputs.join(', ') : '(none declared)'}`);
      console.log(`  Outputs: ${info.outputs && info.outputs.length ? info.outputs.join(', ') : '(none declared)'}`);
      process.exit(0);
    } catch (e) {
      console.error(`✗ Parse Error:\n${e.message}`);
      process.exit(1);
    }
  }

  if (cmd === 'run') {
    const flowPath = args[1];
    if (!flowPath) {
      console.error('Error: Missing flow file path. Usage: node cli.cjs run <file.flow> [input] [options]');
      process.exit(1);
    }
    if (!fs.existsSync(flowPath)) {
      console.error(`Error: Flow file not found: ${flowPath}`);
      process.exit(1);
    }

    let inputArg = null;
    let trace = false;
    let raw = false;
    let customCaches = null;
    let customDescriptors = null;
    let enableHttp = process.env.FSL_HTTP_CLIENT !== '0';
    let enableSmtp = process.env.FSL_SMTP_CLIENT !== '0';
    let enableFtp = process.env.FSL_FTP_CLIENT !== '0';
    let enableLdap = process.env.FSL_LDAP_CLIENT !== '0';
    let fileRoot = process.env.FSL_FILE_ROOT || '';

    for (let i = 2; i < args.length; i++) {
      if (args[i] === '--trace') trace = true;
      else if (args[i] === '--raw') raw = true;
      else if (args[i] === '--http') enableHttp = true;
      else if (args[i] === '--no-http') enableHttp = false;
      else if (args[i] === '--ftp') enableFtp = true;
      else if (args[i] === '--no-ftp') enableFtp = false;
      else if (args[i] === '--ldap') enableLdap = true;
      else if (args[i] === '--no-ldap') enableLdap = false;
      else if (args[i] === '--smtp') enableSmtp = true;
      else if (args[i] === '--no-smtp') enableSmtp = false;
      else if (args[i] === '--file-root' && i + 1 < args.length) fileRoot = args[++i];
      else if (args[i] === '--caches' && i + 1 < args.length) {
        customCaches = args[++i];
      } else if (args[i] === '--descriptors' && i + 1 < args.length) {
        customDescriptors = args[++i];
      } else if (!inputArg && !args[i].startsWith('--')) {
        inputArg = args[i];
      }
    }

    if (enableHttp) {
      installHttpClient(true);
    }
    if (enableSmtp) {
      installSmtpClient(true);
    }
    if (enableFtp) {
      installFtpClient(true);
    }
    if (enableLdap) {
      installLdapClient(true);
    }
    if (fileRoot) {
      installFileClient(fileRoot);
    }

    try {
      const input = loadJsonOrText(inputArg);
      setupCaches(customCaches);
      setupDescriptors(customDescriptors);
      const source = fs.readFileSync(flowPath, 'utf8');
      const options = trace ? '{"trace": true}' : undefined;
      const t0 = process.hrtime.bigint();
      const rawResult = run(source, JSON.stringify(input), options);
      const t1 = process.hrtime.bigint();
      const ms = (Number(t1 - t0) / 1e6).toFixed(2);

      if (raw) {
        console.log(rawResult);
      } else {
        const result = JSON.parse(rawResult);
        console.log(`--- Output (${ms} ms) ---`);
        console.log(JSON.stringify(result.output, null, 2));

        if (result.response) {
          console.log(`\n--- HTTP Response ---`);
          console.log(`Status: ${result.response.statusCode} ${result.response.reasonPhrase || ''}`);
          if (result.response.contentType) console.log(`Content-Type: ${result.response.contentType}`);
          if (result.response.headers) {
            console.log('Headers:', JSON.stringify(result.response.headers, null, 2));
          }
          if (result.response.body) {
            let bodyText = result.response.body;
            try { bodyText = Buffer.from(result.response.body, 'base64').toString('utf8'); } catch (_) {}
            console.log('Body:\n' + bodyText);
          }
        }

        if (result.logs && result.logs.length) {
          console.log(`\n--- Logs (${result.logs.length}) ---`);
          result.logs.forEach((l) => console.log(`  ${l}`));
        }

        if (result.trace && result.trace.length) {
          console.log(`\n--- Execution Trace (${result.trace.length} steps${result.traceTruncated ? ', truncated' : ''}) ---`);
          result.trace.forEach((step, idx) => {
            const labelStr = step.label ? ` [${step.label}]` : '';
            console.log(`  #${idx + 1} (depth ${step.depth}) ${step.step}${labelStr}`);
            if (step.error) console.log(`     Error: ${step.error}`);
          });
        }
      }
      process.exit(0);
    } catch (e) {
      console.error(`✗ Execution Error:\n${e.message}`);
      process.exit(1);
    }
  }

  console.error(`Unknown command: ${cmd}. Use --help for usage.`);
  process.exit(1);
}

if (require.main === module) {
  main();
}

module.exports = { main };
