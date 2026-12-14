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

/// Expands raw `{oX}` mana tokens and `CARDNAME` ability templates (using `Raw_CardDatabase_*.mtga`)
/// into runtime-ready rendered `(key, value)` pairs for `dict.bin`.
pub fn expand_for_runtime(
    base_pairs: &[(String, String)],
    game_dir: Option<&Path>,
) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(base_pairs.len() + 24_000);
    let mut lookup = HashMap::<&str, &str>::with_capacity(base_pairs.len());
    let mut seen_extra = HashSet::<String>::new();

    for (k, v) in base_pairs {
        out.push((k.clone(), v.clone()));
        lookup.insert(k.as_str(), v.as_str());
    }

    // 1. Expand `{oX}` -> `<sprite="SpriteSheet_ManaIcons" name="xX" color="#FFFFFF">`
    for (k, v) in base_pairs {
        if k.starts_with(rules::REGEX_PREFIX) || !k.contains("{o") {
            continue;
        }
        let nk = mana_to_sprite(k);
        if !lookup.contains_key(nk.as_str()) && seen_extra.insert(nk.clone()) {
            out.push((nk, mana_to_sprite(v)));
        }
    }

    // 2. Expand `CARDNAME` abilities per card using Raw_CardDatabase_*.mtga
    let Some(gdir) = game_dir else { return out };
    let Some(db_path) = find_card_db(gdir) else { return out };
    let Some(conn) = open_ro(&db_path) else { return out };

    let mut ab_texts: HashMap<i64, Vec<String>> = HashMap::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT a.Id, l.Loc FROM Abilities a JOIN Localizations_enUS l ON l.LocId = a.TextId WHERE l.Formatted IN (0, 1)",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
            for (aid, loc) in rows.flatten() {
                if loc.contains("CARDNAME") && lookup.contains_key(loc.as_str()) {
                    ab_texts.entry(aid).or_default().push(loc);
                }
            }
        }
    }
    if ab_texts.is_empty() {
        return out;
    }

    if let Ok(mut stmt) = conn.prepare(
        "SELECT l.Loc, cd.AbilityIds FROM Cards cd JOIN Localizations_enUS l ON l.LocId = cd.TitleId WHERE cd.AbilityIds IS NOT NULL AND cd.AbilityIds <> ''",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
            for (title_en, abids) in rows.flatten() {
                if title_en.is_empty() {
                    continue;
                }
                let title_ru = lookup.get(title_en.as_str()).copied().unwrap_or(title_en.as_str());
                for part in abids.replace(['[', ']'], "").split(',') {
                    let id_str = part.split(':').next().unwrap_or("").trim();
                    let Ok(aid) = id_str.parse::<i64>() else { continue };
                    let Some(texts) = ab_texts.get(&aid) else { continue };
                    for t_en in texts {
                        let Some(&t_ru) = lookup.get(t_en.as_str()) else { continue };
                        let ek = mana_to_sprite(&t_en.replace("CARDNAME", &title_en));
                        if !lookup.contains_key(ek.as_str()) && seen_extra.insert(ek.clone()) {
                            let ev = mana_to_sprite(&t_ru.replace("CARDNAME", title_ru));
                            out.push((ek, ev));
                        }
                    }
                }
            }
        }
    }

    // 3. Auto-resolve Formatted=1 `<nobr>`/`<i>`/`<b>` and Alchemy `<sprite="SpriteSheet_MiscIcons" name="arena_a">` variants
    const ARENA_A: &str = r#"<sprite="SpriteSheet_MiscIcons" name="arena_a">"#;
    let strip_fmt = |s: &str| -> String {
        s.replace("<nobr>", "")
            .replace("</nobr>", "")
            .replace("<i>", "")
            .replace("</i>", "")
            .replace("<b>", "")
            .replace("</b>", "")
    };
    if let Ok(mut stmt) = conn.prepare(
        "SELECT DISTINCT Loc FROM Localizations_enUS WHERE Formatted = 1",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for loc in rows.flatten() {
                if loc.is_empty() || lookup.contains_key(loc.as_str()) {
                    continue;
                }
                let plain = strip_fmt(&loc);
                let resolved = if let Some(&ru) = lookup.get(plain.as_str()) {
                    Some(ru.to_string())
                } else if let Some(rest) = plain.strip_prefix(ARENA_A) {
                    lookup.get(rest.trim()).map(|ru| format!("{}{}", ARENA_A, ru))
                } else {
                    None
                };
                if let Some(ru) = resolved {
                    if seen_extra.insert(loc.clone()) {
                        out.push((loc, ru));
                    }
                }
            }
        }
    }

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
    let candidates = [
        game_dir.join("MTGA_Data").join("Downloads").join("Raw"),
        game_dir.join("Contents").join("Resources").join("Data").join("Downloads").join("Raw"),
        game_dir.to_path_buf(),
    ];
    for dir in &candidates {
        if !dir.is_dir() {
            continue;
        }
        let mut best: Option<(u64, PathBuf)> = None;
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if name.starts_with(prefix) && name.ends_with(".mtga") {
                    let sz = e.metadata().map(|m| m.len()).unwrap_or(0);
                    if sz > 1024 && best.as_ref().map(|(b, _)| sz > *b).unwrap_or(true) {
                        best = Some((sz, p));
                    }
                }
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
    pairs: &HashMap<String, String>,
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

/// Extracts strings from `Raw_CardDatabase_*.mtga` for LLM translation.
pub fn export_for_translation(
    game_dir: &Path,
    existing: &HashMap<String, String>,
    opts: &ExportOptions,
) -> Result<Vec<UntranslatedItem>, String> {
    let db_path = find_card_db(game_dir)
        .ok_or_else(|| "База карт Raw_CardDatabase_*.mtga не найдена в папке игры".to_string())?;
    let conn = open_ro(&db_path).ok_or_else(|| "Не удалось открыть SQLite базу карт".to_string())?;

    let mut out = Vec::new();
    let mut seen = HashSet::<String>::new();

    const ARENA_A: &str = r#"<sprite="SpriteSheet_MiscIcons" name="arena_a">"#;
    let strip_fmt = |s: &str| -> String {
        s.replace("<nobr>", "")
            .replace("</nobr>", "")
            .replace("<i>", "")
            .replace("</i>", "")
            .replace("<b>", "")
            .replace("</b>", "")
    };

    let mut push = |id: String, kind: &str, en: String| {
        if rules::should_skip(&id, &en) {
            return;
        }
        if opts.only_missing {
            if existing.contains_key(&en) {
                return;
            }
            let plain = strip_fmt(&en);
            if existing.contains_key(&plain) {
                return;
            }
            if let Some(rest) = plain.strip_prefix(ARENA_A) {
                if existing.contains_key(rest.trim()) {
                    return;
                }
            }
        }
        if !seen.insert(en.clone()) {
            return;
        }
        let max_chars = rules::budget(&id, &en);
        out.push(UntranslatedItem {
            id,
            kind: kind.to_string(),
            en,
            max_chars,
        });
    };

    if opts.names {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT cd.TitleId, l.Loc FROM Cards cd JOIN Localizations_enUS l ON l.LocId = cd.TitleId",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
                for (tid, loc) in rows.flatten() {
                    push(format!("name:{}", tid), "название карты", loc);
                }
            }
        }
    }

    if opts.texts {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT a.TextId, l.Loc FROM Abilities a JOIN Localizations_enUS l ON l.LocId = a.TextId WHERE l.Formatted IN (0, 1)",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
                for (tid, loc) in rows.flatten() {
                    push(format!("text:{}", tid), "правила карты", loc);
                }
            }
        }
    }

    if opts.flavor {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT cd.FlavorId, l.Loc FROM Cards cd JOIN Localizations_enUS l ON l.LocId = cd.FlavorId WHERE cd.FlavorId > 0",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
                for (fid, loc) in rows.flatten() {
                    push(format!("flavor:{}", fid), "цитата карты", loc);
                }
            }
        }
    }

    if opts.ui {
        if let Some(ui_path) = find_ui_db(game_dir) {
            if let Some(ui_conn) = open_ro(&ui_path) {
                if let Ok(mut stmt) = ui_conn.prepare(
                    "SELECT Key, enUS FROM Loc WHERE enUS IS NOT NULL AND enUS <> ''",
                ) {
                    if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
                        for (k, loc) in rows.flatten() {
                            push(format!("ui:{}", k), "интерфейс", loc);
                        }
                    }
                }
            }
        }
        if let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT LocId, Loc FROM Localizations_enUS WHERE Formatted = 0",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
                for (lid, loc) in rows.flatten() {
                    push(format!("ui:{}", lid), "интерфейс", loc);
                }
            }
        }
    }

    Ok(out)
}
