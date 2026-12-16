// HTTP Server Interface for FSL WebAssembly Runtime
// Allows invoking Flow Services via standard HTTP requests (POST /invoke/:serviceName)
const http = require('node:http');
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const { run, check, supportedServices, configureCaches } = require('./fsl-wasm/pkg/node/fsl_wasm.js');
const { install: installHttpClient } = require('./http-client.cjs');
const { install: installSmtpClient } = require('./smtp-client.cjs');
const { install: installFtpClient } = require('./ftp-client.cjs');
const { install: installLdapClient } = require('./ldap-client.cjs');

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

const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, `http://${req.headers.host}`);
  const pathname = url.pathname;

  // Set CORS headers
  res.setHeader('Access-Control-Allow-Origin', '*');
  res.setHeader('Access-Control-Allow-Methods', 'GET, POST, OPTIONS');
  res.setHeader('Access-Control-Allow-Headers', 'Content-Type, Accept');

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
        endpoints: {
          invoke: 'POST /invoke/:serviceName',
          run: 'POST /run',
          check: 'POST /check',
          deploy: 'POST /deploy, DELETE /deploy/:serviceName (need FSL_DEPLOY=1)',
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
            responses: { '200': { description: 'Server health and available endpoints' } }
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

    // 4b. Deploy a flow (POST /deploy): {"flow": "...", "overwrite": true|false}
    //     Undeploy a flow (DELETE /deploy/<ServiceName>): removes output/<ServiceName>/flow.flow.
    const deployRoute = pathname === '/deploy' && req.method === 'POST';
    const undeployRoute = pathname.startsWith('/deploy/') && req.method === 'DELETE';
    if (deployRoute || undeployRoute) {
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
