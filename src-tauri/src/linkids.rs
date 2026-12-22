//! 업무 링크가 가리키는 파일·폴더를 **Windows 파일 번호**(볼륨 일련번호 + FileId)로 기억했다가, 앱 밖에서 옮기거나 이름을 바꿔
//! 링크 자리에 아무것도 없을 때 그 번호로 지금 위치를 찾는다. 감시(docwatch.rs)는 '문서 폴더 안의 이름 바뀜'만 알 수 있어서,
//! 다른 폴더로 옮긴 것·앱이 꺼진 사이 바뀐 것·문서 폴더 밖의 링크·감시 알림이 넘친 때는 링크가 끊긴 채로 남았다.
//!
//! 지키는 것
//! - 링크 자리에 무언가 있으면 링크는 절대 바꾸지 않는다. 번호만 새로 기억한다(오피스·한글의 안전 저장은 같은 자리에 새 번호를 남긴다).
//! - 추측하지 않는다: 같은 볼륨·같은 번호·같은 종류(파일/폴더), 파일이면 확장자도 같아야 한다(안전 저장이 남긴 .bak 을 따라가지 않게).
//!   휴지통·임시 폴더·`~`·`.tmp`, 이름이 `.`·`$` 로 시작하거나 숨김·시스템인 폴더(동기화 프로그램의 보관·캐시), 기억할 때 이름이 둘 이상이던
//!   파일(하드 링크)은 따르지 않는다. 다른 드라이브로 옮긴 것은 Windows 가 '복사 후 지우기'로 해 번호가 달라 못 찾는다.
//! - 따라간 뒤 하루 안에 옛 자리에 파일이 다시 생기면 링크를 되돌린다 — 옛 판을 보관 폴더로 옮기고 새 판을 같은 이름으로 저장하는 일이 흔하다.
//!   화면이 '이 업무들의 링크를 고쳤다'고 알려 온 것(note)만, 그 링크가 아직 그대로일 때만. 폴더는 되돌리지 않는다(새로 만든 빈 폴더일 수 있다).
//! - [실행 취소]한 링크(undo)는 그 자리에 다시 파일이 있을 때까지 따라가지 않는다.
//! - 공유 폴더(`\\서버`·매핑 드라이브·그리로 가는 바로 이음)는 건드리지 않는다 — 보기만 해도 서버에 로그인 정보가 간다(commands.rs NET_BLOCKED).
//! - 파일은 속성만 읽는 권한으로 연다(FILE_READ_ATTRIBUTES + OPEN_NO_RECALL) — OneDrive 자리표시 파일의 내려받기가 시작되지 않는다.
//! - NTFS·ReFS 만: FAT/exFAT 의 번호는 옮기면 바뀔 수 있다.
//!
//! 기억은 `<데이터 폴더>/data/link-ids.json` — 업무 데이터가 아니다. 없어지거나 깨지면 빈 채로 다시 쌓는다. 자동 백업·JSON 백업에는
//! 들어가지 않고, 저장 위치를 옮기면 함께 복사한다(db::apply_pending_move). 고친 내역(어디 → 어디)도 이 파일에만 남긴다 —
//! wmhh.log 에는 파일 이름을 적지 않는 규칙이라 건수만 적는다.
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// 찾은 자리를 확정하기 전에 한 번 더 보는 간격 — 저장하는 프로그램이 원본을 잠깐 다른 이름으로 비켜 둔 순간일 수 있다
const SETTLE: Duration = crate::docwatch::SETTLE;
/// 지금 링크에 없는 경로도 이만큼은 기억한다 — 옛 백업을 되살리거나 [실행 취소]로 옛 경로가 돌아와도 찾게
const KEEP_DAYS: u64 = 30;
const LOG_MAX: usize = 2000;
/// 따라간 링크를 옛 자리로 되돌릴 수 있는 시간(초)
const BACK_SECS: u64 = 24 * 3600;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct Mark {
    /// 볼륨 일련번호·파일 번호(16진 글자 — JSON 숫자로는 자리가 모자란다)
    vol: String,
    id: String,
    dir: bool,
    /// 그때의 실제 경로(정션·subst 를 푼 것) — 사용자가 적은 표기에서 바뀐 부분만 고치는 데 쓴다
    real: String,
    /// 담고 있던 폴더의 번호 — 안전 저장으로 파일 번호가 바뀐 뒤 폴더째 옮겨진 경우
    pid: String,
    /// 파일의 이름 수(NumberOfLinks) — 2 이상이면 지운 뒤에도 번호가 다른 이름에 남는다
    #[serde(default)]
    links: u32,
    /// [실행 취소]했다 — 따라가지 않는다. 그 자리에 다시 파일이 보이면 새 기억으로 바뀌며 풀린다
    #[serde(default)]
    barred: bool,
    seen: u64,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Moved { at: u64, from: String, to: String, #[serde(default)] dir: bool, #[serde(default)] who: Vec<String> }
#[derive(Serialize, Deserialize, Default)]
struct Store {
    #[serde(default)]
    marks: BTreeMap<String, Mark>,
    #[serde(default)]
    moved: Vec<Moved>,
}

/// 링크 하나의 새 자리. `back` = 따라갔던 링크를 옛 자리로 되돌림(`who` 의 업무만)
#[derive(Serialize, Clone, PartialEq, Debug)]
pub struct Found { pub from: String, pub to: String, pub back: bool, pub who: Vec<String> }
/// 화면이 실제로 고친 것 — `who` = 그 링크를 가진 업무(임시저장분) 열쇠. `add` = 번호 조사가 아니라 문서 폴더 감시(docwatch)가 알린 이름 바뀜
#[derive(Deserialize, Clone, Debug)]
pub struct Note { pub from: String, pub to: String, #[serde(default)] pub who: Vec<String>, #[serde(default)] pub add: bool }

fn key(p: &str) -> String { p.replace('/', "\\").trim_end_matches('\\').to_lowercase() }
fn now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }
pub fn file_of(base_dir: &Path) -> PathBuf { base_dir.join("data").join("link-ids.json") }

fn load(file: &Path) -> Store {
    std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}
/// 다 쓴 뒤에만 제 이름이 된다
fn save(file: &Path, s: &Store) -> std::io::Result<()> {
    if let Some(d) = file.parent() { std::fs::create_dir_all(d)?; }
    let tmp = file.with_extension("json.partial");
    let r = std::fs::write(&tmp, serde_json::to_vec(s)?).and_then(|_| std::fs::rename(&tmp, file));
    if r.is_err() { let _ = std::fs::remove_file(&tmp); }
    r
}

/// 옮겨 간 곳으로 따라가도 되는 자리인가
fn target_ok(real: &str, temps: &[String]) -> bool {
    let k = key(real);
    let name = k.rsplit('\\').next().unwrap_or("");
    !(k.contains(r"\$recycle.bin") || name.starts_with('~') || name.ends_with(".tmp") || temps.iter().any(|t| k == *t || k.starts_with(&format!("{t}\\"))))
}
/// 옛 자리와 함께 쓰는 앞부분을 뺀 나머지 폴더들에 숨은 폴더가 있나(폴더 링크면 그 폴더 자신도)
fn hidden_part(real: &str, common: usize, dir: bool) -> bool {
    let parts: Vec<&str> = real.split('\\').collect();
    let end = if dir { parts.len() } else { parts.len() - 1 };
    (common.max(1)..end).any(|k| parts[k].starts_with(['.', '$']) || imp::hidden(&parts[..=k].join("\\")))
}
fn common_len(a: &str, b: &str) -> usize {
    a.split('\\').zip(b.split('\\')).take_while(|(x, y)| x.to_lowercase() == y.to_lowercase()).count()
}
fn temp_dirs() -> Vec<String> {
    let mut v: Vec<PathBuf> = vec![std::env::temp_dir()];
    if let Some(w) = std::env::var_os("SystemRoot") { v.push(PathBuf::from(w).join("Temp")); }
    v.iter().flat_map(|p| [Some(p.clone()), std::fs::canonicalize(p).ok()]).flatten()
        .map(|p| key(&crate::docwatch::display(&p.to_string_lossy()))).collect()
}
fn ext(p: &str) -> String {
    Path::new(p).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}
/// 사용자가 적은 표기에서 바뀐 뒷부분만 갈아 끼운다(subst·정션을 거친 경로를 지킨다). 앞부분이 달라졌으면 실제 경로 그대로.
fn rewrite(user: &str, old_real: &str, new_real: &str) -> String {
    let parts = |p: &str| p.split(['\\', '/']).filter(|s| !s.is_empty()).map(str::to_string).collect::<Vec<_>>();
    let same = |a: &String, b: &String| a.to_lowercase() == b.to_lowercase();
    let (o, n, u) = (parts(old_real), parts(new_real), parts(user));
    let k = o.iter().zip(&n).take_while(|(a, b)| same(a, b)).count();
    let tail = o.len() - k;
    if u.len() > tail && u[u.len() - tail..].iter().zip(&o[k..]).all(|(a, b)| same(a, b)) {
        return u[..u.len() - tail].iter().chain(&n[k..]).cloned().collect::<Vec<_>>().join("\\");
    }
    new_real.to_string()
}

/// 지금 디스크의 모습
struct Info { vol: String, id: String, dir: bool, real: String, links: u32 }
enum Look { There(Info), Missing, Unknown }

#[derive(Default)]
struct Cache { drives: HashMap<String, bool>, net: HashMap<PathBuf, bool>, dirs: HashMap<PathBuf, Option<String>> }
impl Cache {
    /// 이 링크를 자동으로 봐도 되는가 — 드라이브 경로이고, 네트워크가 아니고, 거치는 이음이 네트워크로 가지 않는다
    fn local(&mut self, path: &str) -> bool {
        if !matches!(crate::commands::link_shape(path), Ok(None)) { return false; }
        let drive = path[..2].to_uppercase();
        let ok = *self.drives.entry(drive.clone()).or_insert_with(|| imp::drive_is_local(&drive));
        ok && !self.leads_to_net(Path::new(&path.replace('/', "\\")), 0)
    }
    fn leads_to_net(&mut self, p: &Path, depth: u8) -> bool {
        if depth > 8 { return true; }
        if let Some(v) = self.net.get(p) { return *v; }
        let v = match p.parent() {
            None => false,
            Some(up) if self.leads_to_net(up, depth) => true,
            Some(up) => match std::fs::symlink_metadata(p) {
                Ok(m) if m.file_type().is_symlink() => match std::fs::read_link(p) {
                    Ok(t) => {
                        let t = crate::docwatch::display(&up.join(t).to_string_lossy());
                        let d = t.get(..2).unwrap_or("").to_uppercase();
                        t.starts_with(r"\\") || !d.ends_with(':') || !imp::drive_is_local(&d) || self.leads_to_net(Path::new(&t), depth + 1)
                    }
                    Err(_) => true,
                },
                _ => false,
            },
        };
        self.net.insert(p.to_path_buf(), v);
        v
    }
    fn parent_id(&mut self, real: &str) -> String {
        let Some(up) = Path::new(real).parent().map(Path::to_path_buf) else { return String::new() };
        self.dirs.entry(up.clone()).or_insert_with(|| match imp::look(&up.to_string_lossy()) { Look::There(i) => Some(i.id), _ => None }).clone().unwrap_or_default()
    }
}

/// 기억 `m` 을 가진, 지금은 비어 있는 링크 `path` 의 새 자리
fn locate(path: &str, m: &Mark, temps: &[String]) -> Option<(String, Info)> {
    if m.barred || (!m.dir && m.links > 1) { return None; }
    /* 숨은 폴더 안으로 들어간 것 — 옛 자리도 이미 그런 곳이었으면(옛 폴더는 없어졌을 수 있어 이름으로만) 괜찮다 */
    let seen_place = |i: &Info| { let c = common_len(&i.real, &m.real); !hidden_part(&i.real, c, m.dir) || hidden_part(&m.real, c, m.dir) };
    let ok = |i: &Info| i.vol == m.vol && i.dir == m.dir && (m.dir || ext(&i.real) == ext(&m.real)) && key(&i.real) != key(path) && target_ok(&i.real, temps) && seen_place(i);
    let mut hit = imp::by_id(&path[..2], &m.vol, &m.id).filter(ok);
    if hit.is_none() && !m.pid.is_empty() {
        /* 파일 번호로는 없다 — 담고 있던 폴더가 통째로 옮겨 갔고 그 안에 같은 이름이 있으면 그것 */
        let old = Path::new(&m.real);
        if let (Some(up), Some(name)) = (old.parent(), old.file_name()) {
            if matches!(imp::look(&up.to_string_lossy()), Look::Missing) {
                if let Some(d) = imp::by_id(&path[..2], &m.vol, &m.pid).filter(|d| d.dir && target_ok(&d.real, temps)) {
                    if let Look::There(i) = imp::look(&Path::new(&d.real).join(name).to_string_lossy()) { hit = Some(i).filter(ok); }
                }
            }
        }
    }
    let i = hit?;
    let to = rewrite(path, &m.real, &i.real);
    let to = if key(&to) != key(&i.real) && !matches!(imp::look(&to), Look::There(x) if x.id == i.id && x.vol == i.vol) { i.real.clone() } else { to };
    Some((to, i))
}

fn mark_of(c: &mut Cache, i: Info, day: u64) -> Mark {
    Mark { pid: c.parent_id(&i.real), vol: i.vol, id: i.id, dir: i.dir, real: i.real, links: i.links, barred: false, seen: day }
}
/// 기억 파일을 읽고 고쳐 쓰는 동안만 잡는다 — 디스크를 훑거나 기다리는 동안은 놓아, 누른 링크가 전체 조사를 기다리지 않는다
static TURN: Mutex<()> = Mutex::new(());
fn change<T>(file: &Path, f: impl FnOnce(&mut Store) -> (bool, T)) -> T {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let mut st = load(file);
    let (dirty, out) = f(&mut st);
    if dirty { if let Err(e) = save(file, &st) { eprintln!("링크 번호 기억 저장 실패: {e}"); } }
    out
}

/// 링크들을 본다: 있으면 번호를 기억하고, 없으면 기억한 번호로 새 자리를 찾는다. `settle` 만큼 뒤에 다시 봐도 그대로일 때만 돌려준다.
fn scan_with(file: &Path, paths: &[String], temps: &[String], settle: Duration, now: u64) -> Vec<Found> {
    let day = now / 86400;
    let snap = change(file, |st| (false, std::mem::take(st)));
    let mut c = Cache::default();
    let (mut there, mut gone) = (Vec::new(), Vec::new());
    let mut lost: Vec<(&String, Mark)> = Vec::new();
    for p in paths {
        if !c.local(p) { continue; }
        match imp::look(p) {
            Look::There(i) => { let m = mark_of(&mut c, i, day); there.push((key(p), m)); }
            Look::Missing => {
                gone.push(key(p));
                if let Some(m) = snap.marks.get(&key(p)) { if locate(p, m, temps).is_some() { lost.push((p, m.clone())); } }
            }
            Look::Unknown => {}
        }
    }
    /* 따라갔던 링크의 옛 자리에 파일이 다시 생겼나 — 가장 나중에 따라간 것부터 */
    let have: HashMap<String, &String> = paths.iter().map(|p| (key(p), p)).collect();
    let returned = |c: &mut Cache, m: &Moved| !m.dir && !m.who.is_empty() && m.at + BACK_SECS > now && c.local(&m.from) && matches!(imp::look(&m.from), Look::There(i) if !i.dir);
    let mut back: Vec<(&String, Moved)> = Vec::new();
    for m in snap.moved.iter().rev() {
        if let Some(p) = have.get(&key(&m.to)) {
            if !back.iter().any(|b| b.0 == *p) && returned(&mut c, m) { back.push((*p, m.clone())); }
        }
    }
    change(file, |st| {
        let mut dirty = false;
        for (k, m) in there { if st.marks.get(&k) != Some(&m) { st.marks.insert(k, m); dirty = true; } }
        for k in gone { if let Some(m) = st.marks.get_mut(&k) { if m.seen != day { m.seen = day; dirty = true; } } }
        let n = (st.marks.len(), st.moved.len());
        st.marks.retain(|_, m| m.seen + KEEP_DAYS >= day);
        st.moved.retain(|m| m.at / 86400 + KEEP_DAYS >= day);
        (dirty || n != (st.marks.len(), st.moved.len()), ())
    });
    if lost.is_empty() && back.is_empty() { return Vec::new(); }
    std::thread::sleep(settle);
    let mut c = Cache::default();
    let mut follow = Vec::new();
    for (p, m) in lost {
        if !matches!(imp::look(p), Look::Missing) { continue; }
        if let Some((to, i)) = locate(p, &m, temps) { let nm = mark_of(&mut c, i, day); follow.push((p, m, to, nm)); }
    }
    back.retain(|(_, m)| returned(&mut c, m));
    let back: Vec<_> = back.into_iter().filter_map(|(p, m)| match imp::look(&m.from) { Look::There(i) => { let nm = mark_of(&mut c, i, day); Some((p, m, nm)) } _ => None }).collect();
    change(file, |st| {
        let mut out = Vec::new();
        let mut idx = Idx::of(st);
        for (p, m, to, nm) in follow {
            /* 기다리는 사이 [실행 취소]했거나 기억이 바뀌었으면 그쪽이 맞다 */
            if !st.marks.get(&key(p)).is_some_and(|x| !x.barred && x.id == m.id && x.vol == m.vol) { continue; }
            idx.push(st, now, p, &to, nm.dir);
            st.marks.insert(key(&to), nm);
            out.push(Found { from: p.clone(), to, back: false, who: vec![] });
        }
        for (p, m, nm) in back {
            if out.iter().any(|f| f.from == *p) || !st.moved.iter().any(|r| r.at == m.at && r.from == m.from && r.to == m.to) { continue; }
            st.moved.retain(|r| key(&r.to) != key(p));
            st.moved.push(Moved { at: now, from: p.clone(), to: m.from.clone(), dir: false, who: vec![] });
            st.marks.insert(key(&m.from), nm);
            out.push(Found { from: p.clone(), to: m.from, back: true, who: m.who });
        }
        let cut = st.moved.len().saturating_sub(LOG_MAX);
        st.moved.drain(..cut);
        (!out.is_empty(), out)
    })
}
/// 따라간 내역의 색인 — 링크 2천 개가 한꺼번에 옮겨져도 내역을 줄마다 처음부터 훑지 않게
struct Idx { ends: std::collections::HashSet<String>, pairs: std::collections::HashSet<(String, String)> }
impl Idx {
    fn of(st: &Store) -> Idx { Idx { ends: st.moved.iter().map(|r| key(&r.to)).collect(), pairs: st.moved.iter().map(|r| (key(&r.from), key(&r.to))).collect() } }
    fn push(&mut self, st: &mut Store, now: u64, from: &str, to: &str, dir: bool) {
        if self.pairs.contains(&(key(from), key(to))) { return; }
        let mut home = false;
        if self.ends.contains(&key(from)) {                 // A→B→C: A 에 새 판이 생기면 C 에서 돌아온다
            home = st.moved.iter().any(|r| key(&r.to) == key(from) && key(&r.from) == key(to));
            for r in st.moved.iter_mut().filter(|r| key(&r.to) == key(from)) { r.to = to.to_string(); }
            st.moved.retain(|r| key(&r.to) != key(&r.from));
            self.pairs = Idx::of(st).pairs;
        }
        if home { return; }                                 // A→B→A: 제자리로 온 것 — B 에 다른 파일이 생겨도 갈 까닭이 없다
        self.ends.insert(key(to));
        self.pairs.insert((key(from), key(to)));
        st.moved.push(Moved { at: now, from: from.to_string(), to: to.to_string(), dir, who: vec![] });
    }
}
/// 화면이 고친 업무를 적어 둔다 — 되돌릴 때 이 업무들의 링크만 되돌린다(같은 파일을 따로 링크한 업무는 그대로)
fn note(file: &Path, moves: &[Note], now: u64) {
    let mut c = Cache::default();
    let seen: Vec<(&Note, Mark)> = moves.iter().filter(|n| n.add && c.local(&n.from) && c.local(&n.to)).collect::<Vec<_>>().into_iter()
        .filter_map(|n| match imp::look(&n.to) { Look::There(i) => Some((n, mark_of(&mut c, i, now / 86400))), _ => None }).collect();
    change(file, |st| {
        let mut dirty = !seen.is_empty();
        let mut idx = Idx::of(st);
        for (n, m) in seen { idx.push(st, now, &n.from, &n.to, m.dir); st.marks.insert(key(&n.to), m); }
        let by: HashMap<(String, String), &Note> = moves.iter().map(|n| ((key(&n.from), key(&n.to)), n)).collect();
        for r in st.moved.iter_mut() {
            let Some(n) = by.get(&(key(&r.from), key(&r.to))) else { continue };
            for w in &n.who { if !r.who.contains(w) { r.who.push(w.clone()); dirty = true; } }
        }
        (dirty, ())
    })
}
/// [실행 취소] — 되돌리기 대상에서 빼고, 같은 번호로 다시 따라가지 않게 막는다
fn undo(file: &Path, moves: &[Note]) {
    change(file, |st| {
        for n in moves {
            if let Some(m) = st.marks.get_mut(&key(&n.from)) { m.barred = true; }
        }
        let gone: std::collections::HashSet<(String, String)> = moves.iter().map(|n| (key(&n.from), key(&n.to))).collect();
        st.moved.retain(|r| !gone.contains(&(key(&r.from), key(&r.to))));
        (true, ())
    })
}

/// 파일·폴더 선택창을 열 자리 — 지금 링크가 있는 폴더(없어졌으면 남아 있는 가장 가까운 위 폴더). 공유 폴더는 보지 않는다(None).
pub fn start_dir(path: &str) -> Option<PathBuf> {
    if !Cache::default().local(path) { return None; }
    let p = PathBuf::from(path.replace('/', "\\"));
    let up = p.parent().unwrap_or(&p).to_path_buf();
    up.ancestors().find(|d| d.is_dir()).map(Path::to_path_buf)
}

/// 링크 전부 또는 방금 눌렀는데 없던 링크 하나(`quick`)의 옮긴 자리. 누른 것은 기다리게 하지 않으려고 짧게만 다시 본다
/// (확장자가 같아야 하므로 저장 중인 임시 이름은 어차피 걸러진다).
#[tauri::command]
pub async fn link_find_moved(app: tauri::AppHandle, paths: Vec<String>, quick: Option<bool>) -> Result<Vec<Found>, String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let base = app.state::<crate::AppDb>().base_dir.clone();
        let out = scan_with(&file_of(&base), &paths, &temp_dirs(), if quick == Some(true) { Duration::from_millis(200) } else { SETTLE }, now());
        if !out.is_empty() { crate::db::log_line(&base, &format!("links followed to moved files: {}", out.len())); }
        out
    })
    .await
    .map_err(|e| e.to_string())
}

/// 따라간 링크를 화면이 고쳤다(`undone` 이면 [실행 취소]했다)
#[tauri::command]
pub async fn link_moves_done(app: tauri::AppHandle, moves: Vec<Note>, undone: bool) -> Result<(), String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let file = file_of(&app.state::<crate::AppDb>().base_dir);
        if undone { undo(&file, &moves) } else { note(&file, &moves, now()) }
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(windows)]
mod imp {
    use super::{Info, Look};
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::*;

    struct H(HANDLE);
    impl Drop for H { fn drop(&mut self) { unsafe { let _ = CloseHandle(self.0); } } }
    const SHARE: FILE_SHARE_MODE = FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0);
    const FLAGS: FILE_FLAGS_AND_ATTRIBUTES = FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_NO_RECALL.0);

    /// 고정·이동식 디스크만(네트워크·CD·없는 드라이브 제외). `drive` = "C:"
    pub fn drive_is_local(drive: &str) -> bool {
        let w: Vec<u16> = format!("{drive}\\").encode_utf16().chain([0]).collect();
        matches!(unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) }, 2 | 3 | 6)
    }
    fn open(path: &str) -> windows::core::Result<H> {
        /* 260자를 넘는 경로도 열리게 */
        let p = if path.len() > 240 && !path.starts_with(r"\\") { format!(r"\\?\{}", path.replace('/', "\\")) } else { path.to_string() };
        unsafe { CreateFileW(&HSTRING::from(p), FILE_READ_ATTRIBUTES.0, SHARE, None, OPEN_EXISTING, FLAGS, None) }.map(H)
    }
    fn info(h: &H) -> Option<Info> {
        let (mut id, mut std) = (FILE_ID_INFO::default(), FILE_STANDARD_INFO::default());
        unsafe {
            GetFileInformationByHandleEx(h.0, FileIdInfo, (&mut id as *mut FILE_ID_INFO).cast(), size_of::<FILE_ID_INFO>() as u32).ok()?;
            GetFileInformationByHandleEx(h.0, FileStandardInfo, (&mut std as *mut FILE_STANDARD_INFO).cast(), size_of::<FILE_STANDARD_INFO>() as u32).ok()?;
        }
        if std.DeletePending { return None; }
        let mut name = [0u16; 32];
        unsafe { GetVolumeInformationByHandleW(h.0, None, None, None, None, Some(&mut name)) }.ok()?;
        let fs = String::from_utf16_lossy(&name);
        if !matches!(fs.trim_end_matches('\0'), "NTFS" | "ReFS") { return None; }
        let mut buf = vec![0u16; 1024];
        let mut n = unsafe { GetFinalPathNameByHandleW(h.0, &mut buf, FILE_NAME_NORMALIZED) } as usize;
        if n > buf.len() {
            buf.resize(n + 1, 0);
            n = unsafe { GetFinalPathNameByHandleW(h.0, &mut buf, FILE_NAME_NORMALIZED) } as usize;
        }
        if n == 0 || n > buf.len() { return None; }
        let real = crate::docwatch::display(&String::from_utf16_lossy(&buf[..n]));
        if real.starts_with(r"\\") { return None; }
        Some(Info { vol: format!("{:x}", id.VolumeSerialNumber), id: format!("{:x}", u128::from_le_bytes(id.FileId.Identifier)), dir: std.Directory, real, links: std.NumberOfLinks })
    }
    /// 숨김·시스템 속성인가(없거나 모르면 아니다)
    pub fn hidden(path: &str) -> bool {
        use std::os::windows::fs::MetadataExt;
        std::fs::symlink_metadata(path).map(|m| m.file_attributes() & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0).unwrap_or(false)
    }
    pub fn look(path: &str) -> Look {
        match open(path) {
            Ok(h) => info(&h).map(Look::There).unwrap_or(Look::Unknown),
            /* '없다'가 분명할 때만(ERROR_FILE_NOT_FOUND·ERROR_PATH_NOT_FOUND) — 권한·잠금·연결 끊김은 모르는 것이다 */
            Err(e) if matches!(e.code().0 as u32, 0x8007_0002 | 0x8007_0003) => Look::Missing,
            Err(_) => Look::Unknown,
        }
    }
    pub fn by_id(drive: &str, vol: &str, id: &str) -> Option<Info> {
        let n = u128::from_str_radix(id, 16).ok()?;
        let root = open(&format!("{drive}\\")).ok()?;
        if info(&root)?.vol != vol { return None; }
        let mut d = FILE_ID_DESCRIPTOR { dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32, ..Default::default() };
        if n >> 64 == 0 {
            d.Type = FileIdType;
            d.Anonymous.FileId = n as u64 as i64;
        } else {
            d.Type = ExtendedFileIdType;
            d.Anonymous.ExtendedFileId = FILE_ID_128 { Identifier: n.to_le_bytes() };
        }
        let h = H(unsafe { OpenFileById(root.0, &d, FILE_READ_ATTRIBUTES.0, SHARE, None, FLAGS) }.ok()?);
        info(&h).filter(|i| i.vol == vol && i.id == id)
    }
}
#[cfg(not(windows))]
mod imp {
    use super::{Info, Look};
    pub fn drive_is_local(_: &str) -> bool { false }
    pub fn hidden(_: &str) -> bool { false }
    pub fn look(_: &str) -> Look { Look::Unknown }
    pub fn by_id(_: &str, _: &str, _: &str) -> Option<Info> { None }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::fs;

    struct T { dir: PathBuf }
    impl T {
        fn new(name: &str) -> T {
            let d = std::env::temp_dir().join(format!("wmhh_linkids_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            T { dir: PathBuf::from(crate::docwatch::display(&fs::canonicalize(&d).unwrap().to_string_lossy())) }
        }
        fn p(&self, rel: &str) -> String { self.dir.join(rel).to_string_lossy().into_owned() }
        fn put(&self, rel: &str, body: &str) -> String {
            let p = self.dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, body).unwrap();
            self.p(rel)
        }
        fn mv(&self, a: &str, b: &str) {
            fs::create_dir_all(self.dir.join(b).parent().unwrap()).unwrap();
            fs::rename(self.p(a), self.p(b)).unwrap();
        }
        /// 기억은 늘 파일에서 다시 읽는다 = 앱을 껐다 켠 것과 같다
        fn scan(&self, l: &[&String]) -> Vec<(String, String)> {
            let l: Vec<String> = l.iter().map(|s| s.to_string()).collect();
            scan_with(&file_of(&self.dir), &l, &[], Duration::from_millis(1), now()).into_iter().map(|f| (f.from, f.to)).collect()
        }
        fn at(&self, l: &[&String], t: u64) -> Vec<Found> {
            let l: Vec<String> = l.iter().map(|s| s.to_string()).collect();
            scan_with(&file_of(&self.dir), &l, &[], Duration::from_millis(1), t)
        }
        fn noted(&self, f: &[Found], who: &str, _t: u64) {
            let m: Vec<Note> = f.iter().map(|x| Note { from: x.from.clone(), to: x.to.clone(), who: vec![who.into()], add: false }).collect();
            note(&file_of(&self.dir), &m, _t);
        }
    }
    impl Drop for T { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.dir); } }

    #[test]
    fn moved_renamed_and_back_after_restart() {
        let t = T::new("move");
        let (a, b, c) = (t.put("가/보고서.hwpx", "1"), t.put("가/표.xlsx", "2"), t.put("그대로.txt", "3"));
        assert!(t.scan(&[&a, &b, &c]).is_empty());
        t.mv("가/보고서.hwpx", "나/다/보고서.hwpx");               // 다른 폴더로
        t.mv("가/표.xlsx", "나/새 이름.xlsx");                      // 이름과 위치를 함께
        assert_eq!(t.scan(&[&a, &b, &c]), vec![(a.clone(), t.p("나/다/보고서.hwpx").replace('/', "\\")), (b, t.p("나/새 이름.xlsx").replace('/', "\\"))]);
        // 찾은 자리도 바로 기억한다 — 한 번 더 옮겨도 따라간다
        let a2 = t.p("나\\다\\보고서.hwpx");
        t.mv("나/다/보고서.hwpx", "보고서.hwpx");
        assert_eq!(t.scan(&[&a2]), vec![(a2, t.p("보고서.hwpx"))]);
        // 옛 백업을 되살려 옛 경로가 돌아와도 찾는다
        assert_eq!(t.scan(&[&a]), vec![(a, t.p("보고서.hwpx"))]);
    }
    #[test]
    fn whole_folder_with_files_inside() {
        let t = T::new("folder");
        let (f, x, y) = (t.p("사업"), t.put("사업/안/계획.pdf", "x"), t.put("사업/안/견적.xlsx", "y"));
        t.scan(&[&f, &x, &y]);
        // 견적은 마지막으로 본 뒤 안전 저장돼 번호가 바뀌었다(옛 번호의 파일은 지워짐)
        t.put("사업/안/새것", "y2");
        fs::remove_file(&y).unwrap();
        t.mv("사업/안/새것", "사업/안/견적.xlsx");
        t.mv("사업/안", "보관/2026/안");
        assert_eq!(t.scan(&[&f, &x, &y]), vec![(x, t.p("보관\\2026\\안\\계획.pdf")), (y, t.p("보관\\2026\\안\\견적.xlsx"))], "폴더 사업은 그대로 있다");
        t.mv("사업", "끝난 사업");
        assert_eq!(t.scan(&[&f]), vec![(f, t.p("끝난 사업"))]);
    }
    #[test]
    fn deleted_recycled_and_temp_are_left_alone() {
        let t = T::new("gone");
        let (a, b, c, d) = (t.put("a.txt", "1"), t.put("b.txt", "1"), t.put("c.txt", "1"), t.put("d.txt", "1"));
        t.scan(&[&a, &b, &c, &d]);
        fs::remove_file(&a).unwrap();
        t.mv("b.txt", "$Recycle.Bin/S-1/$R1.txt");
        t.mv("c.txt", "~c.txt");
        t.mv("d.txt", "임시/d.txt");
        let l: Vec<String> = vec![a, b, c, d];
        assert!(scan_with(&file_of(&t.dir), &l, &[key(&t.p("임시"))], Duration::ZERO, now()).is_empty());
        assert!(!target_ok(r"C:\x\가.TMP", &[]) && target_ok(r"C:\x\가.txt", &[]));
        assert!(!temp_dirs().is_empty());
    }
    #[test]
    fn existing_path_is_never_changed_but_the_number_is_renewed() {
        let t = T::new("safe");
        let a = t.put("표.xlsx", "옛");
        t.scan(&[&a]);
        // 옛 자리에 다른 새 파일 — 원본은 옆에 살아 있어도 링크는 그대로
        t.mv("표.xlsx", "백업/표.xlsx");
        t.put("표.xlsx", "새");
        assert!(t.scan(&[&a]).is_empty());
        // 그 뒤 옮기면 새 파일을 따라간다(백업이 아니라)
        t.mv("표.xlsx", "보관/표.xlsx");
        assert_eq!(t.scan(&[&a]), vec![(a, t.p("보관\\표.xlsx"))]);
        // 저장 프로그램이 원본을 .bak 으로 비켜 두고 새 파일은 못 본 사이 사라졌다 — .bak 을 따라가지 않는다
        let b = t.put("글.hwp", "옛");
        t.scan(&[&b]);
        t.mv("글.hwp", "글.bak");
        assert!(t.scan(&[&b]).is_empty());
    }
    #[test]
    fn reappearing_during_settle_is_not_a_move() {
        let t = T::new("settle");
        let a = t.put("a.xlsx", "1");
        t.scan(&[&a]);
        t.mv("a.xlsx", "잠깐.xlsx");
        let (from, to) = (t.p("잠깐.xlsx"), a.clone());
        let th = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(150)); fs::rename(from, to).unwrap(); });
        assert!(scan_with(&file_of(&t.dir), &[a], &[], Duration::from_millis(600), now()).is_empty());
        th.join().unwrap();
    }
    #[test]
    fn broken_memory_starts_over() {
        let t = T::new("broken");
        let a = t.put("a.txt", "1");
        t.scan(&[&a]);
        fs::write(file_of(&t.dir), b"{\"marks\": {\"x\"").unwrap();
        t.mv("a.txt", "b.txt");
        assert!(t.scan(&[&a]).is_empty(), "기억이 없으면 추측하지 않는다");
        let b = t.p("b.txt");
        t.scan(&[&b]);
        t.mv("b.txt", "c.txt");
        assert_eq!(t.scan(&[&b]), vec![(b, t.p("c.txt"))], "다시 쌓인다");
        assert!(!file_of(&t.dir).with_extension("json.partial").exists());
    }
    #[test]
    fn shares_are_never_touched() {
        let mut c = Cache::default();
        let s = std::time::Instant::now();
        for p in [r"\\wmhh-no-such-host-q\share\a.pdf", "//wmhh-no-such-host-q/share/a.pdf", r"\\?\C:\a", "a.pdf", ""] { assert!(!c.local(p), "{p}"); }
        assert!(s.elapsed() < Duration::from_millis(200), "서버를 찾아가지 않는다");
        // 네트워크로 가는 심볼릭 링크를 거치는 경로도 — 권한이 없어 못 만들면 건너뛴다
        let t = T::new("net");
        let l = t.dir.join("이음");
        if std::os::windows::fs::symlink_dir(r"\\wmhh-no-such-host-q\share", &l).is_ok() {
            assert!(!Cache::default().local(&t.p("이음\\a.pdf")));
        } else { eprintln!("심볼릭 링크를 만들 권한이 없어 건너뜀"); }
        assert!(Cache::default().local(&t.p("a.pdf")));
    }
    const H: u64 = 3600;
    #[test]
    fn new_version_at_the_old_place_brings_the_link_back() {
        let t = T::new("version");
        let (a, t0) = (t.put("계획.hwpx", "1"), now());
        t.at(&[&a], t0);
        t.mv("계획.hwpx", "보관/계획_v1.hwpx");
        let f = t.at(&[&a], t0);
        let b = f[0].to.clone();
        t.noted(&f, "7", t0);
        assert!(t.at(&[&b], t0 + H).is_empty(), "옛 자리가 비어 있으면 그대로");
        t.put("계획.hwpx", "2");
        assert!(t.at(&[], t0 + H).is_empty(), "사용자가 그 링크를 바꿨거나 뺐으면 손대지 않는다");
        let r = t.at(&[&b], t0 + 2 * H);
        assert_eq!(r, vec![Found { from: b.clone(), to: a.clone(), back: true, who: vec!["7".into()] }]);
        assert!(t.at(&[&b], t0 + 2 * H).is_empty(), "한 번만");
        // 되돌아온 새 판을 옮기면 새 판을 따라간다
        t.mv("계획.hwpx", "끝/계획.hwpx");
        assert_eq!(t.at(&[&a], t0 + 3 * H)[0].to, t.p("끝\\계획.hwpx"));
    }
    #[test]
    fn coming_back_is_only_within_a_day_and_only_for_files_we_changed() {
        let t = T::new("day");
        let (a, d, t0) = (t.put("a.txt", "1"), t.p("폴더"), now());
        t.put("폴더/x.txt", "1");
        t.at(&[&a, &d], t0);
        t.mv("a.txt", "나/a.txt");
        t.mv("폴더", "나/폴더");
        let f = t.at(&[&a, &d], t0);
        assert_eq!(f.len(), 2);
        let to: Vec<String> = f.iter().map(|x| x.to.clone()).collect();
        t.put("a.txt", "2");
        fs::create_dir(t.dir.join("폴더")).unwrap();
        assert!(t.at(&[&to[0], &to[1]], t0 + H).is_empty(), "화면이 고쳤다고 알리지 않은 것은 되돌리지 않는다");
        t.noted(&f, "1", t0);
        assert!(t.at(&[&to[0], &to[1]], t0 + 25 * H).is_empty(), "하루가 지났다");
        assert_eq!(t.at(&[&to[0], &to[1]], t0 + 23 * H).iter().map(|x| x.to.clone()).collect::<Vec<_>>(), vec![a], "폴더는 되돌리지 않는다(새로 만든 빈 폴더일 수 있다)");
    }
    /// 문서 폴더 감시(docwatch)가 이름 바뀜을 따라가 화면이 고친 것 — 번호 조사가 찾은 것이 아니라 화면이 알려 온다(add)
    fn renamed(t: &T, from: &str, to: &str, at: u64) {
        note(&file_of(&t.dir), &[Note { from: from.into(), to: to.into(), who: vec!["7".into()], add: true }], at);
    }
    #[test]
    fn rename_seen_by_the_watcher_comes_back_for_a_new_version_once() {
        let t = T::new("watch");
        let (a, b, t0) = (t.put("계획.hwpx", "1"), t.p("계획_v1.hwpx"), now());
        t.at(&[&a], t0);
        t.mv("계획.hwpx", "계획_v1.hwpx");
        renamed(&t, &a, &b, t0);
        assert_eq!(t.at(&[&a], t0).len(), 1, "번호 조사도 같은 것을 찾는다(화면은 이미 고쳐 아무것도 바뀌지 않는다)");
        renamed(&t, &a, &b, t0);
        assert!(t.at(&[&b], t0 + H).is_empty());
        t.put("계획.hwpx", "2");
        assert!(t.at(&[&b], t0 + 25 * H).is_empty());
        let r = t.at(&[&b], t0 + H);
        assert_eq!(r, vec![Found { from: b.clone(), to: a.clone(), back: true, who: vec!["7".into()] }]);
        assert!(t.at(&[&b], t0 + H).is_empty(), "두 번 되돌리지 않는다");
    }
    #[test]
    fn rename_only_the_watcher_saw_also_comes_back() {
        let t = T::new("watch0");
        let (a, b, t0) = (t.put("계획.hwpx", "1"), t.p("계획_v1.hwpx"), now());
        t.mv("계획.hwpx", "계획_v1.hwpx");
        renamed(&t, &a, &b, t0);
        t.put("계획.hwpx", "2");
        assert_eq!(t.at(&[&b], t0 + H), vec![Found { from: b, to: a, back: true, who: vec!["7".into()] }]);
    }
    #[test]
    fn watcher_folder_undo_and_rename_back_do_not_come_back() {
        let t = T::new("watch2");
        let (d, a, t0) = (t.p("폴더"), t.put("a.txt", "1"), now());
        t.put("폴더/x.txt", "1");
        t.mv("폴더", "폴더2"); fs::create_dir(t.dir.join("폴더")).unwrap();
        renamed(&t, &d, &t.p("폴더2"), t0);
        assert!(t.at(&[&t.p("폴더2")], t0).is_empty(), "폴더는 되돌리지 않는다");
        // [실행 취소]한 이름 바뀜은 번호 조사도 다시 따라가지 않는다
        t.at(&[&a], t0); t.mv("a.txt", "a1.txt"); renamed(&t, &a, &t.p("a1.txt"), t0);
        undo(&file_of(&t.dir), &[Note { from: a.clone(), to: t.p("a1.txt"), who: vec![], add: false }]);
        assert!(t.at(&[&a], t0).is_empty());
        // 이름을 바꿨다가 제 이름으로 되돌린 것 — 그 뒤 바꿨던 이름의 파일이 생겨도 링크는 제자리
        let (b, c) = (t.put("b.txt", "1"), t.p("b_v1.txt"));
        t.mv("b.txt", "b_v1.txt"); renamed(&t, &b, &c, t0);
        t.mv("b_v1.txt", "b.txt"); renamed(&t, &c, &b, t0 + 1);
        t.put("b_v1.txt", "복사본");
        assert!(t.at(&[&b], t0 + H).is_empty());
    }
    #[test]
    fn moved_twice_then_new_version() {
        let t = T::new("twice");
        let (a, t0) = (t.put("a.txt", "1"), now());
        t.at(&[&a], t0);
        t.mv("a.txt", "나/a.txt");
        let f = t.at(&[&a], t0); t.noted(&f, "1", t0);
        t.mv("나/a.txt", "다/a.txt");
        let g = t.at(&[&f[0].to], t0 + H); t.noted(&g, "1", t0 + H);
        t.put("a.txt", "2");
        let r = t.at(&[&g[0].to], t0 + 2 * H);
        assert_eq!((r[0].from.clone(), r[0].to.clone(), r[0].back), (t.p("다\\a.txt"), a, true));
    }
    #[test]
    fn undone_link_is_not_followed_again_until_it_is_set_again() {
        let t = T::new("undo");
        let (a, t0) = (t.put("a.txt", "1"), now());
        t.at(&[&a], t0);
        t.mv("a.txt", "나/a.txt");
        let f = t.at(&[&a], t0); t.noted(&f, "1", t0);
        undo(&file_of(&t.dir), &[Note { from: a.clone(), to: f[0].to.clone(), who: vec![], add: false }]);
        assert!(t.at(&[&a], t0 + H).is_empty());
        // 그 자리에 다시 파일을 두고 링크를 지정하면(= 파일이 있으면) 풀린다
        t.mv("나/a.txt", "a.txt");
        assert!(t.at(&[&a], t0 + H).is_empty());
        t.mv("a.txt", "다/a.txt");
        assert_eq!(t.at(&[&a], t0 + 2 * H).len(), 1);
    }
    #[test]
    fn hidden_and_archive_folders_are_not_followed() {
        let t = T::new("hidden");
        let hide = |rel: &str| { fs::create_dir_all(t.dir.join(rel)).unwrap(); assert!(std::process::Command::new("attrib").args(["+h", &t.p(rel)]).status().unwrap().success()); };
        hide("숨김"); hide("위"); 
        for (k, to) in [".stversions/a.hwp", "가/.cache/나/a.hwp", "$보관/a.hwp", "숨김/안/a.hwp"].iter().enumerate() {
            let a = t.put(&format!("{k}/a.hwp"), "1");
            t.scan(&[&a]);
            t.mv(&format!("{k}/a.hwp"), &format!("{k}x/{to}").replace(&format!("{k}x/숨김"), "숨김"));
            assert!(t.scan(&[&a]).is_empty(), "{to}");
        }
        let d = t.p("폴더"); fs::create_dir(t.dir.join("폴더")).unwrap();
        t.scan(&[&d]);
        t.mv("폴더", ".폴더");
        assert!(t.scan(&[&d]).is_empty(), "폴더 링크는 그 폴더 자신도 본다");
        // 위쪽이 숨김이어도(AppData 처럼) 옛 자리와 함께 쓰는 앞부분은 보지 않는다
        let b = t.put("위/가/b.txt", "1");
        t.scan(&[&b]);
        t.mv("위/가/b.txt", "위/나/b.txt");
        assert_eq!(t.scan(&[&b]).len(), 1);
        // 이미 점 폴더 안이었던 것은 점 폴더 사이로 옮겨도 따라간다
        let c = t.put(".vault/c.md", "1");
        t.scan(&[&c]);
        t.mv(".vault/c.md", ".vault2/c.md");
        assert_eq!(t.scan(&[&c]).len(), 1);
    }
    #[test]
    fn hard_linked_file_is_not_followed_to_its_other_name() {
        let t = T::new("hard");
        let a = t.put("a.txt", "1");
        fs::create_dir(t.dir.join("백업")).unwrap();
        fs::hard_link(&a, t.p("백업/a.txt")).unwrap();
        t.scan(&[&a]);
        fs::remove_file(&a).unwrap();
        assert!(t.scan(&[&a]).is_empty());
    }
    #[test]
    fn memory_is_forgotten_after_thirty_days() {
        let t = T::new("forget");
        let (a, b, t0) = (t.put("a.txt", "1"), t.put("b.txt", "1"), now());
        t.at(&[&a, &b], t0);
        t.mv("a.txt", "나/a.txt");
        let f = t.at(&[&a, &b], t0); t.noted(&f, "1", t0);
        let raw = |t: &T| fs::read_to_string(file_of(&t.dir)).unwrap();
        t.at(&[&b], t0 + 29 * 24 * H);
        assert!(raw(&t).contains("나"));
        t.at(&[&b], t0 + 32 * 24 * H);
        assert!(!raw(&t).contains("나") && !raw(&t).contains("a.txt"), "업무에서 뺀 링크의 번호도, 따라간 내역도: {}", raw(&t));
        assert!(raw(&t).contains("b.txt"));
    }
    #[test]
    fn a_click_does_not_wait_for_the_full_scan_and_nothing_is_lost() {
        let t = T::new("turn");
        let (a, b, c) = (t.put("a.txt", "1"), t.put("b.txt", "1"), t.put("c.txt", "1"));
        t.scan(&[&a, &b, &c]);
        t.mv("a.txt", "나/a.txt"); t.mv("b.txt", "나/b.txt");
        let (file, l) = (file_of(&t.dir), vec![a.clone(), c.clone()]);
        let th = std::thread::spawn(move || scan_with(&file, &l, &[], Duration::from_millis(1500), now()));
        std::thread::sleep(Duration::from_millis(300));
        let s = std::time::Instant::now();
        let q = scan_with(&file_of(&t.dir), &[b.clone()], &[], Duration::from_millis(100), now());
        assert_eq!(q.len(), 1);
        assert!(s.elapsed() < Duration::from_millis(700), "누른 것이 {:?} 기다렸다", s.elapsed());
        undo(&file_of(&t.dir), &[Note { from: b.clone(), to: q[0].to.clone(), who: vec![], add: false }]);
        assert_eq!(th.join().unwrap().len(), 1);
        assert!(t.scan(&[&b]).is_empty(), "전체 조사가 그 사이 적힌 [실행 취소]를 덮어쓰지 않는다");
        t.mv("나/a.txt", "다/a.txt");
        assert_eq!(t.scan(&[&t.p("나\\a.txt")]).len(), 1);
    }
    #[test]
    fn picker_opens_where_the_link_is() {
        let t = T::new("start");
        let a = t.put("가/a.txt", "1");
        assert_eq!(start_dir(&a).map(|d| key(&d.to_string_lossy())), Some(key(&t.p("가"))));
        assert_eq!(start_dir(&t.p("없음/더/b.txt")).map(|d| key(&d.to_string_lossy())), Some(key(&t.dir.to_string_lossy())));
        assert_eq!(start_dir(r"\\wmhh-no-such-host-q\s\a.txt"), None);
        assert_eq!(start_dir("a.txt"), None);
    }
    #[test]
    fn keeps_the_users_spelling() {
        assert_eq!(rewrite(r"X:\가\a.pdf", r"C:\자료\가\a.pdf", r"C:\자료\나\a.pdf"), r"X:\나\a.pdf");
        assert_eq!(rewrite(r"X:\가\a.pdf", r"C:\자료\가\a.pdf", r"C:\딴곳\a.pdf"), r"C:\딴곳\a.pdf");
        assert_eq!(rewrite("c:/자료/가/a.pdf", r"C:\자료\가\a.pdf", r"C:\자료\b.pdf"), r"c:\자료\b.pdf");
        // 정션을 거친 링크: 정션 안에서 옮기면 정션 표기를 지킨다
        let t = T::new("junction");
        t.put("진짜/가/a.txt", "1");
        let ok = std::process::Command::new("cmd").args(["/c", "mklink", "/J", &t.p("이음"), &t.p("진짜")]).output().unwrap().status.success();
        assert!(ok);
        let a = t.p("이음\\가\\a.txt");
        t.scan(&[&a]);
        t.mv("진짜/가/a.txt", "진짜/나/a.txt");
        assert_eq!(t.scan(&[&a]), vec![(a, t.p("이음\\나\\a.txt"))]);
        let _ = fs::remove_dir(t.dir.join("이음"));
    }
    /// 재기: `cargo test --lib perf_link_scan -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn perf_link_scan() {
        let t = T::new("perf");
        let l: Vec<String> = (0..2000).map(|k| t.put(&format!("d{}/f{k}.hwpx", k % 100), "x")).collect();
        let run = |n: &str, l: &[String]| {
            let mut v: Vec<f64> = (0..5).map(|_| { let s = std::time::Instant::now(); scan_with(&file_of(&t.dir), l, &[], Duration::ZERO, now()); s.elapsed().as_secs_f64() * 1e3 }).collect();
            v.sort_by(|a, b| a.total_cmp(b));
            eprintln!("{n}: 가운데값 {:.0}ms · 가장 나쁨 {:.0}ms", v[2], v[4]);
        };
        run("링크 2,000개 모두 있음", &l);
        for k in 0..100 { t.mv(&format!("d{k}"), &format!("옮김/d{k}")); }
        run("링크 2,000개 모두 옮겨짐", &l);
    }
}
