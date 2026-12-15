#!/usr/bin/env node
// Standalone CLI runner for webMethods Flow Script on WebAssembly.
// Usage:
//   node cli.cjs run <flow.flow> [input.json | '{"key":"val"}'] [--trace] [--http] [--smtp] [--caches <caches.json>]
//   node cli.cjs check <flow.flow>
//   node cli.cjs services

const fs = require('node:fs');
const path = require('node:path');
const { install: installHttpClient } = require('./http-client.cjs');
const { install: installSmtpClient } = require('./smtp-client.cjs');
const { install: installFtpClient } = require('./ftp-client.cjs');
const { install: installLdapClient } = require('./ldap-client.cjs');

let wasm;
try {
  wasm = require('./fsl-wasm/pkg/node/fsl_wasm.js');
} catch (e) {
  console.error('Error: WebAssembly module not found. Run fsl-wasm/build.ps1 first.');
  process.exit(1);
}

const { run, check, supportedServices, hasRegex, configureCaches, resetCaches } = wasm;

function printHelp() {
  console.log(`
webMethods Flow Script on WebAssembly - CLI Runner

Usage:
  node cli.cjs run <file.flow> [input] [options]   Execute a flow file
  node cli.cjs check <file.flow>                  Validate syntax & inspect signatures
  node cli.cjs services                           List all supported pub.* services
  node cli.cjs --help                             Show this help message

Options:
  --trace             Enable step-by-step execution trace
  --raw               Print raw unformatted JSON output
  --caches <file>     Load cache configurations (defaults to ./caches.json if present)
  --no-http           Disallow pub.client:http (or set FSL_HTTP_CLIENT=0)
  --no-smtp           Disallow pub.client:smtp, which sends real mail (or set FSL_SMTP_CLIENT=0)
  --no-ftp            Disallow pub.client:ftp and pub.client.ftp:* (or set FSL_FTP_CLIENT=0)
  --no-ldap           Disallow pub.client.ldap:* (or set FSL_LDAP_CLIENT=0)

Examples:
  node cli.cjs run output/priceOrder/flow.flow '{"prices":["10","20"]}'
  node cli.cjs run output/convertXML/flow.flow sample.json --trace
  node cli.cjs check output/testMime/flow.flow
`);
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
    let enableHttp = process.env.FSL_HTTP_CLIENT !== '0';
    let enableSmtp = process.env.FSL_SMTP_CLIENT !== '0';
    let enableFtp = process.env.FSL_FTP_CLIENT !== '0';
    let enableLdap = process.env.FSL_LDAP_CLIENT !== '0';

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
      else if (args[i] === '--caches' && i + 1 < args.length) {
        customCaches = args[++i];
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

    try {
      const input = loadJsonOrText(inputArg);
      setupCaches(customCaches);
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
