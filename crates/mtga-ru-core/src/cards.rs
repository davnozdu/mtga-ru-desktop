//! MTG Arena SQLite card & localization database reader (`Raw_CardDatabase_*.mtga`).
//!
//! Used for:
//! - Searching cards by English or Russian name for manual editing
//! - Extracting untranslated strings (UI, card names, card text, flavor) for LLM translation

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

use crate::rules;

static MANA_TOKEN_RE: OnceLock<Regex> = OnceLock::new();

/// Converts `{o8}`, `{oT}`, `{o1oB}`, `{o2oR}` into MTGA's TMP sprite tags:
/// `<sprite="SpriteSheet_ManaIcons" name="x1" color="#FFFFFF"><sprite="SpriteSheet_ManaIcons" name="xB" color="#FFFFFF">`.
pub fn mana_to_sprite(s: &str) -> String {
    if !s.contains("{o") {
        return s.to_string();
    }
    let re = MANA_TOKEN_RE.get_or_init(|| Regex::new(r"\{o([A-Za-z0-9/o]+)\}").unwrap());
    re.replace_all(s, |caps: &regex::Captures| {
        let mut out = String::new();
        for part in caps[1].split('o') {
            if part.is_empty() {
                continue;
            }
            let code = part.replace('/', "");
            out.push_str(&format!(
                r##"<sprite="SpriteSheet_ManaIcons" name="x{}" color="#FFFFFF">"##,
                code
            ));
        }
        out
    })
    .into_owned()
}

/// Prefix of a rebalanced Alchemy card title.
pub const ARENA_A: &str = r#"<sprite="SpriteSheet_MiscIcons" name="arena_a">"#;

/// Strips `<nobr>`, `<i>`, `<b>` — markup of the `Formatted = 1` variant.
pub fn strip_fmt(s: &str) -> String {
    s.replace("<nobr>", "")
        .replace("</nobr>", "")
        .replace("<i>", "")
        .replace("</i>", "")
        .replace("<b>", "")
        .replace("</b>", "")
}

/// Same as Android `Cards.parseAbilityIds`: `"123:4,567"` / `"[1,2]"` → `[123, 567]`, at most 40, no repeats.
pub fn parse_ability_ids(ids: &str) -> Vec<i64> {
    static SPLIT: OnceLock<Regex> = OnceLock::new();
    let split = SPLIT.get_or_init(|| Regex::new(r"[,;\s]+").unwrap());
    let cleaned = ids.replace(['[', ']', '"'], "");
    let mut out = Vec::new();
    for part in split.split(&cleaned) {
        if out.len() >= 40 {
            break;
        }
        let p = part.trim();
        let p = p.split(':').next().unwrap_or("").trim();
        if p.is_empty() {
            continue;
        }
        if let Ok(id) = p.parse::<i32>() {
            let id = id as i64;
            if id > 0 && !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

/// What to read from the card database for expansion (same as Android `DictBin.CardDbPlan`).
#[derive(Default)]
struct CardDbPlan {
    /// abilityId → English ability texts containing CARDNAME (query order)
    abilities: HashMap<i64, Vec<String>>,
    /// (card title, ability ids with CARDNAME)
    cards: Vec<(String, Vec<i64>)>,
    /// `Formatted = 1` strings that differ from the plain variant by markup or the Alchemy prefix
    formatted: Vec<String>,
}

fn read_plan(db_path: &Path) -> CardDbPlan {
    let mut plan = CardDbPlan::default();
    let Some(conn) = open_ro(db_path) else { return plan };
    if let Ok(mut stmt) = conn.prepare(
        "select a.Id, l.Loc from Abilities a join Localizations_enUS l on l.LocId = a.TextId where l.Formatted in (0, 1)",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))) {
            for (aid, loc) in rows.flatten() {
                let Some(loc) = loc else { continue };
                if !loc.contains("CARDNAME") {
                    continue;
                }
                let list = plan.abilities.entry(aid).or_default();
                if !list.contains(&loc) {
                    list.push(loc);
                }
            }
        }
    }
    if !plan.abilities.is_empty() {
        if let Ok(mut stmt) = conn.prepare(
            "select l.Loc, cd.AbilityIds from Cards cd join Localizations_enUS l on l.LocId = cd.TitleId where cd.AbilityIds is not null and cd.AbilityIds <> ''",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))) {
                for (title, ab) in rows.flatten() {
                    let Some(title) = title.filter(|t| !t.is_empty()) else { continue };
                    let ids: Vec<i64> = parse_ability_ids(ab.as_deref().unwrap_or(""))
                        .into_iter()
                        .filter(|a| plan.abilities.contains_key(a))
                        .collect();
                    if !ids.is_empty() {
                        plan.cards.push((title, ids));
                    }
                }
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare("select distinct Loc from Localizations_enUS where Formatted = 1") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, Option<String>>(0)) {
            for loc in rows.flatten().flatten() {
                if loc.is_empty() {
                    continue;
                }
                let plain = strip_fmt(&loc);
                if plain == loc && !plain.starts_with(ARENA_A) {
                    continue;
                }
                plan.formatted.push(loc);
            }
        }
    }
    plan
}

/// Extra pairs the game actually prints (exact port of Android `DictBin.expand`, byte-identical
/// `dict.bin` with `tools/build_dict_bin.py --db`):
/// 1. `{oX}` → `<sprite="SpriteSheet_ManaIcons" name="xX" color="#FFFFFF">`;
/// 2. `CARDNAME` → the real title of every card with that ability;
/// 3. `Formatted = 1` variants (`<nobr>`/`<i>`/`<b>`, Alchemy prefix) of already translated strings.
///
/// Pairs whose key is already in the pack and repeats are not added.
pub fn expand_pairs(base_pairs: &[(String, String)], card_db: Option<&Path>) -> Vec<(String, String)> {
    let mut lookup = HashMap::<&str, &str>::with_capacity(base_pairs.len());
    let mut mana = Vec::<(&str, &str)>::new();
    for (k, v) in base_pairs {
        if k.is_empty() || v.is_empty() || k.starts_with(rules::REGEX_PREFIX) {
            continue;
        }
        lookup.insert(k.as_str(), v.as_str()); // last value wins, like the Android map
        if k.contains("{o") {
            mana.push((k.as_str(), v.as_str()));
        }
    }
    let mut out = Vec::new();
    let mut seen = HashSet::<String>::new();
    let mut add = |out: &mut Vec<(String, String)>, k: String, v: String| {
        if k.is_empty() || v.is_empty() || lookup.contains_key(k.as_str()) || !seen.insert(k.clone()) {
            return;
        }
        out.push((k, v));
    };

    for (k, v) in &mana {
        add(&mut out, mana_to_sprite(k), mana_to_sprite(v));
    }
    let Some(db) = card_db else { return out };
    let plan = read_plan(db);

    for (title_en, ids) in &plan.cards {
        let title_ru = lookup.get(title_en.as_str()).copied().filter(|s| !s.is_empty()).unwrap_or(title_en);
        for aid in ids {
            for t_en in &plan.abilities[aid] {
                let Some(&t_ru) = lookup.get(t_en.as_str()) else { continue };
                add(
                    &mut out,
                    mana_to_sprite(&t_en.replace("CARDNAME", title_en)),
                    mana_to_sprite(&t_ru.replace("CARDNAME", title_ru)),
                );
            }
        }
    }

    for loc in &plan.formatted {
        if lookup.contains_key(loc.as_str()) {
            continue; // this variant is already translated in the pack
        }
        let plain = strip_fmt(loc);
        if let Some(&ru) = lookup.get(plain.as_str()) {
            add(&mut out, loc.clone(), ru.to_string());
        } else if let Some(rest) = plain.strip_prefix(ARENA_A) {
            if let Some(&base_ru) = lookup.get(rest.trim()) {
                add(&mut out, loc.clone(), format!("{}{}", ARENA_A, base_ru));
            }
        }
    }
    out
}

/// Pack pairs plus [`expand_pairs`] — ready for `dict.bin`.
pub fn expand_for_runtime(base_pairs: &[(String, String)], game_dir: Option<&Path>) -> Vec<(String, String)> {
    let db = game_dir.and_then(find_card_db);
    let extra = expand_pairs(base_pairs, db.as_deref());
    let mut out = Vec::with_capacity(base_pairs.len() + extra.len());
    out.extend_from_slice(base_pairs);
    out.extend(extra);
    out
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CardEntry {
    pub grp_id: i64,
    pub en: String,
    pub ru: String,
    pub kind: String,
    pub title: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UntranslatedItem {
    pub id: String,
    pub kind: String,
    pub en: String,
    pub max_chars: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ExportOptions {
    pub ui: bool,
    pub names: bool,
    pub texts: bool,
    pub flavor: bool,
    pub only_missing: bool,
}

fn find_raw_db(game_dir: &Path, prefix: &str) -> Option<PathBuf> {
    let raw = |d: &Path| d.join("MTGA_Data").join("Downloads").join("Raw");
    let mut candidates = vec![
        raw(game_dir),
        game_dir.join("Contents").join("Resources").join("Data").join("Downloads").join("Raw"),
    ];
    // macOS Steam/Epic: game_dir = …/MTGA/MTGA.app, базы — в …/MTGA/MTGA_Data/Downloads/Raw
    if let Some(parent) = game_dir.parent() {
        candidates.push(raw(parent));
    }
    candidates.push(game_dir.to_path_buf());
    for dir in &candidates {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        // после обновления игры старая база может остаться: берём самую свежую
        let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
        for e in rd.flatten() {
            let p = e.path();
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !(name.starts_with(prefix) && name.ends_with(".mtga")) {
                continue;
            }
            let Ok(md) = e.metadata() else { continue };
            if md.len() <= 1024 {
                continue;
            }
            let t = md.modified().unwrap_or(std::time::UNIX_EPOCH);
            if best.as_ref().map(|(b, _)| t > *b).unwrap_or(true) {
                best = Some((t, p));
            }
        }
        if let Some((_, path)) = best {
            return Some(path);
        }
    }
    None
}

/// Finds the newest `Raw_CardDatabase_*.mtga` inside the MTGA install dir.
pub fn find_card_db(game_dir: &Path) -> Option<PathBuf> {
    find_raw_db(game_dir, "Raw_CardDatabase")
}

/// Finds the newest `Raw_ClientLocalization_*.mtga` inside the MTGA install dir.
pub fn find_ui_db(game_dir: &Path) -> Option<PathBuf> {
    find_raw_db(game_dir, "Raw_ClientLocalization")
}

fn open_ro(path: &Path) -> Option<Connection> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()
}

/// Searches active translation pairs + MTGA card database by Russian or English substring.
pub fn search_cards(
    game_dir: Option<&Path>,
    pairs: &crate::packs::PackPairs,
    query: &str,
    limit: usize,
) -> Vec<CardEntry> {
    let q = query.trim().to_lowercase();
    if q.chars().count() < 2 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = HashSet::<String>::new();

    // 1. Search by Russian translation & English key in active pack
    for (en, ru) in pairs {
        if en.starts_with(rules::REGEX_PREFIX) {
            continue;
        }
        if ru.to_lowercase().contains(&q) || en.to_lowercase().contains(&q) {
            if seen.insert(en.clone()) {
                out.push(CardEntry {
                    grp_id: 0,
                    en: en.clone(),
                    ru: ru.clone(),
                    kind: "dict".into(),
                    title: en.clone(),
                });
                if out.len() >= limit {
                    break;
                }
            }
        }
    }

    // 2. Also search Raw_CardDatabase for untranslated English card titles
    if let Some(gdir) = game_dir {
        if let Some(db_path) = find_card_db(gdir) {
            if let Some(conn) = open_ro(&db_path) {
                let like = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT DISTINCT cd.GrpId, l.Loc \
                     FROM Cards cd JOIN Localizations_enUS l ON l.LocId = cd.TitleId \
                     WHERE lower(l.Loc) LIKE ?1 ESCAPE '\\' \
                     ORDER BY length(l.Loc) LIMIT ?2",
                ) {
                    if let Ok(rows) = stmt.query_map((like, limit as i64), |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                    }) {
                        for row in rows.flatten() {
                            let (grp_id, en) = row;
                            if seen.insert(en.clone()) {
                                let ru = pairs.get(&en).cloned().unwrap_or_default();
                                out.push(CardEntry {
                                    grp_id,
                                    en: en.clone(),
                                    ru,
                                    kind: "name".into(),
                                    title: en,
                                });
                                if out.len() >= limit * 2 {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    out
}

/// Key normalization used to decide whether a string is already translated (Android `Export.norm`):
/// tags → space, whitespace collapsed, trimmed, lowercase.
pub fn norm_key(s: &str) -> String {
    static TAG: OnceLock<Regex> = OnceLock::new();
    let no_tags = TAG.get_or_init(|| Regex::new(r"<[^<>]{1,120}>").unwrap()).replace_all(s, " ");
    no_tags.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Human label of the string kind by id prefix (sent to the model).
pub fn kind_label(id: &str) -> &'static str {
    if id.starts_with("name:") {
        "название карты"
    } else if id.starts_with("text:") {
        "правила карты"
    } else {
        "интерфейс"
    }
}

const TEXTS_SQL: &str = "select LocId, Loc from Localizations_enUS l where Formatted in (0, 1) and Loc is not null and Loc <> '' \
     and (Formatted = 0 or not exists (select 1 from Localizations_enUS z where z.LocId = l.LocId and z.Formatted = 0))";

/// English text → kind ("ui", "name", "text") from the game databases, so the validator checks the
/// card frame only on rules text (Android `Export.kindIndex`). Empty when the game is not found.
pub fn kind_index(game_dir: Option<&Path>) -> HashMap<String, &'static str> {
    let mut out = HashMap::new();
    let Some(gdir) = game_dir else { return out };
    if let Some(conn) = find_ui_db(gdir).and_then(|p| open_ro(&p)) {
        if let Ok(mut st) = conn.prepare("select enUS from Loc where enUS is not null and enUS <> ''") {
            if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) {
                for en in rows.flatten() {
                    out.insert(en, "ui");
                }
            }
        }
    }
    if let Some(conn) = find_card_db(gdir).and_then(|p| open_ro(&p)) {
        if let Ok(mut st) = conn.prepare(
            "select distinct l.Loc from Cards cd join Localizations_enUS l on l.LocId = cd.TitleId where l.Loc is not null and l.Loc <> ''",
        ) {
            if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) {
                for en in rows.flatten() {
                    out.insert(en, "name");
                }
            }
        }
        if let Ok(mut st) = conn.prepare(TEXTS_SQL) {
            if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(1)) {
                for en in rows.flatten() {
                    out.insert(en, "text");
                }
            }
        }
    }
    out
}

/// Strings for LLM translation: everything not in the active pack (`only_missing`) or everything
/// (port of Android `Export.missing`). Matching against the pack is by normalized key, so a
/// translation of the plain or `<nobr>` variant counts for both. Texts are `Formatted = 0`, or
/// `Formatted = 1` when a string has only that variant (~47k texts of new cards).
pub fn export_for_translation<'a, I>(
    game_dir: &Path,
    existing_keys: I,
    opts: &ExportOptions,
) -> Result<Vec<UntranslatedItem>, String>
where
    I: IntoIterator<Item = &'a String>,
{
    let ui_db = find_ui_db(game_dir);
    let card_db = find_card_db(game_dir);
    if ui_db.is_none() && card_db.is_none() {
        return Err("Базы игры Raw_ClientLocalization / Raw_CardDatabase не найдены в папке MTG Arena".into());
    }
    let mut seen = HashSet::<String>::new();
    if opts.only_missing {
        for k in existing_keys {
            if !k.starts_with(rules::REGEX_PREFIX) {
                seen.insert(norm_key(k));
            }
        }
    }
    let mut all: Vec<(String, String)> = Vec::new();
    let mut push = |id: String, en: String, seen: &mut HashSet<String>| {
        if rules::skip(&id, &en) || !seen.insert(norm_key(&en)) {
            return;
        }
        all.push((id, en));
    };

    if let Some(conn) = ui_db.as_deref().and_then(open_ro) {
        let mut st = conn
            .prepare("select Key, enUS from Loc where enUS is not null and enUS <> ''")
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;
        for (key, en) in rows.flatten() {
            push(format!("ui:{}", key), en, &mut seen);
        }
    }
    if let Some(conn) = card_db.as_deref().and_then(open_ro) {
        {
            let mut st = conn
                .prepare("select distinct cd.GrpId, l.Loc from Cards cd join Localizations_enUS l on l.LocId = cd.TitleId where l.Loc is not null and l.Loc <> ''")
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| e.to_string())?;
            for (grp, en) in rows.flatten() {
                push(format!("name:{}", grp), en, &mut seen);
            }
        }
        // flavor (art quotes) — a third of all texts; translated only on request
        let mut flavor_ids = HashSet::<i64>::new();
        if !opts.flavor {
            if let Ok(mut st) = conn.prepare("select distinct FlavorTextId from Cards where FlavorTextId > 0") {
                if let Ok(rows) = st.query_map([], |r| r.get::<_, i64>(0)) {
                    flavor_ids.extend(rows.flatten());
                }
            }
        }
        let mut st = conn.prepare(TEXTS_SQL).map_err(|e| e.to_string())?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;
        for (lid, en) in rows.flatten() {
            if flavor_ids.contains(&lid) {
                continue;
            }
            push(format!("text:{}", lid), en, &mut seen);
        }
    }

    Ok(all
        .into_iter()
        .filter(|(id, _)| {
            if id.starts_with("ui:") {
                opts.ui
            } else if id.starts_with("name:") {
                opts.names
            } else {
                opts.texts
            }
        })
        .map(|(id, en)| {
            let max_chars = rules::budget(&id, &en);
            UntranslatedItem {
                kind: kind_label(&id).to_string(),
                id,
                en,
                max_chars,
            }
        })
        .collect())
}
