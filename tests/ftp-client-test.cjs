'use strict';
// Integration tests for the FTP client host and the WASM runtime.
// The client blocks its own thread while it talks to the server, so the server (tests/ftp-fake-server.cjs,
// an in-memory vsftpd look-alike) runs as a child process. Nothing else has to be installed.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { run } = require('../fsl-wasm/pkg/node/fsl_wasm.js');
const { install, request } = require('../ftp-client.cjs');

console.log('Testing FTP client services...');

const FTP_USER = 'ftpuser';
const FTP_PASS = 'ftppass';
const eventsFile = path.join(os.tmpdir(), `fsl-ftp-events-${process.pid}.jsonl`);

function startServer() {
  fs.writeFileSync(eventsFile, '');
  const child = spawn(process.execPath, [path.join(__dirname, 'ftp-fake-server.cjs'), '0'], {
    env: { ...process.env, FTP_FAKE_EVENTS: eventsFile },
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  return new Promise((resolve, reject) => {
    child.once('error', reject);
    child.stdout.on('data', (d) => {
      const m = /127\.0\.0\.1:(\d+)/.exec(String(d));
      if (m) resolve({ child, port: m[1] });
    });
  });
}

function events() {
  return fs
    .readFileSync(eventsFile, 'utf8')
    .split('\n')
    .filter(Boolean)
    .map((l) => JSON.parse(l));
}

function call(req) {
  return JSON.parse(request(JSON.stringify(req)));
}

function suite(port, mode) {
  const conn = { serverhost: '127.0.0.1', serverport: port, username: FTP_USER, password: FTP_PASS };
  const withMode = mode === 'active' ? {} : { transfertype: mode };

  // 1. The testFtp flow end to end.
  const flowSource = fs.readFileSync(path.join(__dirname, '../output/testFtp/flow.flow'), 'utf8');
  const res = JSON.parse(run(flowSource, JSON.stringify({ ...conn, ...withMode })));
  assert.ok(res.output, `flow produced output (${mode})`);
  assert.equal(res.output.loginCode, '200', 'login returncode 200');
  assert.equal(res.output.putCode, '226', 'put returncode 226');
  assert.equal(res.output.getContent, 'Flowscript FTP test content', 'get content matches');
  assert.ok(Array.isArray(res.output.lsList), 'ls returned dirlist');
  assert.equal(res.output.renameCode, '250', 'rename returncode 250');
  assert.equal(res.output.deleteCode, '250', 'delete returncode 250');
  assert.equal(res.output.logoutCode, '221', 'logout returncode 221');
  console.log(`ok - testFtp flow end-to-end (${mode})`);

  // 2. Direct session calls.
  const login = call({ op: 'login', ...conn, ...withMode });
  assert.equal(login.returncode, '200');
  assert.equal(login.returnmsg, '200 Switching to ASCII mode.');
  const sessionkey = login.sessionkey;

  assert.equal(call({ op: 'quote', sessionkey, string: 'PWD' }).returncode, '257');
  assert.equal(call({ op: 'cd', sessionkey, dirpath: '/' }).returncode, '250');
  console.log(`ok - ftp quote and cd (${mode})`);

  assert.equal(call({ op: 'put', sessionkey, remotefile: 'app_test.txt', content: 'line 1' }).returncode, '226');
  assert.equal(call({ op: 'append', sessionkey, remotefile: 'app_test.txt', content: '\nline 2' }).returncode, '226');
  const got = call({ op: 'get', sessionkey, remotefile: 'app_test.txt' });
  assert.equal(Buffer.from(got.content, 'base64').toString('utf8'), 'line 1\nline 2');
  assert.equal(call({ op: 'put', sessionkey, remotefile: 'app_test2.txt', content: 'file 2' }).returncode, '226');
  assert.equal(call({ op: 'mdelete', sessionkey, filenamepattern: 'app_test*.txt' }).returncode, '250');
  console.log(`ok - ftp put, append, get, mdelete (${mode})`);

  const info = call({ op: 'sessioninfo', name: sessionkey });
  assert.equal(info.sessioninfo[0].serverhost, '127.0.0.1');
  assert.equal(info.sessioninfo[0].transfertype, mode === 'passive' ? 'passive' : 'active');
  console.log(`ok - ftp sessioninfo (${mode})`);

  // A second login with the same host, port and user reuses the session and does not log again.
  const again = call({ op: 'login', ...conn, ...withMode });
  assert.equal(again.sessionkey, sessionkey);
  assert.equal(again.logmsg, '');

  assert.equal(call({ op: 'logout', sessionkey }).returncode, '221');
  const gone = call({ op: 'logout', sessionkey });
  assert.equal(gone.returnmsg, 'Not logged in');
  console.log(`ok - ftp logout (${mode})`);
}

async function main() {
  install(true);
  const { child, port } = await startServer();
  try {
    suite(port, 'active');
    suite(port, 'passive');

    const conn = { serverhost: '127.0.0.1', serverport: port, username: FTP_USER, password: FTP_PASS };
    const { sessionkey } = call({ op: 'login', ...conn });

    // ASCII transfers turn a bare LF (from the third byte on) into CRLF; binary sends the bytes unchanged.
    const before = events().length;
    call({ op: 'put', sessionkey, remotefile: 'a.txt', content: 'ab\ncd\n' });
    call({ op: 'put', sessionkey, remotefile: 'b.txt', content: 'ab\ncd\n', transfermode: 'binary' });
    const sent = events().slice(before).filter((e) => e.transfer);
    assert.equal(sent[0].type, 'A');
    assert.equal(sent[0].bytes, 'ab\r\ncd\r\n');
    assert.equal(sent[1].type, 'I');
    assert.equal(sent[1].bytes, 'ab\ncd\n');
    console.log('ok - ascii and binary put');

    // putunique sends STOU.
    call({ op: 'put', sessionkey, remotefile: 'u.txt', content: 'x', putunique: 'true' });
    assert.ok(events().some((e) => e.command === 'STOU u.txt'));
    console.log('ok - putunique');

    // Server failures carry the bare reply line; the session survives them.
    assert.throws(() => run(`service s () { INVOKE pub.client.ftp:get { input { set sessionkey = "${sessionkey}"; set remotefile = "missing.txt"; } } }`, '{}'), /550/);
    assert.equal(call({ op: 'quote', sessionkey, string: 'NOOP' }).returncode, '200');
    console.log('ok - failed transfer leaves the session usable');

    // Session checks come before parameter checks.
    assert.match(call({ op: 'ls', sessionkey: 'nope' }).error.message, /\[ISS\.0086\.9194\] Not logged in!/);
    assert.match(call({ op: 'ls' }).error.message, /\[ISS\.0086\.9193\]/);
    assert.match(call({ op: 'get', sessionkey }).error.message, /\[ISS\.0086\.9196\] Missing Parameter: remotefile/);
    call({ op: 'logout', sessionkey });
    console.log('ok - session and parameter errors');

    // One-shot pub.client:ftp: login, CWD, one command, QUIT.
    const put = call({ op: 'ftp', ...conn, command: 'put', remotefile: 'oneshot_fsl.txt', content: 'one shot test' });
    assert.equal(put.returncode, '221');
    const get = call({ op: 'ftp', ...conn, command: 'get', remotefile: 'oneshot_fsl.txt' });
    assert.equal(Buffer.from(get.content, 'base64').toString('utf8'), 'one shot test');
    const ls = call({ op: 'ftp', ...conn, command: 'ls' });
    assert.ok(ls.dirlist.includes('oneshot_fsl.txt'));
    const bad = call({ op: 'ftp', ...conn, command: 'ls', dirpath: 'no/such/dir' });
    assert.match(bad.error.message, /550 Failed to change directory/);
    console.log('ok - pub.client:ftp one-shot');

    // Login failures are ftpCException.
    const wrong = call({ op: 'login', ...conn, password: 'bad' }); // HashiCorpIgnore
    assert.equal(wrong.error.class, 'com.wm.net.ftpCException');
    assert.match(wrong.error.message, /\[ISC\.0064\.9005\] 530 Login incorrect\./);
    console.log('ok - login failure');

    // Input checks made by the WASM layer.
    assert.throws(() => run('service err () { INVOKE pub.client.ftp:login {} }', '{}'), /ISS\.0086\.9190/);
    assert.throws(
      () => run('service err () { INVOKE pub.client.ftp:login { input { set serverhost = "127.0.0.1"; } } }', '{}'),
      /ISS\.0086\.9191/
    );
    assert.throws(
      () => run('service err () { INVOKE pub.client.ftp:logout { input { set sessionkey = ""; } } }', '{}'),
      /ISS\.0086\.9193/
    );
    console.log('ok - ftp error checks');
    console.log('All FTP tests passed successfully!');
  } finally {
    child.kill();
    fs.rmSync(eventsFile, { force: true });
  }
}

main().then(
  () => process.exit(0),
  (err) => {
    console.error(err);
    process.exit(1);
  }
);
