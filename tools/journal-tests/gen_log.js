// Генератор синтетического Player.log в формате MTGA (для тестов разбора).
'use strict';
const fs = require('fs');

function hdr(t, what) {
  return `[UnityCrossThreadLogger]12/17/2026 ${t} PM: Match to ABC123: ${what}`;
}
let annId = 1, gsId = 1;
function gre(msgs, ts) {
  return JSON.stringify({ transactionId: 'x', requestId: 1, timestamp: String(ts), greToClientEvent: { greToClientMessages: msgs } });
}
function gsm(seat, body) {
  return { type: 'GREMessageType_GameStateMessage', systemSeatIds: [seat], msgId: gsId, gameStateId: gsId++, gameStateMessage: Object.assign({ type: 'GameStateType_Diff', gameStateId: gsId }, body) };
}
const zones = [
  { zoneId: 31, type: 'ZoneType_Hand', ownerSeatId: 1, objectInstanceIds: [] },
  { zoneId: 32, type: 'ZoneType_Library', ownerSeatId: 1, objectInstanceIds: [] },
  { zoneId: 35, type: 'ZoneType_Hand', ownerSeatId: 2, objectInstanceIds: [] },
  { zoneId: 36, type: 'ZoneType_Library', ownerSeatId: 2, objectInstanceIds: [] },
  { zoneId: 28, type: 'ZoneType_Battlefield', ownerSeatId: 0, objectInstanceIds: [] },
  { zoneId: 33, type: 'ZoneType_Graveyard', ownerSeatId: 1, objectInstanceIds: [] },
  { zoneId: 37, type: 'ZoneType_Graveyard', ownerSeatId: 2, objectInstanceIds: [] },
  { zoneId: 27, type: 'ZoneType_Stack', ownerSeatId: 0, objectInstanceIds: [] },
];

function game(matchId, n, ticks0, winner) {
  const L = [];
  let ts = ticks0;
  const step = () => (ts += 50000000);
  L.push(hdr('6:08:07', 'GreToClientEvent'));
  L.push(gre([{ type: 'GREMessageType_ConnectResp', systemSeatIds: [1], connectResp: { deckMessage: { deckCards: [1001, 1001, 1002, 2001, 2001], sideboardCards: [1003] } } }], step()));
  L.push(hdr('6:08:08', 'GreToClientEvent'));
  // начальное состояние: рука соперника скрыта (объекты без grpId / Private)
  L.push(gre([gsm(1, {
    type: 'GameStateType_Full',
    gameInfo: { matchID: matchId, gameNumber: n, stage: 'GameStage_Play', matchState: 'MatchState_GameInProgress' },
    players: [{ systemSeatNumber: 1, lifeTotal: 20, teamId: 1 }, { systemSeatNumber: 2, lifeTotal: 20, teamId: 2 }],
    turnInfo: { turnNumber: 1, activePlayer: 1, phase: 'Phase_Main1' },
    zones: zones.map(z => z.zoneId === 31 ? Object.assign({}, z, { objectInstanceIds: [100, 101] }) : z.zoneId === 35 ? Object.assign({}, z, { objectInstanceIds: [200, 201] }) : z),
    gameObjects: [
      { instanceId: 100, grpId: 2001, type: 'GameObjectType_Card', zoneId: 31, visibility: 'Visibility_Private', ownerSeatId: 1, controllerSeatId: 1, cardTypes: ['CardType_Land'] },
      { instanceId: 101, grpId: 1001, type: 'GameObjectType_Card', zoneId: 31, visibility: 'Visibility_Private', ownerSeatId: 1, controllerSeatId: 1, cardTypes: ['CardType_Creature'], color: ['CardColor_Red'], power: { value: 2 }, toughness: { value: 2 } },
      // СЕКРЕТ: карта соперника в руке, приватная — не должна попасть никуда
      { instanceId: 200, grpId: 9999, type: 'GameObjectType_Card', zoneId: 35, visibility: 'Visibility_Private', ownerSeatId: 2, controllerSeatId: 2 },
    ],
  })], step()));
  // ход 1: я играю землю и существо
  L.push(hdr('6:08:10', 'GreToClientEvent'));
  L.push(gre([gsm(1, {
    gameInfo: { matchID: matchId, gameNumber: n },
    zones: [{ zoneId: 28, type: 'ZoneType_Battlefield', ownerSeatId: 0, objectInstanceIds: [102, 103] }, { zoneId: 31, type: 'ZoneType_Hand', ownerSeatId: 1, objectInstanceIds: [] }],
    gameObjects: [
      { instanceId: 102, grpId: 2001, type: 'GameObjectType_Card', zoneId: 28, visibility: 'Visibility_Public', ownerSeatId: 1, controllerSeatId: 1, cardTypes: ['CardType_Land'] },
      { instanceId: 103, grpId: 1001, type: 'GameObjectType_Card', zoneId: 28, visibility: 'Visibility_Public', ownerSeatId: 1, controllerSeatId: 1, cardTypes: ['CardType_Creature'], color: ['CardColor_Red'], power: { value: 2 }, toughness: { value: 2 } },
    ],
    diffDeletedInstanceIds: [100, 101],
    annotations: [
      { id: annId++, affectorId: 1, affectedIds: [102], type: ['AnnotationType_ZoneTransfer'], details: [{ key: 'zone_src', type: 'KeyValuePairValueType_int32', valueInt32: [31] }, { key: 'zone_dest', valueInt32: [28] }, { key: 'category', valueString: ['PlayLand'] }] },
      { id: annId++, affectorId: 1, affectedIds: [103], type: ['AnnotationType_ZoneTransfer'], details: [{ key: 'zone_src', valueInt32: [31] }, { key: 'zone_dest', valueInt32: [27] }, { key: 'category', valueString: ['CastSpell'] }] },
    ],
  })], step()));
  // ход 2: соперник тянет (скрыто), играет существо 3001 и убивает моё заклинанием 3002
  L.push(hdr('6:08:20', 'GreToClientEvent'));
  // многострочная запись: проверка склейки (JSON с переводами строк)
  L.push(JSON.stringify({ timestamp: String(step()), greToClientEvent: { greToClientMessages: [gsm(1, {
    gameInfo: { matchID: matchId, gameNumber: n },
    turnInfo: { turnNumber: 2, activePlayer: 2, phase: 'Phase_Beginning' },
    zones: [{ zoneId: 35, type: 'ZoneType_Hand', ownerSeatId: 2, objectInstanceIds: [200, 201, 202] }],
    annotations: [{ id: annId++, affectorId: 2, affectedIds: [202], type: ['AnnotationType_ZoneTransfer'], details: [{ key: 'zone_src', valueInt32: [36] }, { key: 'zone_dest', valueInt32: [35] }, { key: 'category', valueString: ['Draw'] }] }],
  })] } }, null, 2));
  L.push(hdr('6:08:25', 'GreToClientEvent'));
  L.push(gre([gsm(1, {
    gameInfo: { matchID: matchId, gameNumber: n },
    zones: [{ zoneId: 28, type: 'ZoneType_Battlefield', ownerSeatId: 0, objectInstanceIds: [102, 103, 300] }, { zoneId: 37, type: 'ZoneType_Graveyard', ownerSeatId: 2, objectInstanceIds: [301] }, { zoneId: 33, type: 'ZoneType_Graveyard', ownerSeatId: 1, objectInstanceIds: [104] }],
    gameObjects: [
      { instanceId: 300, grpId: 3001, type: 'GameObjectType_Card', zoneId: 28, visibility: 'Visibility_Public', ownerSeatId: 2, controllerSeatId: 2, cardTypes: ['CardType_Creature'], color: ['CardColor_Black'], power: { value: 3 }, toughness: { value: 3 } },
      { instanceId: 301, grpId: 3002, type: 'GameObjectType_Card', zoneId: 37, visibility: 'Visibility_Public', ownerSeatId: 2, controllerSeatId: 2, cardTypes: ['CardType_Instant'], color: ['CardColor_Black'] },
      { instanceId: 104, grpId: 1001, type: 'GameObjectType_Card', zoneId: 33, visibility: 'Visibility_Public', ownerSeatId: 1, controllerSeatId: 1, cardTypes: ['CardType_Creature'] },
      { instanceId: 302, grpId: 777, objectSourceGrpId: 3001, parentId: 300, type: 'GameObjectType_Ability', zoneId: 27, ownerSeatId: 2, controllerSeatId: 2 },
    ],
    diffDeletedInstanceIds: [103],
    annotations: [
      { id: annId++, affectorId: 2, affectedIds: [300], type: ['AnnotationType_ZoneTransfer'], details: [{ key: 'zone_src', valueInt32: [35] }, { key: 'zone_dest', valueInt32: [27] }, { key: 'category', valueString: ['CastSpell'] }] },
      { id: annId++, affectorId: 301, affectedIds: [104], type: ['AnnotationType_ZoneTransfer'], details: [{ key: 'zone_src', valueInt32: [28] }, { key: 'zone_dest', valueInt32: [33] }, { key: 'category', valueString: ['Destroy'] }] },
    ],
  })], step()));
  // ход 3: атака соперника, урон 3 мне
  L.push(hdr('6:08:40', 'GreToClientEvent'));
  L.push(gre([gsm(1, {
    gameInfo: { matchID: matchId, gameNumber: n },
    turnInfo: { turnNumber: 3, activePlayer: 2, phase: 'Phase_Combat' },
    players: [{ systemSeatNumber: 1, lifeTotal: 17 }, { systemSeatNumber: 2, lifeTotal: 20 }],
    gameObjects: [{ instanceId: 300, grpId: 3001, type: 'GameObjectType_Card', zoneId: 28, visibility: 'Visibility_Public', ownerSeatId: 2, controllerSeatId: 2, attackState: 'AttackState_Attacking', attackInfo: { targetId: 1 }, isTapped: true, power: { value: 3 }, toughness: { value: 3 } }],
    annotations: [{ id: annId++, affectorId: 300, affectedIds: [1], type: ['AnnotationType_DamageDealt'], details: [{ key: 'damage', valueInt32: [3] }] }],
  })], step()));
  // конец игры
  L.push(hdr('6:09:00', 'GreToClientEvent'));
  const last = n === 2;
  L.push(gre([gsm(1, {
    gameInfo: { matchID: matchId, gameNumber: n, stage: 'GameStage_GameOver', matchState: last ? 'MatchState_MatchComplete' : 'MatchState_GameComplete',
      results: [{ scope: 'MatchScope_Game', result: 'ResultType_WinLoss', winningTeamId: winner, reason: 'ResultReason_Game' }].concat(last ? [{ scope: 'MatchScope_Match', result: 'ResultType_WinLoss', winningTeamId: 2 }] : []) },
  })], step()));
  return L;
}

function build(file, opts = {}) {
  const L = ['Mono path[0] = ...', 'Initialize engine version: 2022.3', ''];
  const mid = opts.matchId || 'm-1';
  L.push(hdr('6:08:00', 'MatchGameRoomStateChangedEvent'));
  L.push(JSON.stringify({ timestamp: '1797525000000', matchGameRoomStateChangedEvent: { gameRoomInfo: { gameRoomConfig: { matchId: mid, reservedPlayers: [{ userId: 'u1', playerName: 'Me#1', systemSeatId: 1, teamId: 1, eventId: 'Traditional_Ladder' }, { userId: 'u2', playerName: 'Opp#2', systemSeatId: 2, teamId: 2, eventId: 'Traditional_Ladder' }] }, stateType: 'MatchGameRoomStateType_Playing' } } }));
  L.push('[UnityCrossThreadLogger]==> EventJoin {"id":"1","request":"{\\"a\\":1}"}');
  L.push(...game(mid, 1, 638700000000000000, 1));
  if (!opts.partial) {
    L.push(...game(mid, 2, 638700001000000000, 2));
    L.push(hdr('6:10:00', 'MatchGameRoomStateChangedEvent'));
    L.push(JSON.stringify({ matchGameRoomStateChangedEvent: { gameRoomInfo: { gameRoomConfig: { matchId: mid }, stateType: 'MatchGameRoomStateType_MatchCompleted', finalMatchResult: { matchId: mid, matchCompletedReason: 'MatchCompletedReasonType_Success', resultList: [{ scope: 'MatchScope_Game', result: 'ResultType_WinLoss', winningTeamId: 1 }, { scope: 'MatchScope_Match', result: 'ResultType_WinLoss', winningTeamId: 2 }] } } } }));
  }
  fs.writeFileSync(file, L.join('\r\n') + '\r\n');
}
module.exports = { build };
if (require.main === module) build(process.argv[2] || '/tmp/Player.log');
