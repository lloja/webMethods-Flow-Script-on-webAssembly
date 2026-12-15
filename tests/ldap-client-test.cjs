'use strict';
// Tests for the LDAP client host (ldap-client.cjs) and pub.client.ldap:*.
//
// The filter/DN parsing and the error texts are checked without a server. The protocol itself is
// checked against a real LDAP server when one answers on 127.0.0.1:1389 (the podman container
// `fsl-ldap`: osixia/openldap, admin cn=admin,dc=example,dc=org / adminpass, with
// ou=people,dc=example,dc=org); without one that part is skipped.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const net = require('node:net');
const path = require('node:path');
const { run } = require('../fsl-wasm/pkg/node/fsl_wasm.js');
const { install, request, parseFilter, parseDn } = require('../ldap-client.cjs');

console.log('Testing LDAP client services...');

// ----- no server needed ------------------------------------------------------------------

function throws(fn, text) {
  assert.throws(fn, (e) => e.message.includes(text), `expected "${text}"`);
}

assert.ok(parseFilter('(cn=alice)', '').length > 0);
assert.ok(parseFilter('cn=alice', '').length > 0, 'outer parentheses are optional');
assert.ok(parseFilter('(&(objectClass=person)(|(cn=a*)(!(sn=\\5c))))', '').length > 0);
assert.ok(parseFilter('(cn:dn:caseExactMatch:=x)', '').length > 0);
assert.ok(parseFilter('(age>=18)', '').length > 0);
throws(() => parseFilter('', 'cn=x'), "InvalidSearchFilterException: Empty filter; remaining name 'cn=x'");
throws(() => parseFilter('(&(a=b)', ''), 'Unbalanced parenthesis');
throws(() => parseFilter('(abc)', ''), "Missing 'equals'");
throws(() => parseDn('garbage', 'garbage'), "InvalidNameException: Invalid name: garbage; remaining name 'garbage'");
assert.deepEqual(parseDn('cn=a\\,b,dc=x', ''), ['cn=a\\,b', 'dc=x']);
assert.deepEqual(parseDn('', ''), []);
console.log('ok - filter and DN parsing');

install(true);
const call = (o) => JSON.parse(request(JSON.stringify(o)));

let err = call({ op: 'connect', url: 'ldap://127.0.0.1:1' }).error;
assert.match(err.message, /^javax\.naming\.CommunicationException: 127\.0\.0\.1:1 \[Root exception is java\.net\.ConnectException: Connection refused/);
err = call({ op: 'connect', url: 'http://x' }).error;
assert.match(err.message, /^javax\.naming\.NamingException: Cannot parse url: http:\/\/x \[Root exception is java\.net\.MalformedURLException: Not an LDAP URL: http:\/\/x\]$/);
err = call({ op: 'search', handle: 999, dn: '', scope: 'object', filter: '(a=b)' }).error;
assert.match(err.message, /^javax\.naming\.CommunicationException: LDAP connection has been closed$/);
console.log('ok - connect errors');

// ----- real server -----------------------------------------------------------------------

function reachable(port) {
  return new Promise((resolve) => {
    const s = net.connect({ host: '127.0.0.1', port });
    s.setTimeout(1500, () => { s.destroy(); resolve(false); });
    s.once('error', () => resolve(false));
    s.once('connect', () => { s.destroy(); resolve(true); });
  });
}

(async () => {
  if (!(await reachable(1389))) {
    console.log('skipped - no LDAP server on 127.0.0.1:1389; the protocol tests did not run');
    process.exit(0);
  }
  const URL = 'ldap://127.0.0.1:1389';
  const ADMIN = 'cn=admin,dc=example,dc=org';
  const base = 'dc=example,dc=org';

  // 1. the flow: bind, delete, add, compare, modify, search, rename, search, delete
  const flow = fs.readFileSync(path.join(__dirname, '../output/testLdap/flow.flow'), 'utf8');
  const res = JSON.parse(run(flow, JSON.stringify({
    url: URL, principal: ADMIN, credentials: 'adminpass', baseDn: `ou=people,${base}`,
    entryDn: `cn=fsltest,ou=people,${base}`, renamedDn: `cn=fslrenamed,ou=people,${base}`,
  })));
  assert.ok(res.output, JSON.stringify(res));
  assert.equal(res.output.compareYes, 'true');
  assert.equal(res.output.compareNo, 'false');
  assert.equal(res.output.afterModify[''].mail, 'new@x.org');
  assert.equal(res.output.afterModify[''].sn, 'Test');
  assert.equal(res.output.afterRename[''].cn, 'fslrenamed');
  assert.deepEqual(Object.keys(res.output.subtree), ['cn=fslrenamed']);
  assert.deepEqual(res.output.subtree['cn=fslrenamed'], { cn: 'fslrenamed' });
  console.log('ok - testLdap flow end-to-end');

  // 2. direct operations
  const conn = call({ op: 'connect', url: URL, principal: ADMIN, credentials: 'adminpass' });
  assert.ok(conn.handle > 0);
  const h = conn.handle;

  const all = call({ op: 'search', handle: h, dn: base, scope: 'subtree', filter: '(objectClass=*)' });
  const total = Object.keys(all.results).length;
  assert.ok(total >= 3, `at least the base, ou=people and alice, got ${total}`);
  assert.ok('' in all.results && 'ou=people' in all.results, 'keys are relative to the search base');

  const one = call({ op: 'search', handle: h, dn: base, scope: 'onelevel', filter: '(objectClass=*)' });
  assert.ok(!('' in one.results), 'onelevel has no base entry');
  const obj = call({ op: 'search', handle: h, dn: base, scope: 'OBJECT', filter: '(objectClass=*)' });
  assert.equal(Object.keys(obj.results).length, total, 'scope is case-sensitive: OBJECT means subtree');

  // paging with the connection kept open
  let cookie = null;
  let seen = 0;
  let pages = 0;
  do {
    const page = call({ op: 'search', handle: h, dn: base, scope: 'subtree', filter: '(objectClass=*)', pageSize: 2, cookie });
    assert.ok(page.paged);
    seen += Object.keys(page.results).length;
    cookie = page.cookie;
    pages++;
  } while (cookie);
  assert.equal(seen, total);
  assert.ok(pages >= 2);
  console.log('ok - search scopes and paging');

  const limited = call({ op: 'search', handle: h, dn: base, scope: 'subtree', filter: '(objectClass=*)', countLimit: 1 });
  assert.equal(Object.keys(limited.results).length, 1);
  assert.equal(limited.message, 'Search partially failed!  Server side result limit exceeded - only 1 entries returned');
  const attrs = call({ op: 'search', handle: h, dn: `cn=alice,ou=people,${base}`, scope: 'object', filter: '(cn=alice)', returnAttributes: ['sn', 'nope'] });
  assert.deepEqual(attrs.results, { '': { sn: 'Smith' } });
  console.log('ok - count limit and returnAttributes');

  err = call({ op: 'search', handle: h, dn: `cn=zed,${base}`, scope: 'object', filter: '(a=b)' }).error;
  assert.equal(err.message, `javax.naming.NameNotFoundException: [LDAP: error code 32 - No Such Object]; remaining name 'cn=zed,${base}'`);
  err = call({ op: 'add', handle: h, dn: `ou=people,${base}`, attrs: [{ name: 'objectClass', values: ['organizationalUnit'] }, { name: 'ou', values: ['people'] }] }).error;
  assert.match(err.message, /^javax\.naming\.NameAlreadyBoundException: \[LDAP: error code 68 - Entry Already Exists\]; remaining name 'ou=people,/);
  err = call({ op: 'delete', handle: h, dn: `ou=people,${base}` }).error;
  assert.match(err.message, /^javax\.naming\.ContextNotEmptyException: \[LDAP: error code 66 - /);
  err = call({ op: 'compare', handle: h, dn: `cn=alice,ou=people,${base}`, attrName: 'nosuchattr', attrValue: 'x' }).error;
  assert.match(err.message, /^javax\.naming\.directory\.InvalidAttributeIdentifierException: \[LDAP: error code 17 - Undefined Attribute Type\]; remaining name /);
  err = call({ op: 'rename', handle: h, dn: `cn=a,${base}`, newDn: 'garbage' }).error;
  assert.equal(err.message, `javax.naming.InvalidNameException: Invalid name: garbage; remaining name 'cn=a,${base}'`);
  assert.deepEqual(call({ op: 'delete', handle: h, dn: `cn=zed,ou=people,${base}` }), {}, 'deleting a missing entry succeeds');
  console.log('ok - error messages');

  assert.deepEqual(call({ op: 'close', handle: h }), {});
  assert.match(call({ op: 'delete', handle: h, dn: 'cn=a' }).error.message, /connection has been closed/);

  err = call({ op: 'connect', url: URL, principal: ADMIN, credentials: 'wrong' }).error;
  assert.equal(err.message, 'javax.naming.AuthenticationException: [LDAP: error code 49 - Invalid Credentials]');
  err = call({ op: 'connect', url: URL, principal: 'garbage', credentials: 'x' }).error;
  assert.match(err.message, /^javax\.naming\.InvalidNameException: \[LDAP: error code 34 - /);

  // the base DN of the URL is appended to every name
  const withBase = call({ op: 'connect', url: `${URL}/${base}`, principal: ADMIN, credentials: 'adminpass' });
  const rel = call({ op: 'search', handle: withBase.handle, dn: 'ou=people', scope: 'onelevel', filter: '(cn=alice)' });
  assert.deepEqual(Object.keys(rel.results), ['cn=alice']);
  call({ op: 'close', handle: withBase.handle });
  console.log('ok - bind failures and URL base DN');

  console.log('All LDAP tests passed successfully!');
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
