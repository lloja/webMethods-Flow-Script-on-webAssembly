'use strict';
// HTTP client host for pub.client:http.
//
// The interpreter calls globalThis.__fslHttpRequest(requestJson) and needs the answer at once, but
// Node's HTTP client is asynchronous. So each hop runs in a short-lived child process of this same
// file (`node http-client.cjs --worker`): the request goes in on stdin, the answer comes back on
// stdout. The formats are described in fsl-wasm/src/http.rs.
//
// install() enables the HTTP client by default in Node environments (disable with FSL_HTTP_CLIENT=0).
const { spawnSync } = require('node:child_process');

const DEFAULT_TIMEOUT_MS = 60000;

function failure(cls, message) {
  return JSON.stringify({ error: { class: cls, message } });
}

/** Sends one request and returns the answer text. Never throws. */
function request(requestJson) {
  const r = spawnSync(process.execPath, [__filename, '--worker'], {
    input: requestJson,
    maxBuffer: 256 * 1024 * 1024,
    timeout: 5 * 60 * 1000,
    windowsHide: true,
  });
  if (r.error) return failure('java.io.IOException', r.error.message);
  if (r.status !== 0 || !r.stdout || r.stdout.length === 0) {
    return failure('java.io.IOException', 'the HTTP worker failed: ' + String(r.stderr || '').trim());
  }
  return r.stdout.toString('utf8');
}

/** Makes pub.client:http available to the WebAssembly module. Returns true when it did. */
function install(force) {
  if (!force && process.env.FSL_HTTP_CLIENT === '0') return false;
  globalThis.__fslHttpRequest = request;
  return true;
}

// ----- worker ---------------------------------------------------------------------------------

function javaError(e, host) {
  const code = e && e.code;
  const message = (e && e.message) || String(e);
  if (code === 'ECONNREFUSED') return ['java.net.ConnectException', 'Connection refused: getsockopt'];
  if (code === 'ENOTFOUND' || code === 'EAI_AGAIN') return ['java.net.UnknownHostException', host];
  if (code === 'ECONNRESET') return ['java.net.SocketException', 'Connection reset'];
  if (code === 'EPIPE') return ['java.net.SocketException', 'Broken pipe'];
  if (code === 'EHOSTUNREACH' || code === 'ENETUNREACH') return ['java.net.NoRouteToHostException', message];
  if (code === 'EPROTO' || (typeof code === 'string' && (code.startsWith('ERR_SSL') || code.startsWith('ERR_TLS') || /CERT|SELF_SIGNED|UNABLE_TO_VERIFY|HOSTNAME_MISMATCH/.test(code)))) {
    return ['javax.net.ssl.SSLException', message];
  }
  return ['java.io.IOException', message];
}

function worker() {
  const chunks = [];
  process.stdin.on('data', (c) => chunks.push(c));
  process.stdin.on('end', () => {
    let req;
    try {
      req = JSON.parse(Buffer.concat(chunks).toString('utf8'));
    } catch (e) {
      return done(failure('java.io.IOException', 'bad request: ' + e.message));
    }
    send(req, done);
  });
}

function done(text) {
  // Pending timers would keep the process alive until they fire.
  process.stdout.write(text, () => process.exit(0));
}

function send(req, finish) {
  const zlib = require('node:zlib');
  let finished = false;
  const end = (text) => {
    if (finished) return;
    finished = true;
    finish(text);
  };
  let url;
  try {
    url = new URL(req.url);
  } catch (e) {
    return end(failure('java.io.IOException', 'bad URL: ' + e.message));
  }
  const secure = url.protocol === 'https:';
  const lib = require(secure ? 'node:https' : 'node:http');
  const host = url.hostname.replace(/^\[|\]$/g, '');
  const flat = [];
  for (const [name, value] of req.headers) flat.push(name, value);
  // With a header array Node adds no Host of its own.
  if (!req.headers.some(([name]) => name.toLowerCase() === 'host')) flat.push('Host', url.host);
  const connectMs = req.connectTimeoutMs || DEFAULT_TIMEOUT_MS;
  const readMs = req.timeoutMs || DEFAULT_TIMEOUT_MS;
  const fail = (e, hostName) => {
    const [cls, message] = javaError(e, hostName || host);
    end(failure(cls, message));
  };
  let call;
  try {
    call = lib.request({
      protocol: url.protocol,
      hostname: host,
      port: url.port || undefined,
      path: url.pathname + url.search,
      method: req.method,
      headers: flat,
      agent: false,
    });
  } catch (e) {
    return fail(e);
  }
  call.on('socket', (sock) => {
    let connectTimer = null;
    const connected = () => {
      if (connectTimer) clearTimeout(connectTimer);
      sock.setTimeout(readMs, () => {
        end(failure('java.net.SocketTimeoutException', 'Read timed out'));
        call.destroy();
      });
    };
    if (sock.connecting || (secure && !sock.getProtocol?.())) {
      connectTimer = setTimeout(() => {
        end(failure('java.net.SocketTimeoutException', 'Connect timed out'));
        call.destroy();
      }, connectMs);
      sock.once(secure ? 'secureConnect' : 'connect', connected);
    } else {
      connected();
    }
  });
  call.on('error', (e) => fail(e));
  call.on('response', (res) => {
    const parts = [];
    let size = 0;
    res.on('data', (c) => {
      size += c.length;
      if (size > req.maxBytes) {
        end(failure('java.io.IOException', 'the response body is larger than ' + req.maxBytes + ' bytes'));
        call.destroy();
        return;
      }
      parts.push(c);
    });
    res.on('error', (e) => fail(e));
    res.on('aborted', () => end(failure('java.net.SocketException', 'Connection reset')));
    res.on('end', () => {
      let body = Buffer.concat(parts);
      if (req.decompress) {
        const enc = String(res.headers['content-encoding'] || '').toLowerCase();
        try {
          if (enc === 'gzip' || enc === 'x-gzip') body = zlib.gunzipSync(body);
          else if (enc === 'deflate') {
            try { body = zlib.inflateSync(body); } catch { body = zlib.inflateRawSync(body); }
          } else if (enc === 'br') body = zlib.brotliDecompressSync(body);
        } catch (e) {
          return end(failure('java.util.zip.ZipException', e.message));
        }
      }
      const headers = [];
      for (let i = 0; i + 1 < res.rawHeaders.length; i += 2) headers.push([res.rawHeaders[i], res.rawHeaders[i + 1]]);
      end(JSON.stringify({
        status: res.statusCode,
        statusMessage: res.statusMessage || '',
        headers,
        body: body.toString('base64'),
      }));
    });
  });
  if (req.body) call.end(Buffer.from(req.body, 'base64'));
  else call.end();
}

if (require.main === module && process.argv[2] === '--worker') worker();

module.exports = { install, request };
