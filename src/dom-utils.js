/* =========================================================================
   DOM 유틸 — 요소 조회 · 이스케이프 · 토스트 · 드래그 재정렬 · 알림 권한
   ========================================================================= */
export const $ = id => document.getElementById(id);

/* F8: 숫자 등 비문자열이 들어와도 죽지 않도록 문자열화 */
export function esc(s){return String(s ?? '').replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));}
/* F11: '&'를 먼저 이스케이프해야 편집 왕복 시 &amp; 가 &로 붕괴하지 않음 */
export function escAttr(s){return String(s ?? '').replace(/&/g,'&amp;').replace(/"/g,'&quot;').replace(/</g,'&lt;').replace(/>/g,'&gt;');}

/* 드래그로 순서 바꾸기 — 핸들(.drag-handle)을 잡아야만 드래그 시작.
   컨테이너 안의 rowSelector 요소들을 재정렬. onDrop(container) 콜백으로 저장 처리. */
/* v3.7.0: HTML5 드래그(draggable/dragstart/drop) → 마우스 이벤트로 교체.
   파일·폴더를 창에 끌어다 놓아 링크를 거는 기능 때문에 메인 창의 dragDropEnabled 를
   켰는데, Windows WebView2 는 그게 켜지면 **웹 페이지 안의 HTML5 드래그가 통째로 죽는다**
   (dragover/drop 이 오지 않는다). 그래서 내부 드래그는 mousedown→mousemove→mouseup 으로
   직접 구현한다. 부수 효과로 반투명 유령 이미지 없이 행이 손을 따라 바로 자리를 옮긴다.
   ⚠️ 다시 draggable/dragstart 로 되돌리면 정렬이 조용히 안 먹는다 — Windows 에서만. */
export function enableDragReorder(container, rowSelector, handleSelector, onDrop){
  let dragEl=null, moved=false, startY=0;
  container.addEventListener('mousedown',e=>{
    if(e.button!==0) return;
    const h=e.target.closest(handleSelector);
    const row=e.target.closest(rowSelector);
    if(!h||!row||!container.contains(row)) return;
    e.preventDefault();                                  // 글자 선택 방지
    dragEl=row; moved=false; startY=e.clientY;
    document.addEventListener('mousemove',onMove);
    document.addEventListener('mouseup',onUp);
  });
  function onMove(e){
    if(!dragEl) return;
    if(e.buttons===0 && moved){ onUp(); return; }       // 창 밖에서 버튼을 놓고 돌아온 경우 — 거기서 끝낸다
    if(!moved){ if(Math.abs(e.clientY-startY)<3) return; moved=true; dragEl.classList.add('dragging'); document.body.classList.add('is-dragging'); }
    const after=[...container.querySelectorAll(rowSelector+':not(.dragging)')].reduce((closest,child)=>{
      const box=child.getBoundingClientRect(); const offset=e.clientY-box.top-box.height/2;
      if(offset<0&&offset>closest.offset) return {offset,el:child}; return closest;
    },{offset:-Infinity,el:null}).el;
    if(after==null){ if(container.lastElementChild!==dragEl) container.appendChild(dragEl); }
    else if(after.previousElementSibling!==dragEl) container.insertBefore(dragEl,after);
  }
  function onUp(){
    document.removeEventListener('mousemove',onMove);
    document.removeEventListener('mouseup',onUp);
    const was=moved; if(dragEl) dragEl.classList.remove('dragging');
    document.body.classList.remove('is-dragging');
    dragEl=null; moved=false;
    if(was&&onDrop) onDrop(container);
  }
}

/* 실행취소 토스트 */
let _toastTimer=null,_undoFn=null;
/* 엑셀 도구(SheetJS, vendor/xlsx.full.min.js 0.20.3, 950KB)는 처음 쓸 때 불러온다(v3.8.16). 예전엔 index.html 이 앱을 켤 때마다
   읽어 시작이 약 30ms(15%) 늦었는데, 쓰는 곳은 XLSX 내보내기·전화번호부 엑셀·문서 탭의 표·압축·한글 대체 보기뿐이다.
   쓰는 곳은 XLSX 를 쓰기 전에 반드시 await needXlsx() 할 것. 이미 있으면(시험 환경 등) 바로 돌려준다. */
let xlsxP=null;
export function needXlsx(){
  if(window.XLSX) return Promise.resolve(window.XLSX);
  return xlsxP || (xlsxP=new Promise((res, rej)=>{
    const s=document.createElement('script'); s.src='vendor/xlsx.full.min.js';
    s.onload=()=>window.XLSX ? res(window.XLSX) : (xlsxP=null, rej(new Error('엑셀 도구를 불러오지 못했습니다')));
    s.onerror=()=>{ xlsxP=null; s.remove(); rej(new Error('엑셀 도구를 불러오지 못했습니다')); };
    document.head.appendChild(s);
  }));
}
export function showToast(msg,undoFn){ $('toast-msg').textContent=msg; _undoFn=undoFn||null; $('toast-undo').style.display=undoFn?'inline-block':'none';
  $('toast').classList.add('on'); clearTimeout(_toastTimer); _toastTimer=setTimeout(()=>{$('toast').classList.remove('on');_undoFn=null;},6000); }
export function initToast(){
  $('toast-undo').addEventListener('click',()=>{ if(_undoFn){const fn=_undoFn;_undoFn=null;$('toast').classList.remove('on');clearTimeout(_toastTimer);fn();} });
}

/* 저장 실패 표시 — 조용한 성공/시끄러운 실패. 저장 성공 시엔 아무 것도 띄우지 않고,
   실패하면 다음 저장이 성공할 때까지 계속 떠 있는 경고 배너를 켠다(store.js가 호출).
   요소가 없어도(테스트 하네스 등) 죽지 않게 널 가드. */
/* v3.3.4: 저장을 계속 다시 시도하므로 문구도 '실패했다'가 아니라 '다시 시도 중'이다.
   비상 덤프까지 갔으면 그 파일 경로를 함께 보여준다 — 사용자가 붙잡을 수 있는
   구체적인 것 하나(어디에 남아 있는가)가 안내문 열 줄보다 낫다. */
export function showSaveError(dumpPath){
  const el=$('saveAlert'); if(!el) return;
  el.classList.add('on');
  const d=$('saveAlertDump');
  if(d && dumpPath){ d.textContent='데이터를 파일로 따로 남겨두었습니다: '+dumpPath; d.style.display=''; }
}
export function clearSaveError(){
  const el=$('saveAlert'); if(el) el.classList.remove('on');
  const d=$('saveAlertDump'); if(d){ d.textContent=''; d.style.display='none'; }
}

/* 단추의 '할 일이 생김' 꼴(2026-11-28 소유자 지정 — 평소엔 모든 단추가 흰색, 누르면 방금 한 일이 마무리될 때만 청록 솔리드).
   모양은 styles.css '단추 모양 통일' 블록의 `.btn.ready` 하나, 켜는 때는 디자인 정책 §8.
   새 타이머·전역 상태를 만들지 말고 이미 있는 신호(임시저장 표시·input 이벤트·목록 다시 그리기)에서 부른다. */
export function setReady(el, on){ if(el) el.classList.toggle('ready', !!on); }

/* ── 앱 표준 대화상자 (v3.3.0 소유자 지정) ────────────────────────────────
   네이티브 alert/confirm 은 창 제목이 'wmhh-desktop' 으로 뜨고 버튼·글꼴이 OS
   것이라 앱과 따로 논다. 같은 문법의 표준 모달(.modal-bg > .modal)로 통일한다.
   - appAlert(msg) → Promise<void>, appConfirm(msg) → Promise<boolean>
   - ESC/배경 클릭 = 취소(확인은 버튼으로만) — 실수로 진행되지 않게.
   - 테스트 하니스 호환: window.confirm/alert 가 스텁된 환경(jsdom)에서는
     그 스텁을 그대로 쓴다(기존 테스트 계약 유지 — env.answerConfirm/alerts). */
let dlgEl=null, dlgResolve=null;
function ensureDialog(){
  if(dlgEl) return dlgEl;
  dlgEl=document.createElement('div');
  dlgEl.className='modal-bg'; dlgEl.id='appDialog';
  dlgEl.innerHTML=`<div class="modal modal-narrow has-x" role="alertdialog" aria-modal="true">
    <button type="button" class="fm-x modal-x" id="dlg-x" aria-label="닫기" title="닫기 (ESC)">×</button>
    <h3 id="dlg-title">알림</h3>
    <div class="m-sub" id="dlg-msg"></div>
    <div class="m-actions">
      <button class="btn btn-cancel" id="dlg-cancel" style="display:none">취소</button>
      <button class="btn btn-ok ready" id="dlg-ok">확인</button>
    </div>
  </div>`;
  document.body.appendChild(dlgEl);
  const close=v=>{ if(!dlgResolve) return; dlgEl.classList.remove('on'); const r=dlgResolve; dlgResolve=null; if(r) r(v);
    if(dlgWait.length) setTimeout(()=>dlgWait.shift()(), 0); };                // 다음 창은 이 클릭·키 입력이 끝난 뒤에
  /* 줄에 있다가 뜬 창 — 앞 창을 닫은 손짓(더블클릭의 둘째 클릭, 누르고 있는 Enter)이 이 창의 답이 되지 않게 막는다 */
  dlgEl.addEventListener('click',e=>{ if(dlgFresh){ e.preventDefault(); e.stopPropagation(); } }, true);
  dlgEl.querySelector('#dlg-ok').addEventListener('click',()=>close(true));
  dlgEl.querySelector('#dlg-cancel').addEventListener('click',()=>close(false));
  dlgEl.querySelector('#dlg-x').addEventListener('click',()=>close(false));     // 닫기(×) = 취소
  dlgEl.addEventListener('click',e=>{ if(e.target===dlgEl) close(false); });   // 배경 클릭 = 취소
  document.addEventListener('keydown',e=>{
    if(!dlgEl.classList.contains('on')) return;
    if((dlgFresh || (dlgQueued && e.repeat)) && ['Enter','Escape',' '].includes(e.key)){ e.preventDefault(); e.stopPropagation(); return; }
    if(e.key==='Escape'){ e.preventDefault(); e.stopPropagation(); close(false); }
    else if(e.key==='Enter'){ e.preventDefault(); e.stopPropagation(); close(true); }
  }, true);
  return dlgEl;
}
/* 한 번에 하나씩 — 떠 있는 창이 있으면 그 답을 받은 뒤에 띄운다. 예전엔 뒤에 온 것이 앞 창을 갈아 끼워 앞 창을 기다리던 쪽이 영영 답을
   받지 못했다(예: 저장 거절 안내를 다른 알림이 덮으면 '최신 다시 읽기'가 실행되지 않았다). */
const dlgWait=[];
const DLG_FRESH_MS=300;                    // 줄에 있다가 뜬 창이 답을 받기 시작하는 때
let dlgQueued=false, dlgFresh=false;       // 지금 창이 줄에 있다가 떴나 · 뜬 지 DLG_FRESH_MS 안인가
function openDialog(msg, withCancel, title){
  if(!dlgResolve && !dlgWait.length){ dlgQueued=false; return showDialog(msg, withCancel, title); }
  return new Promise(res=>dlgWait.push(()=>{
    dlgQueued=dlgFresh=true; setTimeout(()=>{ dlgFresh=false; }, DLG_FRESH_MS);
    showDialog(msg, withCancel, title).then(res);
  }));
}
function showDialog(msg, withCancel, title){
  const el=ensureDialog();
  el.querySelector('#dlg-title').textContent=title||(withCancel?'확인':'알림');
  /* 줄바꿈을 살려 보여준다(기존 문구들이 \n 으로 문단을 나눈다) */
  el.querySelector('#dlg-msg').textContent=String(msg==null?'':msg);
  el.querySelector('#dlg-cancel').style.display=withCancel?'inline-block':'none';
  el.querySelector('#dlg-ok').textContent=withCancel?'확인':'확인';
  el.classList.add('on');
  setTimeout(()=>{ const b=el.querySelector('#dlg-ok'); if(b&&b.focus) b.focus(); },0);
  return new Promise(res=>{ dlgResolve=res; });
}
/* jsdom 테스트 하니스는 window.confirm/alert 를 제어용으로 스텁하고, 그 환경에서는
   스텁을 그대로 태워 기존 테스트 계약(answerConfirm/alerts)을 지킨다.
   ⚠️ v3.5.1: 그 판별을 **테스트 하니스가 세우는 깃발 하나로** 한다(tests/helpers/env.js).
   예전에는 `Function.prototype.toString` 에 `[native code]` 가 없으면 스텁으로 봤는데,
   **Tauri 가 WebView2 에서 window.alert/confirm 을 자기 JS 래퍼로 갈아끼운다** —
   그래서 실제 앱에서만 '스텁'으로 오판해 앱 표준 모달 대신 네이티브 경고창이 떴다
   (브라우저·jsdom 에서는 재현되지 않아 오래 남아 있었다).
   환경을 냄새로 맞히지 말 것 — 알아야 하는 쪽이 말하게 한다. */
const testDialogs=()=>{ try{ return window.__WMHH_TEST_DIALOGS__===true; }catch{ return false; } };
export function appAlert(msg, title){
  if(testDialogs()){ window.alert(msg); return Promise.resolve(); }
  return openDialog(msg, false, title).then(()=>{});
}
export function appConfirm(msg, title){
  if(testDialogs()) return Promise.resolve(!!window.confirm(msg));
  return openDialog(msg, true, title);
}

/* 알림 권한 요청 (최초 1회) — persist()가 부르므로 알람 모듈이 아닌 여기에 둔다 */
let notifyAsked=false;
export function askNotify(){ if(notifyAsked||!('Notification'in window))return; notifyAsked=true; if(Notification.permission==='default'){try{Notification.requestPermission();}catch{}} }
