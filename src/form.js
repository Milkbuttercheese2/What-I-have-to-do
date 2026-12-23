/* =========================================================================
   바로 입력 + 양식 패널
   ========================================================================= */
import {S, newId, makeItem, toggleDone} from './state.js';
import {invoke, STORE, openPath} from './store.js';
import {$, esc, escAttr, enableDragReorder, appAlert, appConfirm, showToast, setReady} from './dom-utils.js';
import {dtInner, dtInputHtml, refreshDow, readDtInput, validateAllDt, isoToDateStr, isoToTimeStr} from './datetime.js';
import {persist} from './render.js';
import {entryKey, extractTags, entriesForTag, linkifyAt, formatPhone} from './phonebook-core.js';
import {absorbIntoPhonebook, openRelated} from './phonebook.js';
import {openModal, closeModal, isOpen, topSave} from './modals.js';
import {docTarget, showDoc} from './docs.js';
import {markSections, sectionLinesIn} from './memo-sections.js';
import {openShare, initShare} from './share.js';

/* 메모 속 @태그 → 관련인 목록 (v2.9.0). 빠른 메모로 적어도 태그의 관련인 정보가
   업무에 구조화되어 붙는다 — 전화번호부에서 이름·소속·번호를 찾아 첨부.
   (v2.11.0 export: main.js 의 미니 창 초안 회수 경로도 같은 규칙을 타야 한다) */
export function contactsFromTags(text){
  const out=[], seen=new Set();
  for(const name of extractTags(text)){
    for(const e of entriesForTag(S.phonebook, name)){
      const k=entryKey(e);
      if(seen.has(k)) continue;
      seen.add(k); out.push({who:e.who, org:e.org, phone:e.phone, email:e.email||''});
    }
  }
  return out;
}

/* (1) 메모 텍스트 → 분류 대기. 바로 입력 버튼과 미니 캡처 창(capture-bridge)이 공용.
   v2.9.0: 메모 속 @태그의 관련인을 자동 첨부. */
export function captureMemo(t){
  t=String(t||'').trim(); if(!t) return false;
  S.items.push(makeItem({memo:t, staged:true, f:{received:new Date().toISOString()}, contacts:contactsFromTags(t)}));
  persist(); return true;
}
/* v3.7.0: 메인 화면의 '바로 입력' 칸(#inp)과 toInbox·autoGrowInp 는 없앴다(소유자 지정 —
   입력은 [입력] 버튼 = 양식, 또는 Ctrl+Alt+Space 빠른 메모). captureMemo 는 미니 창이 계속 쓴다. */

/* (2) 양식 패널 */
let editingId=null;
/* v3.8.0 캘린더에서 시각을 미리 채워 연 새 양식(openForm opts.subFromMemo) — collectForm 은 제목이 빈
   세부 줄을 버리므로, 그대로면 채워 둔 점검시각이 저장 때 사라진다. 이 양식에서만 시각이 있는 세부 줄의
   빈 제목을 메모 첫 줄(그것도 없으면 '점검')로 채운다. openForm 마다 다시 정한다. */
let subFromMemo=false;
const enabled = () => S.fields.filter(f=>f.on);

/* ── 임시저장 (v2.5.22) ───────────────────────────────────────────────────
   양식에 쓰다가 ESC·되돌아가기·앱 종료로 나가면 내용이 통째로 날아가던 문제를 막는다.
   - 입력이 멈추면(700ms) 화면 내용을 settings.formDrafts[key] 에 임시저장한다.
     항목 자체(S.items)는 건드리지 않는다 — 보드/카드에 반영되는 건 [저장](Ctrl+S)뿐.
   - key = 기존 항목이면 항목 id, 새 항목이면 'new'.
   - 최종 저장(Ctrl+S)·되돌리기는 해당 임시저장분을 지운다.
   - 마지막 저장본과 같아지면 임시저장분도 지운다(껍데기 누적 방지).
   설정(settings)은 자유 키/값 맵이라 Rust 스키마 변경 없이 얹을 수 있다. */
const DRAFT_CAP=30;                      // 최근 N개만 보관 (설정 JSON 비대화 방지)
const DRAFT_BUDGET=400_000;              // 초안 전체 상한(문자) — 넘으면 오래된 것부터 버린다
let draftTimer=null, draftKey=null, baseline=null, lastWritten=null;

function drafts(){
  const d=S.settings.formDrafts;
  if(!d || typeof d!=='object' || Array.isArray(d)) S.settings.formDrafts={};
  return S.settings.formDrafts;
}
function persistDrafts(){ window.SETTINGS=S.settings; STORE.saveSettings(S.settings); }
/* 삭제된 항목의 잔여 초안 정리 + 최근 DRAFT_CAP개 + 총량 상한 유지.
   설정(settings)은 저장할 때마다 통째로 다시 쓰이는 테이블이라, 초안이 무한정 쌓이면
   매 저장이 무거워진다. 지금 쓰고 있는 초안(keep)은 어떤 경우에도 버리지 않는다. */
function pruneDrafts(keep){
  const d=drafts();
  for(const k of Object.keys(d)){
    if(k!=='new' && !S.items.some(x=>String(x.id)===k)) delete d[k];
  }
  const byNewest=()=>Object.keys(d).sort((a,b)=>(d[b]?.at||0)-(d[a]?.at||0));
  let keys=byNewest();
  if(keys.length>DRAFT_CAP) keys.slice(DRAFT_CAP).forEach(k=>{ if(k!==keep) delete d[k]; });
  keys=byNewest();
  while(keys.length>1 && JSON.stringify(d).length>DRAFT_BUDGET){
    const oldest=keys.pop();
    if(oldest===keep) break;              // 지금 쓰는 초안까지 버리지는 않는다
    delete d[oldest];
  }
}
function markDraft(at){
  /* 임시저장분이 있다 = 저장되지 않은 변경이 있다 → [저장]이 '할 일이 생김'(녹색). 저장·되돌리기·저장본과 같아짐·닫기에서 꺼진다 */
  setReady($('fm-save'), !!at);
  const el=$('fm-draft'); if(!el) return;
  if(!at){ el.textContent=''; return; }
  const t=new Date(at);
  el.textContent=`임시저장됨 ${String(t.getHours()).padStart(2,'0')}:${String(t.getMinutes()).padStart(2,'0')}`;
}
/* 지금 화면 내용을 임시저장 (변경 없으면 지운다) */
export function saveDraftNow(){
  clearTimeout(draftTimer);
  if(!draftKey || !$('formPanel').classList.contains('on')) return;
  let d; try{ d=collectForm(); }catch{ return; }
  const store=drafts(), json=JSON.stringify(d);
  if(json===baseline){                              // 저장본과 동일 → 초안 불필요
    if(store[draftKey]){ delete store[draftKey]; lastWritten=null; persistDrafts(); }
    markDraft(0); return;
  }
  if(json===lastWritten){ return; }                 // 내용이 그대로면 다시 쓰지 않는다(불필요한 설정 쓰기 방지)
  const at=Date.now();
  store[draftKey]={at, data:d};
  lastWritten=json;
  pruneDrafts(draftKey); persistDrafts(); markDraft(at);
}
/* 양식이 '빈 상태'가 아닌가 — 새 양식 프리필(바로 입력 텍스트·프리셋) 판별용 */
function hasContent(pre){
  pre=pre||{};
  return !!(String(pre.memo||'').trim() || (pre.subs||[]).length || (pre.ids||[]).length
    || (pre.files||[]).length || (pre.contacts||[]).some(c=>c&&(c.who||c.org||c.phone||c.email)));
}
function scheduleDraft(){ clearTimeout(draftTimer); draftTimer=setTimeout(saveDraftNow,700); }
/* 임시저장분 폐기 — 최종 저장·되돌리기 공용 */
function dropDraft(key){
  clearTimeout(draftTimer);
  lastWritten=null;
  const d=drafts();
  if(key!=null && d[key]){ delete d[key]; persistDrafts(); }
  draftKey=null;                       // 이후 closeForm()의 플러시가 초안을 되살리지 않도록
  markDraft(0);
}

/* ── 양식 밖에서 업무가 바뀔 때 임시저장분도 함께 (점검 라운드 3) ──────────────────────────
   임시저장분은 양식 칸 전부(메모·시각·관련인·식별정보·하위 업무·링크)의 사본이다. 메모 합치기·인물 바꾸기·카드에 파일 놓기·
   캘린더의 하위 업무 지우기·문서 탭의 링크 고치기처럼 양식을 거치지 않고 업무가 바뀌면, 다음에 그 업무 양식을 열 때 바뀌기 전
   사본이 되살아나 [저장] 한 번에 그 변경을 되돌렸다 — 합치기는 끌려온 업무가 이미 지워져 그 메모가 영영 사라졌다.
   그래서 그 길들이 같은 변경을 임시저장분에도 한다. fn(data, key) 가 새 data 를 돌려주면 바꾸고, null 이면 지우고, undefined 면 그대로.
   keys 를 주지 않으면 모든 임시저장분. 돌려주는 함수를 부르면 그 변경을 되돌린다(각 길의 [실행 취소] — undoDraftEdits).
   inv(data, key) 는 '그 변경의 반대'(새 data, 바꿀 것 없으면 undefined) — 그 뒤 사용자가 그 양식에 더 쓴 임시저장분에 쓴다. */
export function editDrafts(keys, fn, inv){
  const d=drafts(), changed=[];
  for(const k of (keys ? keys.map(String) : Object.keys(d))){
    const dr=d[k]; if(!dr || !dr.data || changed.some(c=>c.k===k)) continue;
    const nx=fn(dr.data, k);
    if(nx===undefined) continue;
    const after = nx===null ? null : {...dr, data:nx};
    if(after) d[k]=after; else delete d[k];
    changed.push({k, before:dr, after});
    if(k===draftKey) lastWritten=null;
  }
  if(changed.length) persistDrafts();
  return ()=>undoDraftEdits(changed, inv);
}
/* 점검 라운드 5: [실행 취소]는 그 동작이 바꾼 것만 되돌린다. 예전엔 바꾸기 전 사본으로 통째로 되돌려, 실행 취소 알림이 떠 있는 6초 안에
   그 업무 양식을 열어 더 쓰고 닫은 글까지 지웠다. 이제 임시저장분마다:
   - 그 뒤 아무도 손대지 않았으면(바꾼 그대로) 바꾸기 전 사본으로(없던 것이면 지운다) — 예전과 같다.
   - 그 뒤 사용자가 고쳤으면 inv 로 그 변경의 반대만 한다(놓은 링크만 빼기·지운 하위 업무만 되넣기). inv 가 없는 길(합치기·인물 바꾸기 —
     바꾼 것과 그 뒤 쓴 것을 나눌 수 없다)은 그대로 둔다 — 업무는 되돌아가고, 그 임시저장분은 사용자가 마지막으로 본 대로 남는다.
   - 그 뒤 사라졌으면(양식에서 [저장]·되돌리기, 또는 저장본과 같아짐) 되살리지 않는다. */
function undoDraftEdits(changed, inv){
  if(!changed.length) return;
  const d=drafts(), same=(a,b)=>JSON.stringify(a.data)===JSON.stringify(b.data);
  let n=0;
  for(const {k, before, after} of changed){
    const cur=d[k];
    if(after ? (cur && same(cur, after)) : !cur){
      if(before) d[k]=before; else if(cur) delete d[k]; else continue;
    }else if(cur && cur.data && inv){
      const nx=inv(cur.data, k); if(nx===undefined) continue;
      d[k]={...cur, data:nx};
    }else continue;
    n++;
    if(k===draftKey) lastWritten=null;
  }
  if(n) persistDrafts();
}
/* 업무 → 임시저장분 모양(collectForm 이 돌려주는 칸만, 같은 순서) */
const formShape = x => ({memo:x.memo||'', f:x.f||{}, contacts:x.contacts||[], ids:x.ids||[], subs:x.subs||[], files:x.files||[]});
/* 메모 합치기(render.js mergeCards)가 부른다 — 받는 쪽(t)·끌려온 쪽(s) 어느 한쪽에라도 임시저장분이 있으면, 받는 쪽 임시저장분을
   '두 쪽의 임시저장분(없으면 저장본)을 같은 규칙(merge)으로 합친 것'으로 두고 끌려온 쪽 것은 지운다. 돌려주는 함수 = 실행 취소
   (undoDraftEdits — 그 뒤 받는 쪽 양식에 더 쓴 임시저장분은 그대로 남긴다). */
export function mergeDrafts(t, s, merge){
  const d=drafts(), kT=String(t.id), kS=String(s.id);
  const dT=d[kT]&&d[kT].data, dS=d[kS]&&d[kS].data;
  if(!dT && !dS) return ()=>{};
  const after={at:Date.now(), data:formShape(merge(dT?{...t, ...dT}:t, dS?{...s, ...dS}:s))};
  const changed=[{k:kT, before:d[kT], after}];
  if(d[kS]) changed.push({k:kS, before:d[kS], after:null});
  d[kT]=after;
  delete d[kS];
  if(kT===draftKey || kS===draftKey) lastWritten=null;
  persistDrafts();
  return ()=>undoDraftEdits(changed, null);
}
/* 지금 열린 양식의 링크 칸 경로를 바꾼다(문서 탭이 파일·폴더를 옮겼을 때 — 옆 칸 양식이 열려 있을 수 있다). map(path) 가 새 경로 또는 그대로.
   양식이 저장본과 같았으면(고친 것 없음) 기준선도 새 경로로 옮겨, 바꾼 것 없는 양식이 '고친 양식'이 되지 않게 한다. */
/* 지금 열린 양식의 임자 — 업무 번호 글자, 새 업무면 'new', 닫혀 있으면 null */
export const formOwner = () => !$('formPanel').classList.contains('on') ? null : editingId ? String(editingId) : 'new';
export function mapFormFiles(map){
  if(!$('formPanel').classList.contains('on')) return 0;
  let clean=false; try{ clean = baseline!=null && JSON.stringify(collectForm())===baseline; }catch{}
  let n=0;
  $('fm-files').querySelectorAll('.ffile-row').forEach(row=>{
    const inp=row.querySelector('.ffile-path'), v=inp.value.trim(), nv=map(v);
    if(!v || !nv || nv===v) return;
    inp.value=nv; const l=row.querySelector('.ffile-link'); if(l) l.textContent=fileName(nv)||'(경로 없음)';
    n++;
  });
  if(n && clean) baseline=JSON.stringify(collectForm());
  if(n) scheduleDraft();
  return n;
}

/* 양식 패널을 팝업 스택에 올린다 — 여는 경로가 둘(읽기 전용·일반)이라 한 곳으로 모은다.
   close 는 closeForm (초안 플러시가 딸려 있어 그냥 감추면 안 된다),
   save 는 자기 저장 버튼 — 예전엔 main.js 가 $('fm-save').click() 으로 남의 버튼을
   대신 눌렀는데, 그 버튼을 소유한 이 모듈이 아는 게 맞다. */
function showFormPanel(){ openModal('formPanel',{close:closeForm, save:()=>$('fm-save').click()}); }

/* v3.6.0: 완료 업무는 **읽기 전용**으로 연다.
   UX 취향이 아니라 **정확성 조건**이다 — 저장은 완료 업무 행을 다시 쓰지 않으므로(증분 저장),
   여기서 고칠 수 있게 두면 그 변경이 저장에 실리지 않아 **조용히 사라진다.**
   고치려면 **카드의 동그라미로 완료를 취소**하면 된다(v3.6.1 소유자 지정: 양식 안에 별도
   [되살려서 수정] 버튼을 뒀다가 없앴다 — 체크박스로 충분한데 하는 일이 겹쳤다).
   `S.doneDirty` 로 표시되는 경로를 toggleDone·삭제 둘로 좁게 유지하는 것이 이 설계의 근간. */
function setReadonly(on){
  const p=$('formPanel');
  p.classList.toggle('fm-ro', on);
  p.querySelectorAll('input,textarea,select,button').forEach(el=>{
    if(el.id==='fm-close'||el.id==='fm-reopen'||el.id==='fm-book'||el.id==='fm-share'||el.classList.contains('ffile-doc')) return;   // 닫기·다시 진행·2쪽 보기·공유·[문서]는 살려 둔다
    el.disabled=on;
  });
  $('fm-save').style.display=on?'none':'';
  $('fm-revert').style.display=on?'none':'';
  /* v3.7.0: 완료 업무엔 [업무 종료] 대신 [다시 진행] — 검색(미니 창·관련 업무)으로 연 완료
     업무는 카드의 ○ 가 손 닿는 곳에 없어서, 소유자 요청으로 여기서 바로 되돌리게 했다.
     되돌리기는 toggleDone 하나만 거친다 — S.doneDirty 경로를 넓히지 않는다(설계 근간). */
  $('fm-finish').style.display=on?'none':'';
  $('fm-reopen').style.display=on?'':'none';
}
/* 지금 열린 양식이 읽기 전용(완료 업무)인가 — 파일 끌어다 놓기가 묻는다(filedrop.js) */
export function formReadonly(){ return isOpen('formPanel') && $('formPanel').classList.contains('fm-ro'); }
/* 공유 메모지의 재료(share.js) — 양식에 **지금 보이는** 내용(저장 전 고친 것 포함)과 양식의 시각 칸 순서.
   읽기만 한다: S.items·임시저장을 건드리지 않는다(공유는 업무를 저장하지 않는다). */
export function shareSource(){
  const it=editingId ? S.items.find(x=>x.id===editingId) : null;
  const done=!!(formReadonly() && it && it.done);
  return {d:collectForm(), fields:enabled().map(f=>({key:f.key, label:f.label})), done, doneAt:done?it.doneAt:null};
}

export async function openForm(pre, opts){
  saveDraftNow();          // 열려 있던 양식이 있으면 그 초안부터 확정 (미니 창 → 양식 열기 경로)
  pre=pre||{};
  const readonly=!!(opts&&opts.readonly);
  /* v3.8.4 옆 칸 양식(opts.dock) — 문서 탭에서는 양식을 팝업이 아니라 오른쪽 칸으로 연다(가운데 문서를 보면서 쓰게).
     같은 양식·같은 저장 길이고 놓이는 자리만 다르다(#formPanel.fm-dock — CSS). 창이 좁으면 평소처럼 팝업. */
  $('formPanel').classList.toggle('fm-dock', !!(opts&&opts.dock) && window.innerWidth>=1081);
  editingId=pre.id||null;
  subFromMemo=!readonly && !editingId && !!(opts&&opts.subFromMemo);
  draftKey = readonly ? null : (editingId ? String(editingId) : 'new');   // 읽기 전용은 초안을 만들지 않는다
  lastWritten=null;
  fillForm(pre);
  if(readonly){
    setReadonly(true);
    baseline=null; markDraft(0);
    showFormPanel();
    return;
  }
  setReadonly(false);
  baseline=JSON.stringify(collectForm());          // '마지막 저장본' 기준선
  /* 임시저장분이 있으면 그 내용으로 다시 채운다 (collectForm 결과 = openForm 입력 모양).
     새 양식을 이미 채워진 상태로 여는 경우(바로 입력 텍스트·프리셋)만 예외 —
     남아 있던 '새 업무' 초안과 충돌하므로 어느 쪽을 이어 쓸지 묻는다(조용한 유실 금지). */
  const dr=drafts()[draftKey];
  if(dr && dr.data && JSON.stringify(dr.data)!==baseline){
    const conflict = !editingId && hasContent(pre);
    if(!conflict || await appConfirm('작성하다 남겨둔 새 업무 임시저장 내용이 있습니다.\n이어서 쓸까요?\n\n[취소]를 누르면 방금 넣은 내용으로 새로 시작합니다(임시저장분 삭제).')){
      fillForm(Object.assign({id:editingId}, dr.data));
      markDraft(dr.at);
    } else { dropDraft(draftKey); draftKey='new'; markDraft(0); }
  } else { if(dr) dropDraft(draftKey); draftKey = editingId ? String(editingId) : 'new'; markDraft(0); }
  if(subFromMemo) $('fm-subs').querySelectorAll('.fsub-title').forEach(t=>{ if(!t.value) t.placeholder='메모 첫 줄'; });
  showFormPanel();
  const m=$('fm-memo'); m.focus();
  const pos=m.value.indexOf('○○'); if(pos>=0)m.setSelectionRange(pos,pos+2);
}

/* 양식 칸 채우기 — openForm(신규/기존/임시저장 복원) 공용 */
/* 메모 본문 @태그 하이라이트 (v2.11.0 소유자 지정 — 별도 칩이 아니라 본문 안에).
   textarea 는 부분 스타일이 불가 → 같은 메트릭의 백드롭 층에 linkifyAt 결과를 깔아
   태그 자리에만 배경 하이라이트가 비친다. 실존 관련인만(카드와 같은 규칙 — @홍길동 에서
   '균'만 지워도 즉시 해제). 마지막 개행 보정('\n')은 스크롤 높이 일치용. */
function renderMemoHl(){
  const hl=$('fm-memo-hl'); if(!hl) return;
  /* 구역 제목([제목] 한 줄) 위 가로선도 같은 층에 — 글자 흐름 밖의 빈 표시라 글자 자리·줄 높이는 그대로(memo-sections.js) */
  const v=$('fm-memo').value;
  hl.innerHTML=markSections(linkifyAt(esc(v), S.phonebook), v)+'\n';
  hl.scrollTop=$('fm-memo').scrollTop;
}
/* 하이라이트 일괄 갱신 (v3.0.3) — 전화번호부가 '나중에' 바뀌는 경로용 훅.
   초기 로드 완료·백업 복원 전에 타이핑한 텍스트는 그 시점의 (빈) 전화번호부로
   그려진 채 남는다 — input 이벤트가 없으면 다시 안 그려지므로, 로드/복원이
   끝난 뒤 이 훅으로 실존 판정을 다시 태운다(실사용 "하이라이트 안 뜸" 버그의 원인). */
export function refreshTagHl(){ renderMemoHl(); }
/* 태그 hover 반응 (v3.0.1) — 백드롭 태그 span 의 실제 사각형에 커서가 들어왔는지로
   판정한다(textarea 가 위라 CSS :hover 불가). 맞으면 .hover + 포인터 커서. */
function wireTagHover(ta, hlId){
  let raf=0;
  ta.addEventListener('mousemove',e=>{
    if(raf) return;
    raf=requestAnimationFrame(()=>{ raf=0;
      const hl=$(hlId); if(!hl) return;
      let hit=null;
      hl.querySelectorAll('.at-tag').forEach(sp=>{
        const r=sp.getBoundingClientRect();
        if(!hit && e.clientX>=r.left && e.clientX<=r.right && e.clientY>=r.top && e.clientY<=r.bottom) hit=sp;
        sp.classList.remove('hover');
      });
      if(hit) hit.classList.add('hover');
      ta.style.cursor=hit?'pointer':'';
    });
  });
  ta.addEventListener('mouseleave',()=>{ const hl=$(hlId); if(hl) hl.querySelectorAll('.at-tag.hover').forEach(s=>s.classList.remove('hover')); ta.style.cursor=''; });
}

function fillForm(pre){
  pre=pre||{};
  /* v3.7.0: 제목은 짧게 */
  $('fm-title').textContent=editingId?'업무':'새 업무';
  $('fm-memo').value = pre.memo || '';
  renderMemoHl();

  // 상위 시각 필드 (접수·마감)
  const g=$('fm-grid'); g.innerHTML='';
  enabled().forEach(f=>{
    const v=(pre.f||{})[f.key] ?? (f.key==='received'?new Date().toISOString():'');
    g.insertAdjacentHTML('beforeend',
      `<div class="fm-field"><label>${esc(f.label)}</label>${dtInputHtml('fm-dt', v, `data-fkey="${escAttr(f.key)}"`)}</div>`);
  });
  g.querySelectorAll('.dt-inp').forEach(refreshDow);

  // 관련인 세트
  const cw=$('fm-contacts'); cw.innerHTML='';
  /* v3.8.4 비어 있으면 줄을 만들지 않는다 — 묶음 제목 줄의 [＋ 추가]로 연다(양식이 한 화면에 들어오게) */
  (pre.contacts||[]).forEach(c=>addContactRow(c));

  // 식별번호
  const iw=$('fm-ids'); iw.innerHTML='';
  (pre.ids||[]).forEach(x=>addFormIdRow(x.kind,x.val));

  // 세부 할일
  const sw=$('fm-subs'); sw.innerHTML='';
  (pre.subs||[]).forEach(s=>addFormSubRow(s.title,s.mid,false,s));

  // 파일 링크
  const fw=$('fm-files'); fw.innerHTML='';
  (pre.files||[]).forEach(p=>addFormFileRow(p));
}
/* 팝업 닫기 — editingId 리셋까지 한 곳에서 (ESC·되돌리기·저장 공용).
   v2.5.22: 닫기 전에 임시저장을 확정 플러시한다 (ESC·다른 창으로 나가도 내용 보존).
   최종 저장/되돌리기는 dropDraft()로 초안을 먼저 지우므로 여기서 되살아나지 않는다. */
export function closeForm(){
  saveDraftNow();
  closeModal('formPanel'); editingId=null; draftKey=null; baseline=null; markDraft(0);
  $('formPanel').classList.remove('fm-dock');
}

/* 관련인 행 — v3.2.0(소유자 지정)부터 연락처는 저장 시 표준 하이픈 표기로 정규화한다
   (formatPhone — 접두·자리수 규칙에 맞는 번호만; 내선 등 애매한 표기는 원문 유지.
   v2.5.1의 '입력 그대로 저장' 결정을 개정).
   대신 검색은 filters.js가 숫자만 버전도 haystack에 넣어 010-1234-5678 저장분이
   01012345678 검색으로도 걸린다(v2.5.1) */
function addContactRow(c){
  c=c||{who:'',org:'',phone:'',email:''};
  const row=document.createElement('div'); row.className='contact-row';
  /* v3.5.0 이메일은 **선택**이라 placeholder에 그렇게 적는다 — 소속·이름·연락처 셋만
     전화번호부 등록 자격(phonebook-core.isComplete)이고 이메일은 부가 정보다. */
  row.innerHTML=`<span class="drag-handle" title="드래그하여 순서 변경">⠿</span>
    <input type="text" class="c-org" maxlength="100" placeholder="관련소속" value="${escAttr(c.org||'')}">
    <input type="text" class="c-who" maxlength="100" placeholder="관련인" value="${escAttr(c.who||'')}">
    <input type="text" class="c-phone" maxlength="40" placeholder="연락처" value="${escAttr(c.phone||'')}">
    <input type="text" class="c-email" maxlength="100" placeholder="이메일(선택)" value="${escAttr(c.email||'')}">
    <button class="rm" title="삭제">×</button>`;
  row.querySelector('.rm').addEventListener('click',()=>row.remove());
  /* Enter → 다음 행 이동/추가 (세부 할 일과 동일 UX, v2.5.3) — 같은 칸(열)으로 포커스.
     한글 IME 조합 중 Enter는 무시(조합 확정이 새 행을 만들지 않게). */
  row.querySelectorAll('input').forEach(inp=>inp.addEventListener('keydown',e=>{
    if(e.key!=='Enter'||e.isComposing||e.keyCode===229) return;
    if(e.ctrlKey||e.metaKey) return;            // Ctrl+Enter 는 '저장'(main.js) — 행 추가와 겹치지 않게
    e.preventDefault();
    const rows=[...$('fm-contacts').querySelectorAll('.contact-row')];
    const isLast=rows[rows.length-1]===row;
    if(isLast){ addContactRow(); $('fm-contacts').lastElementChild.querySelector('.'+inp.classList[0]).focus(); }
    else rows[rows.indexOf(row)+1].querySelector('.'+inp.classList[0]).focus();
  }));
  $('fm-contacts').appendChild(row);
}

/* 전화번호부 @ 자동완성(at-complete.js)이 고른 항목을 관련인에 반영 (v2.7.0).
   row 가 주어지면 그 행(관련인 칸에서 직접 검색한 경우)을, 아니면 첫 빈 행을
   채우고 빈 행이 없으면 새 행을 추가한다. at-complete → form 일방향 import.
   메모 @태그 경로(row 없음)는 같은 사람이 이미 행에 있으면 아무것도 하지 않는다 —
   @김철수 를 여러 번 골라도 관련인이 여러 번 쌓이면 안 된다(소유자 지정). */
export function fillContactFromEntry(entry, row){
  entry=entry||{};
  const rows=[...$('fm-contacts').querySelectorAll('.contact-row')];
  if(!row){
    /* 중복 판정은 3칸 그대로 — 이메일은 키가 아니다(phonebook-core.entryKey) */
    const key=entryKey(entry);
    if(rows.some(r=>entryKey({who:r.querySelector('.c-who').value, org:r.querySelector('.c-org').value, phone:r.querySelector('.c-phone').value})===key)) return;
    row=rows.find(r=>
      !r.querySelector('.c-who').value.trim() && !r.querySelector('.c-org').value.trim() && !r.querySelector('.c-phone').value.trim()
      && !r.querySelector('.c-email').value.trim());
  }
  if(!row){ addContactRow({who:entry.who||'', org:entry.org||'', phone:entry.phone||'', email:entry.email||''}); return; }
  row.querySelector('.c-who').value=entry.who||'';
  row.querySelector('.c-org').value=entry.org||'';
  row.querySelector('.c-phone').value=entry.phone||'';
  row.querySelector('.c-email').value=entry.email||'';
}

/* 식별번호 행 */
function idKindOptions(){ return S.idKinds.concat(['기타']); }
function addFormIdRow(kind,val){
  const row=document.createElement('div'); row.className='fid-row';
  const opts=idKindOptions();
  const isEtc = !!kind && !S.idKinds.includes(kind);
  const sel = opts.map(k=>{ const s=(k===kind||(k==='기타'&&isEtc))?' selected':''; return `<option value="${escAttr(k)}"${s}>${esc(k)}</option>`; }).join('');
  row.innerHTML=`<span class="drag-handle" title="드래그하여 순서 변경">⠿</span>`
    + `<select class="fid-kind">${sel}</select>`
    + `<input type="text" class="fid-etc" maxlength="100" placeholder="명칭 직접입력" value="${isEtc?escAttr(kind):''}" style="${isEtc?'':'display:none'}">`
    + `<input type="text" class="fid-val" maxlength="100" placeholder="번호 입력" value="${escAttr(val||'')}">`
    + `<button class="rm" title="삭제">×</button>`;
  const selEl=row.querySelector('.fid-kind'), etcEl=row.querySelector('.fid-etc');
  selEl.addEventListener('change',()=>{ if(selEl.value==='기타'){etcEl.style.display='';etcEl.focus();} else etcEl.style.display='none'; });
  row.querySelector('.rm').addEventListener('click',()=>row.remove());
  $('fm-ids').appendChild(row);
}

/* 세부 할일 행 (Enter → 다음 줄 자동 생성) */
function addFormSubRow(title,mid,focusIt,sub){
  sub=sub||{};
  const row=document.createElement('div'); row.className='fsub-row';
  if(sub.id!=null) row.dataset.subid=sub.id;
  row.dataset.done = sub.done?'1':'0';
  const md=mid?{date:isoToDateStr(mid),time:isoToTimeStr(mid)}:{date:'',time:''};
  row.innerHTML=`<span class="drag-handle" title="드래그하여 순서 변경">⠿</span>
    <div class="fsub-chk chk ${sub.done?'on':''}" title="완료 표시"></div>
    <input type="text" class="fsub-title" maxlength="500" placeholder="하위 업무" value="${escAttr(title||'')}">
    <input type="text" class="sub-owner" maxlength="100" placeholder="담당" title="비우면 본인" value="${escAttr(sub.owner||'')}">
    <span class="dt-inp fsub-dt">${dtInner(md.date, md.time)}</span>
    <button class="rm" title="삭제">×</button>`;
  const chk=row.querySelector('.fsub-chk');
  chk.addEventListener('click',()=>{ const on=row.dataset.done==='1'; row.dataset.done=on?'0':'1'; chk.classList.toggle('on',!on);
    row.querySelector('.fsub-title').classList.toggle('sdone',!on); });
  if(sub.done) row.querySelector('.fsub-title').classList.add('sdone');
  row.querySelector('.rm').addEventListener('click',()=>row.remove());
  const titleInput=row.querySelector('.fsub-title');
  titleInput.addEventListener('keydown',e=>{
    if(e.ctrlKey||e.metaKey) return;            // Ctrl+Enter 는 '저장'(main.js)
    if(e.key==='Enter'){ e.preventDefault();
      const rows=[...$('fm-subs').querySelectorAll('.fsub-row')];
      const isLast = rows[rows.length-1]===row;
      if(isLast){ addFormSubRow('','',true); }
      else { const next=rows[rows.indexOf(row)+1]; next&&next.querySelector('.fsub-title').focus(); }
    }
  });
  $('fm-subs').appendChild(row);
  refreshDow(row.querySelector('.dt-inp'));
  if(focusIt) titleInput.focus();
}

/* 파일 링크 행 — 체크 버튼으로 두 모드 전환:
   활성화(체크 on)=이름을 클릭하면 파일 열림(수정 잠금), 비활성화(off)=경로 직접 수정.
   경로 값은 항상 숨은 .ffile-path 인풋에 담겨 collectForm이 그대로 읽는다. */
function fileName(p){ p=String(p||'').trim(); return (p.split(/[\\/]/).filter(Boolean).pop()||p); }
/* 파일·폴더 고르기 메뉴(＋ 추가 · 각 줄의 [찾기]) — 한 번에 하나만 열린다 */
function closeLinkMenus(){ document.querySelectorAll('.linkmenu').forEach(m=>{ m.style.display='none'; }); }
const openLinkMenuEl=()=>[...document.querySelectorAll('.linkmenu')].find(m=>m.style.display!=='none');
function toggleLinkMenu(menu){
  const on=menu.style.display==='none';
  closeLinkMenus(); if(!on) return;
  menu.classList.remove('up'); menu.style.display='block';
  /* 맨 아래 줄 — 양식 바닥의 단추 줄이나 창 끝에 가리면 위로 연다 */
  const acts=document.querySelector('#formPanel .fm-actions'), end=Math.min(window.innerHeight, acts ? acts.getBoundingClientRect().top : Infinity);
  menu.classList.toggle('up', menu.getBoundingClientRect().bottom>end);
  const b=menu.querySelector('button'); if(b) b.focus({preventScroll:true});
}
/* 네이티브 선택창(파일용·폴더용이 따로다). start = 지금 경로 — 그 폴더에서 열린다. 취소·실패면 null */
async function pickPath(cmd, start){
  closeLinkMenus();
  try{ return await invoke(cmd, start ? {start} : undefined) || null; }
  catch(e){ await appAlert('선택 실패: '+e); return null; }
}
function addFormFileRow(path, active){
  active = active!==false;                       // 기본 활성화(링크 모드)
  const row=document.createElement('div'); row.className='ffile-row';
  row.innerHTML=`<span class="drag-handle" title="드래그하여 순서 변경">⠿</span>
    <button type="button" class="ffile-toggle chk ${active?'on':''}" title="활성화: 이름 클릭 시 파일 열기 · 비활성화: 경로 수정/찾기"></button>
    <span class="ffile-link" title="열기" style="${active?'':'display:none'}">${esc(fileName(path)||'(경로 없음)')}</span>
    <input type="text" class="ffile-path" maxlength="1000" placeholder="파일 경로 (직접 붙여넣기 가능)" value="${escAttr(path||'')}" style="${active?'display:none':''}">
    <span class="linkmenu-wrap" style="${active?'display:none':''}"><button type="button" class="ffile-browse" title="파일·폴더 찾아보기" aria-haspopup="true">찾기</button>
      <div class="linkmenu" style="display:none"><button type="button" class="lm-item" data-pick="pick_file_path">파일 선택…</button><button type="button" class="lm-item" data-pick="pick_folder_path">폴더 선택…</button></div></span>
    <button type="button" class="ffile-doc" title="문서 탭에서 보기" style="display:none">문서</button>
    <button class="rm" title="삭제">×</button>`;
  const toggle=row.querySelector('.ffile-toggle'), link=row.querySelector('.ffile-link'),
        input=row.querySelector('.ffile-path'), browse=row.querySelector('.linkmenu-wrap'), menu=row.querySelector('.linkmenu'), docBtn=row.querySelector('.ffile-doc');
  /* v3.8.1 [문서] — 링크가 문서 탭의 폴더 안(그 폴더·하위 폴더·파일)이면 문서 탭으로 바로 간다 */
  const syncDoc=on=>{ docBtn.style.display = on && docTarget(input.value.trim()) ? '' : 'none'; };
  const setMode=on=>{ link.style.display=on?'':'none'; input.style.display=on?'none':''; browse.style.display=on?'none':''; syncDoc(on); };
  toggle.addEventListener('click',()=>{
    const on=toggle.classList.toggle('on');
    if(on){ const p=input.value.trim(); link.textContent=fileName(p)||'(경로 없음)'; link.title='열기: '+p; }  // 활성화: 이름 갱신
    setMode(on);
    if(!on) input.focus();                        // 비활성화: 수정 편의상 포커스
  });
  link.addEventListener('click',async ()=>{ const p=input.value.trim();
    if(p) openPath(p).catch(err=>appAlert('파일을 열 수 없습니다:\n'+p+'\n\n'+err)); });
  row.querySelector('.ffile-browse').addEventListener('click',()=>toggleLinkMenu(menu));
  menu.addEventListener('click',async e=>{         // 고른 파일·폴더가 이 행의 경로가 된다
    const b=e.target.closest('[data-pick]'); if(!b) return;
    const p=await pickPath(b.dataset.pick, input.value.trim());
    if(!p) return;
    input.value=p; link.textContent=fileName(p); link.title='열기: '+p; syncDoc(toggle.classList.contains('on'));
    scheduleDraft();                                // 값을 코드로 바꾸면 input 이벤트가 없어 임시저장이 돌지 않는다
  });
  docBtn.addEventListener('click',async()=>{ const p=input.value.trim(); if(!p) return; await closeForm(); showDoc(p); });
  syncDoc(active);
  row.querySelector('.rm').addEventListener('click',()=>row.remove());
  $('fm-files').appendChild(row);
}

/* v3.7.0 파일 끌어다 놓기 → 이 양식의 링크 칸에 추가 (filedrop.js). 이미 있는 경로는 건너뛴다.
   S.items 는 건드리지 않는다 — 반영은 [저장]뿐(임시저장은 평소처럼 돈다). 추가한 개수를 돌려준다. */
export function addLinkPaths(paths){
  const key=p=>String(p||'').trim().replace(/\//g,'\\').replace(/\\+$/,'').toLowerCase();
  const have=new Set([...$('fm-files').querySelectorAll('.ffile-path')].map(i=>key(i.value)));
  let n=0;
  for(const p of paths||[]){ const v=String(p||'').trim(); if(!v||have.has(key(v))) continue; have.add(key(v)); addFormFileRow(v); n++; }
  if(n) scheduleDraft();
  return n;
}

function collectForm(){
  const f={};
  $('fm-grid').querySelectorAll('[data-fkey]').forEach(sp=>{ const v=readDtInput(sp); f[sp.dataset.fkey] = (v===null?'':v); });
  const contacts=[...$('fm-contacts').querySelectorAll('.contact-row')].map(r=>({
    who:r.querySelector('.c-who').value.trim(), org:r.querySelector('.c-org').value.trim(), phone:formatPhone(r.querySelector('.c-phone').value),   /* v3.2.0 표준 표기 */
    email:r.querySelector('.c-email').value.trim()                                                                                                 /* v3.5.0 이메일은 trim 만 */
  })).filter(c=>c.who||c.org||c.phone);
  const ids=[...$('fm-ids').querySelectorAll('.fid-row')].map(r=>{
    const sel=r.querySelector('.fid-kind').value, etc=r.querySelector('.fid-etc').value.trim(), val=r.querySelector('.fid-val').value.trim();
    const kind=sel==='기타'?(etc||'기타'):sel; return val?{kind,val}:null;
  }).filter(Boolean);
  const memo1=$('fm-memo').value.trim().split('\n')[0].trim();
  const subs=[...$('fm-subs').querySelectorAll('.fsub-row')].map(r=>{
    const dt=r.querySelector('.fsub-dt'); const raw=readDtInput(dt); const mid=(raw===null?'':raw);
    let t=r.querySelector('.fsub-title').value.trim();
    if(!t && subFromMemo && mid) t=(memo1||'점검').slice(0,500);     // v3.8.0 (위 subFromMemo 설명)
    if(!t)return null;
    const id = r.dataset.subid!=null && r.dataset.subid!=='' ? Number(r.dataset.subid) : newId();
    const done = r.dataset.done==='1';
    // 기존 세부의 알람 확인 상태(al) 보존. 단 점검시각이 바뀌면 알람 재무장.
    let al={};
    if(editingId){ const cur=S.items.find(x=>x.id===editingId); const prev=cur&&(cur.subs||[]).find(s=>s.id===id);
      if(prev){ al = (prev.mid===mid) ? (prev.al||{}) : {}; } }
    return {id, title:t, mid, done, al, owner:r.querySelector('.sub-owner').value.trim()};
  }).filter(Boolean);
  const files=[...$('fm-files').querySelectorAll('.ffile-path')].map(i=>i.value.trim()).filter(Boolean);
  // 항목 담당자 입력은 v2.5.2 제거 — 담당은 세부할일 전용. 기존 it.owner는 저장 시 건드리지 않아 보존된다.
  return {memo:$('fm-memo').value.trim(), f, contacts, ids, subs, files};
}

/* 메모칸 높이 조절 손잡이(v3.8.4 소유자 지정 — 늘릴 수 있다는 표시를 글자 없이). 브라우저 기본 모서리 손잡이는
   작고 흐려 보이지 않아 직접 만든다. 높이는 이 양식을 닫을 때까지만 유지(저장하지 않음). 두 번 누르면 기본 높이. */
function initMemoGrip(){
  const g=$('fm-memo-grip'), m=$('fm-memo'); if(!g||!m) return;
  let from=null;
  g.addEventListener('mousedown', e=>{ if(e.button!==0) return; e.preventDefault(); from={y:e.clientY, h:m.offsetHeight}; document.body.classList.add('memo-resizing'); });
  document.addEventListener('mousemove', e=>{
    if(!from) return;
    if(e.buttons===0){ from=null; document.body.classList.remove('memo-resizing'); return; }
    m.style.height=Math.max(120, Math.min(1600, from.h+(e.clientY-from.y)))+'px';
  });
  document.addEventListener('mouseup', ()=>{ if(!from) return; from=null; document.body.classList.remove('memo-resizing'); });
  g.addEventListener('dblclick', ()=>{ m.style.height=''; });
}
export function initForm(){
  initMemoGrip();
  // 팝업이 어느 탭에서든 뜨도록 formPanel을 body 직속으로 이동
  document.body.appendChild($('formPanel'));
  wireTagHover($('fm-memo'), 'fm-memo-hl');
  $('fm-contactadd').addEventListener('click',()=>addContactRow());
  $('fm-idadd').addEventListener('click',()=>{
    addFormIdRow(S.idKinds[0]||'기타','');
  });
  $('fm-subadd').addEventListener('click',()=>addFormSubRow('','',true));
  enableDragReorder($('fm-subs'), '.fsub-row', '.drag-handle');
  enableDragReorder($('fm-ids'), '.fid-row', '.drag-handle');        // v2.5.1 식별번호도 드래그 정렬
  enableDragReorder($('fm-contacts'), '.contact-row', '.drag-handle'); // v2.5.3 관련인도 드래그 정렬
  /* v2.5.18 파일 링크도 드래그 정렬 — collectForm 이 .ffile-path 를 DOM 순서대로 읽으므로
     onDrop 콜백 없이 순서가 그대로 저장된다(fm-subs 와 동일 패턴). */
  enableDragReorder($('fm-files'), '.ffile-row', '.drag-handle');
  /* 파일·폴더 링크 (v3.0.1 메뉴 버튼 패턴) — 상위 버튼 하나를 누르면 아래로 하위
     메뉴(파일/폴더)가 열린다. 항목 선택이라는 메소드는 동일하고 층위만 나뉜다.
     네이티브 선택창이 파일용·폴더용으로 분리돼 있어 대화상자 자체는 못 합친다.
     행 구조·열기는 종류와 무관하게 동일(open_file_path — 폴더면 탐색기). */
  $('fm-linkadd').addEventListener('click',()=>toggleLinkMenu($('fm-linkmenu')));
  document.addEventListener('click',e=>{ if(!e.target.closest('.linkmenu-wrap')) closeLinkMenus(); });   // 바깥 클릭 닫기
  document.addEventListener('focusin',e=>{ const m=openLinkMenuEl(); if(m && !m.parentElement.contains(e.target)) closeLinkMenus(); });   // Tab 으로 나감
  document.addEventListener('keydown',e=>{            // ESC 는 메뉴만 닫는다(양식을 닫는 main.js 보다 먼저)
    const m=e.key==='Escape' && openLinkMenuEl(); if(!m) return;
    e.preventDefault(); e.stopPropagation(); closeLinkMenus(); m.parentElement.querySelector('button').focus();
  }, true);
  const pickLink=async cmd=>{ const p=await pickPath(cmd); if(p){ addFormFileRow(p); scheduleDraft(); } };
  $('fm-pickfile').addEventListener('click',()=>pickLink('pick_file_path'));
  $('fm-pickfolder').addEventListener('click',()=>pickLink('pick_folder_path'));
  $('blankForm').addEventListener('click',()=>openForm({}));          // v3.7.0 [입력] = 빈 양식
  /* 되돌리기 — 마지막으로 저장된 내용으로 복구(임시저장분 폐기).
     새 항목은 되돌릴 저장본이 없으므로 '작성 중인 내용 비우기'로 동작한다. */
  $('fm-revert').addEventListener('click',async ()=>{
    const cur = editingId ? S.items.find(x=>x.id===editingId) : null;
    if(!await appConfirm(cur ? '마지막으로 저장한 내용으로 되돌립니다.\n지금 화면의 임시저장 내용은 사라집니다. 계속할까요?'
                    : '작성 중인 내용을 모두 비웁니다. 계속할까요?')) return;
    dropDraft(draftKey);
    openForm(cur || {});                                   // 저장본(또는 빈 양식)으로 다시 그림
  });
  /* 본문 @태그 클릭 → 관련 업무 팝업. v3.0.2: 캐럿 판정 폐지 — 줄 끝 클릭 시 캐럿이
     태그 끝으로 스냅돼 태그에 닿지도 않았는데 팝업이 뜨던 오작동(소유자 피드백).
     hover 와 같은 기하 판정: 커서가 실제로 태그 사각형 위(.hover)일 때만 연다. */
  $('fm-memo').addEventListener('click',()=>{
    const sp=$('fm-memo-hl') && $('fm-memo-hl').querySelector('.at-tag.hover');
    if(sp) openRelated(sp.dataset.at);
  });
  /* 백드롭 하이라이트 스크롤 동기 — 안 맞으면 하이라이트가 글자와 어긋난다 */
  $('fm-memo').addEventListener('scroll',()=>{ const hl=$('fm-memo-hl'); if(hl) hl.scrollTop=$('fm-memo').scrollTop; });
  /* 임시저장 트리거 — 입력·선택·행 추가/삭제 모두 (change 는 select·날짜 위젯용) */
  $('formPanel').addEventListener('input',e=>{ if(e.target.id==='fm-memo') renderMemoHl(); scheduleDraft(); });
  $('formPanel').addEventListener('change',scheduleDraft);
  $('formPanel').addEventListener('click',e=>{ if(e.target.closest('.rm,.fsub-chk,.fsub-add')) scheduleDraft(); });
  $('fm-save').addEventListener('click',()=>commitForm());
  /* v3.7.0 업무 종료 — 연 채로 저장 + 완료 처리. 완료 체크(카드의 ○)와 같은 toggleDone 을 탄다. */
  $('fm-finish').addEventListener('click',()=>commitForm({finish:true}));
  /* v3.7.0 다시 진행 — 완료 업무(읽기 전용)를 진행 중으로 되돌리고 그 자리에서 고칠 수 있게 다시 연다 */
  $('fm-reopen').addEventListener('click',()=>{
    const it=editingId ? S.items.find(x=>x.id===editingId) : null;
    if(!it||!it.done) return;
    toggleDone(it); persist();
    openForm(it);
    showToast('진행 중으로 되돌렸습니다',()=>{
      const cur=S.items.find(x=>x.id===it.id);
      if(!cur||cur.done) return;
      if(isOpen('formPanel') && editingId===cur.id){ dropDraft(draftKey); closeForm(); }
      toggleDone(cur); persist();
    });
  });
  $('fm-close').addEventListener('click',()=>closeForm());
  $('fm-book').addEventListener('click',()=>openBook());
  initBook();
  /* 공유 — 업무 한 건을 메모지 그림으로(미리 보기 창에서 그림 복사·글자로 복사·파일로 저장). 진행 중·완료 양식 모두 */
  if($('fm-share')) $('fm-share').addEventListener('click',()=>openShare());
  initShare();
}

/* 양식 확정 — [저장]·[업무 종료] 공용. finish 면 저장과 함께 완료 처리하고 [실행 취소]를 준다. */
async function commitForm(opts){
  const finish=!!(opts&&opts.finish);
  {
    // F3: 저장 전 오입력 검사 (포커스 남아있으면 판정되도록 먼저 blur)
    if(document.activeElement && $('formPanel').contains(document.activeElement)) document.activeElement.blur();
    if(!validateAllDt($('formPanel'))){
      await appAlert('날짜·시각 입력이 올바르지 않습니다.\n빨갛게 표시된 칸을 확인해주세요.\n(예: 2026/07/10 · 18:30)');
      return;
    }
    const d=collectForm();
    const prev = editingId ? S.items.find(x=>x.id===editingId) : null;
    if(editingId){
      const it=prev;
      if(it){
        const oldDue=(it.f||{}).due;
        // it.owner는 그대로 둔다 — 항목 담당자 UI 제거(v2.5.2), 저장돼 있던 값은 보존(데이터 호환)
        it.memo=d.memo; it.f=d.f; it.contacts=d.contacts; it.ids=d.ids; it.subs=d.subs; it.files=d.files; it.staged=false;
        it.al = it.al || {};
        if(oldDue !== d.f.due) delete it.al.due;   // F2: 마감이 바뀌면 알람 재무장
        /* 양식을 연 채 이 업무가 완료됐을 수 있다(문서 탭 옆 칸 양식은 가림막이 없어 카드의 ○ 가 눌린다).
           증분 저장은 완료 업무를 다시 쓰지 않으므로 표시하지 않으면 고친 내용이 조용히 사라진다. */
        if(it.done) S.doneDirty.add(it.id);
      }
    }
    let target=prev;
    if(!editingId){
      target=makeItem({memo:d.memo, staged:false, f:d.f, contacts:d.contacts, ids:d.ids, subs:d.subs, files:d.files});
      S.items.push(target);
    }
    if(finish && target && !target.done) toggleDone(target);
    dropDraft(draftKey);                       // 최종 저장 = 임시저장분 폐기
    closeForm(); persist();
    /* v2.9.0 자동 연동(소유자 지정): 저장한 관련인 중 3칸 완비만 전화번호부에 흡수 */
    absorbIntoPhonebook(d.contacts);
    if(finish && target){
      const id=target.id;
      showToast('업무를 완료했습니다',()=>{ const cur=S.items.find(x=>x.id===id); if(cur&&cur.done){ toggleDone(cur); persist(); } });
    }
  }
}

/* ── 메모 2쪽 보기 (v3.7.0 → v3.7.1 개편, 소유자 지정: "한글 두 쪽 보기처럼, 편집 가능") ──────────
   쪽(종이 한 장 크기)을 두 장씩 나란히 놓고 **아래로 스크롤**하며 읽는다(1·2쪽, 그 아래 3·4쪽 …).
   각 쪽은 같은 크기의 textarea 라서 그 자리에서 고칠 수 있고, 고친 내용은 곧바로 양식 메모(#fm-memo)에
   반영된다(임시저장·@태그 하이라이트가 평소처럼 돈다). 완료 업무(읽기 전용 양식)에서는 쪽도 읽기 전용.
   쪽 나누기: 같은 글꼴·폭의 숨은 측정 칸에 글을 넣어 '이 쪽에 넘치지 않는 최대 길이'를 이분 탐색으로
   찾고, 가능하면 줄바꿈·띄어쓰기에서 끊는다. 쪽 조각을 그대로 이어 붙이면 원문이 된다(글자 추가 없음).
   ⚠️ 한글 조합 중(isComposing)에는 다시 나누지 않는다 — 조합 중에 textarea 값을 바꾸면 글자가 깨진다. */
let bookTas=[], bookRO=false, bookFlowTimer=null, bookMemoTimer=null, bookDirty=Infinity, bookJob=0;
const bookFull=()=>bookTas.map(t=>t.value).join('');
const bookOver=t=>t.scrollHeight>t.clientHeight+1;
function bookFits(m, str){ m.value=str; return m.scrollHeight <= m.clientHeight+1; }
/* text 의 s 위치에서 시작하는 한 쪽의 끝 — 넘치지 않는 최대 길이를 이분 탐색, 가능하면 줄바꿈·띄어쓰기에서 끊는다 */
function bookPageEnd(m, text, s){
  if(bookFits(m, text.slice(s))) return text.length;
  let lo=s+1, hi=text.length;                         // fits(s..lo) 는 참이라고 보고 최대 끝을 찾는다
  while(lo<hi){ const mid=Math.ceil((lo+hi)/2); if(bookFits(m, text.slice(s,mid))) lo=mid; else hi=mid-1; }
  let e=Math.max(lo, s+1);
  const piece=text.slice(s,e);
  const nl=piece.lastIndexOf('\n'), sp=piece.lastIndexOf(' ');
  const soft = nl>piece.length*0.6 ? nl+1 : (sp>piece.length*0.8 ? sp+1 : 0);
  if(soft>0 && e<text.length) e=s+soft;
  return e;
}
function paginate(text){
  const m=$('book-measure'); const pages=[]; let s=0;
  if(!m || !text) return [text||''];
  while(s<text.length){ const e=bookPageEnd(m, text, s); pages.push(text.slice(s,e)); s=e; }
  return pages;
}
const bookPageHtml=i=>`<div class="book-page"><div class="book-hl" aria-hidden="true"></div><textarea class="book-ta" spellcheck="false" maxlength="50000" aria-label="${i+1}쪽"></textarea><span class="book-no num">${i+1}</span></div>`;
/* 쪽 i 의 시작 위치(전체 글 기준) */
const pageStart=i=>bookTas.slice(0,i).reduce((a,t)=>a+t.value.length,0);
/* 구역 제목([제목] 한 줄) 위 가로선 — 쪽마다 글자 뒤의 꾸밈 층(.book-hl)에만 그린다. 쪽 나누기 계산(측정 칸)에는 들어가지 않는다.
   입력 처리 길(bookChanged·bookPush)에서는 '다시 그릴 쪽'만 적어 두고, 그리기는 다음 그림 틀(requestAnimationFrame)에서 한 번에 —
   입력 중에 레이아웃을 더 일으키지 않는다. 쪽 i 의 선은 앞 쪽의 끝 글자에도 달려 있으므로 고친 쪽과 그다음 쪽을 함께 적는다. */
let bookSecDirty=new Set(), bookSecRaf=0;
function bookSecMark(from, to){
  for(let i=Math.max(0,from); i<=Math.min(to, bookTas.length-1); i++) bookSecDirty.add(i);
  if(!bookSecRaf && bookSecDirty.size) bookSecRaf=requestAnimationFrame(bookSecPaint);
}
function bookSecPaint(){
  bookSecRaf=0;
  const want=[...bookSecDirty].filter(i=>i<bookTas.length); bookSecDirty.clear();
  if(!want.length) return;
  const full=bookFull(), starts=[]; let acc=0;
  bookTas.forEach(t=>{ starts.push(acc); acc+=t.value.length; });
  for(const i of want){
    const t=bookTas[i], hl=t.previousElementSibling; if(!hl || !hl.classList.contains('book-hl')) continue;
    const v=t.value, s=starts[i];
    hl.innerHTML=markSections(esc(v), v, sectionLinesIn(full, s, s+v.length))+'\n';
    hl.scrollTop=t.scrollTop;
  }
}
/* 지금 커서의 전체 글 기준 위치(쪽 밖에 있으면 null) */
function bookCaret(){ const a=document.activeElement, i=bookTas.indexOf(a); return i<0 ? null : pageStart(i)+a.selectionStart; }
/* 전체 글 위치 caret 에 커서를 둔다 */
function bookPlace(caret){
  if(caret==null || !bookTas.length) return;
  let start=0, idx=bookTas.length-1;
  for(let i=0;i<bookTas.length;i++){ const L=bookTas[i].value.length; if(caret<start+L || (caret===start+L && i===bookTas.length-1)){ idx=i; break; } start+=L; }
  if(idx===bookTas.length-1) start=pageStart(idx);
  const t=bookTas[idx];
  if(document.activeElement!==t) t.focus({preventScroll:false});
  const off=Math.max(0, Math.min(t.value.length, caret-start)); t.setSelectionRange(off,off);
}
/* 쪽 배열을 화면에 반영 — 바뀐 쪽만 값을 고치고, 쪽 수가 달라질 때만 쪽을 새로 만든다 */
function setPages(pages, caret){
  const box=$('book-pages');
  if(pages.length!==bookTas.length){
    box.innerHTML=pages.map((_,i)=>bookPageHtml(i)).join('');
    bookTas=[...box.querySelectorAll('.book-ta')];
    bookTas.forEach(t=>{ t.readOnly=bookRO; });
  }
  pages.forEach((p,i)=>{ if(bookTas[i].value!==p) bookTas[i].value=p; });
  bookSecMark(0, bookTas.length-1);
  $('book-pos').textContent=`${pages.length}쪽`;
  bookPlace(caret);
}
function renderBook(text, caret){ setPages(paginate(text), caret); }

/* ── 입력 지연 해결 (v3.7.4) ───────────────────────────────────────────────────────────
   예전엔 글자 하나마다 글 전체를 처음부터 다시 쪽 나누기(쪽마다 측정 열 번 남짓 = 레이아웃 강제)했고,
   양식 메모의 하이라이트·임시저장까지 매번 돌려 24쪽 메모에서 키 하나에 0.2초씩 걸렸다(실측).
   이제는 ① 고친 쪽에 아직 자리가 있으면 측정 없이 끝, ② 넘치면 넘친 꼬리만 다음 쪽 앞으로 밀고
   (그 쪽도 넘치면 또 밀고) 멈춘다, ③ 지워서 빈 자리가 생긴 쪽을 앞으로 당겨 채우는 정리는 입력이
   멈췄을 때 뒤에서 조금씩(8ms 단위) 하고, 그 사이 다시 입력하면 버린다, ④ 양식 메모 값은 바로 맞추되
   하이라이트·임시저장을 깨우는 input 이벤트는 입력이 멈춘 뒤 한 번만 보낸다(닫을 때 반드시 보낸다). */
function bookPush(i){
  const m=$('book-measure'), caret=bookCaret();
  let k=i, grew=false;
  /* 바로 밀어 주는 건 고친 쪽과 다음 쪽까지(지금 보이는 곳). 그 뒤 쪽이 넘치면 잠깐 가려진 채로 두고
     입력이 멈춘 뒤 정리(bookReflow)가 맞춘다 — 꽉 찬 쪽이 줄줄이 이어지면 끝까지 연쇄로 밀려 키 하나에
     0.1초가 걸렸다(실측). 글은 쪽 칸 안에 그대로 있으므로 잃는 것은 없다. */
  while(k<bookTas.length && k<=i+1 && bookOver(bookTas[k])){
    const v=bookTas[k].value, e=bookPageEnd(m, v, 0);
    bookTas[k].value=v.slice(0,e);
    if(k+1>=bookTas.length){                          // 마지막 쪽이 넘쳤으면 새 쪽을 붙인다
      $('book-pages').insertAdjacentHTML('beforeend', bookPageHtml(bookTas.length));
      const t=$('book-pages').lastElementChild.querySelector('.book-ta'); t.readOnly=bookRO; bookTas.push(t); grew=true;
    }
    bookTas[k+1].value=v.slice(e)+bookTas[k+1].value;
    k++;
  }
  if(grew) $('book-pos').textContent=`${bookTas.length}쪽`;
  bookSecMark(i, k+1);
  bookPlace(caret);
}
function bookSyncMemo(now){
  const m=$('fm-memo'); if(!m) return;
  const full=bookFull();
  if(m.value!==full) m.value=full;                    // 값은 바로(저장·되돌리기가 언제 읽어도 맞게)
  clearTimeout(bookMemoTimer);
  const fire=()=>{ bookMemoTimer=null; m.dispatchEvent(new Event('input',{bubbles:true})); };   // 하이라이트·임시저장
  if(now) fire(); else bookMemoTimer=setTimeout(fire, 300);
}
function bookFlushMemo(){ if(bookMemoTimer){ clearTimeout(bookMemoTimer); bookSyncMemo(true); } }
function bookMarkDirty(i){
  bookDirty=Math.min(bookDirty, i); bookJob++;        // 돌던 정리는 버린다
  clearTimeout(bookFlowTimer); bookFlowTimer=setTimeout(bookReflow, 600);
}
/* 입력이 멈춘 뒤 — 더러워진 쪽부터 다시 나눈다. 기존 쪽 경계와 다시 맞으면 나머지는 그대로 쓴다 */
function bookReflow(){
  if(!isOpen('bookModal') || !bookTas.length) return;
  const job=++bookJob, text=bookFull(), from=Math.max(0, Math.min(bookDirty, bookTas.length-1));
  bookDirty=Infinity;
  const vals=bookTas.map(t=>t.value), bounds=new Map(); let acc=0;
  vals.forEach((v,k)=>{ bounds.set(acc,k); acc+=v.length; });
  /* 그대로 다시 쓸 수 있는 꼬리 = 그 쪽부터 끝까지 넘친 쪽이 하나도 없을 때만(넘친 쪽은 반드시 다시 나눈다) */
  const tailOk=new Array(vals.length+1).fill(true);
  for(let k=vals.length-1;k>=0;k--) tailOk[k]=tailOk[k+1] && !bookOver(bookTas[k]);
  const pages=vals.slice(0,from), m=$('book-measure');
  let s=pages.reduce((a,v)=>a+v.length,0);
  const step=()=>{
    if(job!==bookJob || !isOpen('bookModal') || bookFull()!==text){ bookDirty=Math.min(bookDirty, from); return; }
    const t0=performance.now();
    while(s<text.length && performance.now()-t0<8){
      if(pages.length>from && bounds.has(s) && tailOk[bounds.get(s)]){ pages.push(...vals.slice(bounds.get(s))); s=text.length; break; }
      const e=bookPageEnd(m, text, s); pages.push(text.slice(s,e)); s=e;
    }
    if(s<text.length){ setTimeout(step, 0); return; }
    if(!pages.length) pages.push('');
    if(pages.length===vals.length && pages.every((p,k)=>p===vals[k])) return;
    setPages(pages, bookCaret());
  };
  step();
}
function bookChanged(t){
  if(bookRO) return;
  const i=bookTas.indexOf(t); if(i<0) return;
  if(bookOver(t)) bookPush(i);                        // 자리가 남으면 측정 없이 끝
  bookSecMark(i, i+1);
  bookSyncMemo(false);
  bookMarkDirty(i);
}
function bookSave(){
  if(bookRO){ closeBook(); return; }                  // 완료 업무(읽기 전용)는 저장할 것이 없다 — 닫기만
  closeBook();                                        // 고친 글을 양식 메모에 맞추고(input 이벤트까지) 닫는다
  const save=topSave(); if(save) save();              // 이제 맨 위는 양식 — 양식 [저장]과 같은 길(저장 후 양식 닫힘)
}
function closeBook(){
  bookFlushMemo(); bookJob++; clearTimeout(bookFlowTimer);
  closeModal('bookModal');
}
export function openBook(){
  const text=String($('fm-memo').value||'');
  bookRO=formReadonly(); bookDirty=Infinity; bookJob++;
  $('book-title').textContent=(text.split('\n')[0]||'메모').slice(0,60);
  bookTas=[]; $('book-pages').innerHTML='';
  /* v3.7.5 소유자 지정: ESC = 2쪽 보기만 닫고 양식으로(고친 글은 양식에 남는다, 저장 전),
     Ctrl+S·Ctrl+Enter = 2쪽 보기를 닫고 양식을 그대로 저장해 메인 화면으로.
     예전엔 2쪽 보기에 저장 동작이 없어 밑의 양식 저장이 불려, 양식은 닫히는데 2쪽 보기만 메인 화면 위에 남았다. */
  openModal('bookModal', {close:closeBook, save:bookSave});
  requestAnimationFrame(()=>{                       // 레이아웃이 잡힌 뒤 쪽을 나눈다
    renderBook(text, null);
    /* 커서는 1쪽 맨 앞 — 그냥 focus 하면 커서가 1쪽 끝에 놓이며 보기 칸이 그쪽으로 스크롤돼 첫머리가 가려졌다 */
    if(!bookRO&&bookTas[0]){ bookTas[0].focus({preventScroll:true}); bookTas[0].setSelectionRange(0,0); }
    $('book-view').scrollTop=0;
  });
}
function initBook(){
  if(!$('bookModal')) return;
  document.body.appendChild($('bookModal'));          // 양식 위에서도 뜨도록 body 직속
  $('bookClose').addEventListener('click',closeBook);
  $('bookDone').addEventListener('click',closeBook);
  const box=$('book-pages');
  box.addEventListener('input',e=>{ if(e.target.classList.contains('book-ta') && !e.isComposing) bookChanged(e.target); });
  box.addEventListener('compositionend',e=>{ if(e.target.classList.contains('book-ta')) bookChanged(e.target); });
  /* 쪽 칸이 잠깐 넘쳐 안에서 밀려도 선 층이 함께 가도록(scroll 은 거품이 일지 않아 잡는 단계에서) */
  box.addEventListener('scroll',e=>{ const t=e.target; if(t.classList && t.classList.contains('book-ta') && t.previousElementSibling) t.previousElementSibling.scrollTop=t.scrollTop; }, true);
  /* 쪽 경계 넘나들기 — 쪽 끝에서 → / ↓ 는 다음 쪽 처음으로, 쪽 처음에서 ← / ↑ 는 앞 쪽 끝으로,
     쪽 처음에서 Backspace 는 앞 쪽의 마지막 글자를, 쪽 끝에서 Delete 는 다음 쪽의 첫 글자를 지운다 */
  box.addEventListener('keydown',e=>{
    const t=e.target; if(!t.classList || !t.classList.contains('book-ta') || e.isComposing) return;
    const i=bookTas.indexOf(t), a=t.selectionStart, b=t.selectionEnd, len=t.value.length;
    if(a!==b) return;
    const go=(j,pos)=>{ const u=bookTas[j]; if(!u) return; e.preventDefault(); u.focus(); const p=pos==='end'?u.value.length:0; u.setSelectionRange(p,p); };
    if((e.key==='ArrowRight'||e.key==='ArrowDown') && a===len && i<bookTas.length-1) go(i+1,'start');
    else if((e.key==='ArrowLeft'||e.key==='ArrowUp') && a===0 && i>0) go(i-1,'end');
    else if(!bookRO && e.key==='Backspace' && a===0 && i>0){
      e.preventDefault(); const p=bookTas[i-1]; const g=pageStart(i)-1; p.value=p.value.slice(0,-1); bookChangedAt(g, i-1);
    }
    else if(!bookRO && e.key==='Delete' && a===len && i<bookTas.length-1){
      e.preventDefault(); const n=bookTas[i+1]; const g=pageStart(i)+len; n.value=n.value.slice(1); bookChangedAt(g, i);
    }
  });
  window.addEventListener('resize',()=>{ if(isOpen('bookModal')) renderBook(bookFull(), bookCaret()); });
}
/* 쪽 경계 Backspace/Delete — 커서를 두고, 메모를 맞추고, 정리는 입력이 멈춘 뒤에 */
function bookChangedAt(caret, dirty){
  bookSecMark(dirty, dirty+2);
  bookPlace(caret);
  bookSyncMemo(false);
  bookMarkDirty(dirty);
}
