// pub.client:smtp through the real host (smtp-client.cjs). Run from the repo root after
// fsl-wasm/build.ps1: node tests/smtp-client-test.cjs
// A fake SMTP server runs in a child process, because the host blocks this process while it waits.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { run } = require('../fsl-wasm/pkg/node/fsl_wasm.js');
const { install, request } = require('../smtp-client.cjs');

const PORT = 3997;
const CLOSED_PORT = 3996;
const FLOW = fs.readFileSync(path.join(__dirname, '../output/testSmtp/flow.flow'), 'utf8');
const WRAP = 'Unable to send email. Verify the SMTP host, port, TLS settings, and authentication credentials. Original error: ';

function call(input) {
  return JSON.parse(run(FLOW, JSON.stringify({ mailhost: '127.0.0.1', mailhostPort: String(PORT), ...input }))).output;
}

// The sessions the fake server reports, in order.
const sessions = [];
const waiting = [];
function next() {
  if (sessions.length) return Promise.resolve(sessions.shift());
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('the fake server reported no session')), 5000);
    waiting.push((s) => {
      clearTimeout(timer);
      resolve(s);
    });
  });
}

const base = { to: 'a@example.org', from: 'b@example.org', subject: 'S', body: 'x' };

const checks = [
  ['a plain message reaches the server with its envelope', async () => {
    const o = call({ ...base, cc: 'd@example.org', bcc: 'e@example.org' });
    assert.equal(o.status, 'Mail was sent successfully.');
    const s = await next();
    assert.match(s.helo, /^\d+\.\d+\.\d+\.\d+$/);
    assert.equal(s.from, 'b@example.org');
    assert.deepEqual(s.accepted, ['a@example.org', 'd@example.org', 'e@example.org']);
    assert.deepEqual(s.commands, ['EHLO', 'MAIL', 'RCPT', 'RCPT', 'RCPT', 'DATA', 'QUIT']);
    const lines = s.data.split('\r\n');
    assert.match(lines[0], /^Date: \w{3}, \d{1,2} \w{3} \d{4} \d\d:\d\d:\d\d \+0000 \(GMT\)$/);
    assert.equal(lines[1], 'From: b@example.org');
    assert.equal(lines[2], 'To: a@example.org');
    assert.equal(lines[3], 'Cc: d@example.org');
    assert.match(lines[4], /^Message-ID: <-?\d+\.\d+\.\d+@\[[\d.]+\]>$/);
    assert.deepEqual(lines.slice(5), ['Subject: S', 'MIME-Version: 1.0', 'Content-Type: text/plain; charset=utf-8', 'Content-Transfer-Encoding: 7bit', 'X-Mailer: sendmsg', '', 'x', '']);
    assert.ok(!s.data.includes('Bcc'), 'no Bcc header');
  }],
  ['lines that start with a dot are stuffed and survive', async () => {
    assert.equal(call({ ...base, body: 'a\n.\n.b\nz' }).status, 'Mail was sent successfully.');
    const s = await next();
    assert.ok(s.data.endsWith('\r\n\r\na\r\n.\r\n.b\r\nz\r\n'), JSON.stringify(s.data));
  }],
  ['a non-ASCII message is base64 and an encoded subject', async () => {
    assert.equal(call({ ...base, subject: 'caf\u00e9', body: 'caf\u00e9 \u20ac' }).status, 'Mail was sent successfully.');
    const s = await next();
    assert.ok(s.data.includes('\r\nSubject: =?utf-8?Q?caf=C3=A9?=\r\n'));
    assert.ok(s.data.endsWith('Content-Transfer-Encoding: base64\r\nX-Mailer: sendmsg\r\n\r\nY2Fmw6kg4oKs\r\n'));
  }],
  ['an empty body is a message with a blank line only', async () => {
    assert.equal(call({ ...base, body: '' }).status, 'Mail was sent successfully.');
    const s = await next();
    assert.ok(s.data.endsWith('X-Mailer: sendmsg\r\n\r\n'), JSON.stringify(s.data));
  }],
  ['a refused recipient is Invalid Addresses and nothing is sent', async () => {
    const o = call({ ...base, to: 'a@example.org, reject@example.org' });
    assert.equal(o.status, undefined);
    assert.equal(o.error, WRAP + 'Invalid Addresses');
    const s = await next();
    assert.deepEqual(s.refused, ['reject@example.org']);
    assert.equal(s.data, null);
    assert.deepEqual(s.commands.slice(-2), ['RSET', 'QUIT']);
  }],
  ['a refused sender gives the servers reply', async () => {
    const o = call({ ...base, from: 'badfrom@example.org' });
    assert.equal(o.error, WRAP + '553 5.1.3 The address is not a valid RFC 5321 address\n');
    const s = await next();
    assert.equal(s.data, null);
    assert.deepEqual(s.accepted, []);
  }],
  ['a closed port is Connection refused', () => {
    assert.equal(call({ ...base, mailhostPort: String(CLOSED_PORT) }).error, WRAP + 'Connection refused: connect');
  }],
  ['an unknown host is Could not connect', () => {
    assert.equal(call({ ...base, mailhost: 'no-such-host.invalid' }).error, WRAP + `Couldn't connect to host, port: no-such-host.invalid, ${PORT}; timeout -1`);
  }],
  ['input errors never reach the server', async () => {
    assert.equal(call({ ...base, to: '' }).error, WRAP + '[ISC.0068.9111] Invalid Message Recipient: null');
    assert.equal(call({ ...base, mailhostPort: 'abc' }).error, WRAP + 'For input string: "abc"');
    assert.equal(call({ ...base, from: 'not an address' }).error, WRAP + 'Local address contains control or whitespace');
    assert.equal(call({ ...base, charset: 'nope' }).error, WRAP + 'IOException while sending message');
    assert.deepEqual(sessions, []);
  }],
  ['the local request gives a user and an IPv4 address', () => {
    const l = JSON.parse(request('{"op":"local"}'));
    assert.ok(l.user.length > 0);
    assert.match(l.ip, /^\d+\.\d+\.\d+\.\d+$/);
  }],
];

async function main() {
  // Without the host the service fails and the flow reports it.
  assert.equal(globalThis.__fslSmtpRequest, undefined);
  process.env.FSL_SMTP_CLIENT = '0';
  assert.equal(install(), false, 'install() returns false when FSL_SMTP_CLIENT=0');
  assert.equal(globalThis.__fslSmtpRequest, undefined);
  assert.match(call(base).error, /^pub\.client:smtp is not available/);
  delete process.env.FSL_SMTP_CLIENT;
  assert.equal(install(), true, 'install() is enabled by default');

  const server = spawn(process.execPath, [path.join(__dirname, 'smtp-fake-server.cjs'), String(PORT)], { stdio: ['ignore', 'pipe', 'inherit'] });
  try {
    let pending = '';
    let ready;
    const started = new Promise((resolve, reject) => {
      ready = resolve;
      server.once('error', reject);
      server.once('exit', () => reject(new Error('the fake server stopped')));
    });
    server.stdout.setEncoding('utf8');
    server.stdout.on('data', (chunk) => {
      pending += chunk;
      let at;
      while ((at = pending.indexOf('\n')) >= 0) {
        const line = pending.slice(0, at).trim();
        pending = pending.slice(at + 1);
        if (line === 'ready') ready();
        else if (line) {
          const s = JSON.parse(line);
          if (waiting.length) waiting.shift()(s);
          else sessions.push(s);
        }
      }
    });
    await started;
    let failed = 0;
    for (const [name, fn] of checks) {
      try {
        await fn();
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
