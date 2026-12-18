'use strict';
// A small in-memory FTP server for tests: `node tests/ftp-fake-server.cjs [port]` or
// `const { createServer } = require('./ftp-fake-server.cjs')`.
//
// Supports USER/PASS, TYPE, PORT (active mode, any address), PASV, LIST, NLST (with a glob),
// RETR, STOR, STOU, APPE, DELE, RNFR/RNTO, CWD, CDUP, PWD, MKD, RMD, SIZE, SYST, NOOP, QUIT.
// Reply texts follow vsftpd. `server.events` records every command line and every data transfer,
// so a test can see what a client really sent. No TLS, no real file system.
const net = require('node:net');

function globToRegExp(pattern) {
  const re = pattern.replace(/[.+^${}()|\\]/g, '\\$&').replace(/\*/g, '.*').replace(/\?/g, '.');
  return new RegExp(`^${re}$`);
}

function norm(cwd, p) {
  const parts = (p.startsWith('/') ? p : `${cwd}/${p}`).split('/');
  const out = [];
  for (const s of parts) {
    if (!s || s === '.') continue;
    if (s === '..') out.pop();
    else out.push(s);
  }
  return '/' + out.join('/');
}

function createServer(opts = {}) {
  const user = opts.user || 'ftpuser';
  const pass = opts.pass || 'ftppass';
  const files = new Map(); // path -> Buffer
  const dirs = new Set(['/']);
  const events = [];
  const record = (e) => {
    events.push(e);
    if (opts.onEvent) opts.onEvent(e);
  };

  const server = net.createServer((ctl) => {
    let cwd = '/';
    let loggedIn = false;
    let userName = null;
    let type = 'A';
    let rnfr = null;
    let activeAddr = null;
    let pasvServer = null;
    let pasvSock = null;
    let pasvWaiter = null;
    let buf = '';

    const reply = (text) => ctl.write(text + '\r\n');
    ctl.setEncoding('latin1');
    reply('220 (fake-ftpd 1.0)');

    function closePasv() {
      if (pasvServer) pasvServer.close();
      pasvServer = null;
      pasvSock = null;
      pasvWaiter = null;
    }

    // Opens the data connection set up by PORT or PASV; null when there is none.
    function openData() {
      return new Promise((resolve) => {
        if (activeAddr) {
          const a = activeAddr;
          activeAddr = null;
          const s = net.connect({ host: a.host, port: a.port });
          s.on('error', () => resolve(null));
          s.once('connect', () => resolve(s));
        } else if (pasvServer) {
          if (pasvSock) {
            const s = pasvSock;
            closePasv();
            resolve(s);
          } else {
            pasvWaiter = (s) => {
              closePasv();
              resolve(s);
            };
          }
        } else resolve(null);
      });
    }

    async function transfer(kind, arg) {
      if (!activeAddr && !pasvServer) return reply('425 Use PORT or PASV first.');
      let payload = null;
      let target = null;
      if (kind === 'NLST' && opts.nlstNames) {
        // A test may force the names NLST returns (for example with a directory in front, as some servers do).
        payload = Buffer.from(opts.nlstNames(arg).map((n) => n + '\r\n').join(''));
      } else if (kind === 'LIST' || kind === 'NLST') {
        let pat = arg ? arg.replace(/^-\S+\s*/, '') : '';
        let base = cwd;
        if (pat.includes('/')) {
          const i = pat.lastIndexOf('/');
          base = norm(cwd, pat.slice(0, i) || '/');
          pat = pat.slice(i + 1);
        }
        const re = pat ? globToRegExp(pat) : null;
        const names = [];
        for (const d of dirs) if (d !== '/' && d.slice(0, d.lastIndexOf('/')) === (base === '/' ? '' : base)) names.push([d.slice(d.lastIndexOf('/') + 1), true, 0]);
        for (const [f, b] of files) if (f.slice(0, f.lastIndexOf('/')) === (base === '/' ? '' : base)) names.push([f.slice(f.lastIndexOf('/') + 1), false, b.length]);
        names.sort((x, y) => (x[0] < y[0] ? -1 : 1));
        const sel = names.filter((n) => !re || re.test(n[0]));
        if (kind === 'NLST') payload = Buffer.from(sel.map((n) => n[0] + '\r\n').join(''));
        else payload = Buffer.from(sel.map((n) => `${n[1] ? 'drwxr-xr-x' : '-rw-r--r--'}    1 ftp      ftp      ${String(n[2]).padStart(8)} Dec 14 20:30 ${n[0]}\r\n`).join(''));
      } else if (kind === 'RETR') {
        target = norm(cwd, arg);
        if (!files.has(target)) return reply('550 Failed to open file.');
        payload = files.get(target);
      }
      const mode = type === 'I' ? 'BINARY' : 'ASCII';
      if (kind === 'RETR') reply(`150 Opening ${mode} mode data connection for ${arg} (${payload.length} bytes).`);
      else if (kind === 'LIST' || kind === 'NLST') reply('150 Here comes the directory listing.');
      else reply(`150 Ok to send data.`);
      const data = await openData();
      if (!data) return reply('425 Failed to establish connection.');
      if (payload !== null) {
        data.end(payload);
        data.once('close', () => reply(kind === 'RETR' ? '226 Transfer complete.' : '226 Directory send OK.'));
        return;
      }
      // STOR, STOU or APPE: read until the client closes the connection.
      let name = arg;
      if (kind === 'STOU') name = arg || `fake${files.size + 1}.tmp`;
      target = norm(cwd, name);
      const chunks = [];
      data.on('data', (c) => chunks.push(c));
      data.once('close', () => {
        const got = Buffer.concat(chunks);
        record({ transfer: kind, type, path: target, bytes: got.toString('latin1') });
        if (kind === 'APPE' && files.has(target)) files.set(target, Buffer.concat([files.get(target), got]));
        else files.set(target, got);
        reply('226 Transfer complete.');
      });
    }

    async function handle(line) {
      record({ command: /^PASS /i.test(line) ? 'PASS ********' : line });
      const m = /^(\S+)(?:\s+(.*))?$/.exec(line);
      if (!m) return reply('500 Unknown command.');
      const cmd = m[1].toUpperCase();
      const arg = m[2] === undefined ? '' : m[2];
      if (cmd === 'USER') {
        userName = arg;
        return reply('331 Please specify the password.');
      }
      if (cmd === 'PASS') {
        if (userName === user && arg === pass) {
          loggedIn = true;
          return reply('230 Login successful.');
        }
        return reply('530 Login incorrect.');
      }
      if (cmd === 'QUIT') {
        reply('221 Goodbye.');
        return ctl.end();
      }
      if (cmd === 'SYST') return reply('215 UNIX Type: L8');
      if (cmd === 'NOOP') return reply('200 NOOP ok.');
      if (!loggedIn) return reply('530 Please login with USER and PASS.');
      switch (cmd) {
        case 'TYPE':
          type = /^i/i.test(arg) ? 'I' : 'A';
          return reply(type === 'I' ? '200 Switching to Binary mode.' : '200 Switching to ASCII mode.');
        case 'PWD':
          return reply(`257 "${cwd}"`);
        case 'CWD':
        case 'CDUP': {
          const t = norm(cwd, cmd === 'CDUP' ? '..' : arg);
          if (dirs.has(t)) {
            cwd = t;
            return reply('250 Directory successfully changed.');
          }
          return reply('550 Failed to change directory.');
        }
        case 'MKD': {
          const t = norm(cwd, arg);
          if (dirs.has(t) || files.has(t) || !dirs.has(t.slice(0, t.lastIndexOf('/')) || '/')) return reply('550 Create directory operation failed.');
          dirs.add(t);
          return reply(`257 "${t}" created`);
        }
        case 'RMD': {
          const t = norm(cwd, arg);
          const empty = ![...files.keys(), ...dirs].some((p) => p.startsWith(t + '/'));
          if (t !== '/' && dirs.has(t) && empty) {
            dirs.delete(t);
            return reply('250 Remove directory operation successful.');
          }
          return reply('550 Remove directory operation failed.');
        }
        case 'DELE': {
          const t = norm(cwd, arg);
          if (files.delete(t)) return reply('250 Delete operation successful.');
          return reply('550 Delete operation failed.');
        }
        case 'RNFR': {
          const t = norm(cwd, arg);
          if (files.has(t) || dirs.has(t)) {
            rnfr = t;
            return reply('350 Ready for RNTO.');
          }
          rnfr = null;
          return reply('550 RNFR command failed.');
        }
        case 'RNTO': {
          if (!rnfr) return reply('503 RNFR required first.');
          const t = norm(cwd, arg);
          if (files.has(rnfr)) {
            files.set(t, files.get(rnfr));
            files.delete(rnfr);
          } else {
            dirs.delete(rnfr);
            dirs.add(t);
          }
          rnfr = null;
          return reply('250 Rename successful.');
        }
        case 'SIZE': {
          const t = norm(cwd, arg);
          return files.has(t) ? reply(`213 ${files.get(t).length}`) : reply('550 Could not get file size.');
        }
        case 'PORT': {
          const n = arg.split(',').map(Number);
          if (n.length !== 6 || n.some((x) => !(x >= 0 && x <= 255))) return reply('500 Illegal PORT command.');
          closePasv();
          activeAddr = { host: n.slice(0, 4).join('.'), port: n[4] * 256 + n[5] };
          return reply('200 PORT command successful. Consider using PASV.');
        }
        case 'PASV': {
          closePasv();
          activeAddr = null;
          pasvServer = net.createServer((s) => {
            s.on('error', () => {}); // a client may reset a data connection
            if (pasvWaiter) pasvWaiter(s);
            else pasvSock = s;
          });
          await new Promise((r) => pasvServer.listen(0, '127.0.0.1', r));
          const p = pasvServer.address().port;
          return reply(`227 Entering Passive Mode (127,0,0,1,${p >> 8},${p & 255}).`);
        }
        case 'LIST':
        case 'NLST':
        case 'RETR':
        case 'STOR':
        case 'STOU':
        case 'APPE':
          return transfer(cmd, arg);
        default:
          return reply('500 Unknown command.');
      }
    }

    let chain = Promise.resolve();
    ctl.on('data', (d) => {
      buf += d;
      let at;
      while ((at = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, at).replace(/\r$/, '');
        buf = buf.slice(at + 1);
        chain = chain.then(() => handle(line)).catch(() => {});
      }
    });
    ctl.on('error', () => {});
    ctl.on('close', closePasv);
  });

  server.files = files;
  server.dirs = dirs;
  server.events = events;
  return server;
}

module.exports = { createServer };

if (require.main === module) {
  const port = Number(process.argv[2] || 2122);
  // FTP_FAKE_EVENTS=<file>: append every event as one JSON line (for tests that run the client in this process).
  const file = process.env.FTP_FAKE_EVENTS;
  const onEvent = file ? (e) => require('node:fs').appendFileSync(file, JSON.stringify(e) + '\n') : undefined;
  // FTP_FAKE_NLST='{"pattern":["name",...]}': NLST for that exact pattern returns these names (as odd servers do).
  const forced = process.env.FTP_FAKE_NLST ? JSON.parse(process.env.FTP_FAKE_NLST) : null;
  const nlstNames = forced ? (arg) => forced[arg] || [] : undefined;
  const srv = createServer({ onEvent, nlstNames });
  srv.listen(port, '127.0.0.1', () => console.log(`fake FTP server on 127.0.0.1:${srv.address().port} (ftpuser / ftppass)`));
}
