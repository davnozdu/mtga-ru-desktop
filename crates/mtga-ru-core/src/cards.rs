//! MTG Arena SQLite card & localization database reader (`Raw_CardDatabase_*.mtga`).
//!
//! Used for:
//! - Searching cards by English or Russian name for manual editing
//! - Extracting untranslated strings (UI, card names, card text, flavor) for LLM translation

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::rules;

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

    let mut push = |id: String, kind: &str, en: String| {
        if rules::should_skip(&id, &en) {
            return;
        }
        if opts.only_missing && existing.contains_key(&en) {
            return;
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
