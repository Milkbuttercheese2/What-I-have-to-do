/* 앱 밖에서 옮긴 파일의 링크 따라가기(src/linkfollow.js — 찾는 일은 Rust linkids.rs) · 링크 줄의 [찾기] 메뉴(파일·폴더) */
import {test, mock} from 'node:test';
import assert from 'node:assert/strict';
import {setupEnv} from '../helpers/env.js';

mock.timers.enable({apis:['setTimeout','setInterval']});
const env = setupEnv();
const {S, newId} = await import('../../src/state.js');
const {initToast} = await import('../../src/dom-utils.js');
const {initForm, openForm, closeForm} = await import('../../src/form.js');
const {initRender} = await import('../../src/render.js');
const {openPath, revealPath} = await import('../../src/store.js');
const {closeTop, isOpen} = await import('../../src/modals.js');
const {initLinkFollow, followLinks} = await import('../../src/linkfollow.js');
const docs = await import('../../src/docs.js');
initToast(); initRender(); initForm(); docs.initDocs(); initLinkFollow();
env.document.addEventListener('keydown', e => { if(e.key==='Escape') closeTop(); });      // main.js 와 같은 배선

const $ = id => env.document.getElementById(id);
const mk = o => Object.assign({id:newId(), memo:'업무', owner:'', done:false, doneAt:null, staged:false, f:{}, contacts:[], ids:[], subs:[], files:[], al:{}, recur:null, recurId:null}, o);
let asked = [], table = {};
async function fresh(){
  if(isOpen('formPanel')) closeForm();
  await env.resetS(); S.loaded = true; S.doneDirty.clear(); asked = []; table = {}; $('toast').classList.remove('on');
  env.onInvoke('save_all', () => ({kind:'Saved', version:1}));
  env.onInvoke('link_find_moved', a => { asked.push(a); return a.paths.filter(p => table[p]).map(p => ({from:p, to:table[p], back:false, who:[]})); });
}
const saves = () => env.invokeCalls.filter(c => c.cmd === 'save_all').map(c => c.args);

test('옮긴 파일: 진행·완료·임시저장분의 링크가 모두 새 자리로, 폴더는 안의 링크까지, 저장은 한 번 · 알림 한 번', async () => {
  await fresh();
  const A = 'C:\\가\\a.hwp', F = 'C:\\가\\사업';
  const live = mk({files:[A, 'C:\\그대로.txt']}), done = mk({done:true, doneAt:1, files:['c:/가/A.hwp', F+'\\b.pdf']}), other = mk({files:['C:\\x.txt']});
  S.items = [live, done, other];
  S.settings.formDrafts = {[live.id]:{at:1, data:{memo:'쓰던 글', files:[A]}}, new:{at:1, data:{memo:'새', files:[F]}}};
  table = {[A]:'D:\\나\\새 이름.hwp', 'c:/가/A.hwp':'D:\\나\\새 이름.hwp', [F]:'C:\\끝\\사업'};
  assert.equal(await followLinks(), 4, '업무 링크 3개 + 새 업무 임시저장분 1개(진행 업무의 임시저장분은 같은 링크)');
  assert.deepEqual([...asked[0].paths].sort(), [A, 'C:\\그대로.txt', 'c:/가/A.hwp', F+'\\b.pdf', 'C:\\x.txt', F].sort(), '진행·완료·임시저장분의 링크를 모두 묻는다');
  assert.deepEqual(live.files, ['D:\\나\\새 이름.hwp', 'C:\\그대로.txt']);
  assert.deepEqual(done.files, ['D:\\나\\새 이름.hwp', 'C:\\끝\\사업\\b.pdf']);
  assert.deepEqual(S.settings.formDrafts[live.id].data, {memo:'쓰던 글', files:['D:\\나\\새 이름.hwp']});
  assert.deepEqual(S.settings.formDrafts.new.data.files, ['C:\\끝\\사업']);
  await env.flush();
  assert.equal(saves().length, 1); assert.ok(saves()[0].items.some(x => x.id === done.id), '완료 업무도 저장에 실린다');
  assert.equal($('toast-msg').textContent, '옮긴 파일을 찾아 링크 4개를 고쳤습니다');
});

test('폴더와 그 안 파일이 함께 바뀌면 파일은 자기 자리로, 나머지는 폴더를 따라 · 바뀐 것 없으면 저장도 알림도 없다', async () => {
  await fresh();
  const F = 'C:\\가', it = mk({files:[F, F+'\\a.txt', F+'\\b.txt', 'C:\\가나.txt']});
  S.items = [it]; table = {[F]:'C:\\나', [F+'\\a.txt']:'D:\\딴곳\\a.txt'};
  await followLinks();
  assert.deepEqual(it.files, ['C:\\나', 'D:\\딴곳\\a.txt', 'C:\\나\\b.txt', 'C:\\가나.txt']);
  await env.flush(); const n = saves().length; table = {};
  $('toast-msg').textContent = '';
  assert.equal(await followLinks(), 0); await env.flush();
  assert.equal(saves().length, n); assert.equal($('toast-msg').textContent, '');
});

test('열린 양식의 링크 칸도 바뀌고, 고친 것 없던 양식은 그대로 고친 것 없음', async () => {
  await fresh();
  const it = mk({files:['C:\\a.txt']}); S.items = [it]; table = {'C:\\a.txt':'C:\\b\\a2.txt'};
  await openForm(it);
  await followLinks();
  assert.equal($('fm-files').querySelector('.ffile-path').value, 'C:\\b\\a2.txt');
  assert.equal($('fm-files').querySelector('.ffile-link').textContent, 'a2.txt');
  mock.timers.tick(800); await env.flush();
  assert.equal((S.settings.formDrafts||{})[it.id], undefined);
});

test('링크를 눌렀는데 파일이 없으면 그 자리에서 찾아 새 자리로 열고 링크를 고친다 · 못 찾으면 예전 안내', async () => {
  await fresh();
  const it = mk({files:['C:\\a.exe']}); S.items = [it];
  const calls = [];
  const h = a => { calls.push({...a}); if(a.path==='C:\\a.exe'||a.path==='C:\\z.txt') throw '파일을 찾을 수 없습니다: '+a.path; if(/exe$/.test(a.path) && !a.allowExec) throw 'EXEC_BLOCKED'; return null; };
  env.onInvoke('open_file_path', h); env.onInvoke('reveal_file_path', a => { if(a.path==='C:\\z.txt') throw '파일을 찾을 수 없습니다: '+a.path; return null; });
  table = {'C:\\a.exe':'C:\\새\\a.exe'}; env.answerConfirm(true);
  assert.equal(await openPath('C:\\a.exe'), true);
  assert.deepEqual(asked[0], {paths:['C:\\a.exe'], quick:true});
  assert.deepEqual(calls, [{path:'C:\\a.exe'}, {path:'C:\\새\\a.exe'}, {path:'C:\\새\\a.exe', allowExec:true}], '새 자리도 실행 파일 확인을 다시 거친다');
  assert.deepEqual(it.files, ['C:\\새\\a.exe']);
  await assert.rejects(openPath('C:\\z.txt'), e => /찾을 수 없습니다: C:\\z\.txt/.test(String(e)));
  await assert.rejects(revealPath('C:\\z.txt'), e => /찾을 수 없습니다/.test(String(e)));
});

test('언제 보나: 창으로 돌아올 때(간격을 둔다) · 감시 알림이 링크와 관계 있을 때 · 링크가 새로 생겼을 때', async () => {
  await fresh();
  S.items = [mk({files:['C:\\문서\\가\\a.txt']})];
  mock.timers.tick(60e3); await env.flush();
  const base = asked.length; assert.ok(base >= 1);
  const focus = async () => { env.window.dispatchEvent(new env.window.Event('focus')); await env.flush(); };
  await focus(); await focus(); await focus();
  assert.ok(asked.length <= base+1, '잇달아 돌아와도 한 번');
  mock.timers.tick(20e3); await env.flush(); const n = asked.length;
  env.fireEvent('wmhh://doc-changed', {root:0, base:'C:\\문서', dirs:['나'], paths:['나/x.txt']}); mock.timers.tick(20e3); await env.flush();
  assert.equal(asked.length, n, '링크와 상관없는 바뀜은 보지 않는다');
  env.fireEvent('wmhh://doc-changed', {root:0, base:'C:\\문서', dirs:[''], paths:['가']}); mock.timers.tick(20e3); await env.flush();
  assert.equal(asked.length, n+1, '링크의 위 폴더가 없어졌다');
  env.fireEvent('wmhh://doc-changed', {root:0, base:'C:\\문서', dirs:[], paths:[], overflow:true}); mock.timers.tick(20e3); await env.flush();
  assert.equal(asked.length, n+2);
  S.items.push(mk({files:['C:\\새것.txt']})); mock.timers.tick(30e3); await env.flush();
  assert.equal(asked.length, n+3); assert.ok(asked.at(-1).paths.includes('C:\\새것.txt'));
});

test('[실행 취소] 알림이 떠 있으면 덮지 않고 그 뒤에 알린다 · 읽기 전에는 아무것도 하지 않는다', async () => {
  await fresh();
  const {showToast} = await import('../../src/dom-utils.js');
  const it = mk({files:['C:\\a.txt']}); S.items = [it]; table = {'C:\\a.txt':'C:\\b.txt'};
  showToast('업무 삭제함', () => {});
  await followLinks();
  assert.deepEqual(it.files, ['C:\\b.txt']); assert.equal($('toast-msg').textContent, '업무 삭제함');
  mock.timers.tick(6000); await env.flush(); mock.timers.tick(2000); await env.flush();
  assert.match($('toast-msg').textContent, /링크 1개를 고쳤습니다/);
  S.loaded = false; asked = []; assert.equal(await followLinks(), 0); assert.equal(asked.length, 0);
});

const undoToast = async () => { assert.notEqual($('toast-undo').style.display, 'none'); click($('toast-undo')); await env.flush(); };
const done = () => env.invokeCalls.filter(c => c.cmd === 'link_moves_done').map(c => c.args);
test('따라간 뒤: 고친 업무를 Rust 에 적고, [실행 취소]는 고친 링크만 되돌리며 다시 따라가지 않게 알린다', async () => {
  await fresh();
  const A = 'c:/가/A.hwp', B = 'C:\\나\\A.hwp', F = 'C:\\사업';
  const it = mk({files:[A, B]}), other = mk({files:[B]}), fin = mk({done:true, doneAt:1, files:[F+'\\x.pdf']}); S.items = [it, other, fin];
  S.settings.formDrafts = {[it.id]:{at:1, data:{memo:'글', files:[A]}}};
  table = {[A]:'D:\\A2.hwp', [F]:'D:\\사업', [F+'\\x.pdf']:'D:\\사업\\x.pdf'};
  await followLinks(); await env.flush();
  assert.deepEqual(done(), [{undone:false, moves:[{from:A, to:'D:\\A2.hwp', who:[String(it.id)]}, {from:F+'\\x.pdf', to:'D:\\사업\\x.pdf', who:[String(fin.id)]}]}]);
  S.settings.formDrafts[it.id] = {at:2, data:{memo:'그 뒤 더 쓴 글', files:['D:\\A2.hwp']}};
  other.files = ['D:\\A2.hwp'];                                 // 다른 업무에 사용자가 새로 단 같은 파일
  const n = saves().length; await undoToast();
  assert.deepEqual(it.files, [A, B], '적힌 글자 그대로'); assert.deepEqual(other.files, ['D:\\A2.hwp']); assert.deepEqual(fin.files, [F+'\\x.pdf']);
  assert.deepEqual(S.settings.formDrafts[it.id].data, {memo:'그 뒤 더 쓴 글', files:[A]});
  assert.equal(saves().length, n+1); assert.ok(saves().at(-1).items.some(x => x.id === fin.id));
  assert.equal(done().at(-1).undone, true); assert.deepEqual(done().at(-1).moves.map(m => m.from), [A, F+'\\x.pdf']);
});
test('찾는 사이에 [실행 취소]했으면 그 결과는 버린다', async () => {
  await fresh();
  const it = mk({files:['C:\\a.txt']}); S.items = [it]; table = {'C:\\a.txt':'C:\\b.txt'};
  await followLinks(); await env.flush();
  let go; env.onInvoke('link_find_moved', () => new Promise(r => { go = () => r([{from:'C:\\a.txt', to:'C:\\b.txt', back:false, who:[]}]); }));
  const p = followLinks(); await undoToast(); go();
  assert.equal(await p, 0); assert.deepEqual(it.files, ['C:\\a.txt']);
});
test('옛 자리에 새 판이 생겨 되돌릴 때: 우리가 고쳤던 업무만, 알림과 [실행 취소]도 같다', async () => {
  await fresh();
  const it = mk({files:['C:\\보관\\계획_v1.hwpx']}), mine = mk({files:['C:\\보관\\계획_v1.hwpx']}); S.items = [it, mine];
  env.onInvoke('link_find_moved', () => [{from:'C:\\보관\\계획_v1.hwpx', to:'C:\\계획.hwpx', back:true, who:[String(it.id), '99']}]);
  assert.equal(await followLinks(), 1);
  assert.deepEqual([it.files, mine.files], [['C:\\계획.hwpx'], ['C:\\보관\\계획_v1.hwpx']], '따로 링크한 업무는 그대로');
  assert.equal($('toast-msg').textContent, '원래 자리에 새 파일이 있어 링크 1개를 되돌렸습니다');
  await undoToast(); assert.deepEqual(it.files, ['C:\\보관\\계획_v1.hwpx']);
  $('toast-msg').textContent = ''; it.files = ['C:\\딴것.txt'];
  assert.equal(await followLinks(), 0); assert.equal($('toast-msg').textContent, '', '실제로 고친 것이 없으면 알리지 않는다');
});

/* 문서 폴더 안에서 이름만 바뀐 것 — 감시(docwatch)가 알리고 docs.js 가 따라간다 */
async function docsAt(list=[]){
  await fresh(); S.settings.docRoots = ['C:\\문서'];
  env.onInvoke('doc_set_roots', () => [{ok:true, path:'C:\\문서'}]); env.onInvoke('doc_list', () => list);
  await docs.renderDocs(); await env.flush(6);
}
const ext = async (from, to) => { await docs.onExtRenamed({root:0, base:'C:\\문서', from, to}); await env.flush(6); };
test('감시가 따라간 이름 바뀜: 같은 알림·[실행 취소], 고친 업무를 Rust 에 적어 새 판이 생기면 되돌릴 수 있게', async () => {
  await docsAt();
  const A = 'C:\\문서\\계획.hwpx', B = 'C:\\문서\\계획_v1.hwpx', it = mk({files:[A]}), fin = mk({done:true, doneAt:1, files:[A]}); S.items = [it, fin];
  await ext('계획.hwpx', '계획_v1.hwpx');
  assert.deepEqual([it.files, fin.files], [[B], [B]]);
  assert.equal($('toast-msg').textContent, '옮긴 파일을 찾아 링크 2개를 고쳤습니다');
  assert.deepEqual(done(), [{undone:false, moves:[{from:A, to:B, who:[String(it.id), String(fin.id)], add:true}]}]);
  assert.equal(saves().length, 1);
  /* 번호 조사가 뒤늦게 같은 것을 찾아와도 다시 고치거나 알리지 않는다 */
  $('toast-msg').textContent = '';
  env.onInvoke('link_find_moved', () => [{from:A, to:B, back:false, who:[]}]);
  assert.equal(await followLinks(), 0); assert.equal($('toast-msg').textContent, ''); assert.equal(done().length, 1);
  await undoToast(); assert.deepEqual([it.files, fin.files], [[A], [A]]);
  assert.equal(done().at(-1).undone, true);
});
test('감시: 링크가 안 걸린 이름 바뀜은 조용히 · 폴더 이름은 안의 링크를 고치고 알리되 되돌릴 거리로 적지 않는다 · 실행 취소는 안의 링크까지 막는다', async () => {
  await docsAt();
  const it = mk({files:['C:\\문서\\가\\x.txt']}); S.items = [it]; $('toast-msg').textContent = '';
  await ext('딴것.txt', '딴것2.txt'); assert.equal($('toast-msg').textContent, ''); assert.equal(done().length, 0);
  await ext('가', '나'); assert.deepEqual(it.files, ['C:\\문서\\나\\x.txt']);
  assert.equal($('toast-msg').textContent, '옮긴 파일을 찾아 링크 1개를 고쳤습니다'); assert.equal(done().length, 0);
  await undoToast(); assert.deepEqual(it.files, ['C:\\문서\\가\\x.txt']);
  assert.deepEqual(done().at(-1).moves.map(m => m.from), ['C:\\문서\\가\\x.txt']);
});
test('앱 안에서 바꾼 이름은 되돌릴 거리로 적지 않는다 — 뒤따라 오는 감시 알림도', async () => {
  await docsAt([{name:'a.txt', rel:'a.txt', dir:false, size:1, mtime:1}]);
  env.onInvoke('doc_read_text', () => ({text:'', encoding:'utf-8', mtime:1})); env.onInvoke('doc_rename', () => 'b.txt');
  const it = mk({files:['C:\\문서\\a.txt']}); S.items = [it];
  await docs.showDoc('C:\\문서\\a.txt'); await env.flush(12);
  env.document.dispatchEvent(new env.window.KeyboardEvent('keydown', {key:'F2', bubbles:true, cancelable:true}));
  const inp = env.document.querySelector('.dt-rename'); inp.value = 'b.txt'; key(inp, 'Enter'); await env.flush(12);
  assert.deepEqual(it.files, ['C:\\문서\\b.txt']);
  $('toast-msg').textContent = ''; await ext('a.txt', 'b.txt');
  assert.equal(done().length, 0); assert.equal($('toast-msg').textContent, '');
});
test('옛 자리에 새 파일이 생겼다는 감시 알림이면 바로 다시 본다', async () => {
  await docsAt();
  S.items = [mk({files:['C:\\문서\\계획.hwpx']})]; await ext('계획.hwpx', '계획_v1.hwpx');
  mock.timers.tick(20e3); await env.flush(); mock.timers.tick(20e3); await env.flush(); const n = asked.length;
  env.fireEvent('wmhh://doc-changed', {root:0, base:'C:\\문서', dirs:[''], paths:['계획.hwpx']}); mock.timers.tick(5e3); await env.flush();
  assert.equal(asked.length, n+1);
});

/* ── 링크 줄의 [찾기] — 파일도 폴더도 (예전엔 파일만) ── */
const rows = () => [...$('fm-files').querySelectorAll('.ffile-row')];
const click = el => el.dispatchEvent(new env.window.MouseEvent('click', {bubbles:true, cancelable:true}));
const key = (el, k) => el.dispatchEvent(new env.window.KeyboardEvent('keydown', {key:k, bubbles:true, cancelable:true}));
const menu = r => r.querySelector('.linkmenu'), shown = m => m.style.display !== 'none';
async function editing(files){
  await fresh(); const it = mk({files}); S.items = [it]; await openForm(it);
  rows().forEach(r => click(r.querySelector('.ffile-toggle')));
  return it;
}
test('[찾기] 메뉴: ＋ 추가와 같은 글 두 가지, 폴더를 고르면 그 줄의 경로가 되고 임시저장이 돈다 · 지금 자리에서 연다', async () => {
  const it = await editing(['C:\\a\\x.txt', 'C:\\a\\y.txt']); const [r0, r1] = rows();
  assert.equal(r1.querySelector('.ffile-browse').title, '파일·폴더 찾아보기');
  click(r1.querySelector('.ffile-browse')); assert.ok(shown(menu(r1)));
  const texts = m => [...m.querySelectorAll('button')].map(b => b.textContent.trim());
  assert.deepEqual(texts(menu(r1)), texts($('fm-linkmenu')));
  click(r0.querySelector('.ffile-browse')); assert.ok(shown(menu(r0)) && !shown(menu(r1)), '다른 줄의 메뉴는 닫힌다');
  click($('fm-linkadd')); assert.ok(shown($('fm-linkmenu')) && !shown(menu(r0)));
  click($('fm-memo')); assert.ok(!shown($('fm-linkmenu')), '바깥 클릭');
  let got = null; env.onInvoke('pick_folder_path', a => { got = a; return 'D:\\폴더'; });
  click(r1.querySelector('.ffile-browse')); click(menu(r1).querySelectorAll('button')[1]); await env.flush();
  assert.deepEqual(got, {start:'C:\\a\\y.txt'});
  assert.equal(r1.querySelector('.ffile-path').value, 'D:\\폴더'); assert.ok(!shown(menu(r1)));
  assert.equal(r0.querySelector('.ffile-path').value, 'C:\\a\\x.txt');
  mock.timers.tick(800); await env.flush();
  assert.deepEqual(S.settings.formDrafts[it.id].data.files, ['C:\\a\\x.txt', 'D:\\폴더']);
  env.onInvoke('pick_file_path', () => null);
  click(r1.querySelector('.ffile-browse')); click(menu(r1).querySelectorAll('button')[0]); await env.flush();
  assert.equal(r1.querySelector('.ffile-path').value, 'D:\\폴더', '취소하면 그대로');
});
test('[찾기] 메뉴 키보드: 열면 첫 항목으로, ESC 는 메뉴만 닫고 양식은 그대로, Tab 으로 나가면 닫힌다', async () => {
  await editing(['C:\\a\\x.txt']); const [r] = rows(), b = r.querySelector('.ffile-browse');
  b.focus(); click(b);
  assert.equal(env.document.activeElement, menu(r).querySelector('button'));
  key(env.document.activeElement, 'Escape');
  assert.ok(!shown(menu(r)) && isOpen('formPanel')); assert.equal(env.document.activeElement, b);
  click($('fm-linkadd')); key(env.document.activeElement, 'Escape'); assert.ok(!shown($('fm-linkmenu')) && isOpen('formPanel'), '＋ 추가 메뉴도 같다');
  click(b); $('fm-memo').focus(); assert.ok(!shown(menu(r)));
  key($('fm-memo'), 'Escape'); assert.ok(!isOpen('formPanel'));
});
