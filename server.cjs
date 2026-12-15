// HTTP Server Interface for FSL WebAssembly Runtime
// Allows invoking Flow Services via standard HTTP requests (POST /invoke/:serviceName)
const http = require('node:http');
const fs = require('node:fs');
const path = require('node:path');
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
const PLAYGROUND_FILES = {
  '/playground/': ['playground/index.html', 'text/html; charset=utf-8'],
  '/playground/pkg/fsl_wasm.js': ['fsl-wasm/pkg/web/fsl_wasm.js', 'text/javascript'],
  '/playground/pkg/fsl_wasm_bg.wasm': ['fsl-wasm/pkg/web/fsl_wasm_bg.wasm', 'application/wasm'],
};

function parseBody(req) {
  return new Promise((resolve, reject) => {
    let data = '';
    req.on('data', chunk => { data += chunk; });
    req.on('end', () => resolve(data));
    req.on('error', reject);
  });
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
        endpoints: {
          invoke: 'POST /invoke/:serviceName',
          run: 'POST /run',
          check: 'POST /check',
          services: 'GET /services',
          openapi: 'GET /openapi.json',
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
        paths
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
