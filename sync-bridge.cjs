'use strict';
// Synchronous worker bridge for stateful network sessions (FTP, LDAP, SFTP).
//
// The WebAssembly FSL interpreter runs synchronously on the main thread, but network
// protocols with persistent sessions (FTP command/data sockets, LDAP connection handles,
// SFTP SSH channels) require an active event loop and persistent socket state across
// multiple flow steps.
//
// This bridge runs an async Worker thread that holds persistent session state and sockets.
// The main thread sends requests and waits synchronously via SharedArrayBuffer and Atomics.

const { Worker, isMainThread, parentPort, workerData } = require('node:worker_threads');

const BUFFER_SIZE = 64 * 1024 * 1024; // 64 MB shared buffer
const DEFAULT_TIMEOUT_MS = 60000;
const SESSION_IDLE_TIMEOUT_MS = 5 * 60 * 1000; // 5 minutes

// Control indices in Int32Array (first 16 bytes of SAB)
const IDX_STATUS = 0; // 0=IDLE, 1=REQ_PENDING, 2=RESP_OK, 3=RESP_ERR
const IDX_REQ_LEN = 1;
const IDX_RESP_LEN = 2;
const DATA_OFFSET = 16;

const STATUS_IDLE = 0;
const STATUS_REQ_PENDING = 1;
const STATUS_RESP_OK = 2;
const STATUS_RESP_ERR = 3;

if (isMainThread) {
  let worker = null;
  let sab = null;
  let control = null;
  let data = null;
  let registeredHandlers = new Map();

  function initWorker() {
    if (worker) return;
    sab = new SharedArrayBuffer(BUFFER_SIZE);
    control = new Int32Array(sab, 0, 4);
    data = new Uint8Array(sab, DATA_OFFSET);
    Atomics.store(control, IDX_STATUS, STATUS_IDLE);

    worker = new Worker(__filename, {
      workerData: { sab },
    });
    worker.unref(); // Don't prevent process exit if idle

    worker.on('error', (err) => {
      // If worker dies, reset state so it can be re-instantiated on next call
      worker = null;
    });
    worker.on('exit', () => {
      worker = null;
    });

    // Register built-in or known handler modules in the worker
    for (const [domain, modulePath] of registeredHandlers.entries()) {
      worker.postMessage({ type: 'registerHandler', domain, modulePath });
    }
  }

  function registerHandler(domain, modulePath) {
    registeredHandlers.set(domain, modulePath);
    if (worker) {
      worker.postMessage({ type: 'registerHandler', domain, modulePath });
    }
  }

  /**
   * Synchronously invokes a domain handler in the worker thread.
   * @param {string} domain e.g. 'ftp', 'ldap', 'sftp'
   * @param {object|string} reqObjOrJson Request payload
   * @param {number} [timeoutMs]
   * @returns {string} Response JSON string
   */
  function call(domain, reqObjOrJson, timeoutMs = DEFAULT_TIMEOUT_MS) {
    initWorker();
    const reqStr = typeof reqObjOrJson === 'string' ? reqObjOrJson : JSON.stringify(reqObjOrJson);
    const reqBuf = Buffer.from(reqStr, 'utf8');

    if (reqBuf.length > BUFFER_SIZE - DATA_OFFSET) {
      return JSON.stringify({
        error: {
          class: 'java.io.IOException',
          message: `Request payload size (${reqBuf.length} bytes) exceeds sync bridge buffer limit`,
        },
      });
    }

    // Write request into shared buffer
    data.set(reqBuf);
    Atomics.store(control, IDX_REQ_LEN, reqBuf.length);
    Atomics.store(control, IDX_RESP_LEN, 0);
    Atomics.store(control, IDX_STATUS, STATUS_REQ_PENDING);

    worker.postMessage({ type: 'call', domain });

    const waitRes = Atomics.wait(control, IDX_STATUS, STATUS_REQ_PENDING, timeoutMs);
    if (waitRes === 'timed-out') {
      Atomics.store(control, IDX_STATUS, STATUS_IDLE);
      return JSON.stringify({
        error: {
          class: 'java.net.SocketTimeoutException',
          message: `Operation timed out after ${timeoutMs}ms`,
        },
      });
    }

    const respLen = Atomics.load(control, IDX_RESP_LEN);
    const status = Atomics.load(control, IDX_STATUS);
    Atomics.store(control, IDX_STATUS, STATUS_IDLE);

    if (respLen <= 0) {
      return JSON.stringify({
        error: {
          class: 'java.io.IOException',
          message: 'Empty response received from sync bridge worker',
        },
      });
    }

    const respStr = Buffer.from(sab, DATA_OFFSET, respLen).toString('utf8');
    return respStr;
  }

  function terminate() {
    if (worker) {
      worker.terminate();
      worker = null;
    }
  }

  process.on('exit', () => {
    terminate();
  });

  module.exports = {
    call,
    registerHandler,
    terminate,
  };
} else {
  // ----- Worker thread implementation -----
  const { sab } = workerData;
  const control = new Int32Array(sab, 0, 4);
  const data = new Uint8Array(sab, DATA_OFFSET);

  const handlers = new Map();
  const sessions = new Map(); // sessionKey -> { domain, client, lastUsed, close() }

  // Idle sweep timer
  const sweepTimer = setInterval(() => {
    const now = Date.now();
    for (const [key, session] of sessions.entries()) {
      if (now - session.lastUsed > SESSION_IDLE_TIMEOUT_MS) {
        try {
          if (typeof session.close === 'function') session.close();
        } catch {}
        sessions.delete(key);
      }
    }
  }, 30000);
  sweepTimer.unref();

  function sendResponse(status, respObj) {
    const respStr = typeof respObj === 'string' ? respObj : JSON.stringify(respObj);
    const respBuf = Buffer.from(respStr, 'utf8');
    const writeLen = Math.min(respBuf.length, BUFFER_SIZE - DATA_OFFSET);
    data.set(respBuf.subarray(0, writeLen));
    Atomics.store(control, IDX_RESP_LEN, writeLen);
    Atomics.store(control, IDX_STATUS, status);
    Atomics.notify(control, IDX_STATUS, 1);
  }

  parentPort.on('message', async (msg) => {
    if (!msg) return;

    if (msg.type === 'registerHandler') {
      try {
        const handler = require(msg.modulePath);
        handlers.set(msg.domain, handler);
      } catch (err) {
        // failed to require handler module
      }
      return;
    }

    if (msg.type === 'call') {
      const reqLen = Atomics.load(control, IDX_REQ_LEN);
      const reqStr = Buffer.from(sab, DATA_OFFSET, reqLen).toString('utf8');
      let reqObj;
      try {
        reqObj = JSON.parse(reqStr);
      } catch (e) {
        return sendResponse(STATUS_RESP_ERR, {
          error: { class: 'java.io.IOException', message: 'Malformed JSON request: ' + e.message },
        });
      }

      const domain = msg.domain;
      let handler = handlers.get(domain);
      if (!handler) {
        // Fallback: try requiring ./<domain>-client.cjs if exists
        try {
          handler = require(`./${domain}-client.cjs`);
          handlers.set(domain, handler);
        } catch {
          // No handler found
        }
      }

      if (!handler || typeof handler.handle !== 'function') {
        return sendResponse(STATUS_RESP_ERR, {
          error: { class: 'java.io.IOException', message: `No worker handler registered for domain: ${domain}` },
        });
      }

      try {
        const context = { sessions };
        const result = await handler.handle(reqObj, context);
        sendResponse(STATUS_RESP_OK, result);
      } catch (err) {
        const errorCls = err.className || (err.code === 'ECONNREFUSED' ? 'java.net.ConnectException' : 'java.io.IOException');
        sendResponse(STATUS_RESP_ERR, {
          error: {
            class: errorCls,
            message: err.message || String(err),
            returncode: err.returncode,
            returnmsg: err.returnmsg,
            logmsg: err.logmsg,
          },
        });
      }
    }
  });
}
