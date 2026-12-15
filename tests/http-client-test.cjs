// pub.client:http through the real host (http-client.cjs). Run from the repo root after
// fsl-wasm/build.ps1: node tests/http-client-test.cjs
// A local echo server runs in a child process, because the host blocks this process while it waits.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { run } = require('../fsl-wasm/pkg/node/fsl_wasm.js');
const { install } = require('../http-client.cjs');

const PORT = 3998;
const BASE = `http://localhost:${PORT}`;
const FLOW = fs.readFileSync(path.join(__dirname, '../output/testHttpClient/flow.flow'), 'utf8');

const OAUTH_FLOW = fs.readFileSync(path.join(__dirname, '../output/testOAuth/flow.flow'), 'utf8');

function call(input) {
  return JSON.parse(run(FLOW, JSON.stringify(input))).output;
}

function callOAuth(input) {
  return JSON.parse(run(OAUTH_FLOW, JSON.stringify(input))).output;
}

function echoed(output) {
  return JSON.parse(output.responseText);
}

const checks = [
  ['GET sends the default headers and nothing else', () => {
    const o = call({ url: `${BASE}/echo?q=1`, method: 'get' });
    assert.equal(o.status, '200');
    assert.equal(o.statusMessage, 'OK');
    assert.equal(o.encodedURL, `${BASE}/echo?q=1`);
    assert.equal(o.responseContentType, 'application/json');
    const e = echoed(o);
    assert.equal(e.method, 'GET');
    assert.equal(e.url, '/echo?q=1');
    assert.equal(e.headers['user-agent'], 'Mozilla/4.0 [en] (WinNT; I)');
    assert.equal(e.headers.connection, 'close');
    assert.equal(e.headers.host, `localhost:${PORT}`);
    assert.equal(e.headers['content-type'], undefined);
    assert.equal(e.headers['content-length'], undefined);
  }],
  ['POST with args, string, a header and basic auth', () => {
    const o = call({ url: `${BASE}/echo`, method: 'post', bodyText: 'hi', argA: '1', argB: 'x y', xTest: 'zz', authType: 'basic', userName: 'u', password: 'p' }); // HashiCorpIgnore
    const e = echoed(o);
    assert.equal(e.body, 'a=1&b=x+y&hi');
    assert.equal(e.headers['content-type'], 'application/x-www-form-urlencoded');
    assert.equal(e.headers['content-length'], String(e.body.length));
    assert.equal(e.headers['x-test'], 'zz');
    assert.equal(e.headers.authorization, 'Basic dTpw');
  }],
  ['bearer auth', () => {
    const e = echoed(call({ url: `${BASE}/echo`, method: 'get', authType: 'Bearer', token: 'tok' }));
    assert.equal(e.headers.authorization, 'Bearer tok');
  }],
  ['GET appends data after a question mark', () => {
    const o = call({ url: `${BASE}/echo?z=9`, method: 'get', bodyText: 'S', argA: '1' });
    assert.equal(o.encodedURL, `${BASE}/echo?z=9?a=1&S`);
    assert.equal(echoed(o).url, '/echo?z=9?a=1&S');
  }],
  ['the body is UTF-8', () => {
    const e = echoed(call({ url: `${BASE}/echo`, method: 'put', bodyText: 'caf\u00e9 \u20ac' }));
    assert.equal(e.body, 'caf\u00e9 \u20ac');
    assert.equal(e.headers['content-length'], '9');
  }],
  ['PUT without data sends a zero length', () => {
    const e = echoed(call({ url: `${BASE}/echo`, method: 'PUT' }));
    assert.equal(e.method, 'PUT');
    assert.equal(e.headers['content-length'], '0');
  }],
  ['404 and 500 are returned', () => {
    assert.equal(call({ url: `${BASE}/status/404`, method: 'get' }).status, '404');
    const o = call({ url: `${BASE}/status/500`, method: 'get' });
    assert.equal(o.status, '500');
    assert.equal(o.statusMessage, 'Internal Server Error');
    assert.equal(o.responseText, 'status 500');
  }],
  ['401 and 501 to 599 throw unless switched off', () => {
    assert.equal(call({ url: `${BASE}/status/401`, method: 'get' }).error, 'com.wm.net.NetException: [ISC.0064.9314] Authorization Required: Unauthorized');
    assert.equal(call({ url: `${BASE}/status/401`, method: 'get', throwOn401: 'false' }).status, '401');
    assert.equal(call({ url: `${BASE}/status/502`, method: 'get' }).error, 'com.wm.net.NetException: [ISC.0064.9324] Server Error: 502 Bad Gateway');
  }],
  ['redirects', () => {
    const o = call({ url: `${BASE}/redirect`, method: 'post', bodyText: 'zz' });
    assert.equal(o.encodedURL, `${BASE}/echo?redirected=1`);
    assert.equal(echoed(o).method, 'GET');
    assert.equal(echoed(o).headers['content-length'], undefined);
    const keep = call({ url: `${BASE}/redirect/307`, method: 'post', bodyText: 'zz' });
    assert.equal(echoed(keep).method, 'POST');
    assert.equal(echoed(keep).body, 'zz');
    const stay = call({ url: `${BASE}/redirect`, method: 'get', followRedirect: 'false' });
    assert.equal(stay.status, '302');
    assert.equal(stay.encodedURL, `${BASE}/redirect`);
    assert.equal(call({ url: `${BASE}/loop`, method: 'get' }).error, 'com.wm.net.NetException: [ISC.0064.9316] Maximum redirects reached: 5');
  }],
  ['a gzip body is decoded only with compressionEnabled', () => {
    assert.equal(call({ url: `${BASE}/gz`, method: 'get', compression: 'true' }).responseText, 'zipped');
    assert.notEqual(call({ url: `${BASE}/gz`, method: 'get' }).responseText, 'zipped');
  }],
  ['network failures carry the Java class', () => {
    assert.equal(call({ url: 'http://localhost:1/x', method: 'get' }).error, 'java.net.ConnectException: Connection refused: getsockopt');
    assert.equal(call({ url: 'http://nonexistent.invalid/x', method: 'get' }).error, 'java.net.UnknownHostException: nonexistent.invalid');
    assert.equal(call({ url: `${BASE}/slow`, method: 'get', timeout: '300' }).error, 'java.net.SocketTimeoutException: Read timed out');
  }],
  ['input errors need no network', () => {
    assert.match(call({ method: 'get' }).error, /^\[ISS\.0086\.9004\] URL is null/);
    assert.match(call({ url: 'ftp://x', method: 'get' }).error, /^\[ISS\.0086\.9005\]/);
    assert.match(call({ url: BASE }).error, /^\[ISS\.0086\.9006\]/);
    assert.match(call({ url: BASE, method: 'foo' }).error, /^\[ISS\.0086\.9010\] invalid HTTP method: foo/);
    assert.match(call({ url: `${BASE}/a b`, method: 'get' }).error, /^java\.io\.IOException: Illegal character in path at index \d+/);
  }],
  ['getExternalAccessToken: a refresh_token exchange', () => {
    const o = callOAuth({ grant_type: 'refresh_token', token_endpoint: `${BASE}/token/ok`, client_id: 'cid', client_secret: 's3', refresh_token: 'RT0' }); // HashiCorpIgnore
    assert.equal(o.failure, undefined);
    assert.equal(o.access_token, 'AT1');
    assert.equal(o.token_type, 'Bearer');
    assert.equal(o.refresh_token, 'RT1');
    assert.equal(o.scope, 'a b');
    assert.match(o.expires_in, /^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d GMT$/);
    const at = Date.parse(o.expires_in.replace(' ', 'T').replace(' GMT', 'Z'));
    assert.ok(Math.abs(at - (Date.now() + 3600 * 1000)) < 60 * 1000, 'expires_in is now plus 3600 seconds');
    assert.equal(o.client_secret, '*****');
    assert.equal(JSON.parse(call({ url: `${BASE}/token/last`, method: 'get' }).responseText).body, 'client_id=cid&grant_type=refresh_token&client_secret=s3&refresh_token=RT0');
  }],
  ['getExternalAccessToken: an authorization_code exchange', () => {
    const redirect = 'http://h:5555/WmRoot/security-oauth-get-authcode.dsp';
    const o = callOAuth({ grant_type: 'authorization_code', token_endpoint: `${BASE}/token/ok`, client_id: 'cid', client_secret: 's3', code: 'C0', scope: 'x', redirect_uri: redirect }); // HashiCorpIgnore
    assert.equal(o.access_token, 'AT1');
    assert.equal(JSON.parse(call({ url: `${BASE}/token/last`, method: 'get' }).responseText).body, `client_id=cid&grant_type=authorization_code&client_secret=s3&redirect_uri=${redirect}&scope=x&code=C0`);
  }],
  ['getExternalAccessToken: error answers, bad endpoints and bad input', () => {
    const base = { grant_type: 'refresh_token', client_id: 'cid', client_secret: 's3', refresh_token: 'RT0' };
    const e = callOAuth({ ...base, token_endpoint: `${BASE}/token/error` });
    assert.equal(e.error, 'invalid_grant');
    assert.equal(e.error_description, 'bad code');
    assert.equal(e.access_token, undefined);
    assert.equal(callOAuth({ ...base, token_endpoint: `${BASE}/status/404` }).InvalidURL, `${BASE}/status/404`);
    assert.match(callOAuth({ ...base, token_endpoint: `${BASE}/status/401` })['Bad Request'], /\[ISC\.0064\.9314\]/);
    assert.match(callOAuth({ ...base, token_endpoint: `${BASE}/token/text` })['Bad Request'], /./);
    assert.match(callOAuth({ ...base, token_endpoint: `${BASE}/status/204` }).failure, /\[ISC\.0076\.9012\]/);
    assert.equal(callOAuth({ ...base, grant_type: 'client_credentials', token_endpoint: `${BASE}/token/ok` }).failure, 'Grant Type cannot be null');
    assert.equal(callOAuth({ ...base, token_endpoint: 'ftp://x' }).failure, 'Invalid Access Token URL');
    assert.equal(callOAuth({ ...base, token_endpoint: undefined }).failure, 'Access Token EndPoint cannot be null');
  }],
];

async function main() {
  // Without the host the service fails and the flow reports it.
  assert.equal(globalThis.__fslHttpRequest, undefined);
  assert.match(call({ url: `${BASE}/echo`, method: 'get' }).error, /^pub\.client:http is not available/);
  process.env.FSL_HTTP_CLIENT = '0';
  assert.equal(install(), false, 'install() returns false when FSL_HTTP_CLIENT=0');
  assert.equal(globalThis.__fslHttpRequest, undefined);
  delete process.env.FSL_HTTP_CLIENT;
  assert.equal(install(), true, 'install() is enabled by default');

  const server = spawn(process.execPath, [path.join(__dirname, 'http-echo-server.cjs'), String(PORT)], { stdio: ['ignore', 'pipe', 'inherit'] });
  try {
    await new Promise((resolve, reject) => {
      server.stdout.once('data', resolve);
      server.once('error', reject);
      server.once('exit', () => reject(new Error('the echo server stopped')));
    });
    let failed = 0;
    for (const [name, fn] of checks) {
      try {
        fn();
        console.log(`ok - ${name}`);
      } catch (e) {
        failed += 1;
        console.log(`not ok - ${name}\n  ${String(e.message).split('\n').join('\n  ')}`);
      }
    }
    console.log(`\n${checks.length - failed} passed, ${failed} failed`);
    if (failed) process.exitCode = 1;
  } finally {
    server.kill();
  }
}

main().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
