'use strict';
// LDAP v3 client host for the pub.client.ldap:* services.
//
// Runs in the sync-bridge worker (sync-bridge.cjs), which keeps the TCP connections open between
// flow steps. The wire protocol is a small BER codec written here (no dependencies): simple bind,
// search (with the paged-results control), add, modify, delete, modifyDN, compare and unbind.
//
// Error texts copy the ones JNDI produces in Integration Server (see fsl-wasm/docs/supported-subset.md).

const net = require('node:net');
const tls = require('node:tls');

const CONNECT_TIMEOUT_MS = 30000;
const OP_TIMEOUT_MS = 55000;
const PAGED_OID = '1.2.840.113556.1.4.319';

// ----- BER ---------------------------------------------------------------------------------

function encLen(n) {
  if (n < 128) return Buffer.from([n]);
  const bytes = [];
  while (n > 0) {
    bytes.unshift(n & 255);
    n = Math.floor(n / 256);
  }
  return Buffer.from([0x80 | bytes.length, ...bytes]);
}

function tlv(tag, ...parts) {
  const body = Buffer.concat(parts);
  return Buffer.concat([Buffer.from([tag]), encLen(body.length), body]);
}

function berInt(n, tag = 0x02) {
  const bytes = [];
  let v = n;
  for (;;) {
    bytes.unshift(v & 255);
    v >>= 8;
    if ((v === 0 && !(bytes[0] & 0x80)) || (v === -1 && bytes[0] & 0x80)) break;
  }
  return tlv(tag, Buffer.from(bytes));
}

function berStr(s, tag = 0x04) {
  return tlv(tag, Buffer.isBuffer(s) ? s : Buffer.from(String(s), 'utf8'));
}

function berBool(b) {
  return tlv(0x01, Buffer.from([b ? 0xff : 0]));
}

/** Reads the header of the element at `off`; `null` when the buffer holds only part of it. */
function readNode(buf, off) {
  if (off + 2 > buf.length) return null;
  const tag = buf[off];
  let len = buf[off + 1];
  let p = off + 2;
  if (len & 0x80) {
    const n = len & 0x7f;
    if (n > 4 || p + n > buf.length) return n > 4 ? { bad: true } : null;
    len = 0;
    for (let i = 0; i < n; i++) len = len * 256 + buf[p++];
  }
  if (p + len > buf.length) return null;
  return { tag, start: p, end: p + len, next: p + len };
}

function kids(buf, node) {
  const out = [];
  let o = node.start;
  while (o < node.end) {
    const k = readNode(buf, o);
    if (!k || k.bad) break;
    out.push(k);
    o = k.next;
  }
  return out;
}

function nodeInt(buf, node) {
  let v = 0;
  for (let i = node.start; i < node.end; i++) v = v * 256 + buf[i];
  if (node.end > node.start && buf[node.start] & 0x80) v -= 2 ** (8 * (node.end - node.start));
  return v;
}

const nodeBytes = (buf, node) => buf.subarray(node.start, node.end);
const nodeStr = (buf, node) => nodeBytes(buf, node).toString('utf8');

// ----- errors ------------------------------------------------------------------------------

const LDAP_TEXT = {
  1: 'Operations Error',
  2: 'Protocol Error',
  3: 'Timelimit Exceeded',
  4: 'Sizelimit Exceeded',
  7: 'Authentication Method Not Supported',
  8: 'Strong Authentication Required',
  11: 'Administrative Limit Exceeded',
  12: 'Unavailable Critical Extension',
  16: 'No Such Attribute',
  17: 'Undefined Attribute Type',
  18: 'Inappropriate Matching',
  19: 'Constraint Violation',
  20: 'Attribute Or Value Exists',
  21: 'Invalid Attribute Syntax',
  32: 'No Such Object',
  34: 'Invalid DN Syntax',
  48: 'Inappropriate Authentication',
  49: 'Invalid Credentials',
  50: 'Insufficient Access Rights',
  51: 'Busy',
  52: 'Server Unavailable',
  53: 'Server Unwilling To Perform',
  64: 'Naming Violation',
  65: 'Object Class Violation',
  66: 'Not Allowed on Non-leaf',
  67: 'Not Allowed on RDN',
  68: 'Entry Already Exists',
  69: 'Object Class Modifications Prohibited',
  80: 'Other',
};

function jndiClass(code) {
  switch (code) {
    case 3: return 'javax.naming.TimeLimitExceededException';
    case 4: return 'javax.naming.SizeLimitExceededException';
    case 11: return 'javax.naming.LimitExceededException';
    case 7: case 8: case 13: case 48: return 'javax.naming.AuthenticationNotSupportedException';
    case 14: case 49: return 'javax.naming.AuthenticationException';
    case 12: case 53: return 'javax.naming.OperationNotSupportedException';
    case 16: return 'javax.naming.directory.NoSuchAttributeException';
    case 17: return 'javax.naming.directory.InvalidAttributeIdentifierException';
    case 18: return 'javax.naming.directory.InvalidSearchFilterException';
    case 19: case 21: return 'javax.naming.directory.InvalidAttributeValueException';
    case 20: return 'javax.naming.directory.AttributeInUseException';
    case 32: return 'javax.naming.NameNotFoundException';
    case 34: case 64: return 'javax.naming.InvalidNameException';
    case 50: return 'javax.naming.NoPermissionException';
    case 51: case 52: return 'javax.naming.ServiceUnavailableException';
    case 65: case 67: case 69: return 'javax.naming.directory.SchemaViolationException';
    case 66: return 'javax.naming.ContextNotEmptyException';
    case 68: return 'javax.naming.NameAlreadyBoundException';
    default: return 'javax.naming.NamingException';
  }
}

function jerr(cls, message) {
  const e = new Error(`${cls}: ${message}`);
  e.className = cls;
  return e;
}

/** The exception JNDI throws for a non-success LDAP result code. */
function ldapError(code, diag, remaining) {
  const text = diag && diag.length ? diag : LDAP_TEXT[code] || 'Other';
  let msg = `[LDAP: error code ${code} - ${text}]`;
  if ((code === 34 || code === 64) && remaining) msg = `${remaining}: ${msg}`;
  if (remaining != null) msg += `; remaining name '${remaining}'`;
  return jerr(jndiClass(code), msg);
}

const closedError = () => jerr('javax.naming.CommunicationException', 'LDAP connection has been closed');

// ----- distinguished names -----------------------------------------------------------------

/** Splits a DN into its RDNs on unescaped, unquoted `,` and `;`. */
function splitRdns(dn) {
  const out = [];
  let cur = '';
  let quoted = false;
  for (let i = 0; i < dn.length; i++) {
    const c = dn[i];
    if (c === '\\' && i + 1 < dn.length) {
      cur += c + dn[++i];
    } else if (c === '"') {
      quoted = !quoted;
      cur += c;
    } else if ((c === ',' || c === ';') && !quoted) {
      out.push(cur);
      cur = '';
    } else {
      cur += c;
    }
  }
  out.push(cur);
  return out;
}

/** The RDNs of `dn`; throws like `LdapName` (`Invalid name: ...`) when one is not `type=value`. */
function parseDn(dn, remaining) {
  if (dn.trim() === '') return [];
  const rdns = splitRdns(dn);
  for (const r of rdns) {
    const eq = r.indexOf('=');
    if (eq <= 0 || r.slice(0, eq).trim() === '') {
      throw jerr('javax.naming.InvalidNameException', `Invalid name: ${dn}; remaining name '${remaining}'`);
    }
  }
  return rdns;
}

const normRdn = (r) =>
  r
    .split('+')
    .map((p) => {
      const eq = p.indexOf('=');
      return p.slice(0, eq).trim().toLowerCase() + '=' + p.slice(eq + 1).trim().toLowerCase();
    })
    .join('+');

const sameRdns = (a, b) => a.length === b.length && a.every((r, i) => normRdn(r) === normRdn(b[i]));

/** `dn` with the base of the connection URL appended. */
function fullDn(conn, dn) {
  if (dn.trim() === '') return conn.base;
  return conn.base ? `${dn},${conn.base}` : dn;
}

/** Name of an entry relative to the entry that was searched. */
function relativeName(entryDn, searchBase) {
  let e;
  try {
    e = entryDn.trim() === '' ? [] : splitRdns(entryDn);
  } catch {
    return entryDn;
  }
  const b = searchBase.trim() === '' ? [] : splitRdns(searchBase);
  if (e.length >= b.length && sameRdns(e.slice(e.length - b.length), b)) {
    return e.slice(0, e.length - b.length).join(',');
  }
  return entryDn;
}

// ----- search filters (parsed like JNDI) ---------------------------------------------------

function filterError(msg, dn) {
  return jerr('javax.naming.directory.InvalidSearchFilterException', `${msg}; remaining name '${dn}'`);
}

function unescapeValue(v) {
  const out = [];
  for (let i = 0; i < v.length; ) {
    if (v[i] === '\\' && /^[0-9a-fA-F]{2}$/.test(v.substr(i + 1, 2))) {
      out.push(Buffer.from([parseInt(v.substr(i + 1, 2), 16)]));
      i += 3;
    } else {
      const ch = String.fromCodePoint(v.codePointAt(i));
      out.push(Buffer.from(ch, 'utf8'));
      i += ch.length;
    }
  }
  return Buffer.concat(out);
}

function filterItem(text, dn) {
  const eq = text.indexOf('=');
  if (eq < 0) throw filterError("Missing 'equals'", dn);
  const op = eq > 0 ? text[eq - 1] : '';
  let attr = text.slice(0, eq);
  const value = text.slice(eq + 1);
  if (op === '>' || op === '<' || op === '~') {
    attr = attr.slice(0, -1).trim();
    if (!attr) throw filterError('Invalid attribute description', dn);
    return tlv(op === '>' ? 0xa5 : op === '<' ? 0xa6 : 0xa8, berStr(attr), berStr(unescapeValue(value)));
  }
  if (op === ':') {
    const parts = attr.slice(0, -1).split(':');
    const type = parts[0].trim();
    let dnAttrs = false;
    let rule = '';
    for (const p of parts.slice(1)) {
      if (p.toLowerCase() === 'dn') dnAttrs = true;
      else rule = p.trim();
    }
    const body = [];
    if (rule) body.push(berStr(rule, 0x81));
    if (type) body.push(berStr(type, 0x82));
    body.push(berStr(unescapeValue(value), 0x83));
    if (dnAttrs) body.push(tlv(0x84, Buffer.from([0xff])));
    return tlv(0xa9, ...body);
  }
  attr = attr.trim();
  if (!attr) throw filterError('Invalid attribute description', dn);
  if (value === '*') return berStr(attr, 0x87);
  if (value.includes('*')) {
    const parts = value.split('*');
    const subs = [];
    if (parts[0] !== '') subs.push(berStr(unescapeValue(parts[0]), 0x80));
    for (const m of parts.slice(1, -1)) if (m !== '') subs.push(berStr(unescapeValue(m), 0x81));
    if (parts[parts.length - 1] !== '') subs.push(berStr(unescapeValue(parts[parts.length - 1]), 0x82));
    return tlv(0xa4, berStr(attr), tlv(0x30, ...subs));
  }
  return tlv(0xa3, berStr(attr), berStr(unescapeValue(value)));
}

/** Parses `(...)` at `i`; returns `[encoded, indexAfter]`. */
function filterExpr(f, i, dn) {
  const ws = () => {
    while (i < f.length && /\s/.test(f[i])) i++;
  };
  i++; // (
  ws();
  const c = f[i];
  if (c === '&' || c === '|' || c === '!') {
    i++;
    const subs = [];
    for (;;) {
      ws();
      if (f[i] !== '(') break;
      const [b, ni] = filterExpr(f, i, dn);
      subs.push(b);
      i = ni;
    }
    if (f[i] !== ')') throw filterError('Unbalanced parenthesis', dn);
    if (c === '!' && subs.length !== 1) throw filterError('Unbalanced parenthesis', dn);
    return [tlv(c === '&' ? 0xa0 : c === '|' ? 0xa1 : 0xa2, ...subs), i + 1];
  }
  let j = i;
  while (j < f.length && f[j] !== ')') j++;
  if (j >= f.length) throw filterError('Unbalanced parenthesis', dn);
  return [filterItem(f.slice(i, j), dn), j + 1];
}

function parseFilter(text, dn) {
  const f = text.trim();
  if (f === '') throw filterError('Empty filter', dn);
  if (f[0] !== '(') return filterItem(f, dn);
  const [b, i] = filterExpr(f, 0, dn);
  if (f.slice(i).trim() !== '') throw filterError('Unbalanced parenthesis', dn);
  return b;
}

// ----- connection --------------------------------------------------------------------------

const BINARY_ATTRS = new Set(
  (
    'photo personalSignature audio jpegPhoto javaSerializedData thumbnailPhoto thumbnailLogo userPassword ' +
    'userCertificate cACertificate authorityRevocationList certificateRevocationList crossCertificatePair ' +
    'x500UniqueIdentifier'
  )
    .toLowerCase()
    .split(' '),
);

const isBinaryAttr = (name) => BINARY_ATTRS.has(name.toLowerCase()) || /;binary$/i.test(name);

function parseUrl(url) {
  const m = /^(ldaps?):\/\/([^/:?]*|\[[^\]]*\])(?::(\d+))?(?:\/([^?]*))?(?:\?.*)?$/i.exec(url);
  if (!m) {
    throw jerr(
      'javax.naming.NamingException',
      `Cannot parse url: ${url} [Root exception is java.net.MalformedURLException: Not an LDAP URL: ${url}]`,
    );
  }
  const secure = m[1].toLowerCase() === 'ldaps';
  let host = m[2] || 'localhost';
  if (host.startsWith('[')) host = host.slice(1, -1);
  let base = '';
  try {
    base = m[4] ? decodeURIComponent(m[4]) : '';
  } catch {
    base = m[4] || '';
  }
  return { secure, host, port: m[3] ? Number(m[3]) : secure ? 636 : 389, base };
}

class LdapConn {
  constructor(url) {
    Object.assign(this, parseUrl(url));
    this.url = url;
    this.sock = null;
    this.buf = Buffer.alloc(0);
    this.nextId = 1;
    this.waiters = new Map();
    this.closed = false;
  }

  connect(timeoutMs) {
    const where = `${this.host}:${this.port}`;
    const fail = (reason) => jerr('javax.naming.CommunicationException', `${where} [Root exception is ${reason}]`);
    return new Promise((resolve, reject) => {
      const opts = { host: this.host, port: this.port };
      const sock = this.secure ? tls.connect({ ...opts, servername: this.host }) : net.connect(opts);
      const timer = setTimeout(() => {
        sock.destroy();
        reject(fail('java.net.SocketTimeoutException: connect timed out'));
      }, timeoutMs);
      sock.once('error', (err) => {
        clearTimeout(timer);
        sock.destroy();
        if (err.code === 'ECONNREFUSED') reject(fail('java.net.ConnectException: Connection refused: getsockopt'));
        else if (err.code === 'ENOTFOUND' || err.code === 'EAI_AGAIN') reject(fail(`java.net.UnknownHostException: ${this.host}`));
        else if (this.secure && /cert|SSL|TLS|self.signed/i.test(err.message)) reject(fail(`javax.net.ssl.SSLHandshakeException: ${err.message}`));
        else reject(fail(`java.io.IOException: ${err.message}`));
      });
      sock.once(this.secure ? 'secureConnect' : 'connect', () => {
        clearTimeout(timer);
        sock.removeAllListeners('error');
        sock.on('error', () => {});
        this.sock = sock;
        sock.on('data', (d) => this.onData(d));
        sock.on('close', () => this.onClose());
        resolve();
      });
    });
  }

  onData(d) {
    this.buf = Buffer.concat([this.buf, d]);
    for (;;) {
      const n = readNode(this.buf, 0);
      if (!n) return;
      if (n.bad) return this.destroy();
      const msg = this.buf.subarray(0, n.next);
      this.buf = this.buf.subarray(n.next);
      const parts = kids(msg, n);
      if (parts.length < 2) continue;
      const w = this.waiters.get(nodeInt(msg, parts[0]));
      if (!w) continue;
      const entry = { buf: msg, op: parts[1], controls: parts[2] };
      w.messages.push(entry);
      if (w.done.has(parts[1].tag)) {
        this.waiters.delete(nodeInt(msg, parts[0]));
        clearTimeout(w.timer);
        w.resolve(w.messages);
      }
    }
  }

  onClose() {
    this.closed = true;
    for (const w of this.waiters.values()) {
      clearTimeout(w.timer);
      w.reject(closedError());
    }
    this.waiters.clear();
  }

  destroy() {
    this.closed = true;
    if (this.sock) this.sock.destroy();
  }

  close() {
    if (!this.closed && this.sock) {
      try {
        this.sock.write(tlv(0x30, berInt(this.nextId++), tlv(0x42)));
      } catch {
        // already gone
      }
    }
    this.destroy();
  }

  /** Sends one request and gathers the messages up to one tagged in `doneTags`. */
  exchange(protocolOp, doneTags, controls) {
    if (this.closed) return Promise.reject(closedError());
    const id = this.nextId++;
    const parts = [berInt(id), protocolOp];
    if (controls) parts.push(tlv(0xa0, ...controls));
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.waiters.delete(id);
        reject(jerr('javax.naming.CommunicationException', 'LDAP response read timed out'));
      }, OP_TIMEOUT_MS);
      this.waiters.set(id, { messages: [], done: new Set(doneTags), resolve, reject, timer });
      this.sock.write(tlv(0x30, ...parts));
    });
  }

  /** `[resultCode, diagnosticMessage]` of the LDAPResult in a response. */
  static result(m) {
    const k = kids(m.buf, m.op);
    return [nodeInt(m.buf, k[0]), k.length > 2 ? nodeStr(m.buf, k[2]) : ''];
  }

  async simple(doneTag, protocolOp, remaining, okCodes = [0]) {
    const [m] = await this.exchange(protocolOp, [doneTag]);
    const [code, diag] = LdapConn.result(m);
    if (!okCodes.includes(code)) throw ldapError(code, diag, remaining);
    return code;
  }

  async bind(principal, credentials) {
    if (!principal) return; // anonymous: JNDI sends no bind
    const op = tlv(0x60, berInt(3), berStr(principal), berStr(credentials || '', 0x80));
    const [m] = await this.exchange(op, [0x61]);
    const [code, diag] = LdapConn.result(m);
    if (code !== 0) throw ldapError(code, diag, null);
  }
}

// ----- operations --------------------------------------------------------------------------

const attrList = (items) =>
  items.map((a) => tlv(0x30, berStr(a.name), tlv(0x31, ...(a.values || []).map((v) => berStr(String(v))))));

async function opSearch(conn, r) {
  const dn = r.dn || '';
  parseDn(dn, dn);
  const filter = parseFilter(r.filter, dn);
  const base = fullDn(conn, dn);
  const scope = r.scope === 'object' ? 0 : r.scope === 'onelevel' ? 1 : 2;
  const timeSec = r.timeLimit > 0 ? Math.ceil(r.timeLimit / 1000) : 0;
  const attrs = Array.isArray(r.returnAttributes) ? r.returnAttributes.map((a) => berStr(String(a))) : [];
  const op = tlv(
    0x63,
    berStr(base),
    berInt(scope, 0x0a),
    berInt(3, 0x0a),
    berInt(r.countLimit > 0 ? r.countLimit : 0),
    berInt(timeSec),
    berBool(false),
    filter,
    tlv(0x30, ...attrs),
  );
  const paged = r.pageSize > 0;
  const controls = paged
    ? [
        tlv(
          0x30,
          berStr(PAGED_OID),
          berStr(tlv(0x30, berInt(r.pageSize), berStr(r.cookie ? Buffer.from(r.cookie, 'base64') : Buffer.alloc(0)))),
        ),
      ]
    : null;
  const msgs = await conn.exchange(op, [0x65], controls);
  const results = {};
  let count = 0;
  for (const m of msgs) {
    if (m.op.tag !== 0x64) continue;
    const k = kids(m.buf, m.op);
    const entry = {};
    for (const a of kids(m.buf, k[1])) {
      const [type, vals] = kids(m.buf, a);
      const list = kids(m.buf, vals);
      if (!list.length) {
        entry[nodeStr(m.buf, type)] = '';
        continue;
      }
      const last = nodeBytes(m.buf, list[list.length - 1]);
      const name = nodeStr(m.buf, type);
      entry[name] = isBinaryAttr(name) ? { b64: last.toString('base64') } : last.toString('utf8');
    }
    results[relativeName(nodeStr(m.buf, k[0]), base)] = entry;
    count++;
  }
  const done = msgs[msgs.length - 1];
  const [code, diag] = LdapConn.result(done);
  const out = { results };
  if (code === 3 || code === 4) {
    const what = code === 4 ? 'result' : 'time';
    out.message = `Search partially failed!  Server side ${what} limit exceeded - only ${count} entries returned`;
  } else if (code !== 0) {
    throw ldapError(code, diag, dn);
  }
  if (paged) {
    out.paged = true;
    out.cookie = null;
    if (done.controls) {
      for (const c of kids(done.buf, done.controls)) {
        const [oid, ...rest] = kids(done.buf, c);
        if (nodeStr(done.buf, oid) !== PAGED_OID) continue;
        const value = rest.find((x) => x.tag === 0x04);
        if (!value) continue;
        const inner = readNode(done.buf, value.start);
        const ck = inner && kids(done.buf, inner)[1];
        if (ck && ck.end > ck.start) out.cookie = nodeBytes(done.buf, ck).toString('base64');
      }
    }
  }
  return out;
}

async function opAdd(conn, r) {
  const dn = r.dn;
  parseDn(dn, dn);
  const attrs = r.attrs || [];
  for (const a of attrs) {
    if (!a.values || !a.values.length) {
      throw jerr('javax.naming.directory.InvalidAttributeValueException', `'${a.name}' has no values.; remaining name '${dn}'`);
    }
  }
  await conn.simple(0x69, tlv(0x68, berStr(fullDn(conn, dn)), tlv(0x30, ...attrList(attrs))), dn);
  return {};
}

const MOD_CODES = { add: 0, remove: 1, replace: 2 };

async function opModify(conn, r) {
  const dn = r.dn;
  parseDn(dn, dn);
  const changes = [];
  for (const a of r.attrs || []) {
    if (a.mod !== 'remove' && (!a.values || !a.values.length)) {
      if (a.mod === 'add') {
        throw jerr('javax.naming.directory.InvalidAttributeValueException', `'${a.name}' has no values.; remaining name '${dn}'`);
      }
    }
    changes.push(
      tlv(
        0x30,
        berInt(MOD_CODES[a.mod], 0x0a),
        tlv(0x30, berStr(a.name), tlv(0x31, ...(a.values || []).map((v) => berStr(String(v))))),
      ),
    );
  }
  await conn.simple(0x67, tlv(0x66, berStr(fullDn(conn, dn)), tlv(0x30, ...changes)), dn);
  return {};
}

async function opDelete(conn, r) {
  parseDn(r.dn, r.dn);
  await conn.simple(0x6b, berStr(fullDn(conn, r.dn), 0x4a), r.dn, [0, 32]);
  return {};
}

async function opRename(conn, r) {
  const oldRdns = parseDn(r.dn, r.dn);
  const newRdns = parseDn(r.newDn, r.dn);
  const parts = [berStr(fullDn(conn, r.dn)), berStr(newRdns[0]), berBool(true)];
  const oldParent = oldRdns.slice(1);
  const newParent = newRdns.slice(1);
  if (!sameRdns(oldParent, newParent)) parts.push(berStr(fullDn(conn, newParent.join(',')), 0x80));
  await conn.simple(0x6d, tlv(0x6c, ...parts), r.dn);
  return {};
}

async function opCompare(conn, r) {
  parseDn(r.dn, r.dn);
  const op = tlv(0x6e, berStr(fullDn(conn, r.dn)), tlv(0x30, berStr(r.attrName), berStr(String(r.attrValue))));
  const code = await conn.simple(0x6f, op, r.dn, [5, 6]);
  return { result: code === 6 ? 'true' : 'false' };
}

const OPS = {
  search: opSearch,
  add: opAdd,
  modify: opModify,
  delete: opDelete,
  rename: opRename,
  compare: opCompare,
};

// ----- sync-bridge handler -----------------------------------------------------------------

let nextHandle = 1;

async function handle(req, { sessions }) {
  if (req.op === 'connect') {
    const conn = new LdapConn(req.url);
    const t = Number(req.timeout);
    await conn.connect(Number.isFinite(t) && t > 0 ? t : CONNECT_TIMEOUT_MS);
    try {
      await conn.bind(req.principal, req.credentials);
    } catch (e) {
      conn.destroy();
      throw e;
    }
    const id = nextHandle++;
    sessions.set(`ldap:${id}`, { domain: 'ldap', client: conn, lastUsed: Date.now(), close: () => conn.close() });
    return { handle: id };
  }

  const key = `ldap:${req.handle}`;
  const session = sessions.get(key);
  if (req.op === 'close') {
    if (session) {
      session.close();
      sessions.delete(key);
    }
    return {};
  }
  if (!session || session.client.closed) {
    sessions.delete(key);
    throw closedError();
  }
  session.lastUsed = Date.now();
  const fn = OPS[req.op];
  if (!fn) throw new Error(`Unknown LDAP operation: ${req.op}`);
  return fn(session.client, req);
}

/** Synchronous entry point called from the WASM host hook. */
function request(requestJson) {
  try {
    return require('./sync-bridge.cjs').call('ldap', requestJson);
  } catch (err) {
    return JSON.stringify({ error: { class: 'java.io.IOException', message: err.message || String(err) } });
  }
}

function install(force) {
  if (!force && process.env.FSL_LDAP_CLIENT === '0') return false;
  require('./sync-bridge.cjs').registerHandler('ldap', __filename);
  globalThis.__fslLdapRequest = request;
  return true;
}

module.exports = { handle, install, request, parseFilter, parseDn };
