'use strict';
// Integration tests for the FTP client host and the WASM runtime.
// The client blocks its own thread while it talks to the server, so the server (tests/ftp-fake-server.cjs,
// an in-memory vsftpd look-alike) runs as a child process. Nothing else has to be installed.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawn, spawnSync } = require('node:child_process');
const { run } = require('../fsl-wasm/pkg/node/fsl_wasm.js');

// mget and mput touch the local disk only below this folder. The FTP worker thread reads it from the
// environment when it starts, so it has to be set before the first request.
const fileRoot = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'fsl-ftp-root-')));
process.env.FSL_FILE_ROOT = fileRoot;
const { install, request } = require('../ftp-client.cjs');

console.log('Testing FTP client services...');

const FTP_USER = 'ftpuser';
const FTP_PASS = 'ftppass';
const eventsFile = path.join(os.tmpdir(), `fsl-ftp-events-${process.pid}.jsonl`);
const forcedEventsFile = path.join(os.tmpdir(), `fsl-ftp-events-forced-${process.pid}.jsonl`);

function startServer(file = eventsFile, extraEnv = {}) {
  fs.writeFileSync(file, '');
  const child = spawn(process.execPath, [path.join(__dirname, 'ftp-fake-server.cjs'), '0'], {
    env: { ...process.env, FTP_FAKE_EVENTS: file, ...extraEnv },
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

function events(file = eventsFile) {
  return fs
    .readFileSync(file, 'utf8')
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

/** mget and mput against the in-memory server; `dl` and `up` are folders below the file root. */
function multiTests(port) {
  const conn = { serverhost: '127.0.0.1', serverport: port, username: FTP_USER, password: FTP_PASS };
  const sessionkey = call({ op: 'login', ...conn }).sessionkey;
  const dl = path.join(fileRoot, 'dl');
  const up = path.join(fileRoot, 'up');
  fs.mkdirSync(dl);
  fs.mkdirSync(up);
  const mget = (extra) => call({ op: 'mget', sessionkey, localdir: dl, filenamepattern: '*', ...extra });
  const mput = (extra) => call({ op: 'mput', sessionkey, localdir: up, filenamepattern: '*', ...extra });
  const sentSince = (n) => events().slice(n).map((e) => e.command || `${e.transfer}:${e.path}`);

  // --- mget ---
  const raw = 'a\nb\r\nc\rd';
  call({ op: 'put', sessionkey, remotefile: 'f1.dat', content: raw, transfermode: 'binary' });
  call({ op: 'put', sessionkey, remotefile: 'f2.dat', content: 'xyz', transfermode: 'binary' });
  call({ op: 'put', sessionkey, remotefile: 'g.txt', content: 'g', transfermode: 'binary' });
  fs.writeFileSync(path.join(dl, 'f2.dat'), 'a much longer old content');
  let mark = events().length;
  let r = mget({ filenamepattern: '*.dat', transfermode: 'binary' });
  assert.deepEqual(r.filenames, ['f1.dat', 'f2.dat']);
  assert.equal(r.returncode, '226');
  assert.equal(fs.readFileSync(path.join(dl, 'f1.dat'), 'latin1'), raw, 'binary mget keeps the bytes');
  assert.equal(fs.readFileSync(path.join(dl, 'f2.dat'), 'utf8'), 'xyz', 'an existing file is replaced');
  const cmds = sentSince(mark).filter((c) => !/^(PASV|PORT)/.test(c));
  assert.deepEqual(cmds, ['TYPE I', 'NLST *.dat', 'RETR f1.dat', 'RETR f2.dat']);
  assert.match(r.logmsg, /--> TYPE I/);

  r = mget({ filenamepattern: '*.dat' });
  const eol = os.EOL;
  assert.equal(fs.readFileSync(path.join(dl, 'f1.dat'), 'latin1'), `a${eol}b${eol}c${eol}d`, 'ascii mget uses the local line break');

  r = mget({ filenamepattern: 'nothing*' });
  assert.deepEqual(r.filenames, []);
  assert.equal(r.returnmsg, '226 Directory send OK.');
  console.log('ok - mget binary, ascii, no match');

  // Parameter checks: pattern, then directory, then session, then mode, all before the server hears of it.
  assert.match(call({ op: 'mget' }).error.message, /\[ISS\.0086\.9196\] Missing Parameter: filenamepattern/);
  assert.match(call({ op: 'mget', filenamepattern: '*' }).error.message, /\[ISS\.0086\.9196\] Missing Parameter: localdir/);
  assert.match(call({ op: 'mget', filenamepattern: '*', localdir: dl }).error.message, /\[ISS\.0086\.9193\]/);
  assert.match(call({ op: 'mput', filenamepattern: '*', localdir: dl, sessionkey: 'nope' }).error.message, /\[ISS\.0086\.9194\]/);
  mark = events().length;
  assert.match(mget({ transfermode: 'bogus' }).error.message, /\[ISS\.0086\.9197\] Invalid transfer mode/);
  assert.match(mput({ transfermode: 'bogus' }).error.message, /\[ISS\.0086\.9197\] Invalid transfer mode/);
  assert.equal(events().length, mark, 'a bad mode sends nothing');
  assert.match(mget({ localdir: path.join(fileRoot, 'nope') }).error.message, /\[ISS\.0086\.9199\] .*nope is not a valid directory!/);
  assert.match(mget({ localdir: path.join(dl, 'f1.dat') }).error.message, /\[ISS\.0086\.9199\]/);
  assert.match(mget({ localdir: os.tmpdir() }).error.message, /\[ISS\.0086\.9263\].*canWritePaths/);
  assert.match(mget({ localdir: 'dl' }).error.message, /\[ISS\.0086\.9263\].*canWritePaths/);
  assert.match(mput({ localdir: os.tmpdir() }).error.message, /\[ISS\.0086\.9263\].*canReadPaths/);
  assert.match(mput({ localdir: path.join(fileRoot, 'nope') }).error.message, /\[ISS\.0086\.9199\]/);
  console.log('ok - mget and mput parameter and folder checks');

  // The encoding stays on the session; a name the server does not know fails after NLST.
  assert.match(mget({ encoding: 'zzz' }).error.message, /\[ISS\.0086\.9210\] User specified encoding 'zzz' does not match/);
  assert.equal(call({ op: 'sessioninfo' }).sessioninfo[0].encoding, 'zzz');
  assert.equal(mget({ encoding: 'UTF-8', filenamepattern: 'g*' }).returncode, '226');
  assert.equal(call({ op: 'sessioninfo' }).sessioninfo[0].encoding, 'UTF8');
  console.log('ok - mget encoding');

  // --- mput ---
  const text = { '.h.txt': 'hh', 'a(1).txt': 'p', 'a.txt': 'x\ny\n', 'B.txt': 'bb', 'c.dat': 'cc' };
  for (const [name, body] of Object.entries(text)) fs.writeFileSync(path.join(up, name), body);
  mark = events().length;
  r = mput({ filenamepattern: '*.txt' });
  assert.deepEqual(r.filenames, ['.h.txt', 'a(1).txt', 'a.txt', 'B.txt'], 'case-insensitive order, hidden files included');
  assert.equal(r.returncode, '226');
  const stors = events().slice(mark).filter((e) => e.transfer);
  assert.deepEqual(stors.map((e) => e.path), ['/.h.txt', '/a(1).txt', '/a.txt', '/B.txt']);
  assert.equal(stors[2].type, 'A');
  assert.equal(stors[2].bytes, 'x\r\ny\r\n', 'ascii mput adds CR to every bare LF');
  assert.deepEqual(mput({ filenamepattern: 'a(1).txt' }).filenames, ['a(1).txt'], 'brackets are literal');
  assert.deepEqual(mput({ filenamepattern: '?.txt' }).filenames, ['a.txt', 'B.txt']);
  assert.deepEqual(mput({ filenamepattern: '*.TXT' }).filenames, [], 'case matters');
  r = mput({ filenamepattern: 'zz*' });
  assert.deepEqual(r.filenames, []);
  assert.equal(r.returnmsg, '200 Switching to ASCII mode.');
  mark = events().length;
  mput({ filenamepattern: 'a.txt', transfermode: 'binary', putunique: 'TRUE' });
  const last = events().slice(mark);
  assert.ok(last.some((e) => e.command === 'STOU a.txt'));
  assert.equal(last.find((e) => e.transfer).bytes, 'x\ny\n', 'binary mput keeps the bytes');
  console.log('ok - mput patterns, ascii, binary, putunique');

  // A directory that matches fails with the file error, after the files before it went up.
  fs.mkdirSync(path.join(up, 'sub.txt'));
  mark = events().length;
  assert.match(mput({ filenamepattern: '*.txt' }).error.message, /java\.io\.FileNotFoundException: .*sub\.txt \(Access is denied\)/);
  const sent = sentSince(mark);
  assert.ok(sent.includes('STOR:/B.txt'), 'the files before the directory went up');
  assert.ok(!sent.includes('STOR sub.txt'), 'the directory itself is not sent');
  fs.rmdirSync(path.join(up, 'sub.txt'));
  assert.equal(call({ op: 'quote', sessionkey, string: 'NOOP' }).returncode, '200');
  console.log('ok - mput with a directory');

  // The same calls from a flow.
  const flow = `service s (input { String sessionkey; String localdir; } output { String[] got; String sent; }) {
    INVOKE pub.client.ftp:mget { input { copy sessionkey -> sessionkey; copy localdir -> localdir; set filenamepattern = "*.dat"; set transfermode = "binary"; } output { copy filenames -> got; } }
    INVOKE pub.client.ftp:mput { input { copy sessionkey -> sessionkey; copy localdir -> localdir; set filenamepattern = "g.*"; } output { copy returncode -> sent; } }
  }`;
  fs.writeFileSync(path.join(dl, 'g.txt'), 'g');
  const out = JSON.parse(run(flow, JSON.stringify({ sessionkey, localdir: dl }))).output;
  assert.deepEqual(out.got, ['f1.dat', 'f2.dat']);
  assert.equal(out.sent, '226');
  console.log('ok - mget and mput from a flow');

  call({ op: 'logout', sessionkey });
}

/** Names a server may return that lead out of the folder or cannot be written. */
async function forcedNameTests() {
  const { child, port } = await startServer(forcedEventsFile, {
    FTP_FAKE_NLST: JSON.stringify({ esc: ['../evil.txt'], sub: ['sub/x.txt'], dir: ['d'], good: ['ok.txt'] }),
  });
  try {
    const conn = { serverhost: '127.0.0.1', serverport: port, username: FTP_USER, password: FTP_PASS };
    const sessionkey = call({ op: 'login', ...conn }).sessionkey;
    const dl = path.join(fileRoot, 'dl2');
    fs.mkdirSync(dl);
    call({ op: 'quote', sessionkey, string: 'MKD sub' });
    for (const name of ['evil.txt', 'sub/x.txt', 'd', 'ok.txt']) call({ op: 'put', sessionkey, remotefile: name, content: 'data' });
    const mget = (pattern) => call({ op: 'mget', sessionkey, localdir: dl, filenamepattern: pattern });
    const noop = () => assert.equal(call({ op: 'quote', sessionkey, string: 'NOOP' }).returncode, '200', 'the control connection is still in step');

    assert.match(mget('esc').error.message, /\[ISS\.0086\.9263\].*canWritePaths/);
    assert.ok(!fs.existsSync(path.join(fileRoot, 'evil.txt')), 'nothing is written outside the directory');
    assert.ok(events(forcedEventsFile).some((e) => e.command === 'RETR ../evil.txt'));
    noop();
    assert.match(mget('sub').error.message, /java\.io\.FileNotFoundException: .*x\.txt \(The system cannot find the path specified\)/);
    noop();
    fs.mkdirSync(path.join(dl, 'd'));
    assert.match(mget('dir').error.message, /java\.io\.FileNotFoundException: .*d \(Access is denied\)/);
    noop();
    assert.deepEqual(mget('good').filenames, ['ok.txt']);
    assert.equal(fs.readFileSync(path.join(dl, 'ok.txt'), 'utf8'), 'data');
    call({ op: 'logout', sessionkey });
    console.log('ok - mget refuses names that leave the directory, local failures keep the session in step');
  } finally {
    child.kill();
    fs.rmSync(forcedEventsFile, { force: true });
  }
}

/** Without FSL_FILE_ROOT the two services are off (a child process, because the worker copies the environment). */
function offTest(port) {
  const env = { ...process.env };
  delete env.FSL_FILE_ROOT;
  const script = `
    const { install, request } = require(${JSON.stringify(path.resolve(__dirname, '../ftp-client.cjs'))});
    install(true);
    const call = (r) => JSON.parse(request(JSON.stringify(r)));
    const sessionkey = call({ op: 'login', serverhost: '127.0.0.1', serverport: '${port}', username: '${FTP_USER}', password: '${FTP_PASS}' }).sessionkey;
    const base = { sessionkey, filenamepattern: '*', localdir: ${JSON.stringify(fileRoot)} };
    console.log(JSON.stringify([call({ op: 'mget', ...base }), call({ op: 'mput', ...base })]));
    process.exit(0);`;
  const res = spawnSync(process.execPath, ['-e', script], { env, encoding: 'utf8', timeout: 30000 });
  assert.equal(res.status, 0, res.stderr);
  const [g, p] = JSON.parse(res.stdout.trim().split('\n').pop());
  assert.match(g.error.message, /pub\.client\.ftp:mget is not available: the file host is off/);
  assert.match(p.error.message, /pub\.client\.ftp:mput is not available: the file host is off/);
  console.log('ok - mget and mput are off without FSL_FILE_ROOT');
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

    multiTests(port);
    offTest(port);
    await forcedNameTests();
    console.log('All FTP tests passed successfully!');
  } finally {
    child.kill();
    fs.rmSync(eventsFile, { force: true });
    fs.rmSync(fileRoot, { recursive: true, force: true });
  }
}

main().then(
  () => process.exit(0),
  (err) => {
    console.error(err);
    process.exit(1);
  }
);
