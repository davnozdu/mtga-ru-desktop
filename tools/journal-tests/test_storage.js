// Run against a journal server with a disposable data directory.
'use strict';
const assert = require('assert');
const fs = require('fs');
const vm = require('vm');
const base = process.argv[2] || 'http://127.0.0.1:8791';
const html = fs.readFileSync(__dirname + '/../../crates/mtga-ru-app/src/journal/journal.html', 'utf8');
const code = html.slice(html.indexOf('function q('), html.indexOf('/* ------------------------------------------------------------------ карты */'));

function context() {
  const ctx = {
    window: { addEventListener() {} },
    fetch: (url, opts) => fetch(base + url, opts)
  };
  vm.createContext(ctx);
  vm.runInContext(code, ctx);
  return ctx;
}

(async () => {
  const a = context(), b = context();
  const key = 'regression-bookmarks';
  await a.kvDel(key);
  await Promise.all([
    a.kvUpdate(key, {}, v => { v[101] = { g: 101 }; return v; }),
    b.kvUpdate(key, {}, v => { v[202] = { g: 202 }; return v; })
  ]);
  assert.deepStrictEqual(await a.kvGet(key, {}), { 101: { g: 101 }, 202: { g: 202 } });
  assert.deepStrictEqual(await b.kvGet(key, {}), await a.kvGet(key, {}));
  await assert.rejects(a.kvPut('../invalid', {}));
  await a.kvDel(key);
  console.log('Concurrent updates, read freshness, error propagation: OK');
})().catch(e => { console.error(e); process.exitCode = 1; });
