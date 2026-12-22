use std::collections::HashMap;

use rusqlite::Connection;

use super::model::*;
use super::{backup, fields, id_kinds, items, phonebook, presets, recur_defs, settings};

/// SaveOutcome 에서 '스냅샷을 남겼는가'만 꺼내는 테스트 헬퍼 (v3.3.7 전 단언 유지용)
fn snapshotted(o: super::SaveOutcome) -> bool {
    matches!(o, super::SaveOutcome::Saved { snapshotted: true, .. })
}

fn test_conn() -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    super::schema::migrate(&mut conn).unwrap();
    conn
}

fn sample_items() -> Vec<Item> {
    let mut f1 = HashMap::new();
    f1.insert("received".to_string(), "2026-07-01T09:00:00.000Z".to_string());
    f1.insert("due".to_string(), "2026-07-05T18:00:00.000Z".to_string());
    f1.insert("custom1".to_string(), "커스텀 값".to_string());

    let mut al1 = AlarmMap::new();
    al1.insert("due".to_string(), AlarmState::Fired(true));

    let mut sub_al = AlarmMap::new();
    sub_al.insert("mid".to_string(), AlarmState::SnoozeUntil(1_800_000_000_000));

    let item1 = Item {
        id: 1001,
        memo: "민원 전화 — 재발급 문의".to_string(),
        owner: "박주무관".to_string(),
        f: f1,
        contacts: vec![Contact {
            who: "홍길동".into(),
            org: "행정과".into(),
            phone: "010-1111-2222".into(),
            email: "hong@example.go.kr".into(),
        }],
        ids: vec![Identifier {
            kind: "SR번호".into(),
            val: "SR-2026-001".into(),
        }],
        subs: vec![SubTask {
            id: 2001,
            title: "서류 확인".into(),
            owner: "김담당".into(),
            mid: "2026-07-03T10:00:00.000Z".into(),
            done: false,
            al: sub_al,
        }],
        files: vec![
            "C:\\업무\\재발급 안내.hwp".to_string(),
            "\\\\share\\민원\\양식.xlsx".to_string(),
        ],
        done: false,
        done_at: None,
        staged: true,
        al: al1,
        recur_id: Some(3001),
        recur: Some(serde_json::json!({"type":"dow","dow":[1,3],"time":"09:00"})),
    };

    let item2 = Item {
        id: 1002,
        memo: "완료된 업무".to_string(),
        owner: String::new(),
        f: HashMap::new(),
        contacts: vec![],
        ids: vec![],
        subs: vec![],
        files: vec![],
        done: true,
        done_at: Some(1_752_000_000_000),
        staged: false,
        al: AlarmMap::new(),
        recur_id: None,
        recur: None,
    };

    vec![item1, item2]
}

#[test]
fn items_round_trip() {
    let mut conn = test_conn();
    let original = sample_items();
    items::save_items(&mut conn, &original).unwrap();
    let loaded = items::load_items(&conn).unwrap();

    assert_eq!(loaded.len(), original.len());
    for (o, l) in original.iter().zip(loaded.iter()) {
        assert_eq!(o.id, l.id);
        assert_eq!(o.memo, l.memo);
        assert_eq!(o.f, l.f);
        assert_eq!(o.contacts.len(), l.contacts.len());
        // v3.5.0 이메일(선택)도 그대로 왕복해야 한다 — 부가 정보라 조용히 빠지기 쉽다
        for (oc, lc) in o.contacts.iter().zip(l.contacts.iter()) {
            assert_eq!(oc.email, lc.email);
        }
        assert_eq!(o.ids.len(), l.ids.len());
        assert_eq!(o.subs.len(), l.subs.len());
        assert_eq!(o.done, l.done);
        assert_eq!(o.done_at, l.done_at);
        assert_eq!(o.staged, l.staged);
    }

    // Subtask id and alarm state must survive the round trip unchanged
    // (never reassigned) — the legacy frontend keeps alarm-fired state
    // embedded on the subtask object itself.
    assert_eq!(loaded[0].subs[0].id, 2001);
    match loaded[0].subs[0].al.get("mid") {
        Some(AlarmState::SnoozeUntil(ms)) => assert_eq!(*ms, 1_800_000_000_000),
        other => panic!("expected snooze alarm state, got {other:?}"),
    }
    match loaded[0].al.get("due") {
        Some(AlarmState::Fired(true)) => {}
        other => panic!("expected fired due alarm, got {other:?}"),
    }

    // recur_id (soft link to a recur_def) survives; a hand-made item stays None.
    assert_eq!(loaded[0].recur_id, Some(3001));
    assert_eq!(loaded[1].recur_id, None);

    // v3.0.0 파일 링크: 경로 문자열과 순서가 그대로 왕복 (UNC 경로 포함).
    assert_eq!(loaded[0].files, original[0].files);
    assert!(loaded[1].files.is_empty());

    // v3.1.0 주기 업무: recur JSON이 손대지 않고 왕복, 없는 아이템은 None.
    assert_eq!(loaded[0].recur, original[0].recur);
    assert_eq!(loaded[1].recur, None);

    // v2.5.0 담당자: 아이템·세부의 owner가 그대로 왕복, 빈 값("" = 본인)도 보존.
    assert_eq!(loaded[0].owner, "박주무관");
    assert_eq!(loaded[0].subs[0].owner, "김담당");
    assert_eq!(loaded[1].owner, "");

    // 빠른 검색: 메모·세부 제목·식별번호 어느 쪽으로도 걸리고 LIKE 특수문자는 이스케이프
    let hits = items::quick_search(&conn, "재발급", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].0, 1001);
    let hits = items::quick_search(&conn, "서류 확인", 10).unwrap();
    assert_eq!(hits.len(), 1);
    let hits = items::quick_search(&conn, "SR-2026", 10).unwrap();
    assert_eq!(hits.len(), 1);
    let hits = items::quick_search(&conn, "%", 10).unwrap(); // 리터럴 % — 와일드카드로 새지 않음
    assert_eq!(hits.len(), 0);
    // EXISTS 최적화 검증: 관련인·파일명 서브쿼리로도 걸리고, 여러 필드에 동시에 걸려도
    // (예: "재발급"이 메모+파일명 양쪽 매치) 결과는 중복 없이 정확히 1건.
    assert_eq!(items::quick_search(&conn, "행정과", 10).unwrap().len(), 1);     // 관련소속(contacts)
    assert_eq!(items::quick_search(&conn, "홍길동", 10).unwrap().len(), 1);     // 관련인(contacts)
    // 연락처: 하이픈 그대로도, 숫자만(01011112222)으로도 걸린다 (v2.5.1)
    assert_eq!(items::quick_search(&conn, "010-1111-2222", 10).unwrap().len(), 1);
    assert_eq!(items::quick_search(&conn, "01011112222", 10).unwrap().len(), 1);
    assert_eq!(items::quick_search(&conn, "양식.xlsx", 10).unwrap().len(), 1);  // 파일명(item_files)
    let dup = items::quick_search(&conn, "재발급", 10).unwrap();               // 메모+파일 동시 매치
    assert_eq!(dup.len(), 1);
    assert_eq!(dup[0].0, 1001);
}

#[test]
fn recur_defs_round_trip() {
    let mut conn = test_conn();
    let defs = vec![
        RecurDef {
            id: 3001,
            memo: "주간 정례보고".into(),
            freq: "weekly".into(),
            dow: vec![1, 3, 5],
            time: RecurTime { hh: 9, mm: 30 },
            next: "2026-07-13T09:30:00.000Z".into(),
            paused: false,
        },
        RecurDef {
            id: 3002,
            memo: "매일 야근 체크".into(),
            freq: "daily".into(),
            dow: vec![],
            time: RecurTime { hh: 18, mm: 0 },
            next: "2026-07-11T18:00:00.000Z".into(),
            paused: true,
        },
    ];
    recur_defs::save_recur_defs(&mut conn, &defs).unwrap();
    let loaded = recur_defs::load_recur_defs(&conn).unwrap();
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0].id, 3001);
    assert_eq!(loaded[0].freq, "weekly");
    assert_eq!(loaded[0].dow, vec![1, 3, 5]);
    assert_eq!(loaded[0].time.hh, 9);
    assert_eq!(loaded[0].time.mm, 30);
    assert_eq!(loaded[0].next, "2026-07-13T09:30:00.000Z");
    assert!(!loaded[0].paused);
    // daily def: empty dow, paused flag preserved
    assert_eq!(loaded[1].dow, Vec::<i64>::new());
    assert!(loaded[1].paused);
}

#[test]
fn save_all_replaces_rather_than_appends() {
    let mut conn = test_conn();
    items::save_items(&mut conn, &sample_items()).unwrap();
    assert_eq!(items::load_items(&conn).unwrap().len(), 2);

    // Saving a smaller set must fully replace, not merge with what's there.
    let smaller = vec![sample_items().remove(0)];
    items::save_items(&mut conn, &smaller).unwrap();
    let loaded = items::load_items(&conn).unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].id, 1001);
}

#[test]
fn fields_presets_id_kinds_settings_round_trip() {
    let mut conn = test_conn();

    let flds = vec![
        FieldDef {
            key: "received".into(),
            label: "접수시각".into(),
            type_: "datetime".into(),
            on: true,
            builtin: true,
        },
        FieldDef {
            key: "due".into(),
            label: "마감시각".into(),
            type_: "datetime".into(),
            on: true,
            builtin: true,
        },
    ];
    fields::save_fields(&mut conn, &flds).unwrap();
    assert_eq!(fields::load_fields(&conn).unwrap().len(), 2);

    let presets = vec![Preset {
        id: "p1".into(),
        label: "민원 접수".into(),
        sum: "민원 접수 처리".into(),
        subs: vec!["서류 확인".into(), "회신".into()],
    }];
    presets::save_presets(&mut conn, &presets).unwrap();
    let loaded_presets = presets::load_presets(&conn).unwrap();
    assert_eq!(loaded_presets.len(), 1);
    assert_eq!(
        loaded_presets[0].subs,
        vec!["서류 확인".to_string(), "회신".to_string()]
    );

    let kinds = vec!["입찰공고번호".to_string(), "SR번호".to_string()];
    id_kinds::save_id_kinds(&mut conn, &kinds).unwrap();
    assert_eq!(id_kinds::load_id_kinds(&conn).unwrap(), kinds);

    let mut settings = Settings::new();
    settings.insert("alarmOn".to_string(), serde_json::Value::Bool(true));
    settings::save_settings(&mut conn, &settings).unwrap();
    let loaded_settings = settings::load_settings(&conn).unwrap();
    assert_eq!(
        loaded_settings.get("alarmOn"),
        Some(&serde_json::Value::Bool(true))
    );
}

#[test]
fn backup_export_import_round_trip() {
    let mut conn = test_conn();
    items::save_items(&mut conn, &sample_items()).unwrap();

    let mut settings = Settings::new();
    settings.insert("alarmOn".to_string(), serde_json::Value::Bool(false));
    settings::save_settings(&mut conn, &settings).unwrap();

    let defs = vec![RecurDef {
        id: 3001,
        memo: "정례보고".into(),
        freq: "weekly".into(),
        dow: vec![1],
        time: RecurTime { hh: 9, mm: 0 },
        next: "2026-07-13T09:00:00.000Z".into(),
        paused: false,
    }];
    recur_defs::save_recur_defs(&mut conn, &defs).unwrap();

    let book = vec![PhonebookEntry {
        id: 4001,
        who: "홍길동".into(),
        org: "행정과".into(),
        phone: "010-1111-2222".into(),
        email: "hong@example.go.kr".into(),
    }];
    phonebook::save_phonebook(&mut conn, &book).unwrap();

    let payload = backup::export_payload(&conn).unwrap();
    assert_eq!(payload.v, backup::BACKUP_VERSION);
    assert_eq!(payload.items.len(), 2);
    assert_eq!(payload.recur_defs.len(), 1);
    assert_eq!(payload.phonebook.len(), 1);

    // Simulate importing into a fresh database, as would happen migrating
    // from the legacy HTML app's JSON backup.
    let mut fresh = test_conn();
    backup::import_payload(&mut fresh, payload).unwrap();
    let restored = items::load_items(&fresh).unwrap();
    assert_eq!(restored.len(), 2);
    // v2.5.0 담당자: JSON 백업 내보내기→복원에서도 owner가 보존된다.
    assert_eq!(restored[0].owner, "박주무관");
    assert_eq!(restored[0].subs[0].owner, "김담당");
    assert_eq!(restored[1].owner, "");
    let restored_settings = settings::load_settings(&fresh).unwrap();
    assert_eq!(
        restored_settings.get("alarmOn"),
        Some(&serde_json::Value::Bool(false))
    );
    // Recurrence definitions ride along in the JSON backup for free.
    let restored_defs = recur_defs::load_recur_defs(&fresh).unwrap();
    assert_eq!(restored_defs.len(), 1);
    assert_eq!(restored_defs[0].id, 3001);
    assert_eq!(restored_defs[0].next, "2026-07-13T09:00:00.000Z");
    // v2.7.0 전화번호부도 백업에 실려 왕복한다.
    let restored_book = phonebook::load_phonebook(&fresh).unwrap();
    assert_eq!(restored_book.len(), 1);
    assert_eq!(restored_book[0].who, "홍길동");
}

#[test]
fn phonebook_round_trip_replace_and_search() {
    let mut conn = test_conn();
    let book = vec![
        PhonebookEntry { id: 1, who: "김철수".into(), org: "○○세무서".into(), phone: "010-1234-5678".into(), email: "kim@tax.go.kr".into() },
        PhonebookEntry { id: 2, who: "이영희".into(), org: "행정과".into(), phone: "02-123-4567".into(), email: String::new() },
    ];
    phonebook::save_phonebook(&mut conn, &book).unwrap();
    let loaded = phonebook::load_phonebook(&conn).unwrap();
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0].who, "김철수");
    assert_eq!(loaded[0].phone, "010-1234-5678");
    assert_eq!(loaded[0].email, "kim@tax.go.kr");   // v3.5.0 이메일 왕복
    assert_eq!(loaded[1].email, "");                // 빈 이메일도 그대로(선택 항목)

    // 저장은 replace-not-merge — 한 건짜리로 다시 저장하면 한 건만 남는다.
    phonebook::save_phonebook(&mut conn, &book[..1].to_vec()).unwrap();
    assert_eq!(phonebook::load_phonebook(&conn).unwrap().len(), 1);

    // 검색: 이름·소속·전화, 하이픈 없는 번호로도 걸린다 (미니 창 @ 자동완성 경로).
    phonebook::save_phonebook(&mut conn, &book).unwrap();
    let by_name = phonebook::search_phonebook(&conn, "철수", 8).unwrap();
    assert_eq!(by_name.len(), 1);
    assert_eq!(by_name[0].id, 1);
    let by_org = phonebook::search_phonebook(&conn, "행정", 8).unwrap();
    assert_eq!(by_org.len(), 1);
    let by_digits = phonebook::search_phonebook(&conn, "01012345678", 8).unwrap();
    assert_eq!(by_digits.len(), 1);
    assert_eq!(by_digits[0].who, "김철수");
    // LIKE 와일드카드는 이스케이프 — '%' 검색이 전체를 반환하지 않는다.
    assert!(phonebook::search_phonebook(&conn, "%", 8).unwrap().is_empty());
}

#[test]
fn fresh_db_is_seeded_with_defaults() {
    // A brand-new DB must already contain the same defaults the frontend
    // has always fallen back to (DEFAULT_ID_KINDS / CORE_FIELDS in app.js).
    // Without this seed, a fresh install's first `load_all()` would return
    // an empty id_kinds list, and — unlike the old IndexedDB-backed
    // STORE, where "key never written" and "explicitly saved empty" were
    // distinguishable — the frontend can't tell those apart from a SQL
    // SELECT, so it would wrongly treat "empty" as "user cleared it".
    let conn = test_conn();
    let kinds = id_kinds::load_id_kinds(&conn).unwrap();
    assert_eq!(
        kinds,
        vec!["입찰공고번호", "계약체결번호", "공사관리번호", "SR번호", "국민신문고번호"]
    );

    let flds = fields::load_fields(&conn).unwrap();
    let keys: Vec<&str> = flds.iter().map(|f| f.key.as_str()).collect();
    assert_eq!(keys, vec!["received", "due"]);
    assert!(flds.iter().all(|f| f.on && f.builtin));
}

#[test]
fn open_sets_busy_timeout_and_survives_a_second_connection() {
    // v3.3.1: 잠금은 손상이 아니다 — 다른 연결이 DB 를 쥐고 있어도 열 수 있어야 하고,
    // busy_timeout 이 걸려 있어야 종료 직후 재실행에서 즉시 실패하지 않는다.
    let dir = std::env::temp_dir().join(format!("wmhh_test_busy_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = dir.join("data").join("wmhh.sqlite");
    let first = super::open(&db).unwrap();
    let timeout: i64 = first
        .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
        .unwrap();
    assert!(timeout >= 5000, "busy_timeout 이 설정되지 않았다: {timeout}");
    // 첫 연결을 연 채로 두 번째 연결도 정상적으로 열려야 한다(복구 경로로 새지 않게)
    let second = super::open(&db).unwrap();
    let (c, note) = super::open_with_recovery(&db, &dir.join("backups")).unwrap();
    assert!(note.is_none(), "정상 DB 인데 복구 안내가 떴다: {note:?}");
    drop(c);
    drop(second);
    drop(first);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn integrity_check_reports_ok_on_fresh_db() {
    let conn = test_conn();
    assert_eq!(super::integrity_check(&conn).unwrap(), Ok(()));
}

#[test]
fn apply_pending_import_replaces_db_and_backs_up_the_old_one() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_pending_import_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);

    // Existing live DB with 2 items.
    {
        let mut conn = super::open(&db_path).unwrap();
        items::save_items(&mut conn, &sample_items()).unwrap();
    }

    // Stage a different, single-item DB as a pending import (mirrors what
    // commands::import_backup_file does: copy the picked file to
    // pending_import_path, never touching db_path directly).
    {
        let staging_dir = dir.join("staging");
        let staged_path = staging_dir.join("picked.sqlite");
        let mut staged = super::open(&staged_path).unwrap();
        items::save_items(&mut staged, &[sample_items().remove(1)]).unwrap();
        drop(staged);
        std::fs::copy(&staged_path, super::pending_import_path(&db_path)).unwrap();
    }

    assert!(super::pending_import_path(&db_path).exists());

    let applied = super::apply_pending_import(&db_path, &backups_dir).unwrap();
    assert!(applied);
    assert!(!super::pending_import_path(&db_path).exists(), "staging file must be consumed");

    // db_path now holds the imported (single-item) data...
    let conn = super::open(&db_path).unwrap();
    let loaded = items::load_items(&conn).unwrap();
    assert_eq!(loaded.len(), 1);

    // ...and the pre-import state was preserved as a backup, not lost.
    let preimport_backups: Vec<_> = std::fs::read_dir(&backups_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("wmhh_preimport_"))
        .collect();
    assert_eq!(preimport_backups.len(), 1);

    // Calling again with nothing staged must be a harmless no-op.
    let applied_again = super::apply_pending_import(&db_path, &backups_dir).unwrap();
    assert!(!applied_again);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn open_with_recovery_happy_path_has_no_note() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_recovery_ok_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);

    let (_conn, note) = super::open_with_recovery(&db_path, &backups_dir).unwrap();
    assert!(note.is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn open_with_recovery_restores_from_newest_backup_when_primary_is_corrupt() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_recovery_backup_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);

    // Seed a real, valid backup with known data.
    {
        let mut good = super::open(&db_path).unwrap();
        items::save_items(&mut good, &sample_items()).unwrap();
        let stamp = super::now_stamp(&good).unwrap();
        drop(good);
        super::rotate_backup(&db_path, &backups_dir, &stamp, 20).unwrap();
    }

    // Corrupt the primary file (valid header, garbage body — the same
    // "opens but isn't usable" shape as a real-world corruption).
    std::fs::write(&db_path, b"not actually a sqlite file, just garbage bytes").unwrap();

    let (conn, note) = super::open_with_recovery(&db_path, &backups_dir).unwrap();
    assert!(note.is_some(), "recovery should report what happened");
    let restored = items::load_items(&conn).unwrap();
    assert_eq!(restored.len(), 2, "should recover the backed-up data, not start empty");

    let _ = std::fs::remove_dir_all(&dir);
}

// v2.5.11 회귀: 백업 폴더에 wmhh_ / wmhh_prerestore_ 접두사가 섞여 있을 때, 복구는
// '파일명 문자순'이 아니라 '타임스탬프순'으로 가장 최신 백업을 골라야 한다. 예전엔 'p' > '2'
// 라 오래된 prerestore 스냅샷을 최신으로 오인해 복원했다(데이터 유실).
#[test]
fn recovery_picks_newest_by_timestamp_across_mixed_prefixes() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_mixed_prefix_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&backups_dir).unwrap();

    // 오래된(1월) prerestore 스냅샷 — 1건. 문자순 정렬이면 'p'가 커서 이게 '최신'으로 뽑힌다.
    {
        let one = sample_items()[..1].to_vec();
        let mut old = super::open(&db_path).unwrap();
        items::save_items(&mut old, &one).unwrap();
        drop(old);
        std::fs::copy(&db_path, backups_dir.join("wmhh_prerestore_20260101_120000.sqlite")).unwrap();
    }
    // 최신(7월) 정규 백업 — 2건. 타임스탬프상 가장 최근이므로 복구는 반드시 이걸 골라야 한다.
    {
        let two = sample_items();
        let mut newer = super::open(&db_path).unwrap();
        items::save_items(&mut newer, &two).unwrap();
        drop(newer);
        std::fs::copy(&db_path, backups_dir.join("wmhh_20260718_120000.sqlite")).unwrap();
    }
    // 원본 손상 → 복구 발동.
    std::fs::write(&db_path, b"not actually a sqlite file, just garbage bytes").unwrap();

    let (conn, note) = super::open_with_recovery(&db_path, &backups_dir).unwrap();
    assert!(note.is_some(), "recovery should report what happened");
    let restored = items::load_items(&conn).unwrap();
    assert_eq!(
        restored.len(),
        2,
        "타임스탬프상 최신 정규 백업(2건)으로 복원해야 함 — 접두사 문자순으로 오래된 prerestore(1건)를 고르면 안 됨"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn open_with_recovery_quarantines_and_starts_fresh_when_no_backup_exists() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_recovery_fresh_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups"); // deliberately never created — no backups
    let _ = std::fs::remove_dir_all(&dir);

    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    std::fs::write(&db_path, b"garbage, not a database, and no backup to fall back to").unwrap();

    let (conn, note) = super::open_with_recovery(&db_path, &backups_dir).unwrap();
    assert!(note.is_some());
    let items = items::load_items(&conn).unwrap();
    assert_eq!(items.len(), 0, "should start fresh, not crash");

    // The broken original must be preserved, not deleted.
    let quarantined: Vec<_> = std::fs::read_dir(db_path.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("wmhh.broken-"))
        .collect();
    assert_eq!(quarantined.len(), 1, "the broken file should be renamed aside, not lost");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn open_persists_across_simulated_restart() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_open_{}", std::process::id()));
    let db_path = dir.join("test.sqlite");
    let _ = std::fs::remove_dir_all(&dir);

    {
        let mut conn = super::open(&db_path).unwrap();
        items::save_items(&mut conn, &sample_items()).unwrap();
    } // conn dropped — simulates closing the app

    {
        // Reopen: re-runs migrate() against an already-migrated file, which
        // must be a no-op, and the data from before "restart" must still
        // be there.
        let conn = super::open(&db_path).unwrap();
        let loaded = items::load_items(&conn).unwrap();
        assert_eq!(loaded.len(), 2);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn throttled_rotation_skips_when_recent_backup_exists() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_throttle_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);
    let _conn = super::open(&db_path).unwrap();

    let interval = std::time::Duration::from_secs(60);
    // First rotation: no backups exist yet, must write.
    assert!(super::rotate_backup_throttled(&db_path, &backups_dir, "0001", 20, interval).unwrap());
    // Immediately after: newest backup is seconds old, must skip.
    assert!(!super::rotate_backup_throttled(&db_path, &backups_dir, "0002", 20, interval).unwrap());
    let count = std::fs::read_dir(&backups_dir).unwrap().count();
    assert_eq!(count, 1, "second rotation within the interval must not add a file");
    // Zero interval: must write again.
    assert!(super::rotate_backup_throttled(&db_path, &backups_dir, "0003", 20, std::time::Duration::ZERO).unwrap());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pruning_protects_first_backup_of_each_day() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_daily_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);
    let _conn = super::open(&db_path).unwrap();
    std::fs::create_dir_all(&backups_dir).unwrap();

    // Simulate an old day's backups plus a burst of 5 today, keep=3.
    // Without daily protection, the old day would be pruned away entirely.
    for stamp in ["20260701_090000", "20260701_180000",
                  "20260710_100000", "20260710_100100", "20260710_100200",
                  "20260710_100300", "20260710_100400"] {
        std::fs::copy(&db_path, backups_dir.join(format!("wmhh_{stamp}.sqlite"))).unwrap();
    }
    super::rotate_backup(&db_path, &backups_dir, "20260710_100500", 3).unwrap();

    let names: Vec<String> = std::fs::read_dir(&backups_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names.contains(&"wmhh_20260701_090000.sqlite".to_string()),
        "the first backup of the older day must survive pruning; got {names:?}"
    );
    assert!(
        names.contains(&"wmhh_20260710_100000.sqlite".to_string()),
        "the first backup of today must survive pruning; got {names:?}"
    );
    assert!(
        names.contains(&"wmhh_20260710_100500.sqlite".to_string()),
        "the newest backup must survive; got {names:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn apply_pending_move_carries_db_backups_and_staged_import() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_move_{}", std::process::id()));
    let old_base = dir.join("old");
    let new_base = dir.join("new");
    let _ = std::fs::remove_dir_all(&dir);

    let old_db = old_base.join("data").join("wmhh.sqlite");
    {
        let mut conn = super::open(&old_db).unwrap();
        items::save_items(&mut conn, &sample_items()).unwrap();
        let stamp = super::now_stamp(&conn).unwrap();
        drop(conn);
        super::rotate_backup(&old_db, &old_base.join("backups"), &stamp, 20).unwrap();
    }
    // A staged import waiting at the old location must travel too.
    std::fs::write(super::pending_import_path(&old_db), b"staged").unwrap();
    std::fs::write(crate::linkids::file_of(&old_base), b"{}").unwrap();

    super::apply_pending_move(&old_base, &new_base).unwrap();

    let new_db = new_base.join("data").join("wmhh.sqlite");
    let conn = super::open(&new_db).unwrap();
    assert_eq!(items::load_items(&conn).unwrap().len(), 2, "data must arrive at the new location");
    assert_eq!(
        std::fs::read_dir(new_base.join("backups")).unwrap().count(),
        1,
        "backups must be carried over"
    );
    assert!(super::pending_import_path(&new_db).exists(), "staged import must be carried over");
    assert!(crate::linkids::file_of(&new_base).exists(), "링크 번호 기억도 함께 간다");
    assert!(old_db.exists(), "the old copy stays behind as a safety net (never deleted)");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn backup_rotation_keeps_only_newest_n() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_rot_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);

    let _conn = super::open(&db_path).unwrap();
    for i in 0..5 {
        let stamp = format!("{i:04}");
        super::rotate_backup(&db_path, &backups_dir, &stamp, 3).unwrap();
    }

    let entries: Vec<_> = std::fs::read_dir(&backups_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(entries.len(), 3);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn now_stamp_and_fs_stamp_share_format_and_timezone() {
    let conn = test_conn();
    let a = super::now_stamp(&conn).unwrap();
    let b = super::fs_stamp();
    // 포맷: YYYYMMDD_HHMMSS — 사전순==시간순의 전제
    for s in [&a, &b] {
        assert_eq!(s.len(), 15, "stamp {s}");
        assert!(s.chars().enumerate().all(|(i, c)| if i == 8 { c == '_' } else { c.is_ascii_digit() }), "stamp {s}");
    }
    // 같은 시각대(localtime)여야 함 — 한쪽만 UTC면 KST에서 9시간 어긋난다.
    // 분 접두어(YYYYMMDD_HHMM)까지 비교; 분 경계 직전 호출이면 1회 재시도.
    let same_minute = |x: &str, y: &str| x[..13] == y[..13];
    if !same_minute(&a, &b) {
        let a2 = super::now_stamp(&conn).unwrap();
        let b2 = super::fs_stamp();
        assert!(same_minute(&a2, &b2), "now_stamp {a2} vs fs_stamp {b2} — 시각대 불일치");
    }
}

// A/B (v2.5.20): save_items_guarded 는 항목 수가 급격히 줄 때(대량 삭제·통째 절단)
// 덮어쓰기 '전에' 강제 스냅샷을 남겨야 한다 — 사소한 축소(10→9)는 스냅샷하지 않는다.
#[test]
fn save_items_guarded_snapshots_only_on_drastic_shrink() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_guarded_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);

    let mut conn = super::open(&db_path).unwrap();
    /* v3.6.0: **미완료** 업무로 재야 한다. 완료 업무는 저장이 건드리지 않으므로(보존된다)
       목록에서 빠져도 손실이 아니고, 따라서 축소 감지의 대상도 아니다 — sample_items()[1]
       (done=true)로 재면 "9→2"가 아예 축소가 아니게 된다. [0] 은 done=false. */
    let ten: Vec<Item> = (0..10)
        .map(|i| {
            let mut it = sample_items()[0].clone();
            it.id = 5000 + i;
            // 세부할일 id 도 함께 재번호 — subtasks.id 는 전역 UNIQUE 라 복제하면 충돌한다
            for (j, s) in it.subs.iter_mut().enumerate() {
                s.id = 50_000 + i * 10 + j as i64;
            }
            it
        })
        .collect();
    assert!(!snapshotted(super::save_items_guarded(&mut conn, &db_path, &backups_dir, &ten, &[], 20, None).unwrap()));

    // 사소한 축소 10→9: 스냅샷 없음.
    let nine = ten[..9].to_vec();
    assert!(
        !snapshotted(super::save_items_guarded(&mut conn, &db_path, &backups_dir, &nine, &[], 20, None).unwrap()),
        "작은 축소(10→9)는 스냅샷하지 않아야 함"
    );

    // 급격한 축소 9→2: 덮어쓰기 전 스냅샷.
    let two = nine[..2].to_vec();
    assert!(
        snapshotted(super::save_items_guarded(&mut conn, &db_path, &backups_dir, &two, &[], 20, None).unwrap()),
        "대량 축소(9→2)는 덮어쓰기 전에 스냅샷해야 함"
    );

    let presave: Vec<_> = std::fs::read_dir(&backups_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("presave_"))
        .collect();
    assert_eq!(presave.len(), 1, "presave 스냅샷이 정확히 하나 있어야 함");
    // 스냅샷은 '축소 이전' 상태(9건)를 담아야 한다 — 새 2건이 아니라.
    let snap = Connection::open(presave[0].path()).unwrap();
    assert_eq!(
        items::load_items(&snap).unwrap().len(),
        9,
        "스냅샷은 축소 직전(9건) 상태를 담아야 함"
    );
    // 실제 DB에는 축소 결과(2건)가 반영돼 있어야 한다.
    assert_eq!(items::load_items(&conn).unwrap().len(), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

// D (v2.5.20): 최신 백업이 손상됐으면 복구는 그걸 건너뛰고 더 오래된 '정상' 백업을
// 골라야 한다 — 예전엔 최신 하나만 보고 그게 손상이면 백업이 있어도 새로 시작(유실)했다.
#[test]
fn recovery_skips_corrupt_newest_backup_and_uses_older_good_one() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_skipcorrupt_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&backups_dir).unwrap();

    // 오래된(1월) 정상 백업 — 2건.
    {
        let mut good = super::open(&db_path).unwrap();
        items::save_items(&mut good, &sample_items()).unwrap();
        drop(good);
        std::fs::copy(&db_path, backups_dir.join("wmhh_20260101_120000.sqlite")).unwrap();
    }
    // 최신(7월) 손상 백업 — 타임스탬프상 먼저 선택되지만 무결성 검사에서 걸러져야 한다.
    std::fs::write(
        backups_dir.join("wmhh_20260718_120000.sqlite"),
        b"garbage, not a sqlite database",
    )
    .unwrap();

    // 원본 손상 → 복구 발동.
    std::fs::write(&db_path, b"garbage primary").unwrap();

    let (conn, note) = super::open_with_recovery(&db_path, &backups_dir).unwrap();
    assert!(note.is_some(), "recovery should report what happened");
    assert_eq!(
        items::load_items(&conn).unwrap().len(),
        2,
        "최신 백업이 손상됐으면 건너뛰고 더 오래된 정상 백업(2건)으로 복구해야 함"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/* ===== v3.3.4 데이터 무결성 강화 ===== */

fn sqlite_err(code: i32) -> super::error::DbError {
    super::error::DbError::Sqlite(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(code),
        None,
    ))
}

// 일시적 실패(잠금·백신 I/O)는 다시 시도해야 한다. busy_timeout 은 SQLite 가
// '잠금 대기'로 본 경우만 기다려 주므로, 그 밖의 일시적 오류는 여기서 흡수한다.
#[test]
fn write_retry_recovers_from_transient_errors() {
    for code in [5 /* SQLITE_BUSY */, 6 /* SQLITE_LOCKED */, 10 /* SQLITE_IOERR */] {
        let mut tries = 0;
        let out: i32 = super::with_write_retry(|| {
            tries += 1;
            if tries < 3 {
                Err(sqlite_err(code))
            } else {
                Ok(42)
            }
        })
        .unwrap_or_else(|e| panic!("code {code} 는 재시도로 성공해야 함: {e}"));
        assert_eq!(out, 42);
        assert_eq!(tries, 3, "code {code}: 성공할 때까지 다시 시도해야 함");
    }
}

// 반대로 재시도해도 결과가 같은 오류(제약 위반 등)는 즉시 올려 보낸다 —
// 헛되이 붙잡고 있으면 사용자에게 알리는 것만 늦어진다.
#[test]
fn write_retry_gives_up_immediately_on_permanent_errors() {
    let mut tries = 0;
    let r: super::error::DbResult<()> = super::with_write_retry(|| {
        tries += 1;
        Err(sqlite_err(19)) // SQLITE_CONSTRAINT
    });
    assert!(r.is_err());
    assert_eq!(tries, 1, "영구 오류는 재시도하지 않아야 함");
}

// 끝내 안 되는 일시적 오류는 정해진 횟수까지만 시도하고 실패로 올린다
// (무한히 붙잡으면 저장 커맨드가 영영 돌아오지 않는다).
#[test]
fn write_retry_stops_after_a_bounded_number_of_attempts() {
    let mut tries = 0;
    let r: super::error::DbResult<()> = super::with_write_retry(|| {
        tries += 1;
        Err(sqlite_err(5))
    });
    assert!(r.is_err());
    assert_eq!(tries, (super::WRITE_RETRIES + 1) as i32, "최초 1회 + 재시도 N회");
}

// 항목 수를 세지 못하면(잠금·I/O 오류 — DB 가 불안정해 스냅샷이 가장 필요한 때)
// 보호를 끄는 게 아니라 **스냅샷을 남기는 쪽**으로 기울어야 한다.
#[test]
fn save_items_guarded_snapshots_when_the_count_cannot_be_read() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_guard_blind_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);

    let mut conn = super::open(&db_path).unwrap();
    let two = sample_items();
    super::save_items_guarded(&mut conn, &db_path, &backups_dir, &two, &[], 20, None).unwrap();

    // items 를 못 읽는 상태를 만든다(count 쿼리 실패) — 테이블을 임시로 치운다.
    conn.execute_batch("ALTER TABLE items RENAME TO items_hidden").unwrap();
    let snapshotted = super::save_items_guarded(&mut conn, &db_path, &backups_dir, &two, &[], 20, None);
    // 저장 자체는 실패하지만(테이블 없음), 그 전에 스냅샷은 남아 있어야 한다.
    assert!(snapshotted.is_err(), "테이블이 없으면 저장은 실패한다");
    let presave = std::fs::read_dir(&backups_dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().contains("presave_"))
                .count()
        })
        .unwrap_or(0);
    assert_eq!(presave, 1, "항목 수를 못 세면 보수적으로 스냅샷을 남겨야 함");

    let _ = std::fs::remove_dir_all(&dir);
}

// v3.3.6: 자동 복구는 되돌릴 수 없다 — 백업으로 덮기 **전에** 원본을 반드시
// 옆에 남겨야 한다. 원본이 사실 멀쩡했는데(일시적 잠금 등) 옛 백업으로 복구되면
// 그 순간 최신 데이터가 사라지는데, 사본 하나면 그 위험이 통째로 없어진다.
#[test]
fn recovery_keeps_a_copy_of_the_original_before_overwriting_it() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_keeporig_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);

    // 정상 백업 하나를 만들어 둔다.
    {
        let mut conn = super::open(&db_path).unwrap();
        items::save_items(&mut conn, &sample_items()).unwrap();
        super::rotate_backup(&db_path, &backups_dir, "20260101_000000", 20).unwrap();
    }
    // 원본을 못 여는 상태로 만든다(손상).
    std::fs::write(&db_path, b"this is definitely not a sqlite database").unwrap();
    let broken = std::fs::read(&db_path).unwrap();

    let (_conn, note) = super::open_with_recovery(&db_path, &backups_dir).unwrap();
    assert!(note.is_some(), "복구했으면 사용자에게 알려야 한다");
    assert!(
        note.as_ref().unwrap().contains("옆에 보관"),
        "안내에 원본 보관 사실이 있어야 한다: {:?}",
        note
    );

    // 복구 전 원본이 그대로 남아 있어야 한다.
    let kept: Vec<_> = std::fs::read_dir(db_path.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("before-recovery"))
        .collect();
    assert_eq!(kept.len(), 1, "복구 전 원본 사본이 정확히 하나 있어야 함");
    assert_eq!(
        std::fs::read(kept[0].path()).unwrap(),
        broken,
        "사본은 손대기 전의 원본과 바이트가 같아야 한다"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// 로그는 거들 뿐 — 남되, 업무 내용은 담지 않는다.
#[test]
fn log_line_appends_and_never_panics() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_log_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    super::log_line(&dir, "start items=18");
    super::log_line(&dir, "save items 18 -> 8");
    let text = std::fs::read_to_string(dir.join("wmhh.log")).unwrap();
    assert_eq!(text.lines().count(), 2);
    assert!(text.contains("items 18 -> 8"));
    assert!(text.contains("pid="), "언제·어느 프로세스인지가 핵심이다");
    let _ = std::fs::remove_dir_all(&dir);
}

/* ===== v3.3.7 번호표(낡은 화면의 덮어쓰기 차단) ===== */

// 실제로 일어난 사고의 재현: 7월 21일 상태를 들고 있던 화면이 오늘 저장을 하면
// 그 뒤에 쌓인 업무가 통째로 사라졌다. 이제는 그 저장이 **거절**돼야 한다.
#[test]
fn a_stale_screen_cannot_overwrite_newer_data() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_stale_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);
    let mut conn = super::open(&db_path).unwrap();

    // 화면 A 가 데이터를 읽어간다(이때 번호표를 받는다).
    let a_version = super::meta::read_version(&conn).unwrap();
    let old: Vec<Item> = sample_items();               // A 가 들고 있는 낡은 내용(2건)

    // 그 사이 화면 B 가 업무를 늘려 저장했다 → 번호가 올라간다.
    let mut newer = sample_items();
    for i in 0..6 {
        // v3.6.0: 미완료([0])로 늘린다 — 완료 업무는 저장이 보존하므로 아래 '2건으로 줄었다'
        // 단언이 성립하려면 늘린 쪽이 갈아치워지는 범위(미완료) 안에 있어야 한다.
        let mut it = sample_items()[0].clone();
        it.id = 9000 + i;
        for (j, s) in it.subs.iter_mut().enumerate() {
            s.id = 90_000 + i * 10 + j as i64; // subtasks.id 전역 UNIQUE
        }
        newer.push(it);
    }
    let saved = super::save_items_guarded(&mut conn, &db_path, &backups_dir, &newer, &[], 20, Some(a_version)).unwrap();
    let b_version = match saved {
        super::SaveOutcome::Saved { version, .. } => version,
        other => panic!("B 의 저장은 통과해야 한다: {other:?}"),
    };
    assert!(b_version > a_version, "저장하면 번호가 올라가야 한다");
    assert_eq!(items::load_items(&conn).unwrap().len(), 8);

    // 이제 화면 A 가 낡은 번호표로 저장하려 한다 → 거절.
    let outcome =
        super::save_items_guarded(&mut conn, &db_path, &backups_dir, &old, &[], 20, Some(a_version)).unwrap();
    assert_eq!(
        outcome,
        super::SaveOutcome::Stale { expected: a_version, current: b_version },
        "낡은 화면의 저장은 거절돼야 한다"
    );
    // 그리고 **데이터는 손대지 않았어야 한다** — 이게 이 장치의 존재 이유다.
    assert_eq!(
        items::load_items(&conn).unwrap().len(),
        8,
        "거절된 저장은 데이터를 1건도 바꾸면 안 된다"
    );
    assert_eq!(super::meta::read_version(&conn).unwrap(), b_version, "거절은 번호도 올리지 않는다");

    // 최신을 다시 읽은 화면(=올바른 번호표)은 정상 저장된다.
    let ok = super::save_items_guarded(&mut conn, &db_path, &backups_dir, &old, &[], 20, Some(b_version)).unwrap();
    assert!(matches!(ok, super::SaveOutcome::Saved { .. }), "번호가 맞으면 저장된다");
    assert_eq!(items::load_items(&conn).unwrap().len(), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

// 번호표를 보내지 않으면(구버전 프런트) 예전처럼 저장된다 — 새 방어가 기존 동작을 깨지 않게.
#[test]
fn saving_without_a_version_still_works() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_nover_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);
    let mut conn = super::open(&db_path).unwrap();
    let out = super::save_items_guarded(&mut conn, &db_path, &backups_dir, &sample_items(), &[], 20, None).unwrap();
    assert!(matches!(out, super::SaveOutcome::Saved { .. }));
    assert_eq!(items::load_items(&conn).unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

// 백업 복원도 '데이터가 바뀐 사건'이라 번호를 올려야 한다 — 안 올리면 복원 직전
// 상태를 들고 있던 화면의 저장이 복원한 내용을 곧바로 덮어쓴다.
#[test]
fn restoring_a_backup_bumps_the_version() {
    let mut conn = test_conn();
    let before = super::meta::read_version(&conn).unwrap();
    let payload = BackupPayload {
        v: backup::BACKUP_VERSION,
        exported: "2026-08-02T00:00:00.000Z".into(),
        fields: vec![],
        presets: vec![],
        id_kinds: vec![],
        settings: Settings::new(),
        items: sample_items(),
        recur_defs: vec![],
        phonebook: vec![],
    };
    backup::import_payload(&mut conn, payload).unwrap();
    assert!(super::meta::read_version(&conn).unwrap() > before);
}

// 복원한 그 화면의 첫 저장은 통과해야 한다 — 복원이 돌려준 번호를 쓰면 된다.
// 예전엔 번호를 돌려주지 않아 프런트가 옛 번호로 저장했고, 매 복원마다 '낡은 화면'으로
// 거절돼 비상 덤프 + "다른 창이 데이터를 바꿨다"는 거짓 안내 + 새로고침이 일어났다.
#[test]
fn first_save_after_restore_uses_the_returned_version() {
    let mut conn = test_conn();
    let before = super::meta::read_version(&conn).unwrap();
    let items = sample_items();
    let payload = BackupPayload {
        v: backup::BACKUP_VERSION,
        exported: "2026-08-02T00:00:00.000Z".into(),
        fields: vec![],
        presets: vec![],
        id_kinds: vec![],
        settings: Settings::new(),
        items: items.clone(),
        recur_defs: vec![],
        phonebook: vec![],
    };
    let v = backup::import_payload(&mut conn, payload).unwrap();
    assert_eq!(v, super::meta::read_version(&conn).unwrap(), "돌려준 번호 = 지금 번호");
    let dir = std::env::temp_dir().join(format!("wmhh_restore_ver_{}", std::process::id()));
    let p = dir.join("wmhh.sqlite");
    let stale = super::save_items_guarded(&mut conn, &p, &dir.join("b"), &items, &[], 20, Some(before)).unwrap();
    assert!(matches!(stale, super::SaveOutcome::Stale { .. }), "옛 번호는 여전히 거절(방어는 그대로)");
    let ok = super::save_items_guarded(&mut conn, &p, &dir.join("b"), &items, &[], 20, Some(v)).unwrap();
    assert!(matches!(ok, super::SaveOutcome::Saved { .. }), "복원이 돌려준 번호로는 저장된다");
    let _ = std::fs::remove_dir_all(&dir);
}

// load_all(=화면이 데이터를 읽는 경로)이 지금 번호를 함께 내려줘야 한다.
#[test]
fn load_app_state_carries_the_current_version() {
    let mut conn = test_conn();
    let v0 = backup::load_app_state(&conn).unwrap().data_version;
    items::save_items(&mut conn, &sample_items()).unwrap();
    let tx = conn.transaction().unwrap();
    super::meta::bump_version_tx(&tx).unwrap();
    tx.commit().unwrap();
    assert_eq!(backup::load_app_state(&conn).unwrap().data_version, v0 + 1);
}

/* ===== v3.3.9 무결성 판정: 잠금은 손상이 아니다 ===== */

// 사고 재현: 앱을 껐다 2~3초 만에 다시 켜면 이전 프로세스가 아직 파일을 쥐고 있어
// PRAGMA integrity_check 가 잠금으로 **오류**가 난다. 예전엔 이걸 '손상'으로 단정해
// 그 세션의 저장·읽기를 통째로 잠갔고, 파일이 멀쩡한데도 사용자에게
// "저장이 잠겨 있습니다 / 1. 트레이 종료 2. 재실행" 안내가 떴다.
#[test]
fn a_locked_db_is_not_treated_as_corrupt() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_intlock_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let _ = std::fs::remove_dir_all(&dir);
    let conn = super::open(&db_path).unwrap();

    // 다른 연결이 배타 잠금을 쥔 상태를 만든다(= 종료 직후 재실행 상황).
    let blocker = Connection::open(&db_path).unwrap();
    blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();

    // 기다리지 않도록 타임아웃을 0 으로 낮춰 확실히 '검사 불가' 를 만든다.
    conn.busy_timeout(std::time::Duration::from_millis(0)).unwrap();
    assert!(
        super::integrity_check(&conn).is_err(),
        "전제 확인: 잠긴 DB 에서는 검사 자체가 오류로 끝난다"
    );

    let (ok, note) = super::integrity_verdict(&conn, 2, std::time::Duration::from_millis(1));
    assert!(ok, "검사를 못 끝낸 것은 손상의 근거가 아니다 — 앱을 잠그면 안 된다");
    assert!(note.is_some(), "무슨 일이 있었는지는 로그에 남겨야 한다");
    assert!(note.unwrap().contains("could not run"));

    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    let _ = std::fs::remove_dir_all(&dir);
}

// 반대로 **진짜 손상**은 여전히 확실히 잠가야 한다 — 이걸 놓치면 손상된 파일에
// 덮어쓰기가 일어나 복구 가능한 문제가 영구적인 문제가 된다.
#[test]
fn real_corruption_still_locks_writes() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_intbad_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let _ = std::fs::remove_dir_all(&dir);
    {
        let mut conn = super::open(&db_path).unwrap();
        items::save_items(&mut conn, &sample_items()).unwrap();
    }
    // 파일 한가운데를 망가뜨린다(헤더는 남겨 열리기는 하도록).
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = std::fs::OpenOptions::new().write(true).open(&db_path).unwrap();
        f.seek(SeekFrom::Start(4096)).unwrap();
        f.write_all(&[0xAB; 2048]).unwrap();
    }
    let conn = Connection::open(&db_path).unwrap();
    match super::integrity_check(&conn) {
        Ok(Err(_)) => {
            let (ok, note) = super::integrity_verdict(&conn, 2, std::time::Duration::from_millis(1));
            assert!(!ok, "검사가 '손상'이라고 답하면 반드시 잠가야 한다");
            assert!(note.unwrap().contains("FAILED"));
        }
        // 환경에 따라 손상이 열기 단계에서 드러날 수 있다 — 그 경우 이 테스트의
        // 전제가 성립하지 않으므로 조용히 넘어간다(위 잠금 테스트가 본체다).
        _ => {}
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/* ── v3.6.0 증분 저장: 완료 업무는 다시 쓰지 않는다 ─────────────────────────────
   이 기능이 깨지는 방식은 '조용한 데이터 손실'이다 — 완료 업무가 저장 한 번에 사라져도
   화면에는 한동안 그대로 보인다. 그래서 계약을 여기서 못박는다. */

/// 활성(미완료) 업무만 저장해도 **완료 업무 행은 그대로 남아 있어야 한다.**
/// 이 테스트가 이 기능의 존재 이유 그 자체다.
#[test]
fn saving_active_items_preserves_completed_ones() {
    let mut conn = test_conn();
    let mut all = sample_items(); // [0]=미완료(1001), [1]=완료(1002)
    // 완료 업무를 몇 건 더 쌓아 둔다(오래된 기록을 흉내).
    for i in 0..5 {
        let mut it = sample_items()[1].clone();
        it.id = 7000 + i;
        all.push(it);
    }
    items::save_items(&mut conn, &all).unwrap(); // 최초 1회는 전체 저장(백업 복원과 같은 경로)
    assert_eq!(items::load_items(&conn).unwrap().len(), 7);

    // 이제 프런트가 **미완료만** 보낸다(평소 저장).
    let active: Vec<Item> = all.iter().filter(|it| !it.done).cloned().collect();
    assert_eq!(active.len(), 1);
    let tx = conn.transaction().unwrap();
    items::save_active_tx(&tx, &active, &[]).unwrap();
    tx.commit().unwrap();

    let after = items::load_items(&conn).unwrap();
    assert_eq!(after.len(), 7, "완료 업무 6건이 그대로 남아 있어야 한다");
    assert_eq!(after.iter().filter(|it| it.done).count(), 6);
    // 완료 업무의 자식(관련인·세부할일)도 함께 살아 있어야 한다 — CASCADE 로 쓸려가지 않았는지.
    let kept = after.iter().find(|it| it.id == 1002).unwrap();
    let orig = &sample_items()[1];
    assert_eq!(kept.contacts.len(), orig.contacts.len());
    assert_eq!(kept.subs.len(), orig.subs.len());
}

/// 완료 체크 → 되살리기 → 다시 완료. 상태가 바뀐 업무는 `items` 에 실려 오므로
/// 별도 목록 없이 왕복해야 한다.
#[test]
fn completing_and_restoring_round_trips() {
    let mut conn = test_conn();
    let all = sample_items();
    items::save_items(&mut conn, &all).unwrap();

    // 1001(미완료)을 완료 처리 → 활성 목록은 비고, 그 업무가 done=1 로 실려 온다.
    let mut done_now = all[0].clone();
    done_now.done = true;
    done_now.done_at = Some(1_800_000_000_000);
    let tx = conn.transaction().unwrap();
    items::save_active_tx(&tx, &[done_now.clone()], &[]).unwrap();
    tx.commit().unwrap();
    let after = items::load_items(&conn).unwrap();
    assert_eq!(after.len(), 2, "건수는 그대로");
    assert!(after.iter().find(|it| it.id == 1001).unwrap().done, "완료로 바뀌어야 한다");

    // 되살리기 → done=0 으로 실려 온다.
    let mut back = done_now.clone();
    back.done = false;
    back.done_at = None;
    let tx = conn.transaction().unwrap();
    items::save_active_tx(&tx, &[back], &[]).unwrap();
    tx.commit().unwrap();
    let after = items::load_items(&conn).unwrap();
    assert_eq!(after.len(), 2);
    assert!(!after.iter().find(|it| it.id == 1001).unwrap().done, "다시 미완료여야 한다");
    assert!(after.iter().find(|it| it.id == 1002).unwrap().done, "손대지 않은 완료 업무는 그대로");
}

/// 완료 업무 **삭제**만은 따로 알려줘야 한다 — 목록에 없다는 것만으로는
/// '지웠다'와 '원래 안 보내는 완료 업무다'를 구분할 수 없기 때문.
#[test]
fn deleting_a_completed_item_needs_the_explicit_list() {
    let mut conn = test_conn();
    items::save_items(&mut conn, &sample_items()).unwrap();
    let active: Vec<Item> = sample_items().into_iter().filter(|it| !it.done).collect();

    // 알려주지 않으면 살아남는다(= 평소 저장에서 완료 업무가 보존되는 바로 그 성질).
    let tx = conn.transaction().unwrap();
    items::save_active_tx(&tx, &active, &[]).unwrap();
    tx.commit().unwrap();
    assert!(items::load_items(&conn).unwrap().iter().any(|it| it.id == 1002));

    // 지목하면 사라진다.
    let tx = conn.transaction().unwrap();
    items::save_active_tx(&tx, &active, &[1002]).unwrap();
    tx.commit().unwrap();
    let after = items::load_items(&conn).unwrap();
    assert!(!after.iter().any(|it| it.id == 1002), "지목한 완료 업무는 지워져야 한다");
    assert_eq!(after.len(), 1);
}

/// 프런트가 실수로 '이미 완료 상태인 행'을 그대로 실어 보내도 PK 충돌로 저장이
/// 통째로 실패하지 않는다(쓸 행을 무조건 먼저 지우기 때문). 구 프런트 호환도 이걸로 성립.
#[test]
fn sending_everything_still_works() {
    let mut conn = test_conn();
    let all = sample_items();
    items::save_items(&mut conn, &all).unwrap();
    let tx = conn.transaction().unwrap();
    items::save_active_tx(&tx, &all, &[]).unwrap(); // 완료 업무까지 전부 보냄
    tx.commit().unwrap();
    let after = items::load_items(&conn).unwrap();
    assert_eq!(after.len(), 2);
    assert_eq!(after.iter().filter(|it| it.done).count(), 1);
}

/// 대량 축소 감지가 **갈아치우는 범위**만 본다: 여러 건을 한꺼번에 완료 처리하는 것은
/// 손실이 아니므로 스냅샷을 찍지 않아야 한다(찍으면 평상시 동작마다 백업이 쌓인다).
#[test]
fn completing_many_at_once_is_not_a_shrink() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_bulkdone_{}", std::process::id()));
    let db_path = dir.join("data").join("test.sqlite");
    let backups_dir = dir.join("backups");
    let _ = std::fs::remove_dir_all(&dir);
    let mut conn = super::open(&db_path).unwrap();

    let active: Vec<Item> = (0..10)
        .map(|i| {
            let mut it = sample_items()[0].clone();
            it.id = 6000 + i;
            for (j, s) in it.subs.iter_mut().enumerate() {
                s.id = 60_000 + i * 10 + j as i64;
            }
            it
        })
        .collect();
    super::save_items_guarded(&mut conn, &db_path, &backups_dir, &active, &[], 20, None).unwrap();

    // 10건 중 8건을 한꺼번에 완료 → 여전히 10건이 실려 오므로 축소가 아니다.
    let mut bulk = active.clone();
    for it in bulk.iter_mut().take(8) {
        it.done = true;
    }
    let out =
        super::save_items_guarded(&mut conn, &db_path, &backups_dir, &bulk, &[], 20, None).unwrap();
    assert!(!snapshotted(out), "여러 건 완료 처리는 손실이 아니므로 스냅샷을 찍지 않는다");
    assert_eq!(items::load_items(&conn).unwrap().len(), 10);

    let _ = std::fs::remove_dir_all(&dir);
}

/// v3.8.24 보안 점검: 화면은 업무·세부 할 일·전화번호부 id 를 이스케이프 없이 HTML 속성(data-open="…")에 넣는다.
/// 그게 안전한 이유는 백업 복원(backup_import)이 이 id 들을 i64 로만 받아들이기 때문이다 —
/// 글자·소수 id 가 든 백업은 통째로 거절되고, 화면은 Rust 가 받아들인 뒤에만 그 데이터로 바꾼다(backup.js).
#[test]
fn backup_payload_rejects_non_numeric_ids() {
    let ok = r#"{"items":[{"id":1,"memo":"","f":{},"subs":[{"id":2,"title":"t"}]}],"phonebook":[{"id":3}]}"#;
    assert!(serde_json::from_str::<BackupPayload>(ok).is_ok(), "정상 백업은 받아들여야 한다");
    for bad in [
        r#"{"items":[{"id":"1\" onfocus=\"x","memo":"","f":{}}]}"#,
        r#"{"items":[{"id":1.5,"memo":"","f":{}}]}"#,
        r#"{"items":[{"id":1,"memo":"","f":{},"subs":[{"id":"x\"","title":"t"}]}]}"#,
        r#"{"phonebook":[{"id":"x\" y=\""}]}"#,
    ] {
        assert!(serde_json::from_str::<BackupPayload>(bad).is_err(), "{bad}");
    }
}

/// 맨 처음 판(마이그레이션 001 만 돈) DB 를 지금 앱으로 연다 — 내부망엔 자동 업데이트가 없어
/// 여러 판을 건너뛰고 바로 최신으로 올라오는 경우가 실제로 있다. 데이터가 그대로이고, 뒤에 생긴
/// 칸(담당·이메일·파일·주기)은 기본값, 그 뒤 저장도 된다.
#[test]
fn oldest_schema_upgrades_to_latest_keeping_data() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_upgrade_{}", std::process::id()));
    let db_path = dir.join("old.sqlite");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(include_str!("migrations/001_init.sql")).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute_batch(
            "INSERT INTO items(id,memo,due_at,staged,done,due_alarm) VALUES (1700000000001,'옛 업무','2024-01-02T09:00:00.000Z',0,0,'true');
             INSERT INTO contacts(item_id,who,org,phone,sort_order) VALUES (1700000000001,'홍길동','총무과','010-1234-5678',0);
             INSERT INTO identifiers(item_id,kind,val,sort_order) VALUES (1700000000001,'SR번호','SR-1',0);
             INSERT INTO subtasks(id,item_id,title,mid_at,done,alarm,sort_order) VALUES (1700000000002,1700000000001,'점검','2024-01-01T09:00:00.000Z',1,NULL,0);",
        )
        .unwrap();
    }
    let mut conn = super::open(&db_path).unwrap();
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(v, 8, "마이그레이션 수가 늘면 이 숫자도 함께 올릴 것");
    let st = backup::load_app_state(&conn).unwrap();
    assert_eq!(st.items.len(), 1);
    let it = &st.items[0];
    assert_eq!((it.id, it.memo.as_str(), it.owner.as_str()), (1700000000001, "옛 업무", ""));
    assert_eq!(it.f.get("due").map(String::as_str), Some("2024-01-02T09:00:00.000Z"));
    assert_eq!(it.contacts.len(), 1);
    assert_eq!((it.contacts[0].who.as_str(), it.contacts[0].phone.as_str(), it.contacts[0].email.as_str()), ("홍길동", "010-1234-5678", ""));
    assert_eq!((it.ids[0].kind.as_str(), it.ids[0].val.as_str()), ("SR번호", "SR-1"));
    assert_eq!((it.subs.len(), it.subs[0].id, it.subs[0].done), (1, 1700000000002, true));
    assert!(it.files.is_empty());
    assert!(phonebook::load_phonebook(&conn).unwrap().is_empty());
    // 올라온 DB 에 그대로 저장할 수 있다
    let mut items2 = st.items.clone();
    items2[0].memo = "고친 업무".into();
    items2[0].contacts[0].email = "a@b.kr".into();
    items::save_items(&mut conn, &items2).unwrap();
    let back = items::load_items(&conn).unwrap();
    assert_eq!((back[0].memo.as_str(), back[0].contacts[0].email.as_str()), ("고친 업무", "a@b.kr"));
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 백업 복사가 실패하면 반쪽 `.sqlite` 가 남지 않는다(남으면 최신 N개 자리를 차지해 멀쩡한 백업을 밀어낸다).
#[test]
fn backup_copy_never_leaves_a_half_written_sqlite() {
    let dir = std::env::temp_dir().join(format!("wmhh_test_partial_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let bdir = dir.join("backups");
    std::fs::create_dir_all(&bdir).unwrap();
    let db = dir.join("wmhh.sqlite");
    std::fs::write(&db, b"db bytes").unwrap();
    // 성공: 이름이 바로 생기고 .partial 은 없다
    super::rotate_backup(&db, &bdir, "20260101_000000", 10).unwrap();
    let names = |d: &std::path::Path| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    };
    assert_eq!(names(&bdir), vec!["wmhh_20260101_000000.sqlite"]);
    assert_eq!(std::fs::read(bdir.join("wmhh_20260101_000000.sqlite")).unwrap(), b"db bytes");
    // 실패(원본 없음): 아무것도 남기지 않고 오류
    assert!(super::rotate_backup(&dir.join("없는.sqlite"), &bdir, "20260101_000100", 10).is_err());
    assert_eq!(names(&bdir), vec!["wmhh_20260101_000000.sqlite"]);
    // 대상 자리가 폴더라 이름 바꾸기가 실패해도 조각을 지운다
    std::fs::create_dir_all(bdir.join("wmhh_20260101_000200.sqlite")).unwrap();
    assert!(super::copy_whole(&db, &bdir.join("wmhh_20260101_000200.sqlite")).is_err());
    assert!(!names(&bdir).iter().any(|n| n.ends_with(".partial")), "{:?}", names(&bdir));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 어느 중간 판(user_version 1~7)에서 올라와도 최신까지 가고, 백업 내보내기·저장이 된다.
#[test]
fn every_intermediate_schema_upgrades_to_latest() {
    const STEPS: [&str; 8] = [
        include_str!("migrations/001_init.sql"),
        include_str!("migrations/002_recurrence.sql"),
        include_str!("migrations/003_item_files.sql"),
        include_str!("migrations/004_recur.sql"),
        include_str!("migrations/005_assignee.sql"),
        include_str!("migrations/006_phonebook.sql"),
        include_str!("migrations/007_data_version.sql"),
        include_str!("migrations/008_contact_email.sql"),
    ];
    for k in 1..STEPS.len() {
        let dir = std::env::temp_dir().join(format!("wmhh_test_upg{k}_{}", std::process::id()));
        let db_path = dir.join("old.sqlite");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        {
            let conn = Connection::open(&db_path).unwrap();
            for s in &STEPS[..k] { conn.execute_batch(s).unwrap(); }
            conn.pragma_update(None, "user_version", k as i64).unwrap();
            conn.execute("INSERT INTO items(id,memo) VALUES (1700000000001, ?1)", [format!("판 {k}")]).unwrap();
        }
        let mut conn = super::open(&db_path).unwrap_or_else(|e| panic!("판 {k} 에서 열기 실패: {e}"));
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, STEPS.len() as i64, "판 {k}");
        let st = backup::load_app_state(&conn).unwrap();
        assert_eq!(st.items[0].memo, format!("판 {k}"));
        items::save_items(&mut conn, &st.items).unwrap();
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/* ── 점검 라운드 3: 시작 길의 데이터 안전 ─────────────────────────────────────────── */

fn r3_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("wmhh_test_r3_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::create_dir_all(dir.join("backups")).unwrap();
    dir
}
fn r3_item_count(path: &std::path::Path) -> i64 {
    Connection::open(path).unwrap().query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0)).unwrap()
}
fn r3_names(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

/// 더 새 버전의 앱이 만든 DB(스키마 번호가 이 버전보다 큼)를 이 버전으로 열면 — 예전엔 마이그레이션 실패를 손상으로 보고
/// **옛 자동 백업으로 덮었다**(2건이던 데이터가 1건으로 되돌아감, 원본은 before-recovery 로만 남음).
/// 이제 '더 새 버전'이라고 알리고 아무것도 바꾸지 않는다.
#[test]
fn a_db_from_a_newer_app_is_not_rolled_back_to_an_old_backup() {
    let dir = r3_dir("future");
    let db_path = dir.join("data").join("wmhh.sqlite");
    let backups_dir = dir.join("backups");
    {
        let mut c = super::open(&db_path).unwrap();
        items::save_items(&mut c, &sample_items()[..1].to_vec()).unwrap();
    }
    std::fs::copy(&db_path, backups_dir.join("wmhh_20260101_000000.sqlite")).unwrap(); // 이 버전이 만든 옛 백업(1건)
    {
        let mut c = super::open(&db_path).unwrap();
        items::save_items(&mut c, &sample_items()).unwrap();
        c.pragma_update(None, "user_version", super::SCHEMA_LATEST + 1).unwrap(); // 더 새 버전이 마이그레이션을 하나 더 돌린 DB(2건)
    }
    std::fs::copy(&db_path, backups_dir.join("wmhh_20260201_000000.sqlite")).unwrap(); // 더 새 버전이 만든 백업
    let before = std::fs::read(&db_path).unwrap();

    assert!(matches!(super::open(&db_path), Err(super::error::DbError::TooNew { .. })));
    let err = super::open_with_recovery(&db_path, &backups_dir).err().expect("열지 않고 알려야 한다");
    assert!(matches!(err, super::error::DbError::TooNew { .. }), "{err}");
    assert!(err.to_string().contains("더 새 버전"), "{err}");
    assert_eq!(std::fs::read(&db_path).unwrap(), before, "원본을 한 바이트도 바꾸지 않는다");
    assert_eq!(r3_item_count(&db_path), 2);
    assert_eq!(r3_names(&dir.join("data")), vec!["wmhh.sqlite"], "복구 흔적(before-recovery·broken)도 만들지 않는다");
    assert_eq!(r3_names(&backups_dir).len(), 2, "백업도 그대로");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 원본이 정말 깨졌는데 가장 새 정상 백업이 더 새 버전의 것이면 — 그보다 옛 백업으로 되돌리지 않는다(더 새 버전이 복구하게).
#[test]
fn recovery_does_not_skip_past_a_newer_apps_backup_to_an_older_one() {
    let dir = r3_dir("future_bk");
    let db_path = dir.join("data").join("wmhh.sqlite");
    let backups_dir = dir.join("backups");
    {
        let mut c = super::open(&db_path).unwrap();
        items::save_items(&mut c, &sample_items()[..1].to_vec()).unwrap();
    }
    std::fs::copy(&db_path, backups_dir.join("wmhh_20260101_000000.sqlite")).unwrap();
    {
        let c = Connection::open(&db_path).unwrap();
        c.pragma_update(None, "user_version", super::SCHEMA_LATEST + 1).unwrap();
    }
    std::fs::copy(&db_path, backups_dir.join("wmhh_20260201_000000.sqlite")).unwrap();
    std::fs::write(&db_path, b"garbage, not a database").unwrap();

    let err = super::open_with_recovery(&db_path, &backups_dir).err().expect("옛 백업으로 되돌리지 않는다");
    assert!(matches!(err, super::error::DbError::TooNew { .. }), "{err}");
    assert_eq!(std::fs::read(&db_path).unwrap(), b"garbage, not a database", "원본 자리를 덮지 않는다");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 자동 백업이 있는데 DB 가 0 바이트로 비워졌으면 — 예전엔 SQLite 가 빈 새 DB 로 열어 **안내 없이 빈 보드**로 켜졌다.
/// 이제 손상과 같은 복구 길: 정상 백업으로 복구하고 안내한다.
#[test]
fn an_emptied_db_is_recovered_from_backup_instead_of_opening_empty() {
    let dir = r3_dir("empty");
    let db_path = dir.join("data").join("wmhh.sqlite");
    let backups_dir = dir.join("backups");
    {
        let mut c = super::open(&db_path).unwrap();
        items::save_items(&mut c, &sample_items()).unwrap();
    }
    std::fs::copy(&db_path, backups_dir.join("wmhh_20260101_000000.sqlite")).unwrap();
    std::fs::write(&db_path, b"").unwrap();

    let (conn, note) = super::open_with_recovery(&db_path, &backups_dir).unwrap();
    let note = note.expect("무슨 일이 있었는지 알린다");
    assert!(note.contains("0바이트") && note.contains("wmhh_20260101_000000.sqlite"), "{note}");
    assert_eq!(items::load_items(&conn).unwrap().len(), 2, "백업의 데이터로 켜진다");
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 진짜 첫 실행(백업 없음)의 0 바이트 파일은 예전처럼 조용히 새 DB 로 연다(안내창 없음).
#[test]
fn a_zero_byte_db_without_any_backup_still_opens_fresh_silently() {
    let dir = r3_dir("empty_first");
    let db_path = dir.join("data").join("wmhh.sqlite");
    std::fs::write(&db_path, b"").unwrap();
    let (conn, note) = super::open_with_recovery(&db_path, &dir.join("backups")).unwrap();
    assert!(note.is_none());
    assert_eq!(items::load_items(&conn).unwrap().len(), 0);
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 반쯤 잘린 DB(복사·동기화가 중간에 끊김) — 열기에서 손상이 드러나면 원본을 남기고 정상 백업으로 복구한다(지금 동작 확인).
#[test]
fn a_truncated_db_is_recovered_and_the_original_kept() {
    let dir = r3_dir("trunc");
    let db_path = dir.join("data").join("wmhh.sqlite");
    let backups_dir = dir.join("backups");
    {
        let mut c = super::open(&db_path).unwrap();
        let mut many = Vec::new();
        for k in 0..300 {
            let mut it = sample_items()[0].clone();
            it.id = 1_700_000_000_000 + k;
            it.memo = "가".repeat(400);
            it.subs.clear();
            many.push(it);
        }
        items::save_items(&mut c, &many).unwrap();
    }
    std::fs::copy(&db_path, backups_dir.join("wmhh_20260101_000000.sqlite")).unwrap();
    let len = std::fs::metadata(&db_path).unwrap().len();
    let f = std::fs::OpenOptions::new().write(true).open(&db_path).unwrap();
    f.set_len(len / 2).unwrap();
    drop(f);

    let (conn, note) = super::open_with_recovery(&db_path, &backups_dir).unwrap();
    assert!(note.is_some());
    assert_eq!(items::load_items(&conn).unwrap().len(), 300);
    drop(conn);
    let kept: Vec<_> = r3_names(&dir.join("data")).into_iter().filter(|n| n.starts_with("wmhh.before-recovery-")).collect();
    assert_eq!(kept.len(), 1, "복구 전 원본(잘린 것)을 남긴다");
    assert_eq!(std::fs::metadata(dir.join("data").join(&kept[0])).unwrap().len(), len / 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 점검 라운드 3 — 제안(소유자 결정 전이라 ignore): [백업에서 복원]으로 고른 `.sqlite` 는 대기 파일로 두었다가 다음 시작에 적용한다.
/// 그때 원본을 바꿔 넣지 못하면(예: 옛 exe 가 트레이에 남아 파일을 쥐고 있음) lib.rs 는 그냥 지금 DB 로 켜고(안내 없음) 대기 파일을
/// 남겨 둔다 → **며칠 뒤 그 파일을 쥔 것이 사라진 어느 시작에 말없이 적용되어** 그 사이 작업이 대기 파일 시점으로 되돌아간다
/// (preimport 스냅숏은 남지만 사용자는 모른다). 고치려면 실패 때 대기 파일을 치우고 알릴지, 다음에 다시 할지 정해야 한다.
#[cfg(windows)]
#[test]
#[ignore = "제안 — 대기 중인 가져오기를 적용하지 못했을 때의 처리(소유자 결정)"]
fn a_pending_import_that_could_not_be_applied_is_not_applied_silently_later() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = r3_dir("pending_locked");
    let db_path = dir.join("data").join("wmhh.sqlite");
    let backups_dir = dir.join("backups");
    drop(super::open(&db_path).unwrap());
    std::fs::copy(&db_path, super::pending_import_path(&db_path)).unwrap();
    {
        // 다른 프로세스가 쥔 것처럼 — 공유 없이 연다(이름 바꾸기·덮어쓰기 모두 실패)
        let _held = std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&db_path).unwrap();
        assert!(super::apply_pending_import(&db_path, &backups_dir).is_err(), "전제: 쥔 동안엔 적용하지 못한다");
    }
    assert!(!super::pending_import_path(&db_path).exists(), "적용하지 못한 가져오기가 남아 다음 시작에 말없이 적용되면 안 된다");
    let _ = std::fs::remove_dir_all(&dir);
}
