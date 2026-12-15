// Local server for tests/http-client-test.cjs: node tests/http-echo-server.cjs <port>
//   /status/<n>      answers with that status and the text "status <n>"
//   /redirect/<n>    answers with status n (default 302) and Location /echo?redirected=1
//   /loop            redirects to itself
//   /gz              a gzip body with Content-Encoding: gzip
//   /slow            answers after 5 seconds
//   /token/ok        a token response; /token/error an OAuth error response; /token/text plain text
//   /token/last      the body of the last request to a /token/ path
//   anything else    echoes the request as JSON (method, url, lower-case headers, body)
const http = require('node:http');
const zlib = require('node:zlib');

const port = Number(process.argv[2]);
let lastToken = '';
http
  .createServer((req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const body = Buffer.concat(chunks);
      if (req.url.startsWith('/token/')) {
        const json = (code, value) => {
          res.writeHead(code, { 'Content-Type': 'application/json' });
          res.end(JSON.stringify(value));
        };
        if (req.url === '/token/last') return json(200, { body: lastToken });
        lastToken = body.toString('utf8');
        if (req.url === '/token/ok') return json(200, { access_token: 'AT1', token_type: 'Bearer', expires_in: 3600, refresh_token: 'RT1', scope: 'a b' }); // HashiCorpIgnore
        if (req.url === '/token/error') return json(400, { error: 'invalid_grant', error_description: 'bad code' });
        res.writeHead(200, { 'Content-Type': 'text/plain' });
        return res.end('hello');
      }
      let m = /^\/status\/(\d+)/.exec(req.url);
      if (m) {
        res.writeHead(Number(m[1]), { 'Content-Type': 'text/plain' });
        return res.end('status ' + m[1]);
      }
      m = /^\/redirect(?:\/(\d+))?/.exec(req.url);
      if (m) {
        res.writeHead(Number(m[1] || 302), { Location: '/echo?redirected=1' });
        return res.end();
      }
      if (req.url.startsWith('/loop')) {
        res.writeHead(302, { Location: '/loop' });
        return res.end();
      }
      if (req.url.startsWith('/gz')) {
        res.writeHead(200, { 'Content-Type': 'text/plain', 'Content-Encoding': 'gzip' });
        return res.end(zlib.gzipSync('zipped'));
      }
      if (req.url.startsWith('/slow')) {
        return setTimeout(() => res.end('slow'), 5000);
      }
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(req.method === 'HEAD' ? undefined : JSON.stringify({ method: req.method, url: req.url, headers: req.headers, body: body.toString('utf8') }));
    });
  })
  .listen(port, () => console.log('ready'));
