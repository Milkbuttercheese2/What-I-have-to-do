use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutEvent, ShortcutState};

use crate::config::{self, AppConfig};
use crate::db;
use crate::db::model::{AppState, BackupPayload, FieldDef, Item, PhonebookEntry, Preset, Settings};
use crate::AppDb;

/// How many rotated .sqlite backups to keep (see db::rotate_backup).
const BACKUP_KEEP: usize = 20;

fn to_err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Write-command gate: a DB that failed the startup integrity check must
/// never be overwritten by the delete+reinsert save path — that would turn
/// recoverable corruption into a permanent one. `backup_import` is exempt
/// (restoring is the recovery path and re-arms the flag); `backup_export`
/// is exempt too (read-only — let the user salvage what still reads).
fn ensure_integrity(state: &AppDb) -> Result<(), String> {
    if !state.integrity_ok.load(Ordering::Relaxed) {
        return Err(
            "데이터를 지키기 위해 저장이 잠겨 있습니다(무결성 검사 실패).\n\
             1. 화면 오른쪽 아래 시계 옆 트레이 아이콘을 우클릭해 [종료]를 누른 뒤 앱을 다시 실행해 보세요.\n\
             2. 그래도 같으면 [설정] → [저장 위치]에서 다른 폴더로 옮겨 보세요.\n\
             3. 그래도 안 되면 [설정] → [백업에서 복원]으로 예전 백업을 복원하세요.\n\
             (데이터 폴더 안 backups 폴더의 최신 .sqlite 파일, 또는 따로 저장해 둔 JSON 백업)"
                .into(),
        );
    }
    Ok(())
}

/// 화면(메인) 스레드 밖에서 DB 일을 한다 (P7).
/// 동기 `#[tauri::command]` 는 Tauri 메인 스레드에서 돈다 — DB 가 잠겨 있거나(busy_timeout 5초 × 재시도) 데이터 폴더가
/// 공유 폴더면 그동안 앱 전체가 멈췄다. 옮긴 것은 **순서가 문제 되지 않는** 명령뿐이다:
/// - save_all: 프런트(store.js)가 한 번에 하나만 보낸다(단일 비행) — 순서가 프런트에서 정해진다
/// - load_all·backup_export: 읽기 / backup_import·emergency_dump: 사람이 누르는 한 번짜리
/// - (v3.8.25) 설정·필드·프리셋·식별정보 명칭·전화번호부 저장: 예전엔 프런트가 같은 종류를 앞의 것이 끝나기 전에 또
///   보낼 수 있어서 메인 스레드의 도착 순서에 기대 메인에 남겨 뒀다(옛 값이 새 값을 덮지 않게). 이제 프런트(store.js
///   _saveSide)가 **종류마다 한 번에 하나만** 보내고 그 사이 들어온 값은 끝난 뒤 최신 것 하나로 보내므로, 순서가 프런트에서 정해진다.
///   종류가 다르면 표가 달라 서로 순서가 상관없다.
/// - (v3.8.25) quick_search·phonebook_search·phonebook_list: 읽기 — 미니 창이 요청마다 번호(searchSeq·pbSeq)를 붙여
///   늦게 온 옛 답을 버린다.
/// DB 잠금(AppDb.conn)은 예전과 같은 하나뿐이라 잠금 순서는 바뀌지 않는다.
async fn on_db_thread<T: Send + 'static>(
    app: AppHandle,
    f: impl FnOnce(&AppDb) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || f(&app.state::<AppDb>()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn load_all(app: AppHandle) -> Result<AppState, String> {
    on_db_thread(app, load_all_now).await
}
fn load_all_now(state: &AppDb) -> Result<AppState, String> {
    if !state.integrity_ok.load(Ordering::Relaxed) {
        /* v3.4.1: 거절도 로그에 남긴다 — "경고창이 떴다"는 제보를 나중에 로그로
           확인할 수 있어야 원인을 짚는다(성공만 기록하면 실패가 안 보인다). */
        db::log_line(&state.base_dir, "load_all REFUSED: integrity gate closed");
        return Err(
            "저장된 데이터를 읽지 못했습니다(무결성 검사 실패).\n\
             1. 화면 오른쪽 아래 시계 옆 트레이 아이콘을 우클릭해 [종료]를 누른 뒤 앱을 다시 실행해 보세요.\n\
             2. 그래도 같으면 [설정] → [저장 위치]에서 다른 폴더로 옮겨 보세요.\n\
             3. 그래도 안 되면 [설정] → [백업에서 복원]으로 예전 백업을 복원하세요.\n\
             (데이터 폴더 안 backups 폴더의 최신 .sqlite 파일, 또는 따로 저장해 둔 JSON 백업)"
                .into(),
        );
    }
    db::backup::load_app_state(&state.conn()).map_err(|e| {
        db::log_line(&state.base_dir, &format!("load_all FAILED: {e}"));
        to_err(e)
    })
}

/// Minimum age of the newest backup before an after-save rotation writes
/// another one. Saves fire on every user action, so without this the whole
/// rotation window collapses into a few minutes of one editing session.
const BACKUP_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// `save_all` 의 결과. **거절(Stale)은 오류가 아니라 정상 응답**이라 Err 가 아니다 —
/// 프런트가 "저장 실패"로 보고 같은 낡은 내용을 재시도하면 안 되기 때문이다.
#[derive(serde::Serialize)]
#[serde(tag = "kind")]
pub enum SaveResult {
    Saved { version: i64 },
    /// 내가 본 번호와 DB 의 번호가 다르다 = 그 사이 누군가(다른 창·낡은 프로세스)가
    /// 저장했다. 프런트는 이 화면 내용을 파일로 남기고 최신 데이터를 다시 읽어야 한다.
    Stale { expected: i64, current: i64 },
}

/// `base_version` 은 이 화면이 데이터를 읽어갈 때 받은 번호표(load_all 의 dataVersion).
/// 없으면(구버전 프런트) 확인 없이 예전처럼 저장한다 — 새 방어가 기존 동작을 깨지 않게.
#[tauri::command]
pub async fn save_all(
    app: AppHandle,
    items: Vec<Item>,
    deleted_done: Option<Vec<i64>>,
    base_version: Option<i64>,
) -> Result<SaveResult, String> {
    on_db_thread(app, move |state| save_all_now(state, items, deleted_done, base_version)).await
}
fn save_all_now(
    state: &AppDb,
    items: Vec<Item>,
    // v3.6.0 완료 탭에서 **지워 없앤** 업무의 id ('완료 처리'가 아니라 '삭제'다).
    // 완료 업무는 저장 때 다시 쓰지 않으므로 사라졌다는 사실만은 따로 알려줘야 한다 —
    // Rust 에게 '목록에 없다'는 *지웠다* 와 *원래 안 보내는 완료 업무다* 둘 다로 읽힌다.
    // 없으면(구 프런트) 빈 목록 = 예전처럼 동작한다.
    deleted_done: Option<Vec<i64>>,
    base_version: Option<i64>,
) -> Result<SaveResult, String> {
    let deleted_done = deleted_done.unwrap_or_default();
    ensure_integrity(state)?;
    let mut conn = state.conn();
    /* v3.3.6: 건수가 바뀌는 저장은 로그에 남긴다. "18건이던 게 어느 순간 8건"처럼
       통째로 되돌아간 사고를 나중에 짚으려면 **언제 몇 건이 몇 건이 됐는지**가
       있어야 한다. 매 저장마다 쓰면 로그가 의미 없이 불어나므로 변할 때만 쓴다. */
    let before: Option<i64> = conn.query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0)).ok();
    // A/B: 대량 축소(대량 삭제·통째 절단)를 감지하면 덮어쓰기 전에 강제 스냅샷을
    // 남긴다 — 30분 스로틀에 걸려 최근 백업이 없더라도 축소 직전 복원점이 남도록.
    // v3.3.4: 일시적 잠금/백신 I/O 는 한 번 실패로 끝내지 않고 짧게 재시도한다.
    let outcome = db::with_write_retry(|| {
        db::save_items_guarded(
            &mut conn,
            &state.db_path,
            &state.backups_dir,
            &items,
            &deleted_done,
            BACKUP_KEEP,
            base_version,
        )
    })
    .map_err(to_err)?;

    // 거절이면 아무것도 쓰지 않았다 — 백업 회전도 하지 않고 그대로 돌려보낸다.
    if let db::SaveOutcome::Stale { expected, current } = outcome {
        db::log_line(
            &state.base_dir,
            &format!(
                "STALE save rejected: 화면 번호 {expected} vs DB 번호 {current} · {}건 · {}",
                items.len(),
                db::exe_desc()
            ),
        );
        return Ok(SaveResult::Stale { expected, current });
    }
    let db::SaveOutcome::Saved { version, .. } = outcome else { unreachable!() };
    /* v3.6.0: **저장 뒤의 실제 총 건수**와 비교한다. 예전엔 `items.len()` 과 비교했는데,
       증분 저장에서는 그 값이 '미완료만'이라 매 저장이 "100 -> 30" 으로 찍혀 로그가
       가짜 감소 신호로 덮인다. 이 로그의 존재 이유가 "데이터가 옛 상태로 돌아갔다"를
       나중에 짚는 것이므로(v3.3.6), 뜻이 바뀌면 값어치가 사라진다. */
    let after: Option<i64> = conn.query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0)).ok();
    if before != after {
        let n = |v: Option<i64>| v.map(|n| n.to_string()).unwrap_or_else(|| "?".into());
        db::log_line(
            &state.base_dir,
            &format!("save items {} -> {} · {}", n(before), n(after), db::exe_desc()),
        );
    }
    let stamp = db::now_stamp(&conn).map_err(to_err)?;
    drop(conn);
    /* Best-effort: a failed backup rotation must not fail the save itself
       (the save already committed by this point).
       v3.8.25: 예전엔 DB 잠금(AppDb.conn)을 쥔 채 파일을 복사했다 — 복사(공유 폴더면 수 초)하는 동안 다른 모든
       저장·읽기가 기다렸고, 저장 응답도 그만큼 늦었다. 이제는 잠금을 놓고 **뒤에서** 복사한다. 찢어진 사본을 막는 것은
       이제 SQLite 읽기 잠금이다(db::rotate_backup_consistent — 복사하는 동안 다른 쓰기가 커밋하지 못한다).
       저장 순서: 이 저장은 이미 커밋됐으므로 사본은 '이 저장 또는 그 뒤'의 상태다(앞으로 되돌아간 사본은 생기지 않는다). */
    let (db_path, backups_dir, base_dir) = (state.db_path.clone(), state.backups_dir.clone(), state.base_dir.clone());
    std::thread::spawn(move || {
        if let Err(e) = db::rotate_backup_throttled(&db_path, &backups_dir, &stamp, BACKUP_KEEP, BACKUP_MIN_INTERVAL) {
            /* v3.4.2: 백업 회전 실패를 로그에도 남긴다. 백업은 최후의 방어선인데
               예전엔 stderr 만 찍고 넘어가, 디스크 부족·권한 문제로 몇 주간 백업이
               하나도 안 쌓여도 아무도 몰랐다. 저장 자체는 이미 커밋됐으므로
               실패시키지는 않는다(부수 작업). */
            eprintln!("backup rotation failed: {e}");
            db::log_line(&base_dir, &format!("BACKUP rotation failed: {e}"));
        }
    });
    Ok(SaveResult::Saved { version })
}

#[tauri::command]
pub async fn save_fields(app: AppHandle, fields: Vec<FieldDef>) -> Result<(), String> {
    on_db_thread(app, move |state| {
        ensure_integrity(state)?;
        let mut conn = state.conn();
        db::with_write_retry(|| db::fields::save_fields(&mut conn, &fields)).map_err(to_err)
    }).await
}

#[tauri::command]
pub async fn save_presets(app: AppHandle, presets: Vec<Preset>) -> Result<(), String> {
    on_db_thread(app, move |state| {
        ensure_integrity(state)?;
        let mut conn = state.conn();
        db::with_write_retry(|| db::presets::save_presets(&mut conn, &presets)).map_err(to_err)
    }).await
}

#[tauri::command]
pub async fn save_id_kinds(app: AppHandle, id_kinds: Vec<String>) -> Result<(), String> {
    on_db_thread(app, move |state| {
        ensure_integrity(state)?;
        let mut conn = state.conn();
        db::with_write_retry(|| db::id_kinds::save_id_kinds(&mut conn, &id_kinds)).map_err(to_err)
    }).await
}

/* ===== v2.7.0 전화번호부 ===== */

#[tauri::command]
pub async fn save_phonebook(app: AppHandle, phonebook: Vec<PhonebookEntry>) -> Result<(), String> {
    on_db_thread(app, move |state| {
        ensure_integrity(state)?;
        let mut conn = state.conn();
        db::with_write_retry(|| db::phonebook::save_phonebook(&mut conn, &phonebook)).map_err(to_err)
    }).await
}

/// 미니 캡처 창의 @ 자동완성 — quick_search 와 같은 이유(캡처 웹뷰는 메인
/// 모듈의 S.phonebook 에 접근할 수 없다)로 존재하는 읽기 전용 검색.
/// 무결성 게이트에 걸려도 빈 목록만 돌려준다.
#[tauri::command]
pub async fn phonebook_search(app: AppHandle, query: String) -> Result<Vec<PhonebookEntry>, String> {
    on_db_thread(app, move |state| {
        let q = query.trim();
        if q.is_empty() || !state.integrity_ok.load(Ordering::Relaxed) {
            return Ok(vec![]);
        }
        db::phonebook::search_phonebook(&state.conn(), q, 50).map_err(to_err)
    }).await
}

/// 미니 창 본문 @태그 하이라이트용 전체 목록 (v3.1.0) — 읽기 전용.
/// 캡처 웹뷰는 메인 모듈의 S.phonebook 에 접근할 수 없어(quick_search 와 같은
/// 사유) 실존 관련인 판정에 쓸 목록을 이 커맨드로 받는다.
#[tauri::command]
pub async fn phonebook_list(app: AppHandle) -> Result<Vec<PhonebookEntry>, String> {
    on_db_thread(app, |state| {
        if !state.integrity_ok.load(Ordering::Relaxed) {
            return Ok(vec![]);
        }
        db::phonebook::load_phonebook(&state.conn()).map_err(to_err)
    }).await
}

#[tauri::command]
pub async fn save_settings(app: AppHandle, settings: Settings) -> Result<(), String> {
    on_db_thread(app, move |state| {
        ensure_integrity(state)?;
        let mut conn = state.conn();
        db::with_write_retry(|| db::settings::save_settings(&mut conn, &settings)).map_err(to_err)
    }).await
}

#[tauri::command]
pub async fn backup_export(app: AppHandle) -> Result<BackupPayload, String> {
    on_db_thread(app, |state| db::backup::export_payload(&state.conn()).map_err(to_err)).await
}

#[tauri::command]
/// 돌려주는 값은 복원 뒤의 번호표(dataVersion). 프런트는 이 값을 받아 두어야 한다 — 복원이 번호를
/// 올리므로, 옛 번호로 첫 저장을 하면 '낡은 화면'으로 거절된다(v3.3.7 번호표).
pub async fn backup_import(app: AppHandle, payload: BackupPayload) -> Result<i64, String> {
    on_db_thread(app, move |state| backup_import_now(state, payload)).await
}
fn backup_import_now(state: &AppDb, payload: BackupPayload) -> Result<i64, String> {
    // Safety net before a destructive whole-dataset overwrite: snapshot the
    // live file under a distinguishable name before touching anything.
    // The copy runs while the connection lock is held (same lock we then
    // import under) so no concurrent write can tear the snapshot.
    let mut conn = state.conn();
    let stamp = db::now_stamp(&conn).map_err(to_err)?;
    db::rotate_backup(
        &state.db_path,
        &state.backups_dir,
        &format!("prerestore_{stamp}"),
        BACKUP_KEEP,
    )
    .map_err(to_err)?;
    let version = db::backup::import_payload(&mut conn, payload).map_err(to_err)?;
    // A successful full restore supersedes whatever the startup integrity
    // check concluded — without this, an app whose DB was flagged bad at
    // launch would keep rejecting load_all even after the user restored a
    // good backup, forcing a pointless extra restart.
    state.integrity_ok.store(true, Ordering::Relaxed);
    Ok(version)
}

#[tauri::command]
pub fn get_data_dir(state: State<AppDb>) -> String {
    state.base_dir.to_string_lossy().into_owned()
}

use crate::config::DATA_FOLDER_NAME;

/// Opens a native folder picker for a *location*; if the user chooses one,
/// creates `<location>/뭐하려했더라_데이터/` and points config.json at it,
/// with `pending_move_from` recording where the data still physically is.
///
/// Deliberately does NOT copy any data here. An earlier version copied at
/// choose time, which opened a silent data-loss window: if the user
/// declined the immediate restart and kept working, every subsequent save
/// still went to the OLD location, and the stale snapshot at the new
/// location won at next launch. The copy now happens at the start of the
/// next launch (`db::apply_pending_move`, wired in lib.rs), which by
/// construction includes everything saved up to shutdown.
#[tauri::command]
pub async fn choose_data_dir(app: AppHandle, state: State<'_, AppDb>) -> Result<Option<String>, String> {
    let picked = app.dialog().file().blocking_pick_folder();
    let Some(picked) = picked else { return Ok(None) };
    let new_base = picked.into_path().map_err(to_err)?.join(DATA_FOLDER_NAME);
    if new_base == state.base_dir {
        return Ok(Some(new_base.to_string_lossy().into_owned())); // already there — nothing to do
    }

    // E: refuse to relocate INTO a folder that already holds this program's
    // data (e.g. another install, or a folder used before). apply_pending_move
    // copies the current DB over whatever is there at next launch, which would
    // silently clobber that other dataset. Fail here with a clear message
    // instead — nothing has been staged yet, so this is fully non-destructive.
    if new_base.join("data").join("wmhh.sqlite").exists() {
        return Err(
            "선택한 위치에는 이미 이 프로그램의 데이터가 들어 있습니다.\n기존 데이터를 덮어쓰지 않기 위해 이동을 취소했습니다 — 비어 있는 다른 위치를 선택해주세요."
                .into(),
        );
    }

    // Create the folder now so the user sees it appear where they pointed,
    // and so an unwritable location fails HERE (with a clear error) rather
    // than at next launch.
    std::fs::create_dir_all(new_base.join("data")).map_err(to_err)?;

    config::save(
        &state.app_config_dir,
        &AppConfig {
            data_dir: Some(new_base.to_string_lossy().into_owned()),
            pending_move_from: Some(state.base_dir.to_string_lossy().into_owned()),
        },
    )?;

    Ok(Some(new_base.to_string_lossy().into_owned()))
}

#[tauri::command]
pub fn restart_app(app: AppHandle) {
    app.request_restart();
}

/* ===== v3.3.4 종료 시 저장 플러시 ===== */

/// 종료 요청이 이미 진행 중인가 — 트레이 [종료]를 연타해도 감시 타이머가
/// 여러 개 생기지 않게 한다.
static QUITTING: AtomicBool = AtomicBool::new(false);

/// 프런트가 플러시를 마치기까지 기다려 주는 최대 시간. 이 시간이 지나면
/// 무조건 종료한다 — **어떤 경우에도 앱이 안 꺼지는 상태를 만들지 않는다**
/// (웹뷰가 죽었거나 스크립트 오류로 응답이 없어도 사용자는 앱을 닫을 수 있어야 한다).
const QUIT_FLUSH_GRACE_MS: u64 = 2500;

/// 종료 요청 — 곧바로 죽이지 않고 프런트에 "지금 저장 중인 것/실패해서 재시도
/// 대기 중인 것을 마저 써라"고 알린 뒤 종료한다.
///
/// 예전에는 트레이 [종료]와 창 닫기가 `app.exit(0)` 를 바로 불렀다. 저장은
/// 화면 조작마다 백그라운드로 돌기 때문에, 저장이 실패해 재시도를 기다리던
/// 변경분(=화면에는 보이는데 디스크엔 없는 내용)이 그 순간 **말없이 사라졌다**.
/// 저장 실패 배너가 떠 있는 채로 닫으면 그날 작업이 통째로 날아갈 수 있었다.
/// 반환값은 "이 호출이 종료 절차를 **시작했는가**". false 면 이미 진행 중이라는
/// 뜻이므로 호출자는 창 닫기를 막지 말아야 한다 — 막으면 감시 타이머가 돌기
/// 전까지 창이 닫히지도 앱이 꺼지지도 않는 상태가 된다.
pub fn request_quit(app: &AppHandle) -> bool {
    if QUITTING.swap(true, Ordering::SeqCst) {
        return false; // 이미 진행 중 — 감시 타이머가 곧 종료시킨다
    }
    if let Some(db) = app.try_state::<AppDb>() {
        db::log_line(&db.base_dir, "quit requested");
    }
    let _ = app.emit_to("main", "wmhh://request-quit", ());
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(QUIT_FLUSH_GRACE_MS));
        exit_when_db_idle(&handle, 0);
    });
    true
}

/// 프런트가 "플러시 끝났다"고 알려 오는 종점. 감시 타이머보다 먼저 오면
/// 기다림 없이 바로 닫힌다(정상 경로).
/// ⚠️ 반드시 별도 스레드로 넘긴다. `exit_when_db_idle` 은 쓰기가 끝나기를 기다리며
/// **블로킹**하는데, 커맨드가 도는 스레드를 붙잡으면 이벤트 루프가 `app.exit` 요청을
/// 처리하지 못해 서로 기다리는 교착이 된다. 여기서는 요청만 띄우고 즉시 돌아온다.
#[tauri::command]
pub fn quit_now(app: AppHandle) {
    let handle = app.clone();
    std::thread::spawn(move || exit_when_db_idle(&handle, 0));
}

/// 쓰기가 끝나기를 기다렸다가 종료할 최대 시간. 감시 타이머(2.5초)와 **별개**다:
/// 저쪽은 "프런트가 응답하나", 이쪽은 "지금 끊어도 파일이 안전한가"를 본다.
const QUIT_DB_IDLE_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// **트랜잭션 도중에는 절대 프로세스를 끊지 않는다.**
///
/// v3.3.4 회귀: 종료 경로가 `app.exit(0)` 를 곧바로 불렀는데, 이건 프로세스를
/// 그냥 끝내는 것이라 SQLite 가 커밋을 마치거나 되돌릴 틈이 없다. 쓰기 도중에
/// 끊기면 DB 옆에 **핫 저널(-journal)** 이 남고, 다음 실행은 그걸 먼저 되돌려야
/// 파일을 열 수 있다. 그 되돌리기가 조금이라도 막히면(백신이 -journal 을 잠깐
/// 쥐는 등) SQLite 는 그대로 **"database is locked"** 를 올린다 — 사용자에게는
/// "업데이트 뒤로 자꾸 DB 잠김 오류가 난다"로 보인다.
///
/// v3.3.4 가 이걸 **더 자주** 만들었다: 종료 직전 `quit.js` 가 `STORE.flush()` 로
/// 저장을 새로 **시작**하는데, 감시 타이머는 2.5초 뒤 그 한복판에서 프로세스를
/// 끊을 수 있었다. 종료 때 저장을 지키려던 장치가 되레 끊길 확률을 높인 셈이다.
///
/// 모든 쓰기는 `AppDb.conn` 뮤텍스를 트랜잭션 내내 쥐고 있으므로, **그 잠금을
/// 잡을 수 있다 = 진행 중인 쓰기가 없다**. 잡은 채로 종료하면 그 사이 새 쓰기가
/// 끼어들 수도 없다. 못 잡으면 정해진 시간까지만 기다리고 종료한다 — 어떤 경우에도
/// 앱이 안 꺼지는 상태는 만들지 않는다는 원칙이 우선이다.
fn exit_when_db_idle(app: &AppHandle, code: i32) {
    if let Some(db) = app.try_state::<AppDb>() {
        let deadline = std::time::Instant::now() + QUIT_DB_IDLE_WAIT;
        loop {
            match db.conn.try_lock() {
                Ok(guard) => {
                    // ⚠️ 잠금을 **쥔 채로** 종료한다. 여기서 놓아 버리면 그 틈에 새 저장이
                    // 시작돼(알람 확인·자동 저장 등) 다시 트랜잭션 도중에 끊길 수 있다.
                    let _held = guard;
                    finish_exit(app, code);
                    return;
                }
                // 중독 = 이전에 패닉으로 풀린 것이지 지금 쓰는 중은 아니다 → 끊어도 안전
                Err(std::sync::TryLockError::Poisoned(_)) => break,
                Err(std::sync::TryLockError::WouldBlock) => {
                    if std::time::Instant::now() >= deadline {
                        eprintln!(
                            "종료: {}초를 기다렸는데도 DB 쓰기가 끝나지 않아 그대로 종료합니다.",
                            QUIT_DB_IDLE_WAIT.as_secs()
                        );
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
        }
    }
    finish_exit(app, code);
}

/// `app.exit` 은 이벤트 루프에 종료를 **요청**하고 곧바로 돌아온다. 그대로 리턴하면
/// 프로세스가 실제로 죽기 전에 호출한 스레드가 끝나 버려(=위에서 쥔 DB 잠금이 풀려)
/// 마지막 순간에 새 쓰기가 끼어들 수 있다. 그래서 잠깐 붙잡아 둔다 — 프로세스가
/// 죽으면 이 스레드도 함께 사라지므로 앱을 붙잡고 늘어지지 않는다.
fn finish_exit(app: &AppHandle, code: i32) {
    app.exit(code);
    std::thread::sleep(std::time::Duration::from_secs(5));
}

/// 저장이 거듭 실패할 때 쓰는 **비상 덤프** — DB 를 전혀 건드리지 않고
/// 현재 데이터(JSON)를 데이터 폴더 안 `emergency/` 에 파일로 떨군다.
///
/// DB 에 쓸 수 없는 상황(디스크 잠금·권한·백신·무결성 잠김)에서 사용자가 할 수
/// 있는 일은 "앱을 닫지 말고 JSON 백업을 받아라"뿐인데, 그 안내를 못 보거나
/// 놓치면 그대로 유실이다. 그래서 프런트가 연속 실패를 감지하면 사람 손을 거치지
/// 않고 이걸 부른다 — 저장 경로와 완전히 독립적인(트랜잭션·SQLite 무관) 마지막
/// 그물이다. 성공하면 그 파일 경로를 돌려주어 화면에 그대로 보여줄 수 있다.
#[tauri::command]
pub async fn emergency_dump(app: AppHandle, json: String) -> Result<String, String> {
    on_db_thread(app, move |state| emergency_dump_now(state, json)).await
}
fn emergency_dump_now(state: &AppDb, json: String) -> Result<String, String> {
    let dir = state.base_dir.join("emergency");
    std::fs::create_dir_all(&dir).map_err(to_err)?;
    let stamp = db::fs_stamp();
    let path = dir.join(format!("wmhh_emergency_{stamp}.json"));
    std::fs::write(&path, json).map_err(to_err)?;
    Ok(path.to_string_lossy().into_owned())
}

/// Brings the main window to the foreground even if another window
/// currently has focus — used when an alarm fires so the user notices it
/// instead of relying on browser-style window.focus(), which can't
/// actually steal focus from other applications.
#[tauri::command]
pub fn focus_main_window(app: AppHandle) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("main") {
        win.unminimize().map_err(to_err)?;
        win.show().map_err(to_err)?;
        win.set_focus().map_err(to_err)?;
    }
    Ok(())
}

/// 화면(src/logs.js)이 조용히 삼키던 실패를 wmhh.log 에 한 줄 남긴다.
/// 두 창이 부르므로 넘어온 글은 믿지 않는다: 꼬리표는 영문·숫자·`-_:.` 40자, 문구는 줄바꿈을 지우고 200자,
/// 한 실행에 `CLIENT_LOG_MAX` 줄까지만(되풀이 실패·악의적 반복으로 로그가 1MB 롤링을 계속 밀어내지 않게).
static CLIENT_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
const CLIENT_LOG_MAX: u32 = 300;

#[tauri::command]
pub fn client_log(state: State<AppDb>, tag: String, msg: String) {
    if CLIENT_LOG_COUNT.fetch_add(1, Ordering::Relaxed) >= CLIENT_LOG_MAX {
        return;
    }
    db::log_line(&state.base_dir, &client_log_line(&tag, &msg));
}

fn client_log_line(tag: &str, msg: &str) -> String {
    let tag: String = tag
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_:.".contains(*c))
        .take(40)
        .collect();
    let msg: String = msg
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect();
    format!("client {}: {}", if tag.is_empty() { "?" } else { &tag }, msg)
}

/// 점검 라운드 3: 진단 로그(wmhh.log)에 업무 내용(이름·번호·메모·식별정보)이 새지 않는지 — 실제 명령 길로 로그 줄을 만들어 본다.
#[cfg(test)]
mod log_privacy_tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::Mutex;

    use crate::db::model::{Contact, Identifier, Item};
    use crate::AppDb;

    fn secret_item(id: i64) -> Item {
        let mut it: Item = serde_json::from_value(serde_json::json!({"id": id})).unwrap();
        it.memo = "비밀메모 김민원 주민번호 900101".into();
        it.contacts = vec![Contact { who: "김민원".into(), org: "민원과".into(), phone: "010-9876-5432".into(), email: "kim@secret.kr".into() }];
        it.ids = vec![Identifier { kind: "SR번호".into(), val: "SR-777777".into() }];
        it.files = vec!["C:\\민원\\김민원_신청서.hwp".into()];
        it
    }

    #[test]
    fn log_lines_carry_counts_and_events_but_no_item_content() {
        let dir = std::env::temp_dir().join(format!("wmhh_test_r3_log_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db_path = dir.join("data").join("wmhh.sqlite");
        let conn = crate::db::open(&db_path).unwrap();
        let state = AppDb {
            conn: Mutex::new(conn),
            db_path: db_path.clone(),
            backups_dir: dir.join("backups"),
            base_dir: dir.clone(),
            app_config_dir: dir.join("cfg"),
            integrity_ok: AtomicBool::new(true),
        };
        // 건수가 바뀐 저장 · 낡은 화면의 저장(거절) · 복원 · 무결성 잠금 중 읽기 — 로그를 남기는 길들
        let saved = super::save_all_now(&state, vec![secret_item(1), secret_item(2)], None, Some(0)).unwrap();
        assert!(matches!(saved, super::SaveResult::Saved { .. }));
        let stale = super::save_all_now(&state, vec![secret_item(3)], None, Some(0)).unwrap();
        assert!(matches!(stale, super::SaveResult::Stale { .. }));
        let payload = crate::db::backup::export_payload(&state.conn()).unwrap();
        super::backup_import_now(&state, payload).unwrap();
        state.integrity_ok.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(super::load_all_now(&state).is_err());
        crate::db::log_line(&dir, &super::client_log_line("cap-emit-memo", "event channel closed"));
        let log = std::fs::read_to_string(dir.join("wmhh.log")).unwrap();
        eprintln!("{log}");
        assert!(log.contains("save items 0 -> 2"), "{log}");
        assert!(log.contains("STALE save rejected"), "{log}");
        assert!(log.contains("load_all REFUSED"), "{log}");
        for secret in ["김민원", "민원과", "010-9876", "9876", "kim@secret", "SR-777777", "비밀메모", "900101", "신청서"] {
            assert!(!log.contains(secret), "로그에 업무 내용 '{secret}' 이 들어 있다:\n{log}");
        }
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod client_log_tests {
    #[test]
    fn line_is_one_line_and_bounded() {
        let l = super::client_log_line("doc-listen\n<x>", &format!("a\r\nb{}", "가".repeat(500)));
        assert!(!l.contains('\n') && !l.contains('\r'));
        assert!(l.starts_with("client doc-listenx: a  b"));
        assert_eq!(l.chars().count(), "client doc-listenx: ".chars().count() + 200);
        assert_eq!(super::client_log_line("", ""), "client ?: ");
    }
}

/* (v2.5.5 제거) open_main_maximized — 캡처 창 'Ctrl 단독 → 최대화' 기능과 함께 삭제. */

/// 작업표시줄 알람 표시(v2.5.3) — 알람이 울리면 on=true로 호출되어
/// Windows 작업표시줄 아이콘을 깜빡이고(FlashWindow, 포커스를 받으면 OS가 멈춤)
/// 아이콘 위에 빨간 점 오버레이 배지를 얹는다. 사용자가 알람을 확인(on=false)하면
/// 배지를 제거한다. 오버레이는 Windows 전용 API라 실패해도 조용히 무시.
#[tauri::command]
pub fn alarm_attention(app: AppHandle, on: bool) -> Result<(), String> {
    let Some(win) = app.get_webview_window("main") else {
        return Ok(());
    };
    if on {
        let _ = win.request_user_attention(Some(tauri::UserAttentionType::Critical));
        // set_overlay_icon 은 Windows 전용 API — 다른 OS에선 존재하지 않아 컴파일이 깨진다.
        // cfg(windows) 로 게이트해 리눅스/맥에서도 crate가 빌드·테스트되게 한다(v2.5.11).
        #[cfg(windows)]
        let _ = win.set_overlay_icon(Some(red_dot_icon()));
    } else {
        let _ = win.request_user_attention(None);
        #[cfg(windows)]
        let _ = win.set_overlay_icon(None);
    }
    Ok(())
}

/// 32×32 빨간 원 오버레이(가장자리 1px 안티앨리어스) — PNG 자산 없이 런타임 생성.
/// Windows 전용(set_overlay_icon 에서만 사용) — 다른 OS에선 미사용 경고를 피하려 게이트.
#[cfg(windows)]
fn red_dot_icon() -> tauri::image::Image<'static> {
    const S: u32 = 32;
    let (cx, cy, r) = (15.5f32, 15.5f32, 14.0f32);
    let mut px = Vec::with_capacity((S * S * 4) as usize);
    for y in 0..S {
        for x in 0..S {
            let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
            let a = ((r - d + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
            px.extend_from_slice(&[0xE8, 0x11, 0x23, a]); // Windows 경고 빨강 (#E81123)
        }
    }
    tauri::image::Image::new_owned(px, S, S)
}

/// 미니 캡처 창 전역 단축키 — v2.31부터 이 값으로 고정(설정 UI 없음).
/// (Ctrl+Space 는 한/영 전환, Alt+Space 는 시스템 메뉴와 충돌해서 피했다.)
pub const CAPTURE_SHORTCUT: &str = "Ctrl+Alt+Space";

/// 전역 단축키 핸들러 본체 — 메인 창은 절대 건드리지 않는다(사용자 필수 요구:
/// 다른 앱 작업 중 미니 팝업만 비침습적으로 떴다가 사라져야 한다).
/// 이미 보이면 숨김(토글), 아니면 커서가 있는 모니터 중앙 상단에 표시.
/// v2.6.3 미니 창 시작 화면이 '양식 메모'인가.
/// 프런트(settings)가 단일 진실 공급원이고, Rust 는 단축키를 어떻게 처리할지만 알면 되므로
/// 값을 여기 캐시해 둔다(`set_capture_form_mode`). Rust 가 DB 를 읽지 않는 원칙은 그대로.
/// 이 판단을 웹뷰에서 하면 미니 창이 떴다가 사라지는 깜빡임이 생기므로 여기서 갈라야 한다.
static CAPTURE_FORM_MODE: AtomicBool = AtomicBool::new(false);

#[tauri::command]
pub fn set_capture_form_mode(form: bool) {
    CAPTURE_FORM_MODE.store(form, Ordering::Relaxed);
}

pub fn show_capture_window(app: &AppHandle) {
    // '양식 메모' 설정: 미니 창을 아예 띄우지 않고 메인 창의 양식을 연다.
    if CAPTURE_FORM_MODE.load(Ordering::Relaxed) {
        if let Some(main) = app.get_webview_window("main") {
            let _ = main.unminimize();
            let _ = main.show();
            let _ = main.set_focus();
            let _ = app.emit_to("main", "wmhh://open-blank-form", ());
        }
        return;
    }
    let Some(win) = app.get_webview_window("capture") else { return };
    // 토글: 이미 '보이고 포커스도 가진' 상태에서 다시 누르면 닫는다.
    // v2.6.4: 예전엔 is_visible() 만 봤다 — 다른 앱(브라우저 등)이 뜨면서 포커스를 가져가
    // 창이 뒤에 남아 있으면, 단축키를 눌러도 '이미 보임'으로 판정해 숨기기만 하고 끝나
    // "단축키가 안 먹는다"가 됐다. 뒤에 있으면 앞으로 끌어온다.
    if win.is_visible().unwrap_or(false) && win.is_focused().unwrap_or(false) {
        let _ = win.hide();
        // v2.6.6: 이 경로에서는 웹뷰의 JS 가 돌지 않으므로, 화면을 비워 두라고 알려준다.
        // (숨은 동안 비워 둬야 다음에 뜰 때 지난 검색어가 한 프레임 번쩍이지 않는다.)
        let _ = app.emit_to("capture", "wmhh://capture-hidden", ());
        return;
    }
    if win.is_visible().unwrap_or(false) {
        let _ = win.set_focus();
        return;
    }
    let monitor = app
        .cursor_position()
        .ok()
        .and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten());
    if let Some(m) = monitor {
        let sz = win.outer_size().unwrap_or(tauri::PhysicalSize::new(560, 128));
        let x = m.position().x + (m.size().width as i32 - sz.width as i32) / 2;
        let y = m.position().y + (m.size().height as f64 * 0.2) as i32;
        let _ = win.set_position(tauri::PhysicalPosition::new(x, y));
    }
    /* v3.4.11: 창을 띄울 때마다 배율을 **다시** 건다.
       미니 창은 시작할 때 숨어 있어서, 시작 직후 `set_ui_scale` 이 건 zoom 이
       (웹뷰가 아직 준비 전이면) 먹지 않는 경우가 있다. 그러면 앱 배율 120% 인데
       미니 창만 100% 로 그려져 글자가 작아지고, 창 크기 계산의 기준(실제 배율)도
       달라진다. 보이기 직전에 한 번 더 걸면 그 경합이 사라진다. */
    let _ = win.set_zoom(UI_SCALE.load(Ordering::Relaxed) as f64 / 100.0);
    let _ = win.show();
    let _ = win.set_focus();
    // v2.6.5: '새로 떴다'를 알려 프런트가 화면을 초기화하게 한다(검색어 비우고 첫 화면으로).
    // 웹뷰의 focus 이벤트로 하면, 창을 띄워둔 채 다른 창을 보고 돌아올 때도 초기화돼
    // 치던 검색어가 사라진다 — 초기화 시점은 '표시'뿐이라는 걸 여기서만 정한다.
    let _ = app.emit_to("capture", "wmhh://capture-shown", ());
}

fn capture_hotkey_handler(app: &AppHandle, _sc: &Shortcut, ev: ShortcutEvent) {
    if ev.state() == ShortcutState::Pressed {
        show_capture_window(app);
    }
}

/// 시작 시 고정 단축키(CAPTURE_SHORTCUT) 등록 — lib.rs setup 전용.
pub fn register_capture_shortcut(app: &AppHandle, shortcut: &str) -> Result<(), String> {
    let sc: Shortcut = shortcut.parse().map_err(to_err)?;
    app.global_shortcut()
        .on_shortcut(sc, capture_hotkey_handler)
        .map_err(to_err)
}

/// Opens a native "save as" dialog and writes `content` to wherever the
/// user picks. Returns false if the user cancelled.
///
/// The frontend used to trigger downloads by clicking a hidden
/// `<a download>` link to a blob: URL — that's a browser trick, and a Tauri
/// webview has no download manager to catch it, so it silently did nothing
/// (both the JSON backup and the XLSX export were affected). Routing
/// through a real native save dialog is the actual fix.
#[tauri::command]
pub async fn save_text_file(app: AppHandle, suggested_name: String, content: String) -> Result<bool, String> {
    let Some(path) = app.dialog().file().set_file_name(&suggested_name).blocking_save_file() else {
        return Ok(false);
    };
    let path = path.into_path().map_err(to_err)?;
    std::fs::write(path, content).map_err(to_err)?;
    Ok(true)
}

/// Same as `save_text_file` but for binary output (XLSX).
/// 바이트는 요청 몸통에 그대로 온다(store.js `saveBytes`) — 인자(JSON 숫자 배열)로 받으면 화면이 바이트마다 글자로 풀어 쓰느라 멈췄다.
#[tauri::command]
pub async fn save_binary_file(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<bool, String> {
    let (suggested_name, data) = binary_request(request.body(), request.headers())?;
    let Some(path) = app.dialog().file().set_file_name(&suggested_name).blocking_save_file() else {
        return Ok(false);
    };
    let path = path.into_path().map_err(to_err)?;
    std::fs::write(path, data).map_err(to_err)?;
    Ok(true)
}

/// `save_binary_file` 요청 → (제안할 파일 이름, 바이트). 이름은 `x-file-name` 머리글(퍼센트 인코딩).
/// 웹뷰가 전용 주소 IPC 를 막으면 Tauri 가 postMessage 로 바꿔 보내는데, 그때는 몸통이 JSON 숫자 배열로 온다 — 둘 다 받는다.
fn binary_request(body: &tauri::ipc::InvokeBody, headers: &tauri::http::HeaderMap) -> Result<(String, Vec<u8>), String> {
    let name = headers
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .map(crate::docs::percent_decode)
        .ok_or("파일 이름이 없습니다")?;
    let data = match body {
        tauri::ipc::InvokeBody::Raw(b) => b.clone(),
        tauri::ipc::InvokeBody::Json(v) => serde_json::from_value(v.clone()).map_err(to_err)?,
    };
    Ok((name, data))
}

#[cfg(test)]
mod binary_request_tests {
    use super::binary_request;
    use tauri::http::HeaderMap;
    use tauri::ipc::InvokeBody;

    #[test]
    fn raw_body_and_postmessage_fallback_give_the_same_file() {
        let mut h = HeaderMap::new();
        h.insert("x-file-name", "%EA%B0%80%20a.xlsx".parse().unwrap());
        let want = ("가 a.xlsx".to_string(), vec![0u8, 80, 255]);
        assert_eq!(binary_request(&InvokeBody::Raw(vec![0, 80, 255]), &h).unwrap(), want);
        assert_eq!(binary_request(&InvokeBody::Json(serde_json::json!([0, 80, 255])), &h).unwrap(), want);
        assert!(binary_request(&InvokeBody::Json(serde_json::json!({"a": 1})), &h).is_err());
        assert!(binary_request(&InvokeBody::Raw(vec![1]), &HeaderMap::new()).is_err());
    }
}

/// What `import_backup_file` picked and did.
#[derive(serde::Serialize)]
#[serde(tag = "kind")]
pub enum ImportResult {
    Cancelled,
    /// A .json backup was picked — its raw text is handed back to the
    /// frontend, which already knows how to parse/reconcile/persist it
    /// (unchanged from before; no restart needed, it goes through the
    /// normal save_all path).
    Json { content: String },
    /// A .sqlite/.db file was picked, validated, and staged (NOT yet
    /// applied — that happens at next launch). `items` lets the frontend
    /// show the same "N건을 불러옵니다" confirmation as the JSON path;
    /// cancelling calls `cancel_pending_import` to discard the staging.
    Db { items: i64 },
}

/// One unified "불러오기" entry point for both backup formats: opens a
/// single native file picker accepting `.json` or `.sqlite`/`.db`, and
/// dispatches based on the picked file's extension.
#[tauri::command]
pub async fn import_backup_file(app: AppHandle, state: State<'_, AppDb>) -> Result<ImportResult, String> {
    let Some(picked) = app
        .dialog()
        .file()
        .add_filter("백업 파일 (JSON 또는 DB)", &["json", "sqlite", "db"])
        .blocking_pick_file()
    else {
        return Ok(ImportResult::Cancelled);
    };
    let picked_path = picked.into_path().map_err(to_err)?;
    let ext = picked_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "json" {
        let content = std::fs::read_to_string(&picked_path).map_err(to_err)?;
        return Ok(ImportResult::Json { content });
    }

    let item_count = probe_import_db(&picked_path)?;

    // Do NOT copy over state.db_path here — this process's own AppDb.conn
    // is a live, open connection to that exact file. Overwriting a
    // SQLite file's bytes out from under a connection that still has it
    // open (even just idle, even on Windows where the raw byte-copy
    // itself "succeeds") reliably left the file unreadable on next
    // launch — every import ended up "recovered from backup" instead of
    // actually applying, because the stale open connection's own
    // teardown corrupted what we'd just written. Instead, stage the
    // picked file next to the real one; `db::apply_pending_import` moves
    // it into place at the start of the *next* process's startup, before
    // any connection has been opened at all.
    std::fs::copy(&picked_path, db::pending_import_path(&state.db_path)).map_err(to_err)?;
    Ok(ImportResult::Db { items: item_count })
}

/// 고른 `.sqlite`/`.db` 를 대기시키기 전에 살펴본다 — 업무 건수를 돌려주거나, 사람에게 보일 거절 사유.
fn probe_import_db(picked_path: &std::path::Path) -> Result<i64, String> {
    // .sqlite / .db path — validate before touching anything live: must
    // actually open, pass its own integrity check, and look like one of
    // our databases. The error text matters here: a rejected pick is the
    // user's FIRST contact with a corrupt old file, and a raw English
    // "file is not a database" reads like the app itself broke again.
    // Say clearly that (a) the picked file is the problem and (b) nothing
    // was changed.
    const PICK_BAD: &str =
        "선택한 파일이 손상되어 있어 가져올 수 없습니다.\n(현재 데이터는 변경되지 않았습니다 — 다른 백업 파일을 선택해주세요.)";
    let check_conn = rusqlite::Connection::open(picked_path)
        .map_err(|e| format!("{PICK_BAD}\n\n상세: {e}"))?;
    let integrity: String = check_conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(|e| format!("{PICK_BAD}\n\n상세: {e}"))?;
    if integrity != "ok" {
        return Err(format!("{PICK_BAD}\n\n무결성 검사 결과: {integrity}"));
    }
    /* 점검 라운드 3: 더 새 버전의 앱이 만든 DB 는 이 버전이 열지 못한다 — 대기시켜 두면 다음 시작이 '실행 불가'로 멈춘다 */
    let picked_version: i64 = check_conn.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(to_err)?;
    if picked_version > db::SCHEMA_LATEST {
        return Err(format!(
            "선택한 파일은 이 버전보다 새 버전의 앱이 만든 데이터베이스라 복원할 수 없습니다(파일 버전 {picked_version}, 이 앱 {}).\n(현재 데이터는 변경되지 않았습니다 — 새 버전의 앱에서 복원하세요.)",
            db::SCHEMA_LATEST
        ));
    }
    let has_items: i64 = check_conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='items'",
            [],
            |r| r.get(0),
        )
        .map_err(to_err)?;
    if has_items == 0 {
        return Err("선택한 파일이 이 프로그램의 데이터베이스 형식이 아닙니다.".into());
    }
    let item_count: i64 = check_conn
        .query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0))
        .map_err(to_err)?;
    drop(check_conn);
    Ok(item_count)
}

#[cfg(test)]
mod import_probe_tests {
    /// 점검 라운드 3: 더 새 버전의 앱이 만든 DB 는 대기시키지 않는다(다음 시작이 '실행 불가'로 멈추므로). 이 버전·옛 버전의 DB 는 그대로 받는다.
    #[test]
    fn a_newer_apps_db_is_refused_before_staging() {
        let dir = std::env::temp_dir().join(format!("wmhh_test_r3_import_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("pick.sqlite");
        drop(crate::db::open(&p).unwrap());
        assert_eq!(super::probe_import_db(&p), Ok(0));
        {
            let c = rusqlite::Connection::open(&p).unwrap();
            c.pragma_update(None, "user_version", 3).unwrap();       // 옛 버전 DB 꼴 — 받는다(다음 시작에 올린다)
        }
        assert_eq!(super::probe_import_db(&p), Ok(0));
        {
            let c = rusqlite::Connection::open(&p).unwrap();
            c.pragma_update(None, "user_version", crate::db::SCHEMA_LATEST + 1).unwrap();
        }
        let e = super::probe_import_db(&p).unwrap_err();
        assert!(e.contains("새 버전의 앱이 만든") && e.contains("변경되지 않았습니다"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Discards a staged DB import (the user declined the final confirmation).
/// Idempotent: fine to call when nothing is staged.
#[tauri::command]
pub fn cancel_pending_import(state: State<AppDb>) -> Result<(), String> {
    let pending = db::pending_import_path(&state.db_path);
    if pending.exists() {
        std::fs::remove_file(&pending).map_err(to_err)?;
    }
    Ok(())
}

/* ===== v3.1.0 미니 캡처 검색 모드 + 설정 ===== */

/// 캡처 창 빠른 검색의 업무 쪽 결과 한 건.
#[derive(serde::Serialize)]
pub struct QuickHit {
    pub id: i64,
    pub memo: String,
    pub done: bool,
}

/// v3.7.3 소유자 지정: 결과 상한 15 → 100. 진행 업무를 먼저(ORDER BY done) 채우므로, 15건일 땐
/// 검색어에 걸리는 진행 업무가 15건을 넘으면 완료 업무가 아예 안 보였다. 창 높이는 프런트가
/// 최대 406px 로 묶고 나머지는 스크롤이라, 상한을 올려도 창이 커지지 않는다.
const QUICK_SEARCH_LIMIT: i64 = 100;

/// 미니 캡처 창(메인 모듈 접근 불가)의 업무 검색 — 읽기 전용이므로 무결성
/// 게이트에 걸려도 빈 목록만 돌려준다 (검색이 복구를 방해할 이유가 없다).
#[tauri::command]
pub async fn quick_search(app: AppHandle, query: String) -> Result<Vec<QuickHit>, String> {
    on_db_thread(app, move |state| {
        let q = query.trim();
        if q.is_empty() || !state.integrity_ok.load(Ordering::Relaxed) {
            return Ok(vec![]);
        }
        Ok(db::items::quick_search(&state.conn(), q, QUICK_SEARCH_LIMIT)
            .map_err(to_err)?
            .into_iter()
            .map(|(id, memo, done)| QuickHit { id, memo, done })
            .collect())
    }).await
}

/* ===== v2.5.15 화면 크기 ===== */

/// 현재 화면 배율(%)과 캡처 창의 마지막 논리 높이. 배율이 바뀌면 캡처 창을
/// 다시 재야 하는데, 그 높이는 메모/검색 모드에 따라 달라 JS만 안다 —
/// 마지막 값을 여기 기억해 두고 재적용한다.
static UI_SCALE: AtomicU32 = AtomicU32::new(100);
static CAPTURE_H: AtomicU32 = AtomicU32::new(126);

/// 미니 캡처 창의 논리 폭. **tauri.conf.json 의 capture 창 `width` 와 반드시 같아야
/// 한다** — v3.1.0 에서 conf 만 620 으로 바뀌어(코드는 560 유지) 창이 뜰 때 620,
/// 크기 조정 뒤 560 으로 끌려가며 폭이 흔들렸다. v3.2.7 에서 700 고정 → **v3.4.9 에서 600**(소유자 지정).
const CAPTURE_W: f64 = 600.0;

/// 웹뷰의 실제 배율(CSS px → 논리 px), 1/1000 단위. 0 = 아직 못 쟀음.
///
/// **왜 UI_SCALE 을 그대로 쓰면 안 되는가 (v3.4.8 — 실기기에서 확인):**
/// 웹뷰가 그리는 배율은 앱이 건 zoom(UI_SCALE)만이 아니다. Windows 접근성의
/// **'텍스트 크기 조정'**(설정 → 접근성 → 텍스트 크기, 100~225%)이 Chromium/WebView2
/// 에서는 페이지 전체 확대로 함께 곱해진다. 이 기계는 그 값이 135% 여서 실제 배율이
/// 1.2 × 1.35 = 1.62 인데 앱은 1.2 로 알고 창을 만들었다 → 창이 필요한 것보다 25%
/// 작아 목록 아래가 잘렸다(사용자가 여러 번 신고한 "행이 다 안 보인다"의 진짜 원인).
/// DPI 배율까지 더해지는 조합도 마찬가지다.
///
/// 그래서 배율을 **추정하지 않고 잰다**: 프런트가 자기 CSS 뷰포트 폭(innerWidth)을
/// 같이 보내면, 지금 창의 논리 폭과 나눠 실제 배율을 얻는다. 원인이 무엇이든
/// (텍스트 배율·DPI·zoom) 결과가 곧 답이라 틀릴 수가 없다.
static CAPTURE_RATIO: AtomicU32 = AtomicU32::new(0);

fn capture_ratio(app: &AppHandle) -> f64 {
    let r = CAPTURE_RATIO.load(Ordering::Relaxed);
    if r > 0 {
        return r as f64 / 1000.0;
    }
    let _ = app;
    UI_SCALE.load(Ordering::Relaxed) as f64 / 100.0 // 아직 못 쟀으면 종전대로
}

fn apply_capture_size(app: &AppHandle) {
    let Some(win) = app.get_webview_window("capture") else { return };
    let r = capture_ratio(app);
    let mut h = CAPTURE_H.load(Ordering::Relaxed) as f64 * r;
    let w = CAPTURE_W * r;

    // 화면 밖으로 자라지 않게 (v3.4.9). 미니 창은 화면 위 20% 지점에서 **아래로** 자라는데,
    // 배율이 큰 환경(텍스트 크기 조정 225% 등)에서는 목록이 길어지면 창 아래가 화면을
    // 넘어간다. 그러면 웹뷰 안에서는 멀쩡한데 사용자에게는 행이 잘려 보인다 —
    // 웹뷰가 알 수 없는 종류의 '안 보임'이라 여기서 막는다.
    let screen = win.current_monitor().ok().flatten().map(|m| {
        let sf = m.scale_factor();
        (
            m.position().y as f64 / sf,
            m.size().height as f64 / sf,
        )
    });
    if let Some((_, screen_h)) = screen {
        let max_h = (screen_h - 96.0).max(120.0); // 작업표시줄 + 여유
        if h > max_h {
            h = max_h;
        }
    }
    let _ = win.set_size(tauri::LogicalSize::new(w, h));

    // 그래도 아래가 넘치면 창을 위로 끌어올린다 (자리는 유지, 잘리지만 않게)
    if let (Some((screen_top, screen_h)), Ok(pos), Ok(sf)) =
        (screen, win.outer_position(), win.scale_factor())
    {
        let top = pos.y as f64 / sf;
        let limit = screen_top + screen_h - 48.0;
        if top + h > limit {
            let new_top = (limit - h).max(screen_top + 8.0);
            let _ = win.set_position(tauri::LogicalPosition::new(pos.x as f64 / sf, new_top));
        }
    }
}

/// 프런트가 보내온 CSS 뷰포트 폭으로 실제 배율을 갱신한다.
fn note_capture_ratio(app: &AppHandle, viewport_width: Option<f64>) {
    let (Some(vw), Some(win)) = (viewport_width, app.get_webview_window("capture")) else {
        return;
    };
    if vw < 1.0 {
        return;
    }
    let (Ok(sz), Ok(sf)) = (win.inner_size(), win.scale_factor()) else {
        return;
    };
    let logical_w = sz.width as f64 / sf;
    let r = logical_w / vw;
    // 말도 안 되는 값(창이 아직 안 잡혔거나 뷰포트가 0에 가까울 때)은 버린다
    if r.is_finite() && (0.5..=5.0).contains(&r) {
        CAPTURE_RATIO.store((r * 1000.0).round() as u32, Ordering::Relaxed);
    }
}

/// 화면 크기 적용 — 메인·캡처 **두 웹뷰 모두**에 같은 배율을 건다.
///
/// CSS `zoom` 이 아니라 웹뷰 자체 배율(`set_zoom`)을 쓰는 이유: CSS zoom 은
/// 뷰포트 크기를 바꾸지 않아 미디어 쿼리가 속는다. 그러면 컴팩트(560px) 창에서
/// 확대할 때 560px 기준 레이아웃 그대로 내용만 커져 가로로 넘친다
/// (v2.5.9~v2.5.10에서 고쳤던 그 문제). 웹뷰 배율은 CSS 픽셀 뷰포트 자체를
/// 줄이므로 미디어 쿼리·vh·innerHeight 가 전부 저절로 맞는다.
///
/// 캡처 창은 네이티브 창 크기가 따로라 내용 배율만으로는 글자가 잘린다 —
/// 창 크기도 같이 맞춘다.
#[tauri::command]
pub fn set_ui_scale(app: AppHandle, scale: u32) -> Result<(), String> {
    let s = scale.clamp(90, 140);   // v3.7.3: 상한 140% (프런트 MIN_SCALE/MAX_SCALE 와 같아야 한다)
    UI_SCALE.store(s, Ordering::Relaxed);
    let z = s as f64 / 100.0;
    for label in ["main", "capture"] {
        if let Some(win) = app.get_webview_window(label) {
            win.set_zoom(z).map_err(to_err)?;
        }
    }
    apply_capture_size(&app);
    Ok(())
}

/// 캡처 창 크기 전환 (메모 모드 ↔ 검색 모드). 웹뷰 쪽에 창 크기 권한을
/// 열어주는 대신 커맨드 하나로 좁게 노출한다. 배율은 위에서 기억한 값을 쓴다.
#[tauri::command]
pub fn resize_capture(app: AppHandle, height: u32, viewport_width: Option<f64>) -> Result<(), String> {
    note_capture_ratio(&app, viewport_width); // 실제 배율부터 갱신하고 그 값으로 크기를 정한다
    CAPTURE_H.store(height.clamp(64, 640), Ordering::Relaxed);
    apply_capture_size(&app);
    Ok(())
}

/* ===== v3.7.0 윈도우 시작 시 자동 실행 ===== */

/// 자동 실행 켜기/끄기 — Run 키 등록/해제(tauri-plugin-autostart).
/// v2.31 에 토글 UI 와 함께 사라졌던 커맨드를 되살렸다(소유자 요청: 컴퓨터를 켜면 앱이 열리게).
/// 설정값(settings.autostart)의 저장은 프런트 몫이다 — Rust 는 레지스트리만 맞춘다.
/// 켜는 쪽은 매번 enable() 을 다시 불러 포터블 exe 가 옮겨졌을 때 경로를 고친다(lib.rs 와 같은 이유).
/// 돌려주는 값 = 지금 실제로 등록돼 있는가(설정 화면이 실패를 알 수 있게).
#[tauri::command]
pub fn set_autostart(app: AppHandle, enabled: bool) -> Result<bool, String> {
    use tauri_plugin_autostart::ManagerExt;
    let al = app.autolaunch();
    let res = if enabled { al.enable() } else { al.disable() };
    // 이미 꺼진 상태에서 disable() 은 '값이 없다' 오류를 낼 수 있다 — 결과가 목표와 같으면 성공으로 본다.
    let now = al.is_enabled().unwrap_or(false);
    match res {
        Ok(_) => Ok(now),
        Err(_) if now == enabled => Ok(now),
        Err(e) => Err(to_err(e)),
    }
}

/* ===== v3.0.0 파일 링크 ===== */

/// 선택창 — `start`(고치는 링크의 지금 경로)가 있으면 그 폴더에서 연다. 공유 폴더는 허락 전에 건드리지 않으므로 평소 자리에서.
fn dialog_at(app: &AppHandle, start: Option<String>) -> tauri_plugin_dialog::FileDialogBuilder<tauri::Wry> {
    let d = app.dialog().file();
    match start.and_then(|s| crate::linkids::start_dir(&s)) {
        Some(dir) => d.set_directory(dir),
        None => d,
    }
}

/// 파일 링크용 네이티브 파일 선택창 — 선택한 파일의 절대경로만 돌려준다
/// (복사·이동 없음: 링크는 경로 문자열일 뿐이다).
#[tauri::command]
pub async fn pick_file_path(app: AppHandle, start: Option<String>) -> Result<Option<String>, String> {
    let Some(picked) = dialog_at(&app, start).blocking_pick_file() else {
        return Ok(None);
    };
    Ok(Some(picked.into_path().map_err(to_err)?.to_string_lossy().into_owned()))
}

/// 폴더 링크용 네이티브 폴더 선택창 (v2.10.0) — pick_file_path 의 폴더판.
/// 열기는 open_file_path 를 그대로 쓴다(opener 는 폴더를 탐색기로 연다).
#[tauri::command]
pub async fn pick_folder_path(app: AppHandle, start: Option<String>) -> Result<Option<String>, String> {
    let Some(picked) = dialog_at(&app, start).blocking_pick_folder() else {
        return Ok(None);
    };
    Ok(Some(picked.into_path().map_err(to_err)?.to_string_lossy().into_owned()))
}

/// 열면 곧 '실행'이 되는 형식(v3.8.24 보안 점검). 기본 연결 프로그램으로 열면 문서가 아니라
/// 프로그램·스크립트가 돈다 — 링크 경로는 사람이 붙여 넣거나 끌어 넣은 값이라 믿을 수 없다.
/// v3.8.25(보안 2차): 매크로 문서·디스크 이미지·도움말·인터넷 바로 가기·진단 꾸러미 등도 더했다 —
/// 모두 '열면 그 안의 것이 돌거나(매크로·스크립트) 다른 것을 끌어와 여는(이미지 마운트·바로 가기)' 형식이다.
const EXEC_EXTS: &[&str] = &[
    "exe", "com", "scr", "pif", "cpl", "msi", "msp", "mst", "msc", "msu", "bat", "cmd", "ps1", "psm1",
    "psd1", "ps1xml", "ps2", "ps2xml", "psc1", "psc2", "vb", "vbs", "vbe", "js", "jse", "ws", "wsf",
    "wsh", "wsc", "hta", "lnk", "url", "website", "scf", "reg", "inf", "ins", "isp", "jar", "jnlp",
    "appref-ms", "application", "gadget", "msh", "msh1", "msh2", "mshxml", "msh1xml", "msh2xml",
    "sct", "settingcontent-ms", "library-ms", "searchconnector-ms", "search-ms", "appx",
    "appxbundle", "msix", "msixbundle", "appinstaller", "xll", "xla", "xlam", "xlsm", "xltm",
    "docm", "dotm", "pptm", "potm", "ppsm", "ppam", "sldm", "chm", "hlp", "mht", "mhtml", "iso",
    "img", "vhd", "vhdx", "diagcab", "diagpkg", "diagcfg", "rdp", "theme", "themepack",
    "desktopthemepackfile", "xbap", "xnk", "ocx", "dll", "sys", "drv", "ade", "adp", "mda",
    "mde", "accde", "mam", "maq", "mar", "mat", "mau", "mav", "maw", "crt", "der", "pcd", "plg",
    "prf", "shb", "shs", "wiz", "py", "pyw", "pl", "rb", "sh", "bash", "lua", "tcl",
];
/// 화면이 이 글을 보고 '실행 형식이라 확인'을 띄운다 — 바꾸면 store.js `openPath` 도 함께.
pub const EXEC_BLOCKED: &str = "EXEC_BLOCKED";
/// v3.8.25: 공유 폴더(`\\서버\…`)를 처음 열 때 — 여는 순간 Windows 가 그 서버에 내 로그인 정보(NTLM)를 보낸다.
/// 화면이 서버 이름을 보여 주고 한 번 묻는다. 문서 폴더로 정한 곳·이번 실행에 한 번 허락한 서버는 묻지 않는다.
pub const NET_BLOCKED: &str = "NET_BLOCKED";

/// 경로의 마지막 확장자가 실행 형식인가. Windows 는 이름 끝의 점·공백을 버리고 여므로
/// (`a.exe.` = `a.exe`) 그것을 먼저 떼고 본다. 대소문자 무시.
pub fn is_exec_path(path: &str) -> bool {
    match ext_of(path) {
        Some(ext) => EXEC_EXTS.iter().any(|x| x.eq_ignore_ascii_case(ext)),
        None => false,
    }
}
/// 마지막 이름의 확장자(끝의 점·공백은 뗀 뒤). 확장자가 없으면 None.
fn ext_of(path: &str) -> Option<&str> {
    let name = path.rsplit(['\\', '/']).next().unwrap_or("");
    let name = name.trim_end_matches(['.', ' ']);
    name.rsplit_once('.').map(|(_, e)| e).filter(|e| !e.is_empty())
}

/// 링크 경로의 생김새 검사(디스크를 만지지 않는다). 통과하면 `Some(서버 이름)`(공유 폴더) 또는 `None`(드라이브 경로).
/// 거부: 빈 값·제어 문자 / `\\?\`·`\\.\` 장치 경로 / 절대 경로가 아닌 것(`calc`, `a\b.pdf`, `\a`, `C:a`) /
/// 드라이브 자리가 아닌 `:`(`ms-msdt:…`·`search-ms:…` 같은 프로토콜 주소, `a.txt:숨은.exe` 같은 대체 데이터 스트림).
/// 링크 경로는 사람이 붙여 넣거나 백업 JSON(`item_files.path`)으로 들어오는 값이라 믿을 수 없다.
pub fn link_shape(path: &str) -> Result<Option<String>, String> {
    const BAD: &str = "열 수 없는 경로입니다(드라이브나 공유 폴더로 시작하는 전체 경로만 열 수 있습니다)";
    if path.trim().is_empty() || path.chars().any(|c| c.is_control()) {
        return Err(BAD.into());
    }
    let s = path.replace('/', "\\");
    let (host, rest) = if let Some(r) = s.strip_prefix(r"\\") {
        if r.starts_with('?') || r.starts_with('.') {
            return Err(BAD.into());
        }
        let mut it = r.splitn(3, '\\');
        let host = it.next().unwrap_or("");
        let share = it.next().unwrap_or("");
        if host.is_empty() || share.is_empty() {
            return Err(BAD.into());
        }
        (Some(host.to_string()), r)
    } else {
        let b = s.as_bytes();
        if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
            return Err(BAD.into());
        }
        (None, &s[2..])
    };
    if rest.contains(':') {
        return Err(BAD.into());
    }
    Ok(host)
}

/// 이번 실행에 사용자가 [확인]한 공유 폴더 서버들(소문자). 앱을 끄면 잊는다 — 저장하지 않는다.
static NET_OK: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
fn net_trusted(path: &str, host: &str) -> bool {
    let h = host.to_lowercase();
    NET_OK.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|x| *x == h) || crate::docs::inside_any_root(path)
}

/// 여는 길·탐색기에서 보이기 공용 관문. `exec` 이 false 면 실행 형식 검사를 하지 않는다(보이기는 실행하지 않으므로).
/// 순서가 중요하다: 공유 폴더 확인은 **디스크를 만지기 전에** 한다 — 있는지 보는 것만으로도 그 서버에 로그인 정보가 간다.
pub fn check_link(path: &str, allow_exec: bool, allow_net: bool, exec: bool, trusted: impl Fn(&str, &str) -> bool) -> Result<(), String> {
    if let Some(host) = link_shape(path)? {
        if !allow_net && !trusted(path, &host) {
            return Err(NET_BLOCKED.into());
        }
    }
    let canon = std::fs::canonicalize(path).map_err(|_| format!("파일을 찾을 수 없습니다: {path}"))?;
    if !exec || canon.is_dir() {
        return Ok(()); // 폴더는 이름과 무관하게 탐색기로 연다
    }
    /* 확장자는 적은 이름과 정규화한 이름 둘 다로 본다 — 짧은 이름(`EVIL~1.EXE`)·정션·심볼릭 링크 뒤의 진짜 이름이 다를 수 있다.
       확장자가 없는 파일도 묻는다: Windows 가 무엇으로 열지 내용·설정에 따라 정하므로 문서라고 볼 수 없다. */
    let cname = canon.to_string_lossy();
    if !allow_exec && (is_exec_path(path) || is_exec_path(&cname) || ext_of(path).is_none() || ext_of(&cname).is_none()) {
        return Err(EXEC_BLOCKED.into());
    }
    Ok(())
}

/// 링크 검사(`check_link`)는 뒤 스레드에서, 여는 일은 메인 스레드에서 한다.
/// 검사는 디스크를 만진다 — 꺼진 서버·끊긴 공유 폴더면 Windows 가 몇 초씩 기다리는데, 예전엔 그동안 앱 전체가 멈췄다.
/// 여는 일(ShellExecute·탐색기)은 메인 스레드의 COM 상태에 기대므로 예전 자리에 둔다(검사를 지난 경로라 바로 끝난다).
async fn check_then_on_main(
    app: AppHandle,
    path: String,
    check: impl FnOnce(&str) -> Result<(), String> + Send + 'static,
    act: impl FnOnce(&AppHandle, &str) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        check(&path)?;
        let (tx, rx) = std::sync::mpsc::channel();
        let h = app.clone();
        app.run_on_main_thread(move || {
            let _ = tx.send(act(&h, &path));
        })
        .map_err(to_err)?;
        rx.recv().map_err(to_err)?
    })
    .await
    .map_err(to_err)?
}

/// 카드의 파일 링크 클릭 → 기본 연결 프로그램으로 파일 열기.
/// v3.8.24: 실행 형식(EXEC_EXTS)은 `allow_exec: true` 가 아니면 열지 않고 `EXEC_BLOCKED` 를 돌려준다 —
/// 화면이 사용자에게 한 번 묻고 '열기'를 고르면 그때 다시 부른다. 폴더는 이름과 무관하게 그대로 연다.
/// v3.8.25: 생김새(`link_shape`)·공유 폴더(`NET_BLOCKED`)·있는지·정규화한 이름까지 본다 — `check_link`.
#[tauri::command]
pub async fn open_file_path(app: AppHandle, path: String, allow_exec: Option<bool>, allow_net: Option<bool>) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let allow_net = allow_net == Some(true);
    let allow_exec = allow_exec == Some(true);
    check_then_on_main(
        app,
        path,
        move |p| {
            check_link(p, allow_exec, allow_net, true, net_trusted)?;
            remember_net(p, allow_net);
            Ok(())
        },
        |app, p| app.opener().open_path(p, None::<String>).map_err(to_err),
    )
    .await
}
/// 사용자가 이 서버를 허락했으면 이번 실행 동안 다시 묻지 않는다
fn remember_net(path: &str, allow_net: bool) {
    if !allow_net { return; }
    if let Ok(Some(h)) = link_shape(path) {
        let h = h.to_lowercase();
        let mut v = NET_OK.lock().unwrap_or_else(|e| e.into_inner());
        if !v.contains(&h) { v.push(h); }
    }
}

#[cfg(test)]
mod exec_tests {
    use super::*;
    #[test]
    fn exec_kinds_are_caught() {
        for p in [
            r"C:\a\setup.exe", r"C:\a\run.BAT", "x.cmd", "s.ps1", "v.vbs", "j.js", "i.msi",
            r"C:\Users\u\Desktop\바로 가기.lnk", "s.scr", "w.hta", "a.exe.", "a.exe . ", "c:/a/b.Com",
            // v3.8.25 추가분
            "h.chm", "w.ws", "w.wsf", "v.vb", "m.mht", "m.MHTML", "d.iso", "d.img", "d.vhd", "d.vhdx",
            "t.diagcab", "s.searchConnector-ms", "w.website", "u.url", "a.appref-ms", "a.application",
            "m.docm", "m.xlsm", "m.pptm", "h.hta", "c.cpl", "j.jar", "x.xlam", "r.rdp", "t.theme",
        ] {
            assert!(is_exec_path(p), "{p}");
        }
    }
    #[test]
    fn documents_and_odd_names_pass() {
        for p in [
            r"C:\a\보고서.hwp", "a.pdf", "a.xlsx", "a.docx", "a.txt", "a.csv", "a.json", "a.jpg",
            r"C:\a\exe", r"C:\a\exe.d\보고서.hwp", "a.exe.txt", "", r"C:\a\폴더\", "a.jsx",
            "a.hwpx", "a.pptx", "a.png", "a.zip", "a.md", "a.html",
        ] {
            assert!(!is_exec_path(p), "{p}");
        }
    }

    #[test]
    fn link_shape_rejects_protocols_relative_ads_devices() {
        for p in [
            "", "   ", "calc", "notepad.exe", r"a\b.pdf", r"\a\b.pdf", "C:a.pdf", "C:",
            "ms-msdt:/id PCWDiagnostic", "search-ms:query=x", "file:///C:/a.pdf", "shell:startup",
            "https://x.example/a.pdf", r"C:\a\b.txt:evil.exe", r"C:\a\b.txt::$DATA", r"\\?\C:\a.pdf",
            r"\\.\pipe\x", r"\\server", r"\\server\", r"\\server\share\a:b", "C:\\a\nb.pdf", r"1:\a.pdf",
        ] {
            assert!(link_shape(p).is_err(), "거부해야 함: {p:?}");
        }
        assert_eq!(link_shape(r"C:\a\보고서.hwp"), Ok(None));
        assert_eq!(link_shape("d:/a/b.pdf"), Ok(None));
        assert_eq!(link_shape(r"C:\"), Ok(None));
        assert_eq!(link_shape(r"\\srv\공유\a.pdf"), Ok(Some("srv".into())));
        assert_eq!(link_shape("//srv/share/a.pdf"), Ok(Some("srv".into())));
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("wmhh_link_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    const NO: fn(&str, &str) -> bool = |_, _| false;

    #[test]
    fn check_link_folders_and_documents_open_directly() {
        let d = tmp("docs");
        std::fs::write(d.join("보고서.hwp"), b"x").unwrap();
        std::fs::create_dir(d.join("setup.exe")).unwrap(); // 폴더 이름이 실행 형식이어도 폴더는 연다
        let ds = d.to_string_lossy().into_owned();
        assert_eq!(check_link(&format!(r"{ds}\보고서.hwp"), false, false, true, NO), Ok(()));
        assert_eq!(check_link(&ds, false, false, true, NO), Ok(()));
        assert_eq!(check_link(&format!(r"{ds}\setup.exe"), false, false, true, NO), Ok(()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn check_link_exec_extensionless_missing() {
        let d = tmp("exec");
        std::fs::write(d.join("evil"), b"MZ").unwrap();
        std::fs::write(d.join("run.cmd"), b"x").unwrap();
        std::fs::write(d.join("m.xlsm"), b"x").unwrap();
        std::fs::write(d.join("a.exe."), b"x").ok(); // Windows 는 끝 점을 버려 a.exe 가 된다
        let ds = d.to_string_lossy().into_owned();
        for p in [format!(r"{ds}\evil"), format!(r"{ds}\run.cmd"), format!(r"{ds}\RUN.CMD"), format!(r"{ds}\m.xlsm"), format!(r"{ds}\a.exe.")] {
            assert_eq!(check_link(&p, false, false, true, NO), Err(EXEC_BLOCKED.into()), "{p}");
            assert_eq!(check_link(&p, true, false, true, NO), Ok(()), "허락하면 연다: {p}");
            assert_eq!(check_link(&p, false, false, false, NO), Ok(()), "보이기는 실행이 아니다: {p}");
        }
        let missing = format!(r"{ds}\없음.pdf");
        assert!(check_link(&missing, true, true, true, NO).unwrap_err().contains("찾을 수 없습니다"));
        // 허락(allowExec)해도 생김새 거부는 그대로다
        assert!(check_link("calc", true, true, true, NO).unwrap_err().contains("열 수 없는 경로"));
        assert!(check_link("ms-msdt:/id x", true, true, true, NO).unwrap_err().contains("열 수 없는 경로"));
        assert!(check_link(&format!(r"{ds}\evil:x.exe"), true, true, true, NO).unwrap_err().contains("열 수 없는 경로"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 정규화한 이름으로도 본다: 짧은 이름(8.3)으로 적은 실행 파일. 8.3 이름을 꺼 둔 디스크면 건너뛴다.
    #[cfg(windows)]
    #[test]
    fn check_link_sees_through_short_names() {
        let d = tmp("short");
        std::fs::write(d.join("longname_program.exe"), b"x").unwrap();
        let short = d.join("LONGNA~1.EXE");
        if !short.exists() { eprintln!("8.3 이름이 꺼져 있어 건너뜀"); let _ = std::fs::remove_dir_all(&d); return; }
        let s = short.to_string_lossy().into_owned();
        assert_eq!(check_link(&s, false, false, true, NO), Err(EXEC_BLOCKED.into()));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 재기(평소엔 건너뜀): 없는 서버의 링크를 검사하는 데 걸리는 시간 — 예전엔 이만큼 화면이 멈췄다. `-- --ignored --nocapture`
    #[test]
    #[ignore]
    fn perf_check_link_dead_server() {
        for k in 0..5 {
            let t = std::time::Instant::now();
            let _ = check_link(&format!(r"\\wmhh-no-such-host-{k}\share\a.pdf"), true, true, true, NO);
            eprintln!("check_link(없는 서버) {:.0}ms", t.elapsed().as_secs_f64() * 1000.0);
        }
    }

    #[test]
    fn check_link_unc_asks_before_touching_disk() {
        // 없는 서버라도 '찾을 수 없음'이 아니라 먼저 NET_BLOCKED — 디스크(=서버)를 만지기 전에 묻는다는 뜻
        let p = r"\\wmhh-no-such-host-xyz\share\a.pdf";
        assert_eq!(check_link(p, false, false, true, NO), Err(NET_BLOCKED.into()));
        assert_eq!(check_link(p, false, false, false, NO), Err(NET_BLOCKED.into()), "보이기도 묻는다");
        assert_eq!(check_link(p, false, false, true, |_, h| h == "wmhh-no-such-host-xyz").map_err(|e| e.contains("찾을 수 없습니다")), Err(true), "믿는 서버면 묻지 않는다");
    }
}

/// 파일 링크의 📂 버튼 → 탐색기에서 해당 파일이 선택된 폴더 열기.
/// v3.8.25: 여는 길과 같은 생김새·공유 폴더 검사(실행 형식 검사는 없음 — 보이기만 하므로).
#[tauri::command]
pub async fn reveal_file_path(app: AppHandle, path: String, allow_net: Option<bool>) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let allow_net = allow_net == Some(true);
    check_then_on_main(
        app,
        path,
        move |p| {
            check_link(p, false, allow_net, false, net_trusted)?;
            remember_net(p, allow_net);
            Ok(())
        },
        |app, p| app.opener().reveal_item_in_dir(p).map_err(to_err),
    )
    .await
}

