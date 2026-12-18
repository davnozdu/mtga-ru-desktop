//! Журнал партий: где искать Player.log игры, чтение его кусками, хранилище журнала (ключ → JSON),
//! сведения о картах из базы игры и кэш картинок карт со Scryfall.
//!
//! Сам разбор лога делается на странице журнала (общий `matchlog.js` для ПК и Android). Здесь —
//! только экономный доступ к данным: файл читается с нужного смещения, ничего не опрашивается в фоне.
//! В лог попадает лишь то, что игра показывает игроку (скрытые карты соперника приходят без названия).

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

use crate::packs::PackPairs;
use crate::patcher;

/// Сколько архивных копий прошлых логов держать.
const KEEP_RAW: usize = 5;
/// Предел кэша картинок по умолчанию.
pub const IMG_CACHE_MAX: u64 = 200 * 1024 * 1024;
/// Самая длинная порция, которую отдаёт `read_range`.
pub const READ_MAX: u64 = 8 * 1024 * 1024;
const MARKERS: [&[u8]; 2] = [b"greToClientEvent", b"matchGameRoomStateChangedEvent"];

#[derive(Clone, Debug, Serialize)]
pub struct LogSource {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub size: u64,
    /// мс с 1970
    pub mtime: u64,
    #[serde(skip)]
    pub path: PathBuf,
}

fn mtime_ms(md: &fs::Metadata) -> u64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Папки, где MTGA пишет Player.log на этой системе.
pub fn log_dirs() -> Vec<PathBuf> {
    let home = patcher::home_dir();
    let mut out: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        if p.is_dir() && !out.contains(&p) {
            out.push(p);
        }
    };
    if let Some(d) = std::env::var_os("MTGA_RU_LOG_DIR") {
        add(PathBuf::from(d));
    }
    if cfg!(target_os = "macos") {
        add(home.join("Library/Logs/Wizards Of The Coast/MTGA"));
    } else if cfg!(target_os = "windows") {
        if let Some(up) = std::env::var_os("USERPROFILE") {
            add(PathBuf::from(up).join(r"AppData\LocalLow\Wizards Of The Coast\MTGA"));
        }
        if let Some(la) = std::env::var_os("LOCALAPPDATA") {
            if let Some(parent) = PathBuf::from(la).parent() {
                add(parent.join(r"LocalLow\Wizards Of The Coast\MTGA"));
            }
        }
    } else {
        // Steam (Proton): префикс игры в каждой библиотеке Steam
        for root in patcher::steam_roots() {
            for lib in patcher::find_steam_libraries(&root) {
                add(lib
                    .join("steamapps/compatdata")
                    .join(patcher::MTGA_STEAM_APPID)
                    .join("pfx/drive_c/users/steamuser/AppData/LocalLow/Wizards Of The Coast/MTGA"));
            }
        }
    }
    out
}

fn raw_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("journal").join("raw")
}

/// Источники для журнала: текущий и прошлый лог игры, плюс сохранённые копии прошлых логов.
pub fn log_sources(data_dir: &Path) -> Vec<LogSource> {
    let mut out = Vec::new();
    for (i, dir) in log_dirs().into_iter().enumerate() {
        for (name, tag) in [("Player.log", "player"), ("Player-prev.log", "prev")] {
            let p = dir.join(name);
            let Ok(md) = fs::metadata(&p) else { continue };
            if !md.is_file() {
                continue;
            }
            out.push(LogSource {
                id: if i == 0 { tag.to_string() } else { format!("{}{}", tag, i) },
                name: name.to_string(),
                kind: "player",
                size: md.len(),
                mtime: mtime_ms(&md),
                path: p,
            });
        }
    }
    if let Ok(rd) = fs::read_dir(raw_dir(data_dir)) {
        let mut raws: Vec<LogSource> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let name = p.file_name()?.to_str()?.to_string();
                if !(name.starts_with("prev-") && name.ends_with(".log")) {
                    return None;
                }
                let md = e.metadata().ok()?;
                Some(LogSource {
                    id: format!("raw-{}", &name[5..name.len() - 4]),
                    name: format!("копия прошлого лога {}", &name[5..name.len() - 4]),
                    kind: "player",
                    size: md.len(),
                    mtime: mtime_ms(&md),
                    path: p,
                })
            })
            .collect();
        raws.sort_by_key(|s| s.mtime);
        out.extend(raws);
    }
    // старые раньше новых: матчи в журнале идут по порядку
    out.sort_by_key(|s| if s.id.starts_with("raw-") { 0 } else if s.id.starts_with("prev") { 1 } else { 2 });
    out
}

/// Есть ли в файле события матча (читается не больше `limit` байт от конца).
fn has_markers(p: &Path) -> bool {
    let Ok(mut f) = fs::File::open(p) else { return false };
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = match f.read(&mut buf) {
            Ok(0) | Err(_) => return false,
            Ok(n) => n,
        };
        let chunk = &buf[..n];
        if MARKERS.iter().any(|m| chunk.windows(m.len()).any(|w| w == *m)) {
            return true;
        }
    }
}

/// Игра при запуске переименовывает Player.log в Player-prev.log, а прошлый prev теряется.
/// При старте лаунчера копируем prev с событиями матчей в свою папку (не больше `KEEP_RAW` копий),
/// чтобы матчи не пропали, если журнал не открывали между запусками игры.
pub fn archive_prev_log(data_dir: &Path) {
    let Some(dir) = log_dirs().into_iter().next() else { return };
    let prev = dir.join("Player-prev.log");
    let Ok(md) = fs::metadata(&prev) else { return };
    if md.len() < 1024 {
        return;
    }
    let stamp = mtime_ms(&md);
    let rd = raw_dir(data_dir);
    let target = rd.join(format!("prev-{}-{}.log", stamp, md.len()));
    if target.exists() || !has_markers(&prev) {
        return;
    }
    if fs::create_dir_all(&rd).is_err() {
        return;
    }
    let tmp = target.with_extension("tmp");
    if fs::copy(&prev, &tmp).is_ok() {
        let _ = fs::rename(&tmp, &target);
    }
    let mut all: Vec<(u64, PathBuf)> = fs::read_dir(&rd)
        .map(|r| {
            r.flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".log"))
                .map(|e| (e.metadata().map(|m| mtime_ms(&m)).unwrap_or(0), e.path()))
                .collect()
        })
        .unwrap_or_default();
    all.sort_by_key(|x| std::cmp::Reverse(x.0));
    for (_, p) in all.into_iter().skip(KEEP_RAW) {
        let _ = fs::remove_file(p);
    }
}

/// Кусок файла с `from` длиной до `max` байт и текущий размер файла.
pub fn read_range(path: &Path, from: u64, max: u64) -> Result<(Vec<u8>, u64), String> {
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let size = f.metadata().map_err(|e| e.to_string())?.len();
    if from >= size {
        return Ok((Vec::new(), size));
    }
    let len = max.min(READ_MAX).min(size - from);
    f.seek(SeekFrom::Start(from)).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; len as usize];
    let mut got = 0;
    while got < buf.len() {
        match f.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) => return Err(e.to_string()),
        }
    }
    buf.truncate(got);
    Ok((buf, size))
}

/* ------------------------------------------------------------------ хранилище журнала */

pub fn valid_key(k: &str) -> bool {
    !k.is_empty() && k.len() <= 80 && k.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_' || b.is_ascii_uppercase())
}

fn kv_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("journal").join("kv")
}

static KV_WRITE: Mutex<()> = Mutex::new(());

pub fn kv_read(data_dir: &Path, key: &str) -> Result<Option<Vec<u8>>, String> {
    if !valid_key(key) {
        return Err("недопустимый ключ".into());
    }
    match fs::read(kv_dir(data_dir).join(format!("{}.json", key))) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub fn kv_revision(value: Option<&[u8]>) -> String {
    use sha2::{Digest, Sha256};
    value.map(|v| hex::encode(Sha256::digest(v))).unwrap_or_else(|| "missing".into())
}

/// false — другой клиент успел изменить значение; клиент перечитает и повторит операцию.
pub fn kv_put(data_dir: &Path, key: &str, val: &[u8], expected: Option<&str>) -> Result<bool, String> {
    if !valid_key(key) {
        return Err("недопустимый ключ".into());
    }
    serde_json::from_slice::<serde_json::Value>(val).map_err(|e| format!("не JSON: {}", e))?;
    let _guard = KV_WRITE.lock().map_err(|e| e.to_string())?;
    if let Some(rev) = expected {
        if kv_revision(kv_read(data_dir, key)?.as_deref()) != rev {
            return Ok(false);
        }
    }
    let dir = kv_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("{}.tmp", key));
    fs::write(&tmp, val).map_err(|e| e.to_string())?;
    fs::rename(&tmp, dir.join(format!("{}.json", key))).map_err(|e| e.to_string())?;
    Ok(true)
}

pub fn kv_del(data_dir: &Path, key: &str) -> Result<(), String> {
    if !valid_key(key) {
        return Err("недопустимый ключ".into());
    }
    let _guard = KV_WRITE.lock().map_err(|e| e.to_string())?;
    match fs::remove_file(kv_dir(data_dir).join(format!("{}.json", key))) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn kv_list(data_dir: &Path, prefix: &str) -> Vec<String> {
    let Ok(rd) = fs::read_dir(kv_dir(data_dir)) else { return Vec::new() };
    let mut v: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".json").map(|s| s.to_string()))
        .filter(|k| k.starts_with(prefix))
        .collect();
    v.sort();
    v
}

/* ------------------------------------------------------------------ база карт */

fn open_ro(path: &Path) -> Option<Connection> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()
}

/// `o2oWoW` → `{2}{W}{W}`.
pub fn mana_text(s: &str) -> String {
    let mut out = String::new();
    for tok in s.split('o').filter(|t| !t.is_empty()) {
        let t = tok.trim_matches(|c| c == '(' || c == ')');
        out.push('{');
        out.push_str(t);
        out.push('}');
    }
    out
}

fn colors_of(colors_col: &str, mana: &str) -> String {
    let mut set = [false; 5];
    let order = ['W', 'U', 'B', 'R', 'G'];
    for p in colors_col.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()) {
        if let Ok(n) = p.parse::<usize>() {
            if (1..=5).contains(&n) {
                set[n - 1] = true;
            }
        }
    }
    if !set.iter().any(|x| *x) {
        for (i, c) in order.iter().enumerate() {
            if mana.contains(*c) {
                set[i] = true;
            }
        }
    }
    order.iter().zip(set.iter()).filter(|(_, on)| **on).map(|(c, _)| *c).collect()
}

struct Db {
    conn: Connection,
}

impl Db {
    fn open(game_dir: Option<&Path>) -> Option<Db> {
        let p = game_dir.and_then(crate::cards::find_card_db)?;
        open_ro(&p).map(|conn| Db { conn })
    }

    fn loc(&self, id: i64) -> Option<String> {
        if id <= 1 {
            return None;
        }
        self.conn
            .query_row("SELECT Loc FROM Localizations_enUS WHERE LocId = ?1 LIMIT 1", [id], |r| r.get::<_, String>(0))
            .ok()
            .filter(|t| !t.trim().is_empty())
    }

    /// Строка таблицы Cards по GrpId: столбцы читаются по именам — набор столбцов меняется между версиями игры.
    fn card_row(&self, grp: i64) -> Option<HashMap<String, String>> {
        let mut stmt = self.conn.prepare_cached("SELECT * FROM Cards WHERE GrpId = ?1 LIMIT 1").ok()?;
        let names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
        stmt.query_row([grp], |r| {
            let mut m = HashMap::new();
            for (i, n) in names.iter().enumerate() {
                let v: rusqlite::types::Value = r.get(i)?;
                let s = match v {
                    rusqlite::types::Value::Null => String::new(),
                    rusqlite::types::Value::Integer(x) => x.to_string(),
                    rusqlite::types::Value::Real(x) => x.to_string(),
                    rusqlite::types::Value::Text(t) => t,
                    rusqlite::types::Value::Blob(_) => String::new(),
                };
                m.insert(n.clone(), s);
            }
            Ok(m)
        })
        .ok()
    }

    fn info(&self, grp: i64, pairs: &PackPairs) -> Option<serde_json::Value> {
        let row = self.card_row(grp)?;
        let num = |k: &str| row.get(k).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        let s = |k: &str| row.get(k).cloned().unwrap_or_default();
        let en = self.loc(num("TitleId")).unwrap_or_default();
        let ty = self.loc(num("TypeTextId")).unwrap_or_default();
        let sub = self.loc(num("SubtypeTextId")).unwrap_or_default();
        let tr = |t: &str| pairs.get(t).cloned().unwrap_or_default();
        let type_en = if sub.is_empty() { ty.clone() } else { format!("{} — {}", ty, sub) };
        let ty_ru = {
            let a = tr(&ty);
            let b = tr(&sub);
            match (a.is_empty(), sub.is_empty() || b.is_empty()) {
                (true, _) => String::new(),
                (false, true) => a,
                (false, false) => format!("{} — {}", a, b),
            }
        };
        let mana_raw = s("OldSchoolManaText");
        let mut text: Vec<[String; 2]> = Vec::new();
        for a in s("AbilityIds").split(',') {
            if let Some(t) = a.split(':').nth(1).and_then(|x| x.trim().parse::<i64>().ok()) {
                if let Some(en) = self.loc(t) {
                    let en = crate::cards::strip_fmt(&en);
                    if !text.iter().any(|x| x[0] == en) {
                        let ru = tr(&en);
                        text.push([en, ru]);
                    }
                }
            }
        }
        Some(serde_json::json!({
            "en": en,
            "ru": tr(&en),
            "type": type_en,
            "typeRu": ty_ru,
            "mana": mana_text(&mana_raw),
            "colors": colors_of(&s("Colors"), &mana_raw),
            "set": s("ExpansionCode"),
            "num": s("CollectorNumber"),
            "rarity": s("Rarity"),
            "text": text,
        }))
    }
}

/// Сведения о картах по GrpId (`arena_id` у Scryfall): названия EN/RU, тип, стоимость, цвета, тексты способностей.
pub fn card_infos(game_dir: Option<&Path>, ids: &[i64], pairs: &PackPairs) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::new();
    let Some(db) = Db::open(game_dir) else { return out };
    for &g in ids.iter().take(400) {
        if let Some(v) = db.info(g, pairs) {
            out.insert(g.to_string(), v);
        }
    }
    out
}

/// Названия всех карт игры: английское → русское (пусто, если перевода нет). Для перевода колод.
pub fn names_map(game_dir: Option<&Path>, pairs: &PackPairs) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::new();
    let Some(db) = Db::open(game_dir) else { return out };
    let Ok(mut stmt) = db.conn.prepare(
        "SELECT DISTINCT l.Loc FROM Cards cd JOIN Localizations_enUS l ON l.LocId = cd.TitleId WHERE cd.IsToken = 0",
    ) else {
        return out;
    };
    if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
        for en in rows.flatten() {
            let ru = pairs.get(&en).cloned().unwrap_or_default();
            out.insert(en, serde_json::Value::String(ru));
        }
    }
    out
}

/// GrpId основной печати по английскому названию (0 — не найдено).
pub fn lookup_names(game_dir: Option<&Path>, names: &[String]) -> Vec<i64> {
    let Some(db) = Db::open(game_dir) else { return vec![0; names.len()] };
    names
        .iter()
        .map(|n| {
            db.conn
                .query_row(
                    "SELECT cd.GrpId FROM Cards cd JOIN Localizations_enUS l ON l.LocId = cd.TitleId \
                     WHERE l.Loc = ?1 AND cd.IsToken = 0 ORDER BY cd.IsPrimaryCard DESC, cd.GrpId DESC LIMIT 1",
                    [n],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
        })
        .collect()
}

/// Карты набора (по коду, например FDN) — коротко, для сборки колоды нейросетью.
pub fn set_cards(game_dir: Option<&Path>, code: &str, pairs: &PackPairs) -> Vec<serde_json::Value> {
    let Some(db) = Db::open(game_dir) else { return Vec::new() };
    let Ok(mut stmt) = db.conn.prepare(
        "SELECT MIN(cd.GrpId), l.Loc FROM Cards cd JOIN Localizations_enUS l ON l.LocId = cd.TitleId \
         WHERE upper(cd.ExpansionCode) = upper(?1) AND cd.IsToken = 0 GROUP BY l.Loc ORDER BY l.Loc LIMIT 600",
    ) else {
        return Vec::new();
    };
    let ids: Vec<i64> = stmt
        .query_map([code], |r| r.get::<_, i64>(0))
        .map(|r| r.flatten().collect())
        .unwrap_or_default();
    ids.into_iter()
        .filter_map(|g| db.info(g, pairs))
        .map(|v| {
            serde_json::json!({ "en": v["en"], "ru": v["ru"], "type": v["type"], "mana": v["mana"] })
        })
        .collect()
}

/* ------------------------------------------------------------------ картинки карт */

fn img_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("journal").join("img")
}

static IMG_BYTES: OnceLock<AtomicU64> = OnceLock::new();
static SCRYFALL_GATE: Mutex<Option<Instant>> = Mutex::new(None);

fn dir_size(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .map(|r| r.flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum())
        .unwrap_or(0)
}

/// Размер кэша картинок (считается один раз, дальше ведётся счётчиком).
pub fn img_cache_size(data_dir: &Path) -> u64 {
    IMG_BYTES.get_or_init(|| AtomicU64::new(dir_size(&img_dir(data_dir)))).load(Ordering::Relaxed)
}

pub fn img_cache_clear(data_dir: &Path) {
    let _ = fs::remove_dir_all(img_dir(data_dir));
    if let Some(c) = IMG_BYTES.get() {
        c.store(0, Ordering::Relaxed);
    }
}

/// Самые давно открытые картинки удаляются, пока кэш не станет меньше 90 % предела.
fn img_evict(dir: &Path, max: u64) {
    let mut files: Vec<(SystemTime, u64, PathBuf)> = fs::read_dir(dir)
        .map(|r| {
            r.flatten()
                .filter_map(|e| {
                    let m = e.metadata().ok()?;
                    m.is_file().then(|| (m.modified().unwrap_or(UNIX_EPOCH), m.len(), e.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort_by_key(|f| f.0);
    for (_, len, p) in files {
        if total <= max / 10 * 9 {
            break;
        }
        if fs::remove_file(&p).is_ok() {
            total -= len;
        }
    }
    if let Some(c) = IMG_BYTES.get() {
        c.store(total, Ordering::Relaxed);
    }
}

/// Не чаще одного запроса к api.scryfall.com в 100 мс (правило Scryfall).
fn scryfall_wait() {
    let mut g = SCRYFALL_GATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = *g {
        let since = t.elapsed();
        if since < Duration::from_millis(100) {
            std::thread::sleep(Duration::from_millis(100) - since);
        }
    }
    *g = Some(Instant::now());
}

fn fetch(url: &str) -> Result<Vec<u8>, String> {
    scryfall_wait();
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(20))
        .redirects(4)
        .build();
    let resp = agent
        .get(url)
        .set("User-Agent", &format!("mtga-ru-desktop/{}", crate::APP_VERSION))
        .set("Accept", "image/jpeg,image/*;q=0.9,*/*;q=0.5")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(c, _) => format!("HTTP {}", c),
            e => e.to_string(),
        })?;
    let ctype = resp.content_type().to_string();
    if !ctype.starts_with("image/") {
        return Err(format!("не картинка: {}", ctype));
    }
    let mut buf = Vec::new();
    resp.into_reader().take(4 * 1024 * 1024).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

fn enc(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{:02X}", b));
        }
    }
    o
}

/// Картинка карты: из кэша, иначе со Scryfall (по arena_id, затем по точному названию).
/// Неудачные попытки помнятся сутки, чтобы не дёргать Scryfall зря.
pub fn card_image(data_dir: &Path, grp: i64, name: &str, size: &str, max: u64) -> Result<Vec<u8>, String> {
    let version = if size == "n" { "normal" } else { "small" };
    let dir = img_dir(data_dir);
    let file = dir.join(format!("{}-{}.jpg", grp, &version[..1]));
    let miss = dir.join(format!("{}-{}.miss", grp, &version[..1]));
    if let Ok(b) = fs::read(&file) {
        // отметка «недавно нужна» — для вытеснения старых
        if let Ok(f) = fs::File::options().write(true).open(&file) {
            let _ = f.set_modified(SystemTime::now());
        }
        return Ok(b);
    }
    if let Ok(m) = fs::metadata(&miss) {
        if m.modified().ok().and_then(|t| t.elapsed().ok()).map(|d| d < Duration::from_secs(86400)).unwrap_or(false) {
            return Err("нет картинки".into());
        }
    }
    let mut res = if grp > 0 {
        fetch(&format!("https://api.scryfall.com/cards/arena/{}?format=image&version={}", grp, version))
    } else {
        Err("нет id".into())
    };
    if res.is_err() && !name.trim().is_empty() {
        res = fetch(&format!("https://api.scryfall.com/cards/named?exact={}&format=image&version={}", enc(name.trim()), version));
    }
    let _ = fs::create_dir_all(&dir);
    match res {
        Ok(b) => {
            let counter = IMG_BYTES.get_or_init(|| AtomicU64::new(dir_size(&dir)));
            if fs::write(&file, &b).is_ok() {
                let total = counter.fetch_add(b.len() as u64, Ordering::Relaxed) + b.len() as u64;
                if total > max {
                    img_evict(&dir, max);
                }
            }
            Ok(b)
        }
        Err(e) => {
            let _ = fs::write(&miss, b"");
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mana() {
        assert_eq!(mana_text("o2oWoW"), "{2}{W}{W}");
        assert_eq!(mana_text(""), "");
        assert_eq!(colors_of("", "o1oUoB"), "UB");
        assert_eq!(colors_of("1,5", ""), "WG");
    }

    #[test]
    fn keys() {
        assert!(valid_key("m-123abc"));
        assert!(!valid_key("../x"));
        assert!(!valid_key(""));
    }

    #[test]
    fn kv_roundtrip() {
        let d = std::env::temp_dir().join(format!("mtga-ru-kv-{}", std::process::id()));
        kv_put(&d, "index", b"[1,2]", None).unwrap();
        assert_eq!(kv_read(&d, "index").unwrap().unwrap(), b"[1,2]");
        let revision = kv_revision(Some(b"[1,2]"));
        assert!(kv_put(&d, "index", b"[1,2,3]", Some(&revision)).unwrap());
        assert!(!kv_put(&d, "index", b"[4]", Some(&revision)).unwrap());
        assert_eq!(kv_read(&d, "index").unwrap().unwrap(), b"[1,2,3]");
        assert!(kv_put(&d, "bad", b"{not json", None).is_err());
        assert_eq!(kv_list(&d, "in"), vec!["index".to_string()]);
        kv_del(&d, "index").unwrap();
        assert!(kv_read(&d, "index").unwrap().is_none());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn range() {
        let p = std::env::temp_dir().join(format!("mtga-ru-range-{}.log", std::process::id()));
        fs::write(&p, b"0123456789").unwrap();
        let (b, s) = read_range(&p, 3, 4).unwrap();
        assert_eq!((b.as_slice(), s), (&b"3456"[..], 10));
        let (b, _) = read_range(&p, 20, 4).unwrap();
        assert!(b.is_empty());
        let _ = fs::remove_file(p);
    }
}
