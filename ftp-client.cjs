'use strict';
// FTP client host for pub.client:ftp and pub.client.ftp:* services.
//
// Operates via sync-bridge.cjs to maintain persistent FTP control/data sockets
// across multiple synchronous flow steps. Behaviour (command order, log text, error
// texts, session reuse) follows webMethods Integration Server 11.1, probed against a real
// server with a differential harness; see docs/supported-subset.md for the known gaps.

const fs = require('node:fs');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const syncBridge = require('./sync-bridge.cjs');
const fileClient = require('./file-client.cjs');

const STEP_TIMEOUT_MS = 60000;
const SERVICE_EXCEPTION = 'com.wm.app.b2b.server.ServiceException';
const FTPC_EXCEPTION = 'com.wm.net.ftpCException';

function makeError(message, cls) {
  const e = new Error(message);
  e.className = cls;
  return e;
}

/** A `ServiceException`: parameter errors, session errors and failed FTP commands. */
function svc(message) {
  return makeError(message, SERVICE_EXCEPTION);
}

/** An `ftpCException`: connect and login failures. */
function ftpC(message) {
  return makeError(message, FTPC_EXCEPTION);
}

/** `[ISS.0086.9196] Missing Parameter: <name>` when `value` is absent or empty. */
function need(value, name) {
  if (value === undefined || value === null || value === '') {
    throw svc(`[ISS.0086.9196] Missing Parameter: ${name}`);
  }
  return String(value);
}

/** The Java text of a socket failure, as the Integration Server reports it. */
function connectFailure(err, host) {
  let detail;
  if (err.code === 'ECONNREFUSED') detail = 'java.net.ConnectException: Connection refused: connect';
  else if (err.code === 'ENOTFOUND' || err.code === 'EAI_AGAIN') detail = `java.net.UnknownHostException: ${host}`;
  else if (err.code === 'ETIMEDOUT' || err.code === 'ESOCKETTIMEDOUT') detail = 'java.net.SocketTimeoutException: connect timed out';
  else detail = `java.net.SocketException: ${err.message}`;
  return ftpC(`[ISC.0064.9001] Could not connect to ftp server: ${detail}`);
}

/** Port as Java's `Integer.parseInt` would read it; empty means 21. */
function parsePort(value) {
  if (value === undefined || value === null || value === '') return '21';
  const text = String(value);
  if (!/^[+-]?\d+$/.test(text) || Math.abs(Number(text)) > 2147483647) {
    throw svc(`For input string: "${text}" - serverport`);
  }
  return String(Number(text));
}

/**
 * The name `sessioninfo` shows for an encoding. Integration Server 11.1 rewrites these (any case)
 * and keeps every other name as typed (checked with about 50 names on 2026-12-17).
 */
const ENCODING_NAMES = {
  'utf-8': 'UTF8',
  utf8: 'UTF8',
  'iso-8859-1': '8859_1',
  iso8859_1: '8859_1',
  cp1252: 'Cp1252',
  shift_jis: 'SJIS',
  'euc-jp': 'EUC_JP',
  gb2312: 'EUC-CN',
  'iso-8859-2': '8859_2',
  ibm037: 'Cp037',
};

function javaCharsetName(name) {
  if (name === null || name === undefined) return null;
  return ENCODING_NAMES[String(name).toLowerCase()] || String(name);
}

/** Java names the WHATWG decoder does not know under that label. */
const DECODER_LABELS = {
  '8859_1': 'iso-8859-1',
  iso8859_1: 'iso-8859-1',
  '8859_2': 'iso-8859-2',
  utf8: 'utf-8',
  sjis: 'shift_jis',
  euc_jp: 'euc-jp',
  'euc-cn': 'gbk',
};

/** A decoder for a listing in the session's encoding, or null when there is no such encoding. */
function decoderFor(name) {
  if (name !== String(name).trim()) return null;
  const key = String(name).toLowerCase();
  try {
    return new TextDecoder(DECODER_LABELS[key] || key);
  } catch {
    return null;
  }
}

/** ASCII STOR/APPE: the Integration Server adds CR to a bare LF at byte index 2 or later. */
function asciiOut(buf) {
  const out = [];
  for (let i = 0; i < buf.length; i++) {
    if (buf[i] === 0x0a && i >= 2 && buf[i - 1] !== 0x0d) out.push(0x0d);
    out.push(buf[i]);
  }
  return Buffer.from(out);
}

/** `mput` in ASCII mode: every LF that no CR precedes becomes CRLF, wherever it is. */
function asciiAll(buf) {
  const out = [];
  for (let i = 0; i < buf.length; i++) {
    if (buf[i] === 0x0a && buf[i - 1] !== 0x0d) out.push(0x0d);
    out.push(buf[i]);
  }
  return Buffer.from(out);
}

/** `mget` in ASCII mode: CRLF, CR and LF each become one line break of this machine. */
function localLineBreaks(buf) {
  const eol = Buffer.from(os.EOL);
  const out = [];
  for (let i = 0; i < buf.length; i++) {
    if (buf[i] === 0x0d || buf[i] === 0x0a) {
      if (buf[i] === 0x0d && buf[i + 1] === 0x0a) i++;
      for (const b of eol) out.push(b);
    } else {
      out.push(buf[i]);
    }
  }
  return Buffer.from(out);
}

/** Helper class managing an FTP control connection in the worker thread. */
class FtpSession {
  constructor(info) {
    this.info = info; // { serverhost, serverport, username, password, account, encoding, active }
    this.controlSocket = null;
    this.logHistory = [];
    this.sessionKey = `${info.serverhost}:${info.serverport}:${info.username}:${Math.floor(Math.random() * 2000000000)}`;
    this.buffer = '';
    this.waitingReply = null;
    this.closedError = null;
    this.lastReply = null; // the newest reply, which a repeated login reports
  }

  log(str) {
    this.logHistory.push(str);
  }

  getLogMsg() {
    return this.logHistory.join('\n') + (this.logHistory.length ? '\n' : '');
  }

  clearLog() {
    this.logHistory = [];
  }

  /** The log of the call that just finished, which is then cleared. */
  takeLog() {
    const text = this.getLogMsg();
    this.clearLog();
    return text;
  }

  connect() {
    return new Promise((resolve, reject) => {
      const sock = net.connect({ host: this.info.serverhost, port: Number(this.info.serverport) });
      sock.setTimeout(STEP_TIMEOUT_MS, () => sock.destroy(Object.assign(new Error('timed out'), { code: 'ETIMEDOUT' })));
      let connected = false;
      sock.setEncoding('latin1');
      sock.on('data', (d) => {
        this.buffer += d;
        this.pumpReply();
      });
      sock.on('error', (err) => {
        this.closedError = err;
        if (!connected) reject(connectFailure(err, this.info.serverhost));
      });
      sock.on('close', () => {
        this.closedError = this.closedError || new Error('Connection closed');
        if (this.waitingReply) {
          const w = this.waitingReply;
          this.waitingReply = null;
          w.reject(svc(`Connection closed: ${this.closedError.message}`));
        }
      });
      sock.once('connect', async () => {
        connected = true;
        this.controlSocket = sock;
        try {
          const greeting = await this.readReply();
          this.log(`<-- ${greeting.raw}`);
          if (greeting.code !== 220) throw ftpC(`[ISC.0064.9001] Could not connect to ftp server: ${greeting.raw}`);
          resolve();
        } catch (e) {
          this.close();
          reject(e);
        }
      });
    });
  }

  pumpReply() {
    if (!this.waitingReply) return;
    let at;
    while ((at = this.buffer.indexOf('\n')) >= 0) {
      const line = this.buffer.slice(0, at).replace(/\r$/, '');
      this.buffer = this.buffer.slice(at + 1);
      this.waitingReply.lines.push(line);
      if (/^\d{3} /.test(line)) {
        const w = this.waitingReply;
        this.waitingReply = null;
        w.resolve({ code: Number(line.slice(0, 3)), raw: w.lines.join('\n'), finalLine: line });
        return;
      }
    }
  }

  readReply() {
    return new Promise((resolve, reject) => {
      if (!this.controlSocket || this.controlSocket.destroyed) {
        reject(svc('Not connected'));
        return;
      }
      this.waitingReply = { lines: [], resolve, reject };
      this.pumpReply();
    });
  }

  /**
   * Sends one command and reads its reply. The log gets `--> cmd`, then the reply;
   * `dup` repeats the command line the way the Integration Server does for PASV and PORT,
   * `logCmd: false` leaves the command out (quote).
   */
  async sendCmd(cmd, { dup = false, logCmd = true } = {}) {
    if (!this.controlSocket) throw svc('Not connected');
    if (logCmd) this.log(`${dup ? `--> ${cmd}\n` : ''}--> ${cmd}\r\n`);
    // Commands go out as UTF-8 whatever the session encoding is (seen on the server with "é").
    this.controlSocket.write(cmd + '\r\n', 'utf8');
    const reply = await this.readReply();
    this.log(`<-- ${reply.raw}`);
    this.lastReply = reply;
    return reply;
  }

  /**
   * Prepares the data connection: PASV, or PORT with a local listener (active, the default).
   * Returns `{ conn, cancel }`; `conn` resolves to the connected data socket, buffering its input.
   */
  async openData() {
    if (this.info.active) return this.openActive();
    const reply = await this.sendCmd('PASV', { dup: true });
    if (reply.code !== 227) throw ftpC(reply.finalLine);
    const m = reply.raw.match(/\((\d+),(\d+),(\d+),(\d+),(\d+),(\d+)\)/);
    if (!m) throw ftpC(`Invalid PASV response: ${reply.raw}`);
    const sock = net.connect({ host: `${m[1]}.${m[2]}.${m[3]}.${m[4]}`, port: (Number(m[5]) << 8) + Number(m[6]) });
    const conn = dataConnection(sock, new Promise((resolve, reject) => {
      sock.once('connect', resolve);
      sock.once('error', (err) => reject(svc(`Data connection error: ${err.message}`)));
    }));
    conn.catch(() => {});
    return { conn, cancel: () => sock.destroy() };
  }

  async openActive() {
    const srv = net.createServer();
    let timer;
    const accepted = new Promise((resolve, reject) => {
      srv.once('connection', (sock) => {
        clearTimeout(timer);
        srv.close();
        resolve(sock);
      });
      srv.once('error', (err) => reject(svc(`Data connection error: ${err.message}`)));
      timer = setTimeout(() => {
        srv.close();
        reject(svc('Data connection timed out'));
      }, STEP_TIMEOUT_MS);
      this.cancelActive = () => {
        clearTimeout(timer);
        srv.close();
        reject(svc('Data connection cancelled'));
      };
    });
    const conn = accepted.then((sock) => dataConnection(sock, Promise.resolve()));
    conn.catch(() => {});
    const local = (this.controlSocket.localAddress || '127.0.0.1').replace(/^::ffff:/, '');
    const addr = /^\d+\.\d+\.\d+\.\d+$/.test(local) ? local : '127.0.0.1';
    await new Promise((resolve) => srv.listen(0, addr, resolve));
    const port = srv.address().port;
    const cancel = () => this.cancelActive();
    let reply;
    try {
      reply = await this.sendCmd(`PORT ${addr.replace(/\./g, ',')},${port >> 8},${port & 255}`, { dup: true });
    } catch (e) {
      cancel();
      throw e;
    }
    if (reply.code !== 200) {
      cancel();
      throw ftpC(reply.finalLine);
    }
    return { conn, cancel };
  }

  /**
   * One data transfer: opens the data connection, sends `cmd`, moves the bytes and reads the
   * closing reply. `upload` is the byte buffer to send; without it the received bytes are
   * returned. A failing command reply is a `ServiceException` with that reply line. `before`,
   * when given, runs once the server has agreed (reply 150) and may refuse the transfer by
   * throwing: the data connection is then dropped and the server's closing reply is read.
   */
  async transfer(cmd, upload, before) {
    const ch = await this.openData();
    let initial;
    try {
      initial = await this.sendCmd(cmd);
    } catch (e) {
      ch.cancel();
      throw e;
    }
    if (initial.code !== 150 && initial.code !== 125) {
      ch.cancel();
      throw svc(initial.finalLine);
    }
    const data = await ch.conn;
    if (before) {
      try {
        await before();
      } catch (e) {
        data.abort();
        await this.drainReply();
        throw e;
      }
    }
    let received = Buffer.alloc(0);
    if (upload) await data.send(upload);
    else received = await data.receive();
    const reply = await this.readReply();
    this.log(`<-- ${reply.raw}`);
    this.lastReply = reply;
    if (reply.code !== 226 && reply.code !== 250) throw svc(reply.finalLine);
    return { reply, data: received };
  }

  /** Reads (and logs) the reply of a transfer that was cut short; gives up after a few seconds. */
  async drainReply() {
    let timer;
    const give = new Promise((resolve) => {
      timer = setTimeout(() => resolve(null), 3000);
    });
    try {
      const reply = await Promise.race([this.readReply(), give]);
      if (reply) {
        this.log(`<-- ${reply.raw}`);
        this.lastReply = reply;
      }
    } catch {
      // the connection is gone; the caller reports its own error
    } finally {
      clearTimeout(timer);
    }
  }

  /**
   * The names in an NLST/LIST listing, decoded in the session's encoding (UTF-8 when none is
   * set). An encoding that does not exist fails here, after the listing was received, and
   * stays set for the session (as on the server).
   */
  listing(buf) {
    const enc = this.info.encoding;
    let text;
    if (enc) {
      const decoder = decoderFor(enc);
      if (!decoder) {
        throw svc(`[ISS.0086.9210] User specified encoding '${enc}' does not match content encoding received from remote server.`);
      }
      text = decoder.decode(buf);
    } else {
      text = buf.toString('utf8');
    }
    return text
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter((l) => l.length > 0);
  }

  close() {
    if (this.controlSocket) {
      try {
        this.controlSocket.end();
        this.controlSocket.destroy();
      } catch {
        // already closed
      }
      this.controlSocket = null;
    }
  }
}

/** Wraps a data socket: input is buffered from the first byte; `ready` settles when connected. */
async function dataConnection(sock, ready) {
  const chunks = [];
  sock.on('data', (c) => chunks.push(c));
  sock.on('error', () => {});
  const closed = new Promise((resolve) => sock.once('close', resolve));
  await ready;
  return {
    receive: async () => {
      await closed;
      return Buffer.concat(chunks);
    },
    send: async (buf) => {
      sock.end(buf);
      await closed;
    },
    abort: () => sock.destroy(),
  };
}

/** Bytes of a put/append body: text is UTF-8, or base64 when the caller sent bytes. */
function bodyBytes(req) {
  if (req.content === undefined || req.content === null) {
    throw svc('[ISS.0086.9198] Missing content or filename');
  }
  return req.isBase64 ? Buffer.from(String(req.content), 'base64') : Buffer.from(String(req.content), 'utf8');
}

/** True for binary, false for ascii (the default); anything else is the server's error. */
function parseMode(transfermode) {
  const mode = String(transfermode || 'ascii').toLowerCase();
  if (mode === 'binary' || mode === 'i') return true;
  if (mode === 'ascii' || mode === 'a') return false;
  throw svc('[ISS.0086.9197] Invalid transfer mode');
}

/** Sends the TYPE command a transfer needs; `transfermode` is binary or ascii (default). */
async function setTransferType(sess, transfermode) {
  const binary = parseMode(transfermode);
  await sess.sendCmd(binary ? 'TYPE I' : 'TYPE A');
  return binary;
}

/** Connects, sends USER/PASS and returns the session (not registered yet). */
async function openSession(req) {
  if (!req.serverhost) throw svc("[ISS.0086.9190] Missing Parameter 'serverhost'");
  if (!req.username) throw svc("[ISS.0086.9191] Missing Parameter 'username'");
  const port = parsePort(req.serverport);
  const sess = new FtpSession({
    serverhost: req.serverhost,
    serverport: port,
    username: req.username,
    password: req.password,
    account: req.account === undefined ? null : req.account,
    encoding: javaCharsetName(req.encoding),
    active: req.transfertype === undefined || req.transfertype === null || req.transfertype === 'active',
  });
  await sess.connect();
  const userReply = await sess.sendCmd(`USER ${req.username}`);
  if (userReply.code === 331) {
    sess.log('--> PASS XXXXXXXX');
    sess.controlSocket.write(`PASS ${req.password || ''}\r\n`, 'latin1');
    const passReply = await sess.readReply();
    sess.log(`<-- ${passReply.raw}`);
    if (passReply.code !== 230 && passReply.code !== 202) {
      sess.close();
      throw ftpC(`[ISC.0064.9005] ${passReply.finalLine}`);
    }
  } else if (userReply.code !== 230) {
    sess.close();
    throw ftpC(`[ISC.0064.9005] ${userReply.finalLine}`);
  }
  await sess.sendCmd('TYPE A');
  return sess;
}

/** The live FTP session for `req.sessionkey`, or the Integration Server's session errors. */
function lookup(req, sessions) {
  const key = req.sessionkey;
  if (!key) throw svc('[ISS.0086.9193] FTP session key not specified');
  const entry = sessions.get(key);
  if (!entry || entry.domain !== 'ftp') throw svc('[ISS.0086.9194] Not logged in!');
  entry.lastUsed = Date.now();
  return entry.client;
}

/** Return fields every session operation reports. */
function replyFields(sess, reply, extra) {
  return { ...extra, returncode: String(reply.code), returnmsg: reply.finalLine, logmsg: sess.takeLog() };
}

function sessionInfoEntries(sessions) {
  const list = [];
  for (const entry of sessions.values()) {
    if (entry.domain !== 'ftp') continue;
    const i = entry.client.info;
    list.push({
      serverhost: i.serverhost,
      serverport: String(i.serverport),
      username: i.username,
      password: i.password,
      account: i.account,
      dataport: 0,
      transfertype: i.active ? 'active' : 'passive',
      encoding: i.encoding,
    });
  }
  return list;
}

/** One-shot `pub.client:ftp`: log in, run one command, QUIT. */
async function oneshot(req) {
  const sess = await openSession(req);
  try {
    const dirpath = req.dirpath || '.';
    const cwd = await sess.sendCmd(`CWD ${dirpath}`);
    const out = { currentDir: dirpath };
    const command = req.command;
    if (cwd.code !== 250) throw svc(cwd.finalLine);
    if (command === 'ls') {
      out.dirlist = sess.listing((await sess.transfer('NLST')).data);
    } else if (command === 'get') {
      const remotefile = need(req.remotefile, 'remotefile');
      await setTransferType(sess, req.transfermode);
      const { data } = await sess.transfer(`RETR ${remotefile}`);
      out.content = data.toString('base64');
      out.islargefile = 'false';
    } else if (command === 'put') {
      const remotefile = need(req.remotefile, 'remotefile');
      const binary = await setTransferType(sess, req.transfermode);
      const body = bodyBytes(req);
      const verb = String(req.putunique) === 'true' ? 'STOU' : 'STOR';
      await sess.transfer(`${verb} ${remotefile}`, binary ? body : asciiOut(body));
    }
    sess.clearLog();
    const bye = await sess.sendCmd('QUIT');
    return replyFields(sess, bye, out);
  } finally {
    sess.close();
  }
}

/** `fileClient` errors and file system errors as the `ServiceException` the flow sees. */
function localFailure(e, p) {
  return svc(fileClient.javaError(e, p).message);
}

let cachedGuard = null;

/**
 * The folder guard for `mget` and `mput`, built from FSL_FILE_ROOT. These two services read and
 * write the local disk, so they are off, like pub.file, until a root folder is configured.
 */
function fileGuard(op) {
  const root = process.env.FSL_FILE_ROOT;
  if (!root) {
    throw svc(`${op} is not available: the file host is off (set FSL_FILE_ROOT or start with --file-root)`);
  }
  if (!cachedGuard || cachedGuard.root !== root) {
    try {
      cachedGuard = { root, guard: fileClient.createGuard(root) };
    } catch (e) {
      throw svc(`${op} is not available: FSL_FILE_ROOT [${root}] is not usable: ${e.message}`);
    }
  }
  return cachedGuard.guard;
}

/** The checked local directory of `mget` (kind `Write`) or `mput` (kind `Read`), as an absolute path. */
function localDir(guard, given, kind) {
  let dir;
  try {
    dir = guard.allow(given, kind);
  } catch (e) {
    throw localFailure(e, given);
  }
  let st = null;
  try {
    st = fs.statSync(dir);
  } catch {
    // reported below
  }
  if (!st || !st.isDirectory()) throw svc(`[ISS.0086.9199] ${dir} is not a valid directory!`);
  return dir;
}

/** The server's file-name pattern: `*` is any text, `?` one character, `\x` is x, the rest is literal. */
function globMatcher(pattern) {
  const literal = (c) => c.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  let source = '';
  for (let i = 0; i < pattern.length; i++) {
    const c = pattern[i];
    if (c === '*') source += '[\\s\\S]*';
    else if (c === '?') source += '[\\s\\S]';
    else if (c === '\\' && i + 1 < pattern.length) source += literal(pattern[++i]);
    else source += literal(c);
  }
  const re = new RegExp(`^${source}$`);
  return (name) => re.test(name);
}

const byName = (a, b) => {
  const x = a.toLowerCase();
  const y = b.toLowerCase();
  if (x !== y) return x < y ? -1 : 1;
  return a < b ? -1 : a > b ? 1 : 0;
};

/** `mget`: fetches every file NLST lists for the pattern into a local directory. */
async function mget(sess, req) {
  const binary = parseMode(req.transfermode);
  const guard = fileGuard('pub.client.ftp:mget');
  if (req.encoding) sess.info.encoding = javaCharsetName(req.encoding);
  await sess.sendCmd(binary ? 'TYPE I' : 'TYPE A');
  const dir = localDir(guard, req.localdir, 'Write');
  const listed = await sess.transfer(`NLST ${req.filenamepattern}`);
  const names = sess.listing(listed.data);
  let reply = listed.reply;
  for (const name of names) {
    // The server joins the directory and the name as plain text, so a name may climb out of it.
    const shown = req.localdir + path.sep + name;
    const target = path.resolve(dir, '.' + path.sep + name.replace(/^[\\/]+/, ''));
    let fd = null;
    try {
      const got = await sess.transfer(`RETR ${name}`, undefined, async () => {
        try {
          if (!guard.inside(target, dir)) throw fileClient.denied(shown, 'Write');
          guard.allow(target, 'Write');
          fd = fs.openSync(target, 'w');
        } catch (e) {
          throw localFailure(e, shown);
        }
      });
      reply = got.reply;
      const bytes = binary ? got.data : localLineBreaks(got.data);
      if (bytes.length > fileClient.MAX_FILE) {
        throw svc(`java.io.IOException: the file is larger than ${fileClient.MAX_FILE} bytes`);
      }
      try {
        fs.writeSync(fd, bytes);
      } catch (e) {
        throw localFailure(e, shown);
      }
    } finally {
      if (fd !== null) fs.closeSync(fd);
    }
  }
  return replyFields(sess, reply, { filenames: names });
}

/** `mput`: sends every file of a local directory that matches the pattern. */
async function mput(sess, req) {
  const binary = parseMode(req.transfermode);
  const guard = fileGuard('pub.client.ftp:mput');
  await sess.sendCmd(binary ? 'TYPE I' : 'TYPE A');
  const dir = localDir(guard, req.localdir, 'Read');
  const match = globMatcher(req.filenamepattern);
  let entries;
  try {
    entries = fs.readdirSync(dir);
  } catch (e) {
    throw localFailure(e, dir);
  }
  const names = entries.filter(match).sort(byName);
  const verb = String(req.putunique).toLowerCase() === 'true' ? 'STOU' : 'STOR';
  let reply = sess.lastReply;
  for (const name of names) {
    const full = path.join(dir, name);
    let body;
    try {
      guard.allow(full, 'Read');
      if (fs.statSync(full).size > fileClient.MAX_FILE) {
        throw new fileClient.FileError(`java.io.IOException: the file is larger than ${fileClient.MAX_FILE} bytes`);
      }
      body = fs.readFileSync(full);
    } catch (e) {
      throw localFailure(e, full);
    }
    reply = (await sess.transfer(`${verb} ${name}`, binary ? body : asciiAll(body))).reply;
  }
  return replyFields(sess, reply, { filenames: names });
}

/** Worker handler exported for sync-bridge.cjs */
async function handle(req, { sessions }) {
  const op = req.op;

  if (op === 'login') {
    if (!req.serverhost) throw svc("[ISS.0086.9190] Missing Parameter 'serverhost'");
    if (!req.username) throw svc("[ISS.0086.9191] Missing Parameter 'username'");
    const port = parsePort(req.serverport);
    for (const [key, entry] of sessions) {
      const i = entry.domain === 'ftp' && entry.client.info;
      if (i && i.serverhost === req.serverhost && i.serverport === port && i.username === req.username) {
        entry.lastUsed = Date.now();
        return {
          sessionkey: key,
          returncode: String(entry.client.lastReply.code),
          returnmsg: entry.client.lastReply.finalLine,
          logmsg: '',
        };
      }
    }
    const sess = await openSession(req);
    sessions.set(sess.sessionKey, {
      domain: 'ftp',
      client: sess,
      lastUsed: Date.now(),
      close() {
        sess.close();
      },
    });
    return replyFields(sess, sess.lastReply, { sessionkey: sess.sessionKey });
  }

  if (op === 'ftp') return oneshot(req);

  if (op === 'sessioninfo') {
    const list = sessionInfoEntries(sessions);
    return list.length ? { sessioninfo: list } : {};
  }

  if (op === 'logout') {
    if (!req.sessionkey) throw svc('[ISS.0086.9193] FTP session key not specified');
    const entry = sessions.get(req.sessionkey);
    if (!entry || entry.domain !== 'ftp') {
      return { sessionkey: req.sessionkey, returncode: '0', returnmsg: 'Not logged in', logmsg: '' };
    }
    const sess = entry.client;
    sessions.delete(req.sessionkey);
    let reply;
    try {
      reply = await sess.sendCmd('QUIT');
    } catch {
      reply = { code: 221, finalLine: '221 Goodbye.' };
    }
    sess.close();
    return replyFields(sess, reply, { sessionkey: req.sessionkey });
  }

  if (op === 'mget' || op === 'mput') {
    need(req.filenamepattern, 'filenamepattern');
    need(req.localdir, 'localdir');
  }

  const sess = lookup(req, sessions);

  switch (op) {
    case 'quote': {
      const string = req.string;
      if (!string) throw svc("[ISS.0086.9195] Missing Parameter 'string'");
      const reply = await sess.sendCmd(string, { logCmd: false });
      return replyFields(sess, reply, {});
    }
    case 'cd': {
      const dirpath = req.dirpath || '.';
      const reply = await sess.sendCmd(`CWD ${dirpath}`);
      if (reply.code !== 250) throw svc(reply.finalLine);
      return replyFields(sess, reply, { currentDir: dirpath });
    }
    case 'ls':
    case 'dir':
    case 'cdls': {
      const out = {};
      if (op === 'cdls') {
        const dirpath = req.dirpath || '.';
        const cwd = await sess.sendCmd(`CWD ${dirpath}`);
        if (cwd.code === 250) sess.clearLog();
        out.currentDir = dirpath;
      }
      const verb = op === 'dir' ? 'LIST' : 'NLST';
      const { reply, data } = await sess.transfer(req.filenamepattern ? `${verb} ${req.filenamepattern}` : verb);
      out.dirlist = sess.listing(data);
      return replyFields(sess, reply, out);
    }
    case 'get': {
      const remotefile = need(req.remotefile, 'remotefile');
      await setTransferType(sess, req.transfermode);
      const { reply, data } = await sess.transfer(`RETR ${remotefile}`);
      return replyFields(sess, reply, { content: data.toString('base64'), islargefile: 'false' });
    }
    case 'put':
    case 'append': {
      const remotefile = need(req.remotefile, 'remotefile');
      const binary = await setTransferType(sess, req.transfermode);
      const body = bodyBytes(req);
      const verb = op === 'append' ? 'APPE' : String(req.putunique) === 'true' ? 'STOU' : 'STOR';
      const { reply } = await sess.transfer(`${verb} ${remotefile}`, binary ? body : asciiOut(body));
      return replyFields(sess, reply, {});
    }
    case 'delete': {
      const remotefile = need(req.remotefile, 'remotefile');
      const reply = await sess.sendCmd(`DELE ${remotefile}`);
      if (reply.code !== 250) throw svc(reply.finalLine);
      return replyFields(sess, reply, {});
    }
    case 'rename': {
      const oldname = need(req.oldname, 'oldname');
      const newname = need(req.newname, 'newname');
      await sess.sendCmd(`RNFR ${oldname}`);
      const reply = await sess.sendCmd(`RNTO ${newname}`);
      return replyFields(sess, reply, {});
    }
    case 'mdelete': {
      const pattern = need(req.filenamepattern, 'filenamepattern');
      let { reply, data } = await sess.transfer(`NLST ${pattern}`);
      for (const file of sess.listing(data)) reply = await sess.sendCmd(`DELE ${file}`);
      return replyFields(sess, reply, {});
    }
    case 'mget':
      return mget(sess, req);
    case 'mput':
      return mput(sess, req);
    default:
      throw svc(`Unknown FTP operation: ${op}`);
  }
}

/** Synchronous request handler invoked from WASM JS hook. */
function request(requestJson) {
  try {
    return syncBridge.call('ftp', requestJson);
  } catch (err) {
    return JSON.stringify({
      error: {
        class: 'java.io.IOException',
        message: err.message || String(err),
      },
    });
  }
}

function install(force) {
  if (!force && process.env.FSL_FTP_CLIENT === '0') return false;
  syncBridge.registerHandler('ftp', __filename);
  globalThis.__fslFtpRequest = request;
  return true;
}

module.exports = {
  handle,
  install,
  request,
};
