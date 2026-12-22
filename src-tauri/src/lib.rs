mod commands;
mod config;
mod db;
mod docs;
mod docwatch;
mod linkids;
mod preview;

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, MutexGuard};

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager};
use tauri_plugin_autostart::MacosLauncher;
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

pub struct AppDb {
    pub conn: Mutex<rusqlite::Connection>,
    pub db_path: PathBuf,
    pub backups_dir: PathBuf,
    /// Folder currently holding data/+backups/ — either the default
    /// app-local-data folder or a user-chosen one (see config.rs). Read by
    /// the `get_data_dir` command; changing it (via `choose_data_dir`)
    /// only takes effect after a restart, so this itself never mutates.
    pub base_dir: PathBuf,
    /// Fixed location of config.json, independent of base_dir.
    pub app_config_dir: PathBuf,
    /// Set once at startup from `db::integrity_check`. Commands refuse to
    /// operate while this is false rather than risk working from a
    /// partial/corrupt dataset — see the legacy app's `LOADED` gate, whose
    /// intent this preserves in the new architecture.
    pub integrity_ok: AtomicBool,
}

impl AppDb {
    /* v3.3.4 — 잠긴 DB 를 만드는 마지막 경로 제거: **Mutex 중독(poisoning)**.
       `lock()` 은 잠금을 쥔 스레드가 패닉하면 그 뒤로 **영원히** Err 를 돌려준다.
       예전엔 그 Err 를 그대로 커맨드 실패로 올려서, 어딘가에서 한 번 패닉하면
       그 세션의 모든 저장·읽기가 "저장 실패" 로 굳었다 — 사용자는 그대로 계속
       작업하다 앱을 닫고, 그 사이 작업분이 통째로 사라진다.

       중독은 '데이터가 망가졌다'는 뜻이 아니다. SQLite 는 패닉으로 스택이 풀릴 때
       진행 중이던 트랜잭션을 자동 롤백하므로(Connection Drop / 다음 문장에서),
       커넥션 자체는 멀쩡하고 DB 는 마지막 커밋 상태다. 그러니 중독은 무시하고
       내부 값을 그대로 꺼내 쓰는 것이 옳다 — 잠긴 채로 굳는 것보다 낫다. */
    pub fn conn(&self) -> MutexGuard<'_, rusqlite::Connection> {
        self.conn.lock().unwrap_or_else(|poisoned| {
            eprintln!("DB mutex was poisoned by an earlier panic — recovering (연결 자체는 유효)");
            self.conn.clear_poison();
            poisoned.into_inner()
        })
    }
}

/// 트레이 '열기'·아이콘 클릭 공용 — focus_main_window 커맨드와 같은 동작.
fn open_main_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        /* v3.8.4 문서 탭 HTML 보기 — 문서 폴더 안 파일만 내주는 전용 주소(docs.rs serve_path 가 폴더 안인지 확인) */
        .register_asynchronous_uri_scheme_protocol("wmhhdoc", |_ctx, request, responder| {
            /* 파일 읽기는 별도 스레드에서(큰 HTML·그림을 메인 스레드에서 읽으면 그동안 화면이 멈춘다) */
            let path = request.uri().path().to_string();
            std::thread::spawn(move || {
                responder.respond(match docs::serve_path(&path) {
                    Ok((bytes, mime)) => docs::doc_response(200, mime, bytes),
                    Err(e) => docs::doc_response(404, "text/plain; charset=utf-8", e.into_bytes()),
                });
            });
        })
        /* v3.8.25 보안 2차: Windows 가 이 창에 놓았다고 알린 경로를 기억한다 — doc_import 는 이것만 받는다(docs.rs dropped_ok).
           어느 쪽 이벤트로 오는지는 창 종류에 따라 달라 둘 다 받는다(같은 목록을 두 번 적어도 무해). */
        .on_webview_event(|w, ev| {
            if w.label() != "main" { return; }
            if let tauri::WebviewEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = ev {
                docs::note_dropped(paths);
            }
        })
        // Single-instance MUST be the first plugin registered. This app's
        // save model is a whole-dataset replace (save_all rewrites every
        // item row), so two live instances silently clobber each other's
        // edits — last writer wins with the *entire* dataset, not a row.
        // A second launch now just focuses the already-running window.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.unminimize();
                let _ = win.show();
                let _ = win.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        // "--autostart"는 Run 키에 박히는 표식 인자일 뿐이다 — 시작 시
        // 최소화 여부는 그때그때 settings(autostartMinimized)로 판단해야
        // 토글이 레지스트리 재작성 없이 즉시 반영된다.
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--autostart"]),
        ))
        // 메인 창 닫기(X): closeToTray(기본 켬)면 종료 대신 트레이로 숨김.
        // 종료 경로는 여기(app.exit)와 트레이 '종료' 둘로 일원화 — 숨은
        // capture 창이 프로세스를 몰래 살려두는 좀비 경로를 만들지 않는다.
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = event {
                if window.label() == "main" { docs::note_dropped(paths); }
                return;
            }
            if window.label() != "main" {
                return;
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                let close_to_tray = app
                    .try_state::<AppDb>()
                    .and_then(|db| db::settings::load_settings(&db.conn()).ok())
                    .and_then(|s| s.get("closeToTray").and_then(|v| v.as_bool()))
                    .unwrap_or(true);
                if close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                    // 첫 회 안내 토스트용 — 프론트(capture-bridge.js)가 소비
                    let _ = app.emit_to("main", "wmhh://hidden-to-tray", ());
                } else if commands::request_quit(app) {
                    // v3.3.4: 즉시 죽이지 않는다 — 프런트가 남은 저장을 밀어 넣을
                    // 시간을 준다(감시 타이머가 있어 응답이 없어도 몇 초 뒤 종료).
                    // 이미 종료 절차 중이면(false) 막지 않는다 — 막으면 창도 안 닫히고
                    // 앱도 안 꺼지는 상태가 된다.
                    api.prevent_close();
                }
            }
        })
        .setup(|app| {
            docs::set_app(app.handle().clone());   // 문서 폴더 감시가 화면에 알릴 곳
            // conf에서 main을 visible:false로 바꾼 것은 '시작 시 최소화'를
            // 깜빡임 없이 지원하기 위해서다. 일반 실행은 즉시 표시하고,
            // 자동 시작(--autostart)일 때만 아래에서 설정을 보고 결정한다.
            let autostart_launch = std::env::args().any(|a| a == "--autostart");
            if !autostart_launch {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                }
            }

            let app_config_dir = app
                .path()
                .app_config_dir()
                .expect("no app-config directory available on this platform");
            let mut cfg = config::load(&app_config_dir);
            let default_dir = || {
                app.path()
                    .app_local_data_dir()
                    .expect("no app-local-data directory available on this platform")
            };

            let configured = cfg.data_dir.clone().filter(|p| !p.is_empty());
            let mut move_note: Option<String> = None;
            let mut base_dir = match configured {
                Some(p) => PathBuf::from(p),
                None => {
                    let default_base = default_dir();
                    // 진짜 첫 실행에만 위치를 묻는다: 기본 위치에 이미 DB가
                    // 있으면 (이 기능 도입 전 사용자, 또는 예전에 선택을
                    // 건너뛴 사용자) 그 데이터를 계속 쓰는 것이 우선이다 —
                    // 여기서 새 위치를 고르게 하면 기존 데이터가 버려진
                    // 것처럼 보이는 사고가 된다.
                    if default_base.join("data").join("wmhh.sqlite").exists() {
                        default_base
                    } else {
                        // 데이터 저장 위치는 사용자가 정한다 — 특정 폴더에
                        // 말없이 자동 지정하지 않는 것이 이 앱의 방침.
                        let _ = app
                            .dialog()
                            .message(
                                "처음 실행합니다.\n\n확인을 누르면 폴더 선택창이 열립니다.\n업무 데이터를 보관할 위치를 선택해주세요 — 선택한 위치 안에 '뭐하려했더라_데이터' 폴더가 만들어집니다.\n\n(선택을 취소하면 Windows 기본 앱 데이터 폴더에 저장하며, 이후 [저장 위치] 버튼으로 언제든 옮길 수 있습니다.)",
                            )
                            .kind(MessageDialogKind::Info)
                            .title("데이터 저장 위치 선택")
                            .blocking_show();
                        match app
                            .dialog()
                            .file()
                            .blocking_pick_folder()
                            .and_then(|f| f.into_path().ok())
                        {
                            Some(picked) => {
                                let chosen = picked.join(config::DATA_FOLDER_NAME);
                                cfg.data_dir = Some(chosen.to_string_lossy().into_owned());
                                if let Err(e) = config::save(&app_config_dir, &cfg) {
                                    eprintln!("failed to persist first-run data_dir: {e}");
                                }
                                chosen
                            }
                            None => {
                                move_note = Some(format!(
                                    "저장 위치를 선택하지 않아 기본 위치를 사용합니다.\n{}\n\n[저장 위치] 버튼으로 언제든 옮길 수 있습니다.",
                                    default_base.display()
                                ));
                                default_base
                            }
                        }
                    }
                }
            };

            // Apply a relocation staged by choose_data_dir. Must happen
            // before ANY connection is opened (same principle as
            // apply_pending_import below). On failure, revert to the old
            // location entirely — keeping the user on their real data beats
            // starting empty at an uninitialized new location.
            if let Some(old) = cfg.pending_move_from.clone().filter(|p| !p.is_empty()) {
                let old_base = PathBuf::from(&old);
                if old_base != base_dir {
                    match db::apply_pending_move(&old_base, &base_dir) {
                        Ok(()) => {
                            move_note = Some(format!(
                                "저장 위치 변경을 적용했습니다.\n{} → {}",
                                old_base.display(),
                                base_dir.display()
                            ));
                        }
                        Err(e) => {
                            eprintln!(
                                "pending move {} -> {} failed: {e} — reverting to old location",
                                old_base.display(),
                                base_dir.display()
                            );
                            move_note = Some(format!(
                                "새 저장 위치로 데이터를 옮기지 못해({e}) 기존 위치를 계속 사용합니다.\n기존 위치: {}",
                                old_base.display()
                            ));
                            base_dir = old_base;
                            cfg.data_dir = Some(base_dir.to_string_lossy().into_owned());
                        }
                    }
                }
                cfg.pending_move_from = None;
                if let Err(e) = config::save(&app_config_dir, &cfg) {
                    eprintln!("failed to persist config after pending move: {e}");
                }
            }

            // The app must always launch, no matter what's wrong with
            // storage — a bad configured path (unplugged USB drive,
            // deleted folder), a corrupt DB file, anything. This never
            // crashes: `open_with_recovery` tries the primary file, then
            // the newest auto-backup, then a fresh empty DB at the same
            // location; if even that location itself is unusable (e.g. the
            // whole configured drive is gone), fall back to the default
            // location entirely.
            let attempt = |base: &PathBuf| {
                let db_path = base.join("data").join("wmhh.sqlite");
                let backups_dir = base.join("backups");
                // Must run before anything in this process opens db_path —
                // see the comment on db::apply_pending_import for why.
                let applied_import = db::apply_pending_import(&db_path, &backups_dir)
                    .unwrap_or_else(|e| {
                        eprintln!("failed to apply pending import at {}: {e}", db_path.display());
                        false
                    });
                db::open_with_recovery(&db_path, &backups_dir).map(|(conn, note)| {
                    let note = if applied_import {
                        Some(match note {
                            Some(n) => format!("가져온 데이터베이스를 적용했습니다.\n\n{n}"),
                            None => "가져온 데이터베이스를 적용했습니다.".to_string(),
                        })
                    } else {
                        note
                    };
                    (conn, db_path, backups_dir, note)
                })
            };

            let (conn, db_path, backups_dir, note) = match attempt(&base_dir) {
                Ok(result) => result,
                /* 점검 라운드 3: 더 새 버전의 앱이 만든 데이터 — 기본 위치로 갈아타지 않는다(그러면 옛 버전이 빈 데이터로 켜져
                   두 곳에 나뉘어 쌓인다). 손대지 않고 알리고 끈다(같은 '실행 불가' 창). */
                Err(e @ db::error::DbError::TooNew { .. }) => {
                    db::log_line(&base_dir, &format!("start REFUSED: {e} · {}", db::exe_desc()).replace('\n', " / "));
                    let _ = app
                        .dialog()
                        .message(format!("데이터베이스를 열 수 없어 앱을 시작할 수 없습니다.\n\n{e}"))
                        .kind(MessageDialogKind::Error)
                        .title("실행 불가")
                        .blocking_show();
                    std::process::exit(1);
                }
                Err(e) => {
                    let attempted = base_dir.display().to_string();
                    eprintln!(
                        "could not open or recover a database at {attempted}: {e} — falling back to the default location"
                    );
                    base_dir = default_dir();
                    match attempt(&base_dir) {
                        Ok((conn, db_path, backups_dir, note)) => {
                            let combined = format!(
                                "지정된 저장 위치를 사용할 수 없어 기본 위치로 시작합니다.\n\n지정 위치: {attempted}\n\n{}",
                                note.unwrap_or_else(|| "(기본 위치에서 정상적으로 열렸습니다.)".into())
                            );
                            (conn, db_path, backups_dir, Some(combined))
                        }
                        Err(e2) => {
                            let _ = app
                                .dialog()
                                .message(format!(
                                    "데이터베이스를 열 수 없어 앱을 시작할 수 없습니다.\n\n{e2}"
                                ))
                                .kind(MessageDialogKind::Error)
                                .title("실행 불가")
                                .blocking_show();
                            std::process::exit(1);
                        }
                    }
                }
            };

            let note = match (move_note, note) {
                (Some(m), Some(n)) => Some(format!("{m}\n\n{n}")),
                (m, n) => m.or(n),
            };
            if let Some(msg) = &note {
                let _ = app
                    .dialog()
                    .message(msg.clone())
                    .kind(MessageDialogKind::Warning)
                    .title("저장소 알림")
                    .blocking_show();
            }

            /* v3.3.6 진단 로그 — 기동 흔적을 남긴다. 실행 파일 경로가 핵심이다:
               옛 버전 exe 가 트레이에 살아 있다가 옛 메모리 상태를 통째로 저장하면
               데이터가 그 시점으로 되돌아가는데(전체 교체 저장), 지금까지는 그걸
               가릴 방법이 전혀 없었다. 복구·가져오기·이동이 일어났다면 그것도 남긴다. */
            {
                let n: i64 = conn
                    .query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0))
                    .unwrap_or(-1);
                db::log_line(
                    &base_dir,
                    &format!("start items={n} · {} · {}", db::exe_desc(), db_path.display()),
                );
                if let Some(msg) = &note {
                    db::log_line(&base_dir, &format!("start NOTE: {}", msg.replace('\n', " / ")));
                }
            }

            /* ⚠️ v3.3.9 — "검사를 못 했다"와 "검사 결과 손상이다"는 **전혀 다르다.**
               예전엔 둘 다 `false`(=저장·읽기 잠금)로 처리했다. 그래서 앱을 껐다
               2~3초 만에 다시 켜면(이전 프로세스가 아직 파일을 쥔 찰나) 검사가
               잠금 때문에 **오류**로 끝나고, 그 세션 내내 "저장이 잠겨 있습니다 /
               1. 트레이 종료 2. 재실행" 안내가 떴다. 파일은 멀쩡한데도.
               v3.3.1 이 `open()` 에 대해 배운 것("잠금은 손상이 아니라 대기 대상")을
               검사에도 똑같이 적용한다: 몇 번 다시 해 보고, 그래도 검사 자체를 못
               끝내면 **손상으로 단정하지 않는다**. 진짜 손상은 `Ok(Err(report))` 로
               분명히 드러나며, 그때만 잠근다. */
            let (integrity_ok, integrity_note) =
                db::integrity_verdict(&conn, 4, std::time::Duration::from_millis(300));
            if let Some(note) = &integrity_note {
                db::log_line(&base_dir, &format!("start {note} (ok={integrity_ok})"));
            }

            /* ---- v2.23: 전역 캡처 단축키 + 트레이 상주 + 자동 시작 ---- */
            let startup_settings = db::settings::load_settings(&conn).unwrap_or_default();
            let sget_bool = |k: &str, d: bool| {
                startup_settings.get(k).and_then(|v| v.as_bool()).unwrap_or(d)
            };

            // 캡처 단축키 등록 — v2.31부터 Ctrl+Alt+Space 고정(변경 UI 없음).
            // 어떤 실패도 기동을 막지 않는다(다른 앱이 조합을 선점했을 수
            // 있음) — 그 경우 단축키 없이 뜬다.
            if let Err(e) =
                commands::register_capture_shortcut(app.handle(), commands::CAPTURE_SHORTCUT)
            {
                eprintln!(
                    "capture shortcut '{}' 등록 실패: {e} — 단축키 없이 시작",
                    commands::CAPTURE_SHORTCUT
                );
            }

            // 트레이 — 창을 닫아도(X) 여기 남아서 단축키가 계속 산다.
            // 명시적 종료는 이 메뉴의 '종료'가 유일한 정상 경로.
            let open_i = MenuItem::with_id(app, "open", "열기", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "quit", "종료", true, None::<&str>)?;
            let tray_menu = Menu::with_items(app, &[&open_i, &quit_i])?;
            let mut tray = TrayIconBuilder::with_id("wmhh-tray")
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .tooltip("뭐하려 했더라")
                .on_menu_event(|app, ev| match ev.id().as_ref() {
                    "open" => open_main_window(app),
                    // v3.3.4: 저장 플러시를 기다렸다가 종료 (감시 타이머 있음 — 절대 안 멈춤)
                    "quit" => { commands::request_quit(app); }
                    _ => {}
                })
                .on_tray_icon_event(|tray, ev| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = ev
                    {
                        open_main_window(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            // 자동 시작이 켜져 있으면 매 시작마다 enable()을 재호출 —
            // 포터블 exe가 다른 폴더로 옮겨졌을 때 Run 키 경로를 자가 치유.
            if sget_bool("autostart", false) {
                use tauri_plugin_autostart::ManagerExt;
                if let Err(e) = app.autolaunch().enable() {
                    eprintln!("autostart 재등록 실패: {e}");
                }
            }

            // 자동 시작 실행이지만 '시작 시 최소화'가 꺼져 있으면 창 표시.
            // v3.7.0: 기본값을 '창 열기'(false)로 바꿨다 — 소유자 요청이 "컴퓨터를 켜면 앱이
            // 열리게"이고, 트레이에만 숨으면 켜졌는지조차 모른다. 숨기려면 설정에서 고른다.
            if autostart_launch && !sget_bool("autostartMinimized", false) {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                }
            }

            app.manage(AppDb {
                conn: Mutex::new(conn),
                db_path,
                backups_dir,
                base_dir,
                app_config_dir,
                integrity_ok: AtomicBool::new(integrity_ok),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::load_all,
            commands::save_all,
            commands::save_fields,
            commands::save_presets,
            commands::save_id_kinds,
            commands::save_settings,
            commands::save_phonebook,
            docs::doc_set_roots,
            docs::doc_read_text,
            docs::doc_write_text,
            docs::doc_list,
            docs::doc_read,
            docs::doc_abs,
            docs::doc_move,
            docs::doc_create,
            docs::doc_create_doc,
            docs::doc_import,
            docs::doc_trash,
            docs::doc_copy,
            docs::doc_search,
            docs::doc_search_warm,
            docs::key_shift_down,
            docs::doc_rename,
            docs::doc_rename_root,
            preview::doc_preview_open,
            preview::doc_preview_place,
            preview::doc_preview_show,
            preview::doc_preview_close,
            commands::phonebook_search,
            commands::phonebook_list,
            commands::backup_export,
            commands::backup_import,
            commands::get_data_dir,
            commands::choose_data_dir,
            commands::restart_app,
            commands::quit_now,
            commands::emergency_dump,
            commands::focus_main_window,
            commands::alarm_attention,
            commands::save_text_file,
            commands::save_binary_file,
            commands::import_backup_file,
            commands::cancel_pending_import,
            commands::pick_file_path,
            commands::pick_folder_path,
            commands::open_file_path,
            commands::reveal_file_path,
            commands::quick_search,
            commands::resize_capture,
            commands::set_capture_form_mode,
            commands::set_ui_scale,
            commands::set_autostart,
            commands::client_log,
            linkids::link_find_moved,
            linkids::link_moves_done,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
