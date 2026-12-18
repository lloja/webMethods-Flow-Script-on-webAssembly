// HTTP Server Interface for FSL WebAssembly Runtime
// Allows invoking Flow Services via standard HTTP requests (POST /invoke/:serviceName)
const http = require('node:http');
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const { run, check, supportedServices, configureCaches, configureRestDescriptors } = require('./fsl-wasm/pkg/node/fsl_wasm.js');
const { makeSync: makeRadSync } = require('./rad-loader.cjs');
const { install: installHttpClient } = require('./http-client.cjs');
const { install: installSmtpClient } = require('./smtp-client.cjs');
const { install: installFtpClient } = require('./ftp-client.cjs');
const { install: installLdapClient } = require('./ldap-client.cjs');
const { install: installFileClient } = require('./file-client.cjs');

const PORT = process.env.PORT || 3000;

// pub.client:http is enabled by default in Node (disable with FSL_HTTP_CLIENT=0).
// A request blocks the whole server until the answer arrives (see http-client.cjs).
const HTTP_CLIENT = installHttpClient();
// pub.client:smtp is enabled by default in Node (disable with FSL_SMTP_CLIENT=0): a flow can send mail.
installSmtpClient();
// pub.client:ftp and pub.client.ftp:* are enabled by default in Node (disable with FSL_FTP_CLIENT=0).
installFtpClient();
// pub.client.ldap:* is enabled by default in Node (disable with FSL_LDAP_CLIENT=0).
installLdapClient();
// pub.file:* is OFF unless FSL_FILE_ROOT names a folder; every path must then be inside it.
installFileClient();
const OUTPUT_DIR = path.join(__dirname, 'output');

// pub.cache needs cache managers and caches declared by the host: caches.json next to this file,
// { "<cacheManagerName>": ["<cacheName>", ...] }. It is read again when it changes, which also
// empties every cache. The caches live as long as this process.
const CACHES_FILE = path.join(__dirname, 'caches.json');
let cachesLoadedAt = null;

function syncCacheConfig() {
  if (!fs.existsSync(CACHES_FILE)) return;
  const modified = fs.statSync(CACHES_FILE).mtimeMs;
  if (modified === cachesLoadedAt) return;
  configureCaches(fs.readFileSync(CACHES_FILE, 'utf8'));
  cachesLoadedAt = modified;
}

// pub.client:restClient needs one Swagger 2.0 file per radName: descriptors/<namespace>/<name>.json is
// the radName "<namespace>:<name>" (see rad-loader.cjs). The folder is read again when it changes.
const syncRestDescriptors = makeRadSync(path.join(__dirname, 'descriptors'), configureRestDescriptors);

// Browser playground: only these files are served, under /playground.
// GET /docs is the interactive API page (playground/docs.html): it reads /openapi.json and needs no
// internet access (no CDN, no library).
const PLAYGROUND_FILES = {
  '/playground/': ['playground/index.html', 'text/html; charset=utf-8'],
  '/playground/pkg/fsl_wasm.js': ['fsl-wasm/pkg/web/fsl_wasm.js', 'text/javascript'],
  '/playground/pkg/fsl_wasm_bg.wasm': ['fsl-wasm/pkg/web/fsl_wasm_bg.wasm', 'application/wasm'],
  '/docs': ['playground/docs.html', 'text/html; charset=utf-8'],
  '/docs/': ['playground/docs.html', 'text/html; charset=utf-8'],
};

// Reads a request body. With `max` (bytes) a longer body is read to the end and thrown away, and the
// promise rejects with an error whose `status` is 413.
function parseBody(req, max) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let size = 0;
    req.on('data', chunk => {
      size += chunk.length;
      if (max === undefined || size <= max) chunks.push(chunk);
    });
    req.on('end', () => {
      if (max !== undefined && size > max) {
        reject(Object.assign(new Error(`Request body is larger than ${max} bytes`), { status: 413 }));
      } else {
        resolve(Buffer.concat(chunks).toString('utf8'));
      }
    });
    req.on('error', reject);
  });
}

// POST /deploy (used by the playground's Deploy button) writes output/<ServiceName>/flow.flow, so it
// lets any client that can reach the server add a flow, and a flow can call the pub.client services.
// It is therefore off unless the server was started with FSL_DEPLOY=1, and it refuses a request that
// a web page on another origin sends. The variable is read on each request.
// DELETE /deploy/<ServiceName> removes the flow again (same switch and checks; CORS does not list
// DELETE, so a page on another origin cannot even send it).
const DEPLOY_MAX_BYTES = 1024 * 1024;
const SERVICE_NAME = /^[A-Za-z_][A-Za-z0-9_]{0,63}$/;
const deployEnabled = () => process.env.FSL_DEPLOY === '1';
// FSL_DEPLOY_TOKEN (optional): when set, deploy and undeploy also need "Authorization: Bearer <token>".
// Read on each request, compared in constant time (hashes of equal length), never logged or echoed.
const deployToken = () => process.env.FSL_DEPLOY_TOKEN || '';
function tokenOk(req) {
  const wanted = deployToken();
  if (!wanted) return true;
  const m = /^Bearer (.+)$/.exec(req.headers.authorization || '');
  if (!m) return false;
  const digest = (s) => crypto.createHash('sha256').update(s).digest();
  return crypto.timingSafeEqual(digest(m[1]), digest(wanted));
}

// GET /export returns every deployed flow (and its tests/cases.json and tests/caches.json) as one JSON
// bundle { format: 'fsl-bundle', version: 1, flows: [{ name, flow, cases?, caches? }] }. POST /import takes
// such a bundle back. JSON, not zip, so no library is needed. The whole bundle is checked before the first
// file is written: one bad flow means nothing is imported.
const IMPORT_MAX_BYTES = 16 * 1024 * 1024;
const IMPORT_MAX_FLOWS = 1000;
const IMPORT_MAX_ERRORS = 20;

function exportBundle() {
  const flows = [];
  if (fs.existsSync(OUTPUT_DIR)) {
    for (const name of fs.readdirSync(OUTPUT_DIR).sort()) {
      const dir = path.join(OUTPUT_DIR, name);
      const file = path.join(dir, 'flow.flow');
      if (!SERVICE_NAME.test(name) || !fs.existsSync(file)) continue;
      const entry = { name, flow: fs.readFileSync(file, 'utf8') };
      for (const [key, fileName] of [['cases', 'cases.json'], ['caches', 'caches.json']]) {
        const extra = path.join(dir, 'tests', fileName);
        if (!fs.existsSync(extra)) continue;
        try { entry[key] = JSON.parse(fs.readFileSync(extra, 'utf8')); } catch { /* unreadable test file: left out */ }
      }
      flows.push(entry);
    }
  }
  return { format: 'fsl-bundle', version: 1, exportedAt: new Date().toISOString(), flows };
}

// Checks a whole bundle without writing anything. Returns { status, body } for a refusal, or { items, existing }.
function planImport(bundle, overwrite) {
  if (!bundle || bundle.format !== 'fsl-bundle' || bundle.version !== 1 || !Array.isArray(bundle.flows)) {
    return { status: 400, body: { error: 'Not a bundle: expected {"format":"fsl-bundle","version":1,"flows":[...]} (see GET /export)' } };
  }
  if (bundle.flows.length === 0) return { status: 400, body: { error: 'The bundle has no flows' } };
  if (bundle.flows.length > IMPORT_MAX_FLOWS) {
    return { status: 400, body: { error: `The bundle has more than ${IMPORT_MAX_FLOWS} flows` } };
  }
  const errors = [];
  const items = [];
  const seen = new Set();
  const fail = (msg) => { if (errors.length < IMPORT_MAX_ERRORS) errors.push(msg); };
  bundle.flows.forEach((f, i) => {
    const label = `flows[${i}]`;
    if (!f || typeof f.flow !== 'string' || !f.flow.trim()) return fail(`${label}: missing "flow" property with FSL source`);
    if (Buffer.byteLength(f.flow) > DEPLOY_MAX_BYTES) return fail(`${label}: the flow is larger than ${DEPLOY_MAX_BYTES} bytes`);
    let name;
    try {
      name = JSON.parse(check(f.flow)).name;
    } catch (err) {
      return fail(`${label}: ${err.message}`);
    }
    if (!SERVICE_NAME.test(name || '')) return fail(`${label}: the service name '${name}' cannot be deployed (letters, digits and underscores, at most 64, not starting with a digit)`);
    if (f.name !== undefined && f.name !== name) return fail(`${label}: "name" is '${f.name}' but the flow declares '${name}'`);
    if (seen.has(name)) return fail(`${label}: '${name}' appears twice in the bundle`);
    if (f.cases !== undefined && !Array.isArray(f.cases)) return fail(`${label}: "cases" must be an array`);
    if (f.caches !== undefined && (typeof f.caches !== 'object' || f.caches === null || Array.isArray(f.caches))) {
      return fail(`${label}: "caches" must be an object`);
    }
    for (const key of ['cases', 'caches']) {
      if (f[key] !== undefined && Buffer.byteLength(JSON.stringify(f[key])) > DEPLOY_MAX_BYTES) {
        return fail(`${label}: "${key}" is larger than ${DEPLOY_MAX_BYTES} bytes`);
      }
    }
    seen.add(name);
    items.push({ name, flow: f.flow, cases: f.cases, caches: f.caches });
  });
  if (errors.length) return { status: 400, body: { error: 'The bundle was refused, nothing was imported', errors } };
  const existing = items.filter((it) => fs.existsSync(path.join(OUTPUT_DIR, it.name, 'flow.flow'))).map((it) => it.name);
  if (existing.length && !overwrite) {
    return { status: 409, body: { error: 'Some flows are already deployed and overwrite is not true, nothing was imported', exists: existing } };
  }
  return { items, existing };
}

// Writes every file to a .tmp name first and renames them at the end, so a failing disk leaves the old flows alone.
function writeImport(items) {
  const staged = [];
  try {
    for (const it of items) {
      const dir = path.join(OUTPUT_DIR, it.name);
      const files = [[path.join(dir, 'flow.flow'), it.flow]];
      if (it.cases !== undefined) files.push([path.join(dir, 'tests', 'cases.json'), JSON.stringify(it.cases, null, 2) + '\n']);
      if (it.caches !== undefined) files.push([path.join(dir, 'tests', 'caches.json'), JSON.stringify(it.caches, null, 2) + '\n']);
      for (const [file, text] of files) {
        fs.mkdirSync(path.dirname(file), { recursive: true });
        fs.writeFileSync(`${file}.tmp`, text);
        staged.push(file);
      }
    }
  } catch (err) {
    for (const file of staged) fs.rmSync(`${file}.tmp`, { force: true });
    throw err;
  }
  for (const file of staged) fs.renameSync(`${file}.tmp`, file);
}

function sameOrigin(req) {
  const origin = req.headers.origin;
  if (!origin) return true;
  try {
    return new URL(origin).host === req.headers.host;
  } catch {
    return false;
  }
}

// Sends the result of a run as JSON. When a flow called the pub.flow response services
// (setHTTPResponse, setResponse, setResponseCode, setResponseHeader ...), the run result holds
// "response": status code, reason phrase, header fields, content type and, if the flow set a
// body, the body (base64). That body replaces the JSON result, as on Integration Server.
function sendRunResult(res, result) {
  const response = result.response;
  delete result.response;
  const status = (response && response.statusCode) || 200;
  const reason = response && typeof response.reasonPhrase === 'string' ? [response.reasonPhrase] : [];
  const hasBody = response && response.body !== undefined;
  const headers = { ...((response && response.headers) || {}) };
  headers['Content-Type'] = (response && response.contentType)
    || (hasBody ? 'application/json; charset=UTF-8' : 'application/json');
  res.writeHead(status, ...reason, headers);
  res.end(hasBody ? Buffer.from(response.body, 'base64') : JSON.stringify(result, null, 2));
}

// FSL_CORS_ORIGIN decides which web pages on other origins may read the answers (read on each request):
//   unset or "*"        any origin (the behaviour before this variable existed)
//   "none"              no CORS headers at all: only pages served by this server can read the answers
//   "http://a.example,http://b.example:8080"   only these origins; the matching one is echoed back
// This only tells the browser what a page may read. It never opens deploy, undeploy, import or export to another
// origin: those routes compare Origin with Host themselves (sameOrigin) and refuse, whatever this says.
function setCors(req, res) {
  const configured = (process.env.FSL_CORS_ORIGIN || '').trim();
  let allow = '';
  if (configured === '' || configured === '*') {
    allow = '*';
  } else if (configured !== 'none') {
    res.setHeader('Vary', 'Origin');
    const origin = req.headers.origin;
    if (origin && configured.split(',').map((o) => o.trim().replace(/\/+$/, '')).includes(origin)) allow = origin;
  }
  if (!allow) return;
  res.setHeader('Access-Control-Allow-Origin', allow);
  res.setHeader('Access-Control-Allow-Methods', 'GET, POST, OPTIONS');
  res.setHeader('Access-Control-Allow-Headers', 'Content-Type, Accept');
}

// FSL_LOG_LEVEL (read on each request): "silent" (default) logs nothing; "info" writes one JSON line per request
// to stdout when the answer is sent: time, method, path, status, ms. "debug" adds origin, remote address, request
// size and user agent. The query string, the body and the Authorization header are never logged.
function logLevel() {
  const level = (process.env.FSL_LOG_LEVEL || 'silent').toLowerCase();
  return level === 'info' || level === 'debug' ? level : 'silent';
}
function logRequest(req, res, pathname, level) {
  const started = process.hrtime.bigint();
  res.on('finish', () => {
    const line = {
      time: new Date().toISOString(), method: req.method, path: pathname, status: res.statusCode,
      ms: Math.round(Number(process.hrtime.bigint() - started) / 1e4) / 100
    };
    if (level === 'debug') {
      line.origin = req.headers.origin;
      line.remote = req.socket.remoteAddress;
      line.requestBytes = Number(req.headers['content-length'] || 0);
      line.userAgent = req.headers['user-agent'];
    }
    console.log(JSON.stringify(line));
  });
}

// Cache managers and caches declared in caches.json (the wasm module has no call to list them).
function cacheCounts() {
  const counts = { managers: 0, caches: 0 };
  try {
    const config = JSON.parse(fs.readFileSync(CACHES_FILE, 'utf8'));
    for (const names of Object.values(config)) {
      counts.managers += 1;
      counts.caches += Array.isArray(names) ? names.length : 0;
    }
  } catch { /* no caches.json, or one that does not parse: none declared */ }
  return counts;
}

const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, `http://${req.headers.host}`);
  const pathname = url.pathname;

  const level = logLevel();
  if (level !== 'silent') logRequest(req, res, pathname, level);
  setCors(req, res);

  if (req.method === 'OPTIONS') {
    res.writeHead(204);
    res.end();
    return;
  }

  try {
    // 0. Browser playground (static files). The page loads ./pkg/..., so it needs the trailing slash.
    if (req.method === 'GET' && pathname === '/playground') {
      res.writeHead(302, { Location: '/playground/' });
      res.end();
      return;
    }
    if (req.method === 'GET' && PLAYGROUND_FILES[pathname]) {
      const [file, type] = PLAYGROUND_FILES[pathname];
      res.writeHead(200, { 'Content-Type': type });
      res.end(fs.readFileSync(path.join(__dirname, file)));
      return;
    }

    // Helper to get all deployed services from output directory (hot-reloaded on each call)
    const getDeployedServices = () => {
      if (!fs.existsSync(OUTPUT_DIR)) return [];
      return fs.readdirSync(OUTPUT_DIR).filter(f => fs.existsSync(path.join(OUTPUT_DIR, f, 'flow.flow')));
    };

    // 1. Health & Discovery
    if (pathname === '/' || pathname === '/health') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({
        status: 'UP',
        runtime: 'WebAssembly (FSL Interpreter)',
        deployEnabled: deployEnabled(),
        deployTokenRequired: deployEnabled() && deployToken() !== '',
        uptimeSeconds: Math.round(process.uptime()),
        memory: { rss: process.memoryUsage().rss, heapUsed: process.memoryUsage().heapUsed },
        deployedFlows: getDeployedServices().length,
        caches: cacheCounts(),
        endpoints: {
          invoke: 'POST /invoke/:serviceName',
          run: 'POST /run',
          check: 'POST /check',
          deploy: 'POST /deploy, DELETE /deploy/:serviceName, POST /import (need FSL_DEPLOY=1)',
          export: 'GET /export (bundle of every deployed flow)',
          services: 'GET /services',
          openapi: 'GET /openapi.json',
          docs: 'GET /docs',
          playground: 'GET /playground'
        }
      }, null, 2));
      return;
    }

    // 2. OpenAPI specification generated dynamically from flow signatures
    if ((pathname === '/openapi.json' || pathname === '/openapi') && req.method === 'GET') {
      const services = getDeployedServices();
      const paths = {
        '/health': {
          get: {
            summary: 'Health and discovery',
            responses: { '200': { description: 'Status, deploy switches, uptimeSeconds, memory (rss, heapUsed), deployedFlows, caches (managers, caches) and the endpoints' } }
          }
        },
        '/services': {
          get: {
            summary: 'List deployed flow services and supported pub.* services',
            responses: { '200': { description: 'List of services' } }
          }
        },
        '/run': {
          post: {
            summary: 'Execute dynamic FSL source',
            requestBody: {
              required: true,
              content: {
                'application/json': {
                  schema: {
                    type: 'object',
                    required: ['flow'],
                    properties: {
                      flow: { type: 'string', description: 'FSL source code' },
                      input: { type: 'object', description: 'Pipeline input values' }
                    }
                  }
                }
              }
            },
            responses: { '200': { description: 'Execution result' } }
          }
        },
        '/check': {
          post: {
            summary: 'Parse and validate FSL source without executing',
            requestBody: {
              required: true,
              content: {
                'application/json': {
                  schema: {
                    type: 'object',
                    required: ['flow'],
                    properties: {
                      flow: { type: 'string', description: 'FSL source code' }
                    }
                  }
                }
              }
            },
            responses: { '200': { description: 'Service signature metadata (name, inputs, outputs)' } }
          }
        },
        '/deploy': {
          post: {
            summary: 'Deploy a flow to output/<ServiceName>/flow.flow',
            description: 'Off unless the server starts with FSL_DEPLOY=1. Needs a bearer token when FSL_DEPLOY_TOKEN is set.',
            security: [{ bearerAuth: [] }],
            requestBody: {
              required: true,
              content: {
                'application/json': {
                  schema: {
                    type: 'object',
                    required: ['flow'],
                    properties: {
                      flow: { type: 'string', description: 'FSL source code' },
                      overwrite: { type: 'boolean', description: 'Replace a flow that is already deployed' }
                    }
                  }
                }
              }
            },
            responses: {
              '200': { description: 'Deployed' },
              '400': { description: 'Bad body, flow that does not parse or invalid service name' },
              '401': { description: 'Token missing or wrong' },
              '403': { description: 'Deploy is off, or the request came from another origin' },
              '409': { description: 'The flow exists and overwrite is not true' },
              '413': { description: 'Body larger than 1 MB' }
            }
          }
        },
        '/export': {
          get: {
            summary: 'Export every deployed flow as one JSON bundle',
            description: 'Each entry has name, flow and, when present, cases (tests/cases.json) and caches (tests/caches.json). Refuses other origins; needs a bearer token when FSL_DEPLOY_TOKEN is set.',
            security: [{ bearerAuth: [] }],
            responses: {
              '200': { description: 'The bundle {format: "fsl-bundle", version: 1, flows: [...]}' },
              '401': { description: 'Token missing or wrong' },
              '403': { description: 'The request came from another origin' }
            }
          }
        },
        '/import': {
          post: {
            summary: 'Import a bundle made by GET /export',
            description: 'Same switch, origin check and token as POST /deploy. Every flow is parsed first and nothing is written unless all pass. A flow that is already deployed needs overwrite.',
            security: [{ bearerAuth: [] }],
            parameters: [{ name: 'overwrite', in: 'query', required: false, schema: { type: 'boolean' } }],
            requestBody: {
              required: true,
              content: {
                'application/json': {
                  schema: {
                    type: 'object',
                    required: ['format', 'version', 'flows'],
                    properties: {
                      format: { type: 'string', enum: ['fsl-bundle'] },
                      version: { type: 'integer', enum: [1] },
                      flows: { type: 'array', items: { type: 'object', required: ['flow'], properties: { name: { type: 'string' }, flow: { type: 'string' }, cases: { type: 'array' }, caches: { type: 'object' } } } },
                      overwrite: { type: 'boolean', description: 'Replace flows that are already deployed' }
                    }
                  }
                }
              }
            },
            responses: {
              '200': { description: 'Imported: names, replaced names and count' },
              '400': { description: 'Not a bundle, or a flow does not parse (nothing is imported)' },
              '401': { description: 'Token missing or wrong' },
              '403': { description: 'Deploy is off, or the request came from another origin' },
              '409': { description: 'A flow exists and overwrite is not true (nothing is imported)' },
              '413': { description: 'Body larger than 16 MB' }
            }
          }
        },
        '/deploy/{serviceName}': {
          delete: {
            summary: 'Remove output/<ServiceName>/flow.flow',
            description: 'Same switch, origin check and token as POST /deploy. A tests/ folder next to the flow stays.',
            security: [{ bearerAuth: [] }],
            parameters: [{ name: 'serviceName', in: 'path', required: true, schema: { type: 'string' } }],
            responses: {
              '200': { description: 'Undeployed' },
              '400': { description: 'Invalid service name' },
              '401': { description: 'Token missing or wrong' },
              '403': { description: 'Deploy is off, or the request came from another origin' },
              '404': { description: 'The flow is not deployed' }
            }
          }
        }
      };

      for (const serviceName of services) {
        const flowPath = path.join(OUTPUT_DIR, serviceName, 'flow.flow');
        let info = { name: serviceName, inputs: [], outputs: [] };
        try {
          const flowSource = fs.readFileSync(flowPath, 'utf8');
          info = JSON.parse(check(flowSource));
        } catch {
          // Fallback if flow has parse issues
        }

        const inputProps = {};
        for (const inp of info.inputs) {
          inputProps[inp] = { type: 'string' };
        }
        const outputProps = {};
        for (const out of info.outputs) {
          outputProps[out] = { type: 'string' };
        }

        const queryParams = info.inputs.map(inp => ({
          name: inp,
          in: 'query',
          required: false,
          schema: { type: 'string' }
        }));

        paths[`/invoke/${serviceName}`] = {
          get: {
            summary: `Invoke ${serviceName} via query parameters`,
            parameters: queryParams,
            responses: {
              '200': {
                description: 'Execution result',
                content: {
                  'application/json': {
                    schema: {
                      type: 'object',
                      properties: {
                        output: { type: 'object', properties: outputProps },
                        logs: { type: 'array', items: { type: 'string' } }
                      }
                    }
                  }
                }
              }
            }
          },
          post: {
            summary: `Invoke ${serviceName}`,
            requestBody: {
              required: false,
              content: {
                'application/json': {
                  schema: {
                    type: 'object',
                    properties: inputProps
                  }
                }
              }
            },
            responses: {
              '200': {
                description: 'Execution result',
                content: {
                  'application/json': {
                    schema: {
                      type: 'object',
                      properties: {
                        output: { type: 'object', properties: outputProps },
                        logs: { type: 'array', items: { type: 'string' } }
                      }
                    }
                  }
                }
              }
            }
          }
        };
      }

      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({
        openapi: '3.0.0',
        info: {
          title: 'FSL WebAssembly Runtime API',
          version: '0.1.0',
          description: 'HTTP API for webMethods FlowScript running on WebAssembly'
        },
        paths,
        components: { securitySchemes: { bearerAuth: { type: 'http', scheme: 'bearer' } } }
      }, null, 2));
      return;
    }

    // 3. List available services
    if (pathname === '/services' && req.method === 'GET') {
      const localServices = getDeployedServices();
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({
        deployedFlowServices: localServices,
        wasmSupportedPubServices: supportedServices()
      }, null, 2));
      return;
    }

    // 4. Parse & Validate Flow (POST /check)
    if (pathname === '/check' && req.method === 'POST') {
      const rawBody = await parseBody(req);
      let flowSource = '';
      try {
        const payload = JSON.parse(rawBody || '{}');
        flowSource = payload.flow || rawBody;
      } catch {
        flowSource = rawBody;
      }
      if (!flowSource || !flowSource.trim()) {
        res.writeHead(400, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ error: 'Missing flow source' }));
        return;
      }
      const checkResult = JSON.parse(check(flowSource));
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify(checkResult, null, 2));
      return;
    }

    // 4a. Export every deployed flow (GET /export). It shows flow sources, so it refuses other origins
    //     and needs the token when FSL_DEPLOY_TOKEN is set; it does not need FSL_DEPLOY=1 (it only reads).
    if (pathname === '/export' && req.method === 'GET') {
      const refuse = (status, body) => {
        res.writeHead(status, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify(body, null, 2));
      };
      if (!sameOrigin(req)) return refuse(403, { error: 'Export from another origin is refused.' });
      if (!tokenOk(req)) {
        res.setHeader('WWW-Authenticate', 'Bearer realm="deploy"');
        return refuse(401, { error: 'A valid deploy token is required (Authorization: Bearer <token>).' });
      }
      res.writeHead(200, { 'Content-Type': 'application/json', 'Content-Disposition': 'attachment; filename="fsl-bundle.json"' });
      res.end(JSON.stringify(exportBundle(), null, 2));
      return;
    }

    // 4b. Deploy a flow (POST /deploy): {"flow": "...", "overwrite": true|false}
    //     Undeploy a flow (DELETE /deploy/<ServiceName>): removes output/<ServiceName>/flow.flow.
    //     Import a bundle (POST /import): the body of GET /export plus "overwrite" (or ?overwrite=true).
    const deployRoute = pathname === '/deploy' && req.method === 'POST';
    const undeployRoute = pathname.startsWith('/deploy/') && req.method === 'DELETE';
    const importRoute = pathname === '/import' && req.method === 'POST';
    if (deployRoute || undeployRoute || importRoute) {
      const reply = (status, body) => {
        res.writeHead(status, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify(body, null, 2));
      };
      if (!deployEnabled()) {
        return reply(403, { error: 'Deploy is disabled. Start the server with FSL_DEPLOY=1.' });
      }
      if (!sameOrigin(req)) return reply(403, { error: 'Deploy from another origin is refused.' });
      if (!tokenOk(req)) {
        res.setHeader('WWW-Authenticate', 'Bearer realm="deploy"');
        return reply(401, { error: 'A valid deploy token is required (Authorization: Bearer <token>).' });
      }

      if (undeployRoute) {
        let name;
        try { name = decodeURIComponent(pathname.slice('/deploy/'.length)); } catch { name = ''; }
        if (!SERVICE_NAME.test(name)) return reply(400, { error: 'Invalid service name' });
        const dir = path.join(OUTPUT_DIR, name);
        const file = path.join(dir, 'flow.flow');
        if (!fs.existsSync(file)) return reply(404, { error: `Flow service '${name}' is not deployed`, name });
        // Only flow.flow goes: a tests/ folder or other files next to it stay. The folder goes too
        // when nothing else is left in it.
        fs.unlinkSync(file);
        let folderRemoved = false;
        if (fs.readdirSync(dir).length === 0) {
          fs.rmdirSync(dir);
          folderRemoved = true;
        }
        return reply(200, { undeployed: name, file: `output/${name}/flow.flow`, folderRemoved });
      }

      if (importRoute) {
        let bundle;
        try {
          bundle = JSON.parse(await parseBody(req, IMPORT_MAX_BYTES) || '{}');
        } catch (err) {
          return reply(err.status || 400, { error: err.status ? err.message : 'The body is not valid JSON' });
        }
        const overwrite = (bundle && bundle.overwrite === true) || url.searchParams.get('overwrite') === 'true';
        const plan = planImport(bundle, overwrite);
        if (!plan.items) return reply(plan.status, plan.body);
        writeImport(plan.items);
        const names = plan.items.map((it) => it.name);
        return reply(200, { imported: names, replaced: plan.existing, count: names.length });
      }

      let payload;
      try {
        payload = JSON.parse(await parseBody(req, DEPLOY_MAX_BYTES) || '{}');
      } catch (err) {
        return reply(err.status || 400, { error: err.status ? err.message : 'The body is not valid JSON' });
      }
      if (typeof payload.flow !== 'string' || !payload.flow.trim()) {
        return reply(400, { error: 'Missing "flow" property with FSL source' });
      }
      let name;
      try {
        name = JSON.parse(check(payload.flow)).name;
      } catch (err) {
        return reply(400, { error: err.message });
      }
      if (!SERVICE_NAME.test(name || '')) {
        return reply(400, {
          error: `The service name '${name}' cannot be deployed: use letters, digits and underscores, at most 64, not starting with a digit`
        });
      }

      const dir = path.join(OUTPUT_DIR, name);
      const file = path.join(dir, 'flow.flow');
      const replaced = fs.existsSync(file);
      if (replaced && payload.overwrite !== true) {
        return reply(409, { error: `Flow service '${name}' is already deployed`, name, exists: true });
      }
      fs.mkdirSync(dir, { recursive: true });
      const temp = `${file}.tmp`;
      fs.writeFileSync(temp, payload.flow);
      fs.renameSync(temp, file);
      return reply(200, { deployed: name, file: `output/${name}/flow.flow`, invoke: `/invoke/${name}`, replaced });
    }

    // 5. Dynamic Flow Execution (POST /run)
    if (pathname === '/run' && req.method === 'POST') {
      const rawBody = await parseBody(req);
      const payload = JSON.parse(rawBody || '{}');
      if (!payload.flow) {
        res.writeHead(400, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ error: 'Missing "flow" property with FSL source' }));
        return;
      }
      syncCacheConfig();
      syncRestDescriptors();
      const wasmResult = JSON.parse(run(payload.flow, JSON.stringify(payload.input || {})));
      sendRunResult(res, wasmResult);
      return;
    }

    // 4. Named Service Invocation (POST /invoke/:serviceName or GET /invoke/:serviceName)
    if (pathname.startsWith('/invoke/')) {
      const serviceName = pathname.replace('/invoke/', '').trim();
      const flowPath = path.join(OUTPUT_DIR, serviceName, 'flow.flow');

      if (!fs.existsSync(flowPath)) {
        res.writeHead(404, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ error: `Flow service '${serviceName}' not found in output directory` }));
        return;
      }

      const flowSource = fs.readFileSync(flowPath, 'utf8');
      let inputData = {};

      if (req.method === 'GET') {
        for (const [key, value] of url.searchParams.entries()) {
          inputData[key] = value;
        }
      } else if (req.method === 'POST') {
        const rawBody = await parseBody(req);
        const contentType = (req.headers['content-type'] || '').toLowerCase();

        if (contentType.includes('application/json')) {
          inputData = JSON.parse(rawBody || '{}');
        } else if (contentType.includes('xml') || rawBody.trim().startsWith('<')) {
          // Automatic mapping of raw XML body to input parameter 'xml'
          inputData = { xml: rawBody };
        } else {
          try {
            inputData = JSON.parse(rawBody);
          } catch {
            inputData = { body: rawBody };
          }
        }
      }

      // Execute in WebAssembly
      syncCacheConfig();
      syncRestDescriptors();
      const wasmResponse = JSON.parse(run(flowSource, JSON.stringify(inputData)));
      sendRunResult(res, wasmResponse);
      return;
    }

    // Not found
    res.writeHead(404, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify({ error: 'Endpoint not found' }));
  } catch (err) {
    res.writeHead(500, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify({
      error: 'Flow Execution Error',
      message: err.message
    }, null, 2));
  }
});

if (require.main === module) {
  server.listen(PORT, () => {
    console.log(`FSL WebAssembly HTTP Server listening at http://localhost:${PORT}`);
    if (HTTP_CLIENT) console.log('pub.client:http is enabled');
  });
}

module.exports = server;
