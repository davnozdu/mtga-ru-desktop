'use strict';
const assert = require('assert');
const fs = require('fs');
const path = require('path');
const ML = require(path.join(__dirname, '..', '..', 'crates', 'mtga-ru-app', 'src', 'journal', 'matchlog.js'));
const { build } = require('./gen_log.js');

function parseFile(file, chunk, kind, fromOffset) {
  const buf = fs.readFileSync(file);
  const done = [];
  const p = new ML.Parser({ onMatch: (m) => done.push(m.id) });
  const sc = new ML.Scanner(kind || 'player', (o, off, h) => p.entry(o, off, h));
  let readTo = fromOffset || 0;
  for (let i = fromOffset || 0; i < buf.length; i += chunk) {
    readTo = sc.push(new Uint8Array(buf.subarray(i, Math.min(buf.length, i + chunk))), i);
  }
  return { p, done, readTo, size: buf.length };
}

const f = '/tmp/ml_test.log';
build(f);
for (const chunk of [7, 1000, 1 << 20]) {
  const { p, done, readTo, size } = parseFile(f, chunk);
  assert.strictEqual(readTo, size, 'прочитано до конца');
  const m = p.matches['m-1'];
  assert(m, 'матч найден');
  assert.strictEqual(m.mySeat, 1);
  assert.strictEqual(m.oppName, 'Opp#2');
  assert.strictEqual(m.eventId, 'Traditional_Ladder');
  assert.strictEqual(m.games.length, 2, 'две игры');
  assert.strictEqual(m.games[0].result, 'win');
  assert.strictEqual(m.games[1].result, 'loss');
  assert.strictEqual(m.result, 'loss');
  assert(m.complete);
  assert.deepStrictEqual(m.games[0].deck, [1001, 1001, 1002, 2001, 2001]);
  const all = JSON.stringify(ML.exportMatch(m));
  assert(!all.includes('9999'), 'скрытая карта соперника не утекла');
  assert(m.games[0].opp['3001'] && m.games[0].opp['3002'], 'открытые карты соперника собраны');
  const ev = m.games[0].turns.flatMap((t) => t.ev);
  const kinds = ev.map((e) => e.t);
  for (const k of ['land', 'cast', 'draw', 'destroy', 'attack', 'dmg', 'life', 'ability']) assert(kinds.includes(k), 'событие ' + k);
  const draw = ev.find((e) => e.t === 'draw');
  assert.strictEqual(draw.g, 0, 'взятая соперником карта не раскрыта');
  const destroy = ev.find((e) => e.t === 'destroy');
  assert.strictEqual(destroy.by, 3002, 'кто уничтожил');
  assert.strictEqual(m.games[0].turns.length, 3);
  assert(m.games[0].turns[1].snap.bf.some((x) => x.g === 1001), 'снимок поля');
  assert.strictEqual(m.cards['1001'].c, 'R');
  const s = ML.summarize(ML.exportMatch(m));
  assert.deepStrictEqual(s.oppTop.map((x) => x.g).sort(), [3001, 3002], 'решающие карты соперника');
  assert.strictEqual(s.oppTop.find((x) => x.g === 3002).kills, 2);
  assert(done.includes('m-1'));
  assert.strictEqual(p.safeOffset(readTo), readTo);
}

// незаконченный матч: безопасное смещение = начало матча
build(f, { partial: true });
{
  const { p, readTo } = parseFile(f, 4096);
  const m = p.matches['m-1'];
  assert(!m.complete);
  assert(p.safeOffset(readTo) < readTo && p.safeOffset(readTo) > 0, 'safeOffset откатывается к началу матча');
  // продолжение с safeOffset поверх полного файла даёт полный матч
  const off = p.safeOffset(readTo);
  build(f);
  const r2 = parseFile(f, 4096, 'player', off);
  assert(r2.p.matches['m-1'].complete, 'дочитали матч с безопасного смещения');
  assert.strictEqual(r2.p.matches['m-1'].games.length, 2);
}

// logcat: длинная строка порезана на куски по 4000 символов без \n внутри JSON
build(f);
{
  const src = fs.readFileSync(f, 'utf8').split('\r\n');
  const out = [];
  for (const line of src) {
    if (line.length > 300 && line.startsWith('{')) for (let i = 0; i < line.length; i += 300) out.push(line.slice(i, i + 300));
    else out.push(line);
  }
  const g = '/tmp/ml_logcat.log';
  fs.writeFileSync(g, out.join('\n') + '\n');
  const { p } = parseFile(g, 5000, 'logcat');
  assert(p.matches['m-1'] && p.matches['m-1'].complete, 'logcat: склейка кусков');
  assert.strictEqual(p.matches['m-1'].games.length, 2);
}

// Буферизация на устройстве может завершить запись файла внутри многострочного JSON.
{
  const first = Buffer.from('noise\n{"greToClientEvent":{\n');
  const second = Buffer.from('"greToClientMessages":[]} }\n');
  const seen = [];
  const scanner = new ML.Scanner('player', o => seen.push(o));
  const readTo = scanner.push(first, 0);
  const safe = scanner.safeOffset(readTo);
  assert.strictEqual(safe, 6);
  assert.strictEqual(seen.length, 0);
  const restarted = new ML.Scanner('player', o => seen.push(o));
  const rest = Buffer.concat([first, second]).subarray(safe);
  restarted.push(rest, safe);
  assert.strictEqual(seen.length, 1, 'часть события сохранена между сбросами буфера');
}

// колоды
{
  const d = ML.parseDeck('Deck\n4 Lightning Bolt (STA) 42\n2 Shock\n\nSideboard\n1 Duress (M21) 96\n');
  assert.strictEqual(d.length, 3);
  assert.deepStrictEqual(d[0], { section: 'Deck', n: 4, name: 'Lightning Bolt', set: 'STA', num: '42' });
  assert.strictEqual(d[2].section, 'Sideboard');
  const ru = ML.formatDeck(d, (n) => ({ 'Lightning Bolt': 'Молния', Shock: 'Шок', Duress: 'Принуждение' }[n] || n), false);
  assert(ru.includes('4 Молния') && ru.includes('Сайдборд'));
  const en = ML.formatDeck(d, null, true);
  assert(en.includes('4 Lightning Bolt (STA) 42'));
}

// время
assert.strictEqual(ML.parseTs('638700000000000000'), Math.round((638700000000000000 - 621355968000000000) / 10000));
assert(ML.parseTs('', '[UnityCrossThreadLogger]12/17/2026 6:08:07 PM: x') > 0);

console.log('matchlog: все тесты прошли');
