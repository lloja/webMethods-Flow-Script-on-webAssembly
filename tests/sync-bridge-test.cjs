'use strict';
// Unit test for sync-bridge.cjs
const assert = require('node:assert/strict');
const path = require('node:path');
const syncBridge = require('../sync-bridge.cjs');

console.log('Testing sync-bridge.cjs...');

// Create a dummy handler file for testing
const fs = require('node:fs');
const testHandlerPath = path.join(__dirname, 'test-dummy-handler.cjs');
fs.writeFileSync(
  testHandlerPath,
  `'use strict';
module.exports = {
  async handle(req, { sessions }) {
    if (req.op === 'echo') {
      return { ok: true, echo: req.text };
    }
    if (req.op === 'openSession') {
      const key = 'sess_' + req.id;
      sessions.set(key, {
        domain: 'test',
        client: { counter: 0 },
        lastUsed: Date.now(),
        close() { this.closed = true; }
      });
      return { ok: true, sessionKey: key };
    }
    if (req.op === 'increment') {
      const sess = sessions.get(req.sessionKey);
      if (!sess) throw new Error('Session not found: ' + req.sessionKey);
      sess.lastUsed = Date.now();
      sess.client.counter += (req.by || 1);
      return { ok: true, counter: sess.client.counter };
    }
    if (req.op === 'closeSession') {
      const sess = sessions.get(req.sessionKey);
      if (sess) {
        sess.close();
        sessions.delete(req.sessionKey);
      }
      return { ok: true };
    }
    if (req.op === 'fail') {
      const err = new Error(req.message || 'test failure');
      err.className = 'java.lang.IllegalArgumentException';
      throw err;
    }
    if (req.op === 'sleep') {
      await new Promise((resolve) => setTimeout(resolve, req.ms || 100));
      return { ok: true, slept: req.ms };
    }
    throw new Error('Unknown op: ' + req.op);
  }
};
`
);

try {
  // Register the test handler
  syncBridge.registerHandler('test', testHandlerPath);

  // 1. Basic echo
  const resp1 = JSON.parse(syncBridge.call('test', { op: 'echo', text: 'hello world' }));
  assert.equal(resp1.ok, true);
  assert.equal(resp1.echo, 'hello world');
  console.log('ok - sync bridge echo call');

  // 2. Stateful session: open, increment twice, check value, close
  const openResp = JSON.parse(syncBridge.call('test', { op: 'openSession', id: '123' }));
  assert.equal(openResp.ok, true);
  assert.equal(openResp.sessionKey, 'sess_123');

  const inc1 = JSON.parse(syncBridge.call('test', { op: 'increment', sessionKey: 'sess_123', by: 5 }));
  assert.equal(inc1.ok, true);
  assert.equal(inc1.counter, 5);

  const inc2 = JSON.parse(syncBridge.call('test', { op: 'increment', sessionKey: 'sess_123', by: 10 }));
  assert.equal(inc2.ok, true);
  assert.equal(inc2.counter, 15);

  const closeResp = JSON.parse(syncBridge.call('test', { op: 'closeSession', sessionKey: 'sess_123' }));
  assert.equal(closeResp.ok, true);

  // Check accessing closed session fails
  const incAfterClose = JSON.parse(syncBridge.call('test', { op: 'increment', sessionKey: 'sess_123' }));
  assert.ok(incAfterClose.error);
  assert.ok(incAfterClose.error.message.includes('Session not found'));
  console.log('ok - sync bridge stateful sessions');

  // 3. Error with Java class name propagation
  const failResp = JSON.parse(syncBridge.call('test', { op: 'fail', message: 'invalid parameter x' }));
  assert.ok(failResp.error);
  assert.equal(failResp.error.class, 'java.lang.IllegalArgumentException');
  assert.equal(failResp.error.message, 'invalid parameter x');
  console.log('ok - sync bridge error propagation');

  // 4. Timeout handling
  const timeoutResp = JSON.parse(syncBridge.call('test', { op: 'sleep', ms: 500 }, 50));
  assert.ok(timeoutResp.error);
  assert.equal(timeoutResp.error.class, 'java.net.SocketTimeoutException');
  console.log('ok - sync bridge timeout handling');

  console.log('All sync-bridge tests passed successfully!');
} finally {
  syncBridge.terminate();
  try {
    fs.unlinkSync(testHandlerPath);
  } catch {}
}
