/* 설정 → 데이터 → [엑셀로 내보내기] 연결 — 버튼을 누르면 xlsx-export.js 가 만든 바이트가 save_binary_file 로 간다 */
import {test, mock} from 'node:test';
import assert from 'node:assert/strict';
import {setupEnv} from '../helpers/env.js';
import XLSX from '../helpers/xlsx-lib.js';

mock.timers.enable({apis:['setTimeout','setInterval']});
const env = setupEnv();
env.window.XLSX = XLSX; globalThis.XLSX = XLSX;
const {S} = await import('../../src/state.js');
const {initBackup} = await import('../../src/backup.js');
initBackup();
const $ = id => env.document.getElementById(id);
const iso = min => new Date(Date.now() + min*60e3).toISOString();

test('설명 글과 버튼 이름', () => {
  const row = $('xlsx');
  assert.equal(row.querySelector('.set-lab').textContent, '엑셀로 내보내기');
  assert.equal(row.querySelector('.set-desc').textContent, '업무 목록을 보기 좋은 엑셀 파일로 저장합니다');
});

test('누르면 네 시트짜리(잘린 메모가 없으면 셋) xlsx 를 같은 파일 이름으로 저장하고 토스트', async () => {
  await env.resetS(); S.loaded = true;
  S.items.push({id:1, memo:'오늘 처리할 업무\n내용 한 줄', done:false, f:{due:iso(-30)}, contacts:[{who:'김가상', org:'가상과', phone:'02-000-0000', email:''}], ids:[], subs:[], files:[]});
  S.items.push({id:2, memo:'분류 대기(빠진다)', done:false, f:{}, contacts:[], ids:[], subs:[], files:[]});
  let got = null;
  env.onInvoke('save_binary_file', (data, o) => { got = {data, suggestedName:decodeURIComponent(o.headers['x-file-name'])}; return true; });
  $('xlsx').click(); await env.flush(6);
  assert.ok(got, 'save_binary_file 호출');
  assert.match(got.suggestedName, /^뭐하려했더라_업무목록_\d{8}\.xlsx$/);
  assert.ok(got.data instanceof Uint8Array && got.data.length > 1000, '바이트 그대로(0바이트 아님 — F14 · JSON 숫자 배열로 풀지 않는다)');
  const wb = XLSX.read(new Uint8Array(got.data), {type:'array'});
  assert.deepEqual(wb.SheetNames, ['업무 목록','연락처·파일','원자료']);
  assert.equal(XLSX.utils.sheet_to_json(wb.Sheets['원자료']).length, 1, '분류 대기는 빠진다');
  assert.ok(env.document.body.textContent.includes('XLSX 파일을 저장했습니다'));
});

test('내보낼 업무가 없으면 예전과 같은 안내', async () => {
  await env.resetS(); S.loaded = true;
  S.items.push({id:3, memo:'분류 대기', done:false, f:{}, contacts:[], ids:[], subs:[], files:[]});
  $('xlsx').click(); await env.flush(6);
  assert.deepEqual(env.alerts, ['내보낼 항목이 없습니다 (오늘 처리·진행 중·완료된 업무만 내보냅니다).']);
  assert.ok(!env.invokeCalls.some(c => c.cmd === 'save_binary_file'));
});

test('업무가 500건 이상이면 만들기 전에 "만드는 중" 토스트를 먼저 띄운다', async () => {
  await env.resetS(); S.loaded = true;
  for(let i = 0; i < 500; i++) S.items.push({id:100+i, memo:`가상 업무 ${i}`, done:true, doneAt:Date.now(), f:{}, contacts:[], ids:[], subs:[], files:[]});
  let got = null, toastAtSave = null;
  env.onInvoke('save_binary_file', data => { got = {data}; toastAtSave = $('toast-msg').textContent; return true; });
  $('xlsx').click(); await env.flush(6);
  assert.equal($('toast-msg').textContent, '엑셀 파일을 만드는 중입니다…');
  assert.equal(got, null, '아직 만들기 전(그릴 틈)');
  mock.timers.tick(30); await env.flush(6);
  assert.ok(got && got.data.length > 0);
  assert.equal(toastAtSave, '엑셀 파일을 만드는 중입니다…');
  assert.equal($('toast-msg').textContent, 'XLSX 파일을 저장했습니다');
});

/* 2026-12-22: 업무가 많으면 뒤 스레드(xlsx-worker.js)에서 만든다 — 그동안 화면이 멈추지 않고, 또 눌러도 한 번만 만든다 */
test('500건 이상: 워커가 만든 바이트를 저장하고, 만드는 동안 또 눌러도 한 번만. 워커가 실패하면 화면에서 만든다', async () => {
  await env.resetS(); S.loaded = true;
  for(let i = 0; i < 500; i++) S.items.push({id:100+i, memo:`가상 업무 ${i}`, done:true, doneAt:Date.now(), f:{}, contacts:[], ids:[], subs:[], files:[]});
  const made = [], got = [];
  globalThis.Worker = class { constructor(u){ this.u = u; made.push(this); } postMessage(m){ this.m = m; } terminate(){ this.dead = true; } };
  env.onInvoke('save_binary_file', data => { got.push(data); return true; });
  try{
    $('xlsx').click(); await env.flush(3); mock.timers.tick(30); await env.flush(3);
    $('xlsx').click(); await env.flush(3); mock.timers.tick(30); await env.flush(3);
    assert.equal(made.length, 1, '만드는 중에는 다시 만들지 않는다');
    assert.equal(made[0].u, 'xlsx-worker.js');
    assert.equal(made[0].m.items.length, 500); assert.equal(typeof made[0].m.mode, 'string');
    const bytes = new Uint8Array([1,2,3]);
    made[0].onmessage({data:{bytes}}); await env.flush(6);
    assert.equal(got[0], bytes); assert.equal(made[0].dead, true);
    $('xlsx').click(); await env.flush(3); mock.timers.tick(30); await env.flush(3);
    assert.equal(made.length, 2, '끝난 뒤에는 다시 된다');
    made[1].onmessage({data:{error:'못 읽음'}}); await env.flush(6);
    assert.ok(got[1].length > 1000, '화면에서 만든 파일');
  } finally { delete globalThis.Worker; }
});

test('워커가 답 없이 멈추면 끝내고 화면에서 만든다 · 단계 알림이 오는 동안은 기다린다 · messageerror 도 받는다', async () => {
  await env.resetS(); S.loaded = true;
  for(let i = 0; i < 500; i++) S.items.push({id:100+i, memo:`가상 업무 ${i}`, done:true, doneAt:Date.now(), f:{}, contacts:[], ids:[], subs:[], files:[]});
  const made = [], got = [];
  globalThis.Worker = class { constructor(){ made.push(this); } postMessage(){} terminate(){ this.dead = true; } };
  env.onInvoke('save_binary_file', data => { got.push(data); return true; });
  const press = async () => { $('xlsx').click(); await env.flush(3); mock.timers.tick(30); await env.flush(3); };
  try{
    await press();
    for(let k = 0; k < 5; k++){ mock.timers.tick(100e3); await env.flush(3); assert.ok(!made[0].dead, '느려도 나아가고 있으면 기다린다'); made[0].onmessage({data:{step:1}}); }
    assert.equal(got.length, 0);
    mock.timers.tick(121e3); await env.flush(8);
    assert.equal(made[0].dead, true); assert.equal(got.length, 1); assert.ok(got[0].length > 1000);
    made[0].onmessage({data:{bytes:new Uint8Array(3)}}); await env.flush(6);
    assert.equal(got.length, 1, '늦게 온 답은 버린다');
    await press(); assert.equal(made.length, 2, '다시 내보낼 수 있다');
    made[1].onmessageerror({}); await env.flush(8);
    assert.equal(made[1].dead, true); assert.equal(got.length, 2);
  } finally { delete globalThis.Worker; }
});
