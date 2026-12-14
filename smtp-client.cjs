'use strict';
// SMTP client host for pub.client:smtp.
//
// The interpreter calls globalThis.__fslSmtpRequest(requestJson) and needs the answer at once, but
// Node's sockets are asynchronous. So a `send` runs in a short-lived child process of this same
// file (`node smtp-client.cjs --worker`): the request goes in on stdin, the answer comes back on
// stdout. The formats are described in fsl-wasm/src/smtp.rs. `local` is answered in this process.
//
// install() enables the SMTP client by default in Node environments (disable with FSL_SMTP_CLIENT=0).
// Note that this lets a flow send real mail. Plain SMTP only: no TLS, no AUTH.
const os = require('node:os');
const { spawnSync } = require('node:child_process');

const STEP_TIMEOUT_MS = 60000;

function localIp() {
  for (const list of Object.values(os.networkInterfaces())) {
    for (const a of list || []) {
      if (a.family === 'IPv4' && !a.internal) return a.address;
    }
  }
  return '127.0.0.1';
}

function local() {
  let user = 'user';
  try {
    user = os.userInfo().username || user;
  } catch {
    // keep the default
  }
  return JSON.stringify({ user, ip: localIp() });
}

/** Answers one request and returns the answer text. Never throws. */
function request(requestJson) {
  let req;
  try {
    req = JSON.parse(requestJson);
  } catch (e) {
    return JSON.stringify({ error: 'bad request: ' + e.message });
  }
  if (req.op === 'local') return local();
  const r = spawnSync(process.execPath, [__filename, '--worker'], {
    input: requestJson,
    maxBuffer: 64 * 1024 * 1024,
    timeout: 5 * 60 * 1000,
    windowsHide: true,
  });
  if (r.error) return JSON.stringify({ error: r.error.message });
  if (r.status !== 0 || !r.stdout || r.stdout.length === 0) {
    return JSON.stringify({ error: 'the SMTP worker failed: ' + String(r.stderr || '').trim() });
  }
  return r.stdout.toString('utf8');
}

/** Makes pub.client:smtp available to the WebAssembly module. Returns true when it did. */
function install(force) {
  if (!force && process.env.FSL_SMTP_CLIENT === '0') return false;
  globalThis.__fslSmtpRequest = request;
  return true;
}

// ----- worker ---------------------------------------------------------------------------------

function done(text) {
  // Pending timers and sockets would keep the process alive.
  process.stdout.write(text, () => process.exit(0));
}

function worker() {
  const chunks = [];
  process.stdin.on('data', (c) => chunks.push(c));
  process.stdin.on('end', () => {
    let req;
    try {
      req = JSON.parse(Buffer.concat(chunks).toString('utf8'));
    } catch (e) {
      return done(JSON.stringify({ error: 'bad request: ' + e.message }));
    }
    send(req).then(
      () => done(JSON.stringify({ ok: true })),
      (e) => done(JSON.stringify({ error: e && e.smtpText !== undefined ? e.smtpText : String((e && e.message) || e) })),
    );
  });
}

/** An error whose text is what Java Mail would show. */
function smtpError(text) {
  const e = new Error(text);
  e.smtpText = text;
  return e;
}

function connect(host, port) {
  const net = require('node:net');
  return new Promise((resolve, reject) => {
    const sock = net.connect({ host, port });
    const couldNot = () => smtpError(`Couldn't connect to host, port: ${host}, ${port}; timeout -1`);
    sock.setTimeout(STEP_TIMEOUT_MS, () => {
      sock.destroy();
      reject(couldNot());
    });
    sock.once('error', (e) => {
      sock.destroy();
      reject(e.code === 'ECONNREFUSED' ? smtpError('Connection refused: connect') : couldNot());
    });
    sock.once('connect', () => {
      sock.removeAllListeners('error');
      resolve(sock);
    });
  });
}

/** Reads SMTP replies (a reply ends at the first line with a space after the code). */
function replyReader(sock) {
  let buffer = '';
  let lines = [];
  let waiting = null;
  const fail = (text) => {
    if (waiting) {
      const w = waiting;
      waiting = null;
      w.reject(smtpError(text));
    }
  };
  const pump = () => {
    let at;
    while (waiting && (at = buffer.indexOf('\n')) >= 0) {
      const line = buffer.slice(0, at).replace(/\r$/, '');
      buffer = buffer.slice(at + 1);
      lines.push(line);
      if (!/^\d{3}-/.test(line)) {
        const w = waiting;
        waiting = null;
        const reply = { code: Number(line.slice(0, 3)) || 0, lines };
        lines = [];
        w.resolve(reply);
      }
    }
  };
  sock.setEncoding('latin1');
  sock.on('data', (d) => {
    buffer += d;
    pump();
  });
  sock.on('end', () => fail('Connection closed by the server'));
  sock.on('error', (e) => fail(e.message));
  sock.setTimeout(STEP_TIMEOUT_MS, () => {
    fail('Read timed out');
    sock.destroy();
  });
  return () =>
    new Promise((resolve, reject) => {
      waiting = { resolve, reject };
      pump();
    });
}

const replyText = (reply) => reply.lines.join('\n') + '\n';

async function send(req) {
  const sock = await connect(req.host, req.port);
  const read = replyReader(sock);
  const write = (text) => sock.write(text, 'latin1');
  const command = async (text) => {
    write(text + '\r\n');
    return read();
  };
  const quit = () => {
    try {
      write('QUIT\r\n');
      sock.end();
    } catch {
      // the socket is gone already
    }
  };
  try {
    const greeting = await read();
    if (greeting.code !== 220) throw smtpError(replyText(greeting));
    let hello = await command('EHLO ' + req.heloName);
    if (hello.code !== 250) hello = await command('HELO ' + req.heloName);
    if (hello.code !== 250) throw smtpError(replyText(hello));
    const mail = await command(`MAIL FROM:<${req.from}>`);
    if (mail.code !== 250) throw smtpError(replyText(mail));
    let refused = false;
    for (const to of req.rcpt) {
      const r = await command(`RCPT TO:<${to}>`);
      if (r.code !== 250 && r.code !== 251) refused = true;
    }
    if (refused) {
      await command('RSET');
      throw smtpError('Invalid Addresses');
    }
    const data = await command('DATA');
    if (data.code !== 354) throw smtpError(replyText(data));
    let text = Buffer.from(req.message, 'base64').toString('latin1').replace(/(^|\r\n)\./g, '$1..');
    text += text.endsWith('\r\n') ? '.\r\n' : '\r\n.\r\n';
    write(text);
    const end = await read();
    if (end.code !== 250) throw smtpError(replyText(end));
  } catch (e) {
    quit();
    throw e;
  }
  quit();
}

if (require.main === module && process.argv[2] === '--worker') worker();

module.exports = { install, request };
