/* =========================================================================
   종료 플러시 (v3.3.4) — "닫을 때 조용히 사라지는 변경분" 제거.

   저장은 화면 조작마다 백그라운드로 돈다. 그래서 저장이 실패해 재시도를
   기다리는 동안(백신·클라우드 폴더·일시적 잠금) 화면에는 보이지만 디스크엔
   없는 변경분이 생긴다. 예전에는 트레이 [종료]·창 닫기가 곧바로 프로세스를
   죽여서 그게 통째로 사라졌다.

   이제 Rust 가 종료 전에 'wmhh://request-quit' 를 보내고(commands::request_quit),
   여기서 남은 저장을 밀어 넣은 뒤 'quit_now' 로 종료를 마무리한다.
   ⚠️ Rust 쪽에는 감시 타이머가 있어 이 응답이 없어도 몇 초 뒤 무조건 종료된다 —
   즉 이 모듈이 깨져도 앱이 안 닫히는 상태는 만들어지지 않는다. 그 보장을 믿고
   여기서는 어떤 실패도 종료를 막지 않게 짠다(전부 try/catch 후 진행).
   ========================================================================= */
import {STORE, invoke} from './store.js';
import {flushEdit as flushDocEdit, flushDocSettings} from './docs.js';
import {saveDraftNow} from './form.js';
import {logged} from './logs.js';

let quitting=false;

async function onQuitRequest(){
  if(quitting) return;                       // 연타 방지 — 첫 요청의 플러시가 진행 중
  quitting=true;
  /* v3.8.4 문서 탭에서 고치던 글자 파일도 저장하고 끈다(2초 안에 — 그 뒤엔 Rust 감시 타이머가 어차피 끈다) */
  try{ await Promise.race([flushDocEdit(), new Promise(r=>setTimeout(r,2000))]); }catch(e){ console.warn('종료 전 문서 저장 실패',e); }
  /* 점검 라운드 3: 열린 양식에서 방금 친 글 — 임시저장은 입력이 0.7초 멈춰야 도는데, 그 전에 끄면 마지막으로 멈춘 뒤 친 글이 사라졌다.
     지금 내용을 임시저장분으로 확정하면 아래 flush 가 설정과 함께 디스크에 쓴다(다음에 그 양식을 열면 이어 쓴다) */
  try{ saveDraftNow(); }catch(e){ console.warn('종료 전 양식 임시저장 실패',e); }
  try{ flushDocSettings(); }catch(e){ console.warn('종료 전 문서 탭 설정 저장 실패',e); }
  try{ await STORE.flush(); }catch(e){ console.warn('종료 전 저장 플러시 실패',e); }
  try{ await invoke('quit_now'); }catch(e){ console.warn('종료 요청 실패',e); }
}

export function initQuit(){
  window.__TAURI__.event.listen('wmhh://request-quit', onQuitRequest).catch(logged('listen-request-quit'));   // 실패하면 종료 플러시 없이 Rust 감시 타이머가 끈다
}
