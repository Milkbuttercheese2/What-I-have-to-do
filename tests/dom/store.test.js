/* STORE 저장 파사드 — F1 게이트 · 단일비행 큐 · load() 핸드오프 */
import {test, mock} from 'node:test';
import assert from 'node:assert/strict';
import {setupEnv} from '../helpers/env.js';

mock.timers.enable({apis:['setTimeout','setInterval']});
const env = setupEnv();
const {S} = await import('../../src/state.js');
const {STORE} = await import('../../src/store.js');

test('F1 게이트: 로드 전 saveAll은 invoke를 한 번도 부르지 않는다', async () => {
  await env.resetS();                       // loaded=false
  await STORE.saveAll([{id:1}]);
  await env.flush();
  assert.equal(env.invokeCalls.length, 0);
});

test('정상 저장: save_all 1회, items 전달', async () => {
  await env.resetS(); S.loaded = true;
  const items = [{id:1, memo:'a'}];
  await STORE.saveAll(items);
  await STORE._saving;                      // 큐 비행 완료 대기
  const calls = env.invokeCalls.filter(c=>c.cmd==='save_all');
  assert.equal(calls.length, 1);
  // v3.3.7 번호표 + v3.6.0 증분 저장(지워 없앤 완료 업무 id — 여기선 없으므로 빈 목록)
  assert.deepEqual(calls[0].args, {items, deletedDone:[], baseVersion:S.dataVersion});
});

test('단일비행 last-wins: 비행 중 들어온 A,B,C 중 실제 저장은 [첫번째, 마지막]', async () => {
  await env.resetS(); S.loaded = true;
  const gates = [];
  env.onInvoke('save_all', () => new Promise(r => gates.push(r)));
  const A=[{id:1}], B=[{id:2}], C=[{id:3}];
  STORE.saveAll(A);                         // 비행 시작
  STORE.saveAll(B);                         // pending에 덮임
  STORE.saveAll(C);                         // B를 덮음 → last-wins
  const p = STORE._saving;
  // 첫 비행 해제 → 루프가 C로 두 번째 invoke를 만들므로 gate가 다시 생긴다.
  // 새 gate가 생길 때마다 해제하며 큐가 마를 때까지 반복.
  for(let i=0; i<10 && STORE._saving; i++){
    while(gates.length) gates.shift()();
    await env.flush();
  }
  await p;
  const saved = env.invokeCalls.filter(c=>c.cmd==='save_all').map(c=>c.args.items);
  assert.deepEqual(saved, [A, C]);
});

/* P7: save_all 은 이제 Rust 화면 스레드가 아니라 작업 스레드에서 돈다 — 화면 스레드가 지켜 주던 '도착 순서'가 없으므로
   저장 순서는 프런트가 한 번에 하나만 보내는 것으로만 지켜진다. 저장·실패 재시도·종료 플러시가 섞여도
   save_all 이 동시에 둘 이상 날아가지 않는지 본다(둘이면 나중에 보낸 옛 내용이 먼저 보낸 새 내용을 덮을 수 있다). */
test('save_all 은 어떤 경로로 들어와도 동시에 하나만 날아간다 (저장·재시도·flush 섞어도)', async () => {
  await env.resetS(); S.loaded = true;
  let inFlight=0, maxInFlight=0, n=0;
  const gates=[];
  env.onInvoke('save_all', () => { inFlight++; maxInFlight=Math.max(maxInFlight,inFlight); n++;
    const fail = n===2;                                   // 두 번째는 실패 → 재시도 경로
    return new Promise((res,rej)=>gates.push(()=>{ inFlight--; fail ? rej(new Error('잠김')) : res({kind:'Saved', version:n}); })); });
  for(let i=1;i<=5;i++) STORE.saveAll([{id:i}]);
  const fl = STORE.flush();
  for(let i=0;i<20;i++){ while(gates.length) gates.shift()(); await env.flush(); mock.timers.tick(1000); STORE.saveAll([{id:100+i%3}]); }
  for(let i=0;i<60 && (STORE._saving || STORE._pending || gates.length);i++){   // 다 비울 때까지(재시도 타이머 포함)
    while(gates.length) gates.shift()(); await env.flush(); mock.timers.tick(31000); await env.flush();
  }
  await fl;
  assert.equal(maxInFlight, 1, '동시에 둘 이상 날아가면 안 된다');
  assert.ok(n>=3, '실패 뒤 재시도까지 돌았다');
  env.onInvoke('save_all', () => undefined);
});

test('저장 실패: _saving 복구 → 다음 저장 정상', async () => {
  await env.resetS(); S.loaded = true;
  env.onInvoke('save_all', () => { throw new Error('disk'); });
  await STORE.saveAll([{id:1}]);
  await STORE._saving; await env.flush();
  assert.equal(STORE._saving, null);
  // 회복 확인
  env.onInvoke('save_all', () => undefined);
  await STORE.saveAll([{id:2}]);
  await STORE._saving;
  assert.equal(env.invokeCalls.filter(c=>c.cmd==='save_all').length, 2);
});

test('load(): S.imported 4종을 채우고 items 반환, 비배열 items는 []', async () => {
  await env.resetS();
  const state = {
    items:[{id:9}], fields:[{key:'received'}], presets:[{id:'p1'}],
    idKinds:['계약번호'], settings:{alarmOn:false},
  };
  env.onInvoke('load_all', () => state);
  const items = await STORE.load();
  assert.deepEqual(items, state.items);
  assert.equal(S.imported.fields, state.fields);
  assert.equal(S.imported.presets, state.presets);
  assert.equal(S.imported.idKinds, state.idKinds);
  assert.equal(S.imported.settings, state.settings);

  env.onInvoke('load_all', () => ({items:'nope'}));
  assert.deepEqual(await STORE.load(), []);
});

test('save*: F1 게이트 공유 + 호출 형태', async () => {
  await env.resetS();                       // loaded=false → 전부 차단
  STORE.saveFields([1]); STORE.savePresets([2]); STORE.saveIdKinds([3]); STORE.saveSettings({a:1});
  await env.flush();
  assert.equal(env.invokeCalls.length, 0);
  S.loaded = true;
  STORE.saveFields([1]); STORE.savePresets([2]); STORE.saveIdKinds([3]); STORE.saveSettings({a:1});
  await env.flush();
  assert.deepEqual(env.invokeCalls.map(c=>c.cmd),
    ['save_fields','save_presets','save_id_kinds','save_settings']);
  assert.deepEqual(env.invokeCalls[2].args, {idKinds:[3]});
});

/* ── v3.3.4 저장 실패 복구 ──────────────────────────────────────────────
   예전엔 실패한 배치를 버렸다(_pending 을 비운 뒤 invoke, catch 는 경고만).
   화면엔 변경이 남으니 사용자는 저장된 줄 알고 계속 일하다 앱을 닫았고,
   그 사이 작업분이 통째로 사라졌다. */

test('실패한 배치를 버리지 않고 대기열에 되돌린 뒤 재시도해서 결국 저장한다', async () => {
  await env.resetS(); S.loaded = true;
  let fail = true;
  env.onInvoke('save_all', () => { if(fail) throw new Error('lock'); });
  const items = [{id:1, memo:'잠긴 동안 친 내용'}];
  await STORE.saveAll(items);
  await env.flush();
  assert.equal(STORE._pending, items, '실패한 배치가 대기열에 남아 있어야 함');
  assert.ok(env.document.getElementById('saveAlert').classList.contains('on'), '실패는 눈에 보이게');

  fail = false;
  mock.timers.tick(1000);                       // 첫 재시도(1초)
  await STORE._saving; await env.flush();
  const calls = env.invokeCalls.filter(c=>c.cmd==='save_all');
  assert.equal(calls.length, 2, '재시도로 두 번째 저장이 일어나야 함');
  assert.deepEqual(calls[1].args.items, items);
  assert.equal(STORE._pending, null, '성공하면 대기열이 비어야 함');
  assert.equal(env.document.getElementById('saveAlert').classList.contains('on'), false);
});

test('재시도 대기 중 더 새 배치가 오면 그쪽만 저장한다 (전체 교체 저장이므로)', async () => {
  await env.resetS(); S.loaded = true;
  let fail = true;
  env.onInvoke('save_all', () => { if(fail) throw new Error('lock'); });
  await STORE.saveAll([{id:1}]);
  await env.flush();
  fail = false;
  const newer = [{id:1},{id:2}];
  await STORE.saveAll(newer);                   // 실패분을 포함하는 최신 스냅샷
  await STORE._saving; await env.flush();
  const saved = env.invokeCalls.filter(c=>c.cmd==='save_all').map(c=>c.args.items);
  assert.deepEqual(saved[saved.length-1], newer);
  assert.equal(STORE._pending, null);
  mock.timers.tick(60000);                      // 남은 재시도 타이머가 있어도 헛돌지 않아야
  await env.flush();
  assert.equal(env.invokeCalls.filter(c=>c.cmd==='save_all').length, saved.length);
});

test('flush(): 대기 중인 것을 즉시 밀어 넣고 전부 기록됐는지 알려준다 (종료 경로)', async () => {
  await env.resetS(); S.loaded = true;
  let fail = true;
  env.onInvoke('save_all', () => { if(fail) throw new Error('lock'); });
  await STORE.saveAll([{id:7}]);
  await env.flush();
  assert.equal(await STORE.flush(), false, '아직 못 썼으면 false');

  fail = false;
  assert.equal(await STORE.flush(), true, '기록에 성공하면 true');
  assert.equal(STORE._pending, null);
});

test('연속 실패가 이어지면 DB 를 건너뛰고 비상 덤프를 남긴다', async () => {
  await env.resetS(); S.loaded = true;
  env.onInvoke('save_all', () => { throw new Error('lock'); });
  env.onInvoke('emergency_dump', () => 'C:/데이터/emergency/wmhh_emergency_20260802_120000.json');
  S.items = [{id:1, memo:'지켜야 할 내용'}];
  await STORE.saveAll(S.items);
  await env.flush();
  assert.equal(env.invokeCalls.filter(c=>c.cmd==='emergency_dump').length, 0, '1회 실패로는 덤프하지 않는다');

  mock.timers.tick(1000); await STORE._saving; await env.flush();   // 2회
  mock.timers.tick(2000); await STORE._saving; await env.flush();   // 3회 → 덤프
  const dumps = env.invokeCalls.filter(c=>c.cmd==='emergency_dump');
  assert.equal(dumps.length, 1);
  const payload = JSON.parse(dumps[0].args.json);
  assert.equal(payload.v, 5, '평범한 JSON 백업과 같은 형태여야 [백업에서 복원]으로 복원된다');
  assert.deepEqual(payload.items, S.items);
  assert.equal(payload.settings.captureDraft, '', '임시 상태는 백업 왕복 계약대로 제외');
  assert.match(env.document.getElementById('saveAlertDump').textContent, /emergency/);

  // 뒷정리: 성공시켜 재시도 타이머·실패 카운터를 되돌린다
  env.onInvoke('save_all', () => undefined);
  await STORE.flush();
  assert.equal(env.document.getElementById('saveAlert').classList.contains('on'), false);
});

/* ── v3.3.7 번호표: 낡은 화면이 최신 데이터를 덮지 못하게 ──────────────────
   실제 사고: 7월 21일 상태를 들고 있던 화면이 오늘 저장을 하자, 저장이 전체
   교체라 그 뒤에 쌓인 업무가 통째로 사라졌다(07-23·08-02 두 차례). */

test('load(): 번호표를 받아 S.dataVersion 에 담는다', async () => {
  await env.resetS();
  env.onInvoke('load_all', () => ({items:[], dataVersion:42}));
  await STORE.load();
  assert.equal(S.dataVersion, 42);
});

test('저장 성공: Rust 가 준 새 번호로 갱신한다 (안 하면 다음 저장부터 전부 거절된다)', async () => {
  await env.resetS(); S.loaded = true; S.dataVersion = 7;
  env.onInvoke('save_all', () => ({kind:'Saved', version:8}));
  await STORE.saveAll([{id:1}]);
  await STORE._saving;
  assert.equal(S.dataVersion, 8);
  assert.equal(env.invokeCalls.find(c=>c.cmd==='save_all').args.baseVersion, 7);
});

test('거절(Stale): 재시도하지 않고, 화면 내용을 파일로 남긴다', async () => {
  await env.resetS(); S.loaded = true; S.dataVersion = 3;
  S.items = [{id:1, memo:'낡은 화면의 내용'}];
  env.onInvoke('save_all', () => ({kind:'Stale', expected:3, current:99}));
  env.onInvoke('emergency_dump', () => 'C:/데이터/emergency/wmhh_emergency_x.json');
  // jsdom 의 location.reload 는 교체가 막혀 있어(non-configurable) 관측하지 않는다.
  // 여기서 검증할 것은 '아무것도 잃지 않고, 낡은 내용을 다시 밀지 않는다' 세 가지다.

  await STORE.saveAll(S.items);
  await STORE._saving; await env.flush(); await env.flush();

  const dumps = env.invokeCalls.filter(c=>c.cmd==='emergency_dump');
  assert.equal(dumps.length, 1, '거절당한 화면 내용은 파일로 남아야 한다');
  assert.deepEqual(JSON.parse(dumps[0].args.json).items, S.items);
  assert.equal(STORE._pending, null, '거절은 재시도 대상이 아니다 — 같은 낡은 내용을 다시 밀면 안 된다');
  assert.equal(env.invokeCalls.filter(c=>c.cmd==='save_all').length, 1, '거절 뒤 재시도 저장이 없어야 한다');
  assert.equal(env.document.getElementById('saveAlert').classList.contains('on'), false,
    '거절은 저장 실패가 아니므로 실패 배너를 켜지 않는다');
});

test('첫 로드는 일시적 실패를 삼키고 재시도한다 — 마지막에 성공하면 경고 없이 진행 (v3.4.1)', async () => {
  await env.resetS();
  let n = 0;
  env.onInvoke('load_all', () => {
    n++;
    if (n < 3) throw new Error('database is locked');      // 종료 직후 재실행의 잠금 재현
    return {items: [{id: 1, memo: '살아있는 데이터'}], dataVersion: 7};
  });
  const p = STORE.load();
  for(let i=0;i<8;i++){ await env.flush(1); mock.timers.tick(400); }   // 재시도 대기(400ms) 진행
  const items = await p;
  assert.equal(n, 3, '실패한 만큼 다시 물어봐야 한다');
  assert.equal(items.length, 1);
  assert.equal(items[0].memo, '살아있는 데이터');
});

test('네 번 모두 실패하면 그때는 에러를 올린다 (진짜 문제는 숨기지 않는다)', async () => {
  await env.resetS();
  let n = 0;
  env.onInvoke('load_all', () => { n++; throw new Error('진짜 손상'); });
  const p = STORE.load();
  const caught = p.then(()=>null, e=>e);
  for(let i=0;i<10;i++){ await env.flush(1); mock.timers.tick(400); }
  const err = await caught;
  assert.match(String(err), /진짜 손상/);
  assert.equal(n, 4);
});

test('사이드카 저장도 실패하면 재시도한다 — 마지막 값만, 성공하면 대기 해제 (v3.4.2)', async () => {
  await env.resetS(); S.loaded = true;
  let n = 0;
  env.onInvoke('save_phonebook', () => { n++; if (n < 3) throw new Error('database is locked'); return null; });
  STORE.savePhonebook([{id:1, who:'김철수', org:'행정과', phone:'010-1'}]);
  for(let i=0;i<8;i++){ await env.flush(1); mock.timers.tick(30000); }
  assert.equal(n, 3, '일시적 실패는 다시 시도해야 한다');
  assert.ok(env.document.getElementById('saveAlert').classList.contains('on'), '실패 동안 배너는 켜져 있다');
});

test('사이드카 재시도는 최신 값만 보낸다 (중간 값을 다시 밀지 않는다)', async () => {
  await env.resetS(); S.loaded = true;
  const sent = [];
  let n = 0;
  env.onInvoke('save_settings', a => { n++; sent.push(a.settings.mark); if (n === 1) throw new Error('locked'); return null; });
  STORE.saveSettings({mark:'첫값'});
  await env.flush(1);
  STORE.saveSettings({mark:'나중값'});          // 재시도 대기 중 새 값이 들어옴
  for(let i=0;i<6;i++){ await env.flush(1); mock.timers.tick(30000); }
  assert.equal(sent[0], '첫값');
  assert.ok(!sent.slice(1).includes('첫값'), '낡은 값을 다시 보내지 않는다');
  assert.ok(sent.includes('나중값'));
});

test('flush(): 재시도를 기다리던 사이드카도 종료 전에 밀어 넣는다', async () => {
  await env.resetS(); S.loaded = true;
  let n = 0;
  env.onInvoke('save_phonebook', () => { n++; if (n === 1) throw new Error('locked'); return null; });
  env.onInvoke('save_all', () => ({kind:'Saved', version: 1}));
  STORE.savePhonebook([{id:2, who:'이영희', org:'세무과', phone:'010-2'}]);
  await env.flush(1);                          // 첫 시도 실패 → 재시도 대기 상태
  await STORE.flush();                         // 종료 경로
  assert.equal(n, 2, '종료 시 한 번 더 밀어 넣어야 한다');
});

/* ── v3.6.0 증분 저장: 완료 업무는 다시 쓰지 않는다 ─────────────────────────────
   저장 비용이 누적 업무 수가 아니라 '지금 다루는 업무 수'에만 비례하게 하는 장치.
   깨지면 조용한 데이터 손실이 되므로 계약을 여기서 못박는다. */

test('평소 저장: 완료 업무는 아예 보내지 않는다 (비용이 활성 건수에만 비례)', async () => {
  await env.resetS(); S.loaded = true;
  const items = [{id:1, memo:'활성'}, {id:2, memo:'완료', done:true}, {id:3, memo:'활성2'}];
  await STORE.saveAll(items);
  await STORE._saving;
  const sent = env.invokeCalls.filter(c=>c.cmd==='save_all')[0].args;
  assert.deepEqual(sent.items.map(it=>it.id), [1,3], '완료 업무는 실리지 않는다');
  assert.deepEqual(sent.deletedDone, []);
});

test('완료 체크: 그 업무는 done=true 로 실려 간다 (변화가 저장에 반영되도록)', async () => {
  const {toggleDone} = await import('../../src/state.js');
  await env.resetS(); S.loaded = true;
  const it = {id:1, memo:'a', done:false};
  const items = [it, {id:2, memo:'옛 완료', done:true}];
  toggleDone(it);                                  // 완료 처리 → doneDirty 에 표시
  await STORE.saveAll(items);
  await STORE._saving;
  const sent = env.invokeCalls.filter(c=>c.cmd==='save_all')[0].args;
  assert.deepEqual(sent.items.map(x=>x.id), [1], '방금 완료된 것만 실린다(옛 완료는 그대로 둔다)');
  assert.equal(sent.items[0].done, true);
  assert.deepEqual(sent.deletedDone, []);
});

test('완료 업무 삭제: 목록엔 없고 deletedDone 에 id 만 실린다', async () => {
  const {markDoneRemoved} = await import('../../src/state.js');
  await env.resetS(); S.loaded = true;
  const gone = {id:2, memo:'지울 완료', done:true};
  markDoneRemoved(gone);                           // 삭제 표시 후 목록에서 빠짐
  await STORE.saveAll([{id:1, memo:'활성'}]);
  await STORE._saving;
  const sent = env.invokeCalls.filter(c=>c.cmd==='save_all')[0].args;
  assert.deepEqual(sent.items.map(x=>x.id), [1]);
  assert.deepEqual(sent.deletedDone, [2], '지웠다는 사실은 따로 알려야 한다');
});

test('저장 실패: 완료 업무 표시가 유실되지 않고 재시도에 다시 실린다', async () => {
  const {toggleDone} = await import('../../src/state.js');
  await env.resetS(); S.loaded = true;
  const it = {id:1, memo:'a', done:false};
  toggleDone(it);
  env.onInvoke('save_all', () => { throw new Error('디스크 오류'); });
  await STORE.saveAll([it]);
  await STORE._saving;
  assert.ok(S.doneDirty.has(1), '실패했으면 표시를 지우면 안 된다 — 지우면 그 변화가 영영 저장되지 않는다');

  env.onInvoke('save_all', () => ({kind:'Saved', version:1}));
  mock.timers.tick(2000);                          // 재시도 타이머
  await STORE._saving;
  assert.equal(S.doneDirty.has(1), false, '성공하면 지운다');
});

/* v3.8.25: 사이드카 저장은 Rust 에서 화면 스레드 밖에서 돌아 도착 순서가 보장되지 않는다 —
   종류마다 한 번에 하나만 보내고, 보내는 중에 들어온 값은 끝난 뒤 최신 것 하나로 보낸다 */
test('사이드카 저장: 같은 종류는 한 번에 하나, 비행 중 들어온 값은 최신 하나만 이어서', async () => {
  await env.resetS(); S.loaded = true;
  const gates = [];
  env.onInvoke('save_settings', () => new Promise(r => gates.push(r)));
  STORE.saveSettings({n:1});
  STORE.saveSettings({n:2});
  STORE.saveSettings({n:3});
  await env.flush();
  let sent = env.invokeCalls.filter(c=>c.cmd==='save_settings').map(c=>c.args.settings.n);
  assert.deepEqual(sent, [1], '첫 저장이 끝나기 전엔 더 보내지 않는다');
  STORE.savePresets([{x:1}]);                 // 다른 종류는 기다리지 않는다
  await env.flush();
  assert.equal(env.invokeCalls.filter(c=>c.cmd==='save_presets').length, 1);
  gates.shift()();
  await env.flush();
  sent = env.invokeCalls.filter(c=>c.cmd==='save_settings').map(c=>c.args.settings.n);
  assert.deepEqual(sent, [1, 3], '끝난 뒤 최신 값 하나만');
  gates.shift()();
  await env.flush();
  assert.equal(env.invokeCalls.filter(c=>c.cmd==='save_settings').length, 2, '더는 보내지 않는다');
  env.onInvoke('save_settings', () => null);
});

/* 점검 라운드 3: 종료 플러시가 '보내는 중'인 사이드카(설정·전화번호부 …)를 기다리지 않고 최신 값을 또 보내면, 같은 표에 대한 저장 둘이
   동시에 날아간다 — Rust 는 이 저장들을 화면 스레드 밖에서 돌려 도착 순서가 보장되지 않으므로(v3.8.25) 옛 값이 새 값을 덮을 수 있다.
   flush 도 '종류마다 한 번에 하나' 규칙을 지켜야 한다: 보내는 중인 것이 끝난 뒤 최신 값을 보낸다. */
test('flush(): 보내는 중인 사이드카가 있으면 끝나기를 기다렸다가 최신 값을 보낸다(같은 종류를 동시에 두 번 보내지 않는다)', async () => {
  await env.resetS(); S.loaded = true;
  const gates = [], order = [];
  let inFlight = 0, maxInFlight = 0;
  env.onInvoke('save_settings', a => { inFlight++; maxInFlight = Math.max(maxInFlight, inFlight);
    return new Promise(r => gates.push(() => { inFlight--; order.push(a.settings.n); r(null); })); });
  env.onInvoke('save_all', () => ({kind:'Saved', version:1}));
  STORE.saveSettings({n:1});                    // 보내는 중
  await env.flush();
  STORE.saveSettings({n:2});                    // 보내는 동안 바뀐 값 — 끝나면 이어서 보낼 몫
  const done = STORE.flush();                   // 그 사이 종료
  await env.flush();
  assert.equal(maxInFlight, 1, '같은 종류를 동시에 두 번 보내지 않는다');
  for(let i=0; i<6 && gates.length; i++){ gates.shift()(); await env.flush(); }
  assert.equal(await done, true);
  assert.deepEqual(order, [1, 2], '마지막에 쓰인 것이 최신 값');
  assert.equal(maxInFlight, 1);
  env.onInvoke('save_settings', () => null);
});

/* 2026-12-22 성능·디버깅 점검: 저장이 날아가 있는 동안 **같은 업무**가 또 바뀌면(되살렸다가 바로 다시 완료, 완료했다가 바로 삭제)
   그 표시까지 지워졌다 — 다음 저장이 그 업무를 빼고 보내므로, Rust 는 앞 저장이 '미완료'로 써 둔 행을 지우고 다시 넣지 않는다(업무가 DB 에서 사라짐). */
function gatedSaves(){
  const sent=[], gates=[];
  env.onInvoke('save_all', a=>{ sent.push(JSON.parse(JSON.stringify(a))); return new Promise((ok, no)=>gates.push({ok:()=>ok({kind:'Saved', version:sent.length}), no:()=>no(new Error('잠김'))})); });
  return {sent, gates};
}
test('저장이 날아가 있는 동안 되살린 업무를 다시 완료하면 다음 저장에 완료로 실린다', async () => {
  const {toggleDone} = await import('../../src/state.js');
  await env.resetS(); S.loaded = true; S.doneDirty.clear();
  const {sent, gates} = gatedSaves();
  const it = {id:1, memo:'a', done:true, doneAt:1};
  toggleDone(it); const p = STORE.saveAll([it]);      // 되살림 → 저장 1 이 날아감
  toggleDone(it); STORE.saveAll([it]);                // [실행 취소] — 저장 1 이 끝나기 전
  gates.shift().ok(); await env.flush();
  assert.equal(sent.length, 2);
  assert.deepEqual(sent[0].items.map(x=>[x.id, x.done]), [[1, false]]);
  assert.deepEqual(sent[1].items.map(x=>[x.id, x.done]), [[1, true]], '빠지면 DB 에서 사라진다');
  gates.shift().ok(); await p;
  assert.equal(S.doneDirty.size, 0, '다 저장했으면 표시도 비운다');
});
test('저장이 날아가 있는 동안 방금 완료한 업무를 지우면 다음 저장의 deletedDone 에 실린다', async () => {
  const {toggleDone, markDoneRemoved} = await import('../../src/state.js');
  await env.resetS(); S.loaded = true; S.doneDirty.clear();
  const {sent, gates} = gatedSaves();
  const it = {id:7, memo:'a', done:false};
  toggleDone(it); const p = STORE.saveAll([it]);
  markDoneRemoved(it); STORE.saveAll([]);
  gates.shift().ok(); await env.flush();
  assert.deepEqual(sent[1].deletedDone, [7], '빠지면 지운 업무가 다음 시작에 되살아난다');
  gates.shift().ok(); await p;
  assert.equal(S.doneDirty.size, 0);
  env.onInvoke('save_all', () => ({kind:'Saved', version:1}));
});
