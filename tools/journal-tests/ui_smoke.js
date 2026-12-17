// Прогон скрипта journal.html в Node против живого сервера: заглушки DOM, настоящий fetch.
'use strict';
const fs = require('fs');
const base = process.argv[2] || 'http://127.0.0.1:8791';
const html = fs.readFileSync(__dirname + '/../../crates/mtga-ru-app/src/journal/journal.html', 'utf8');
const script = html.match(/<script>([\s\S]*)<\/script>/)[1];
global.window = global;
window.MatchLog = require('../../crates/mtga-ru-app/src/journal/matchlog.js');
const els = {};
function el(id) {
  return els[id] || (els[id] = { id, innerHTML: '', textContent: '', value: '', classList: { toggle() {}, add() {} }, style: {},
    querySelector() { return el(id + '-q'); }, querySelectorAll() { return []; }, addEventListener() {}, setAttribute() {}, getAttribute() { return null; } });
}
global.document = { body: el('body'), visibilityState: 'visible', getElementById: el, querySelectorAll: () => [],
  createElement: () => { const e = el('x' + Math.random()); Object.defineProperty(e, 'innerHTML', { set(v) { this.textContent = v.replace(/<[^>]+>/g, ''); }, get() { return ''; } }); return e; },
  addEventListener() {} };
global.location = { hash: '', search: '' };
global.scrollTo = () => {};
global.addEventListener = () => {};
const realFetch = fetch;
global.fetch = (u, o) => realFetch(base + u, Object.assign({}, o, { headers: Object.assign({}, o && o.headers) }));
eval(script);
setTimeout(async () => {
  const idx = await (await realFetch(base + '/api/journal/kv?key=index')).json();
  console.log('index:', idx.length, 'matches');
  const m = await (await realFetch(base + '/api/journal/kv?key=' + 'm-' + idx[0].id)).json();
  console.log('match games', m.games.length, 'result', m.result, 'opp cards g1', Object.keys(m.games[0].opp));
  console.log('leak 9999?', JSON.stringify(m).includes('9999'));
  const st = await (await realFetch(base + '/api/journal/kv?key=src-state')).json();
  console.log('src-state', JSON.stringify(st));
  console.log('prog:', els.prog && els.prog.textContent);
}, +(process.argv[3] || 2500));
