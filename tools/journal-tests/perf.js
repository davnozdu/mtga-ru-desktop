// Замер: разбор большого Player.log порциями по 4 МБ, как это делает страница журнала.
'use strict';
const fs = require('fs');
const ML = require('../../crates/mtga-ru-app/src/journal/matchlog.js');
const one = fs.readFileSync(process.argv[2], 'utf8');
const noise = ('[UnityCrossThreadLogger]Client.SceneChange {"fromSceneName":"Home","toSceneName":"Deck"}\r\n' +
  'Some unrelated debug line with a fairly long payload ' + 'x'.repeat(300) + '\r\n').repeat(400);
const target = (+process.argv[3] || 150) * 1048576;
const fd = fs.openSync('/tmp/jt/big.log', 'w');
let size = 0, n = 0;
while (size < target) {
  const chunk = one.replace(/m-1/g, 'm-' + (++n)) + noise;
  fs.writeSync(fd, chunk);
  size += Buffer.byteLength(chunk);
}
fs.closeSync(fd);
const buf = fs.readFileSync('/tmp/jt/big.log');
global.gc && gc();
const m0 = process.memoryUsage().heapUsed;
const c0 = process.cpuUsage();
const t0 = process.hrtime.bigint();
const p = new ML.Parser();
const s = new ML.Scanner('player', (o, off, h) => p.entry(o, off, h));
let peak = 0;
for (let off = 0; off < buf.length; off += 4 << 20) {
  s.push(new Uint8Array(buf.buffer, buf.byteOffset + off, Math.min(4 << 20, buf.length - off)), off);
  peak = Math.max(peak, process.memoryUsage().heapUsed - m0);
}
const ms = Number(process.hrtime.bigint() - t0) / 1e6;
const cpu = process.cpuUsage(c0);
let ev = 0; p.order.forEach(id => p.matches[id].games.forEach(g => g.turns.forEach(t => ev += t.ev.length)));
console.log(JSON.stringify({ logMB: +(buf.length / 1048576).toFixed(1), matches: p.order.length, events: ev, ms: Math.round(ms),
  MBps: +(buf.length / 1048576 / (ms / 1000)).toFixed(0), cpuMs: Math.round((cpu.user + cpu.system) / 1000), heapPeakMB: +(peak / 1048576).toFixed(1) }));
