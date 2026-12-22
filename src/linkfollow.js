/* =========================================================================
   앱 밖에서 옮긴 파일·폴더의 링크 따라가기 — 찾는 일은 Rust(linkids.rs: Windows 파일 번호), 고치는 일은 문서 탭과 같은 길(docs.js relinkMap).
   문서 폴더 감시(docs.js onExtRenamed)는 '문서 폴더 안에서 이름만 바뀐 것'을 바로 따르고, 여기는 나머지를 맡는다:
   다른 폴더로 옮김 · 앱이 꺼진 사이 바뀜 · 문서 폴더 밖의 링크 · 감시 알림이 넘친 때.
   링크 자리에 파일이 있으면 Rust 가 아무것도 돌려주지 않는다(옛 자리에 새 파일이 생겨도 링크는 그대로).
   언제: 앱을 켠 뒤 · 창으로 돌아올 때 · 감시가 링크와 관계있는 바뀜을 알릴 때 · 링크가 늘었을 때(번호를 기억해 두려고) — 아무리 잦아도 GAP 에 한 번.
   따라간 뒤 하루 안에 옛 자리에 파일이 다시 생기면(옛 판은 보관, 새 판은 같은 이름) 링크를 되돌린다. 알림의 [실행 취소]는 고친 링크만 되돌리고
   그 파일을 다시 따라가지 않게 한다.
   그리고 누른 링크의 파일이 없을 때 그 자리에서(store.js linkRun).
   ========================================================================= */
import {S} from './state.js';
import {invoke, setLinkMissing} from './store.js';
import {$, showToast} from './dom-utils.js';
import {persist} from './render.js';
import {relinkMap, norm, setExtRelink} from './docs.js';
import {editDrafts, mapFormFiles, formOwner} from './form.js';
import {logged, logWarn} from './logs.js';

const GAP=10000, START=3000, WATCH_WAIT=3000;     // WATCH_WAIT: 이름만 바뀐 것은 감시(1.5초 묵힘)가 먼저 처리하게

/* 업무(진행·완료·반복 정의)와 임시저장분의 링크 — 적힌 글자 그대로, 겹치지 않게 */
function allLinks(){
  const out=new Set(), add=fs=>{ for(const f of fs||[]) if(f) out.add(String(f)); };
  for(const it of S.items) add(it.files);
  for(const d of Object.values(S.settings.formDrafts||{})) add(d && d.data && d.data.files);
  return [...out];
}
/* moved(정규화한 옛 경로 → 새 경로)대로 업무·임시저장분·열린 양식의 링크를 고친다. who 를 주면 그 임자(업무 번호 글자)의 것만.
   고친 것은 임자마다 적어 둔다 — 셀 때(업무와 그 임시저장분의 같은 링크는 하나), Rust 에 알릴 때, [실행 취소]로 그 링크만 되돌릴 때 쓴다. */
function relink(moved, who){
  const did=new Map(), only=who && new Set(who);                 // 임자 → Map(정규화한 새 경로 → 옛 글자)
  const mark=(o, before, after)=>{ if(!did.has(o)) did.set(o, new Map()); const m=did.get(o), k=norm(after); if(!m.has(k)) m.set(k, before); };
  const fixDraft=(d, o)=>{ const c={...d}; return relinkMap([c], moved, (_, a, b)=>mark(o, a, b)).length ? c : undefined; };
  const items=relinkMap(only ? S.items.filter(it=>only.has(String(it.id))) : S.items, moved, (it, a, b)=>mark(String(it.id), a, b));
  const back=(files, o)=>{ const m=did.get(o); return (files||[]).map(f=>(m && m.get(norm(f)))||f); };
  const undoDrafts=editDrafts(only ? [...only] : null, fixDraft, (d, o)=>({...d, files:back(d.files, o)}));
  const own=formOwner();
  if(own && (!only || only.has(own))) mapFormFiles(p=>{ const c=fixDraft({files:[p]}, own); return c ? c.files[0] : p; });
  const save=list=>{ for(const it of list) if(it.done) S.doneDirty.add(it.id); if(list.length) persist(); };   // 완료 업무도 저장에 실리게(증분 저장 규칙)
  save(items);
  /* [실행 취소]한 뒤 다시 따라가지 않게 알릴 짝 — 폴더를 따라 바뀐 안쪽 링크도 하나하나 */
  const pairs=[...did.values()].flatMap(m=>[...m].map(([to, from])=>({from, to})));
  return {did, moves:pairs, n:[...did.values()].reduce((a, m)=>a+m.size, 0), undo(){
    const list=S.items.filter(it=>did.has(String(it.id)) && (it.files||[]).some(f=>did.get(String(it.id)).has(norm(f))));
    for(const it of list) it.files=back(it.files, String(it.id));
    undoDrafts();
    const o=formOwner(); if(did.has(o)) mapFormFiles(p=>back([p], o)[0]);
    save(list);
  }};
}
const report=(moves, undone)=>{ if(moves.length) invoke('link_moves_done', {moves, undone}).catch(logged('link-moves-done')); };
/* 찾은 새 자리로 고친다 — 폴더째 옮겨진 것 안에서도 따로 찾은 파일은 자기 자리로(relinkMap 이 가까운 것부터 본다).
   옛 자리에 새 파일이 생겨 되돌리는 것(back)은 따라가며 고쳤던 업무만(그 파일을 따로 링크한 업무는 그대로). 돌려주는 값 = 고친 링크 수 */
function apply(found){
  const ahead=found.filter(f=>!f.back), runs=[];
  if(ahead.length){
    const r=relink(new Map(ahead.map(x=>[norm(x.from), x.to])));
    const owners=new Map();
    for(const [o, m] of r.did) for(const before of m.values()){ const k=norm(before); if(!owners.has(k)) owners.set(k, []); owners.get(k).push(o); }
    const moves=ahead.map(({from, to})=>({from, to, who:owners.get(norm(from))||[]})).filter(m=>m.who.length);
    remember(moves); report(moves, false);
    runs.push({n:r.n, undo:r.undo, back:false, moves:r.moves});
  }
  for(const f of found) if(f.back){ const r=relink(new Map([[norm(f.from), f.to]]), f.who); runs.push({n:r.n, undo:r.undo, back:true, moves:r.moves}); }
  const real=runs.filter(r=>r.n);
  if(real.length) tell(real);
  return real.reduce((a, r)=>a+r.n, 0);
}
/* 문서 폴더 감시가 알린 이름 바뀜(docs.js onExtRenamed) — 고치고 알리는 것도, 하루 안에 새 판이 생기면 되돌리는 것도 번호로 찾은 것과 같다.
   번호 조사가 먼저 고쳤으면 고칠 것이 없어 조용히 끝난다(거꾸로도 같다). 돌려주는 값 = 고친 링크 수 */
function onExt(oldPaths, from, to){
  const r=relink(new Map(oldPaths.map(p=>[p, to]))); if(!r.n) return 0;
  const who=[...r.did].filter(([, m])=>[...m.values()].some(b=>oldPaths.includes(norm(b)))).map(([o])=>o);
  if(who.length){ const m=[{from, to, who, add:true}]; remember(m); report(m, false); }
  tell([{n:r.n, undo:r.undo, back:false, moves:r.moves}]);
  return r.n;
}
/* 이번 실행에서 따라간 링크의 옛 자리 — 거기에 파일이 다시 생겼다는 감시 알림이면 바로 다시 본다(onWatch) */
const olds=new Set();
function remember(moves){ for(const m of moves) olds.add(norm(m.from)); }
/* 알림은 한 번 짧게. 다른 알림([실행 취소]일 수 있다)이 떠 있으면 사라진 뒤에 */
let told=[], tellT=0, undoSeq=0;
function tell(runs){
  told.push(...runs); clearTimeout(tellT);
  if($('toast').classList.contains('on')){ tellT=setTimeout(()=>tell([]), 2000); return; }
  const list=told; told=[];
  const sum=b=>list.reduce((a, r)=>a+(r.back===b ? r.n : 0), 0), a=sum(false), b=sum(true);
  showToast([a && `옮긴 파일을 찾아 링크 ${a}개를 고쳤습니다`, b && `원래 자리에 새 파일이 있어 링크 ${b}개를 되돌렸습니다`].filter(Boolean).join(' · '), ()=>{
    undoSeq++;
    for(const r of list.slice().reverse()){ r.undo(); report(r.moves, true); }      // 같은 파일로 다시 따라가지 않게 알린다
  });
}

let running=null, seen='';
export function followLinks(){
  if(running) return running;
  if(!S.loaded) return Promise.resolve(0);
  const paths=allLinks(); seen=paths.join('\n');
  if(!paths.length) return Promise.resolve(0);
  return running=(async()=>{
    const u=undoSeq;
    try{
      const f=await invoke('link_find_moved', {paths});
      if(u!==undoSeq){ again=true; return 0; }                    // 찾는 사이 [실행 취소]했다 — 낡은 결과
      return Array.isArray(f) && f.length ? apply(f) : 0;
    }
    catch(e){ logWarn('link-follow', e); return 0; }
    finally{ running=null; }
  })();
}
let cool=false, again=false;
function request(){
  if(cool || running){ again=true; return; }
  cool=true; followLinks();
  setTimeout(()=>{ cool=false; if(again){ again=false; request(); } }, GAP);
}
/* 감시가 알린 바뀜이 링크(또는 그 위 폴더)와 관계있나 */
let watchT=0;
function onWatch(p){
  if(!p) return;
  const whole=p.overflow || !Array.isArray(p.paths);
  if(!whole){
    const base=norm(p.base), hit=new Set([...(p.dirs||[]).filter(Boolean), ...p.paths].map(r=>norm(`${base}/${r}`)));
    const touched=f=>{ for(let n=norm(f); n.length>=base.length; n=n.slice(0, n.lastIndexOf('/'))){ if(hit.has(n)) return true; if(!n.includes('/')) break; } return false; };
    if(!allLinks().some(touched) && ![...olds].some(o=>hit.has(o))) return;
  }
  clearTimeout(watchT); watchT=setTimeout(request, WATCH_WAIT);
}

export function initLinkFollow(){
  setExtRelink(onExt);
  setLinkMissing(async path=>{
    const f=await invoke('link_find_moved', {paths:[path], quick:true}).catch(e=>{ logWarn('link-follow-one', e); return null; });
    if(!Array.isArray(f) || !f.length) return null;
    apply(f);
    return (f.find(x=>norm(x.from)===norm(path))||f[0]).to;
  });
  setTimeout(request, START);
  setInterval(()=>{ if(S.loaded && !running && allLinks().join('\n')!==seen) request(); }, GAP);
  window.addEventListener('focus', request);
  const ev=window.__TAURI__ && window.__TAURI__.event;
  if(ev && ev.listen) for(const n of ['changed','renamed','root-moved','root-gone']) ev.listen('wmhh://doc-'+n, e=>onWatch(e.payload)).catch(logged('link-follow-listen'));
}
