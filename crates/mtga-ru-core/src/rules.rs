//! Translation validator & card-frame budget rules (exact port of Android `Rules.java`).

use regex::Regex;
use serde::Serialize;
use std::sync::OnceLock;

pub const CARD_WIDTH: usize = 38;
pub const CARD_LINES: usize = 3;
pub const REGEX_PREFIX: &str = "r:";
pub const FIT_SLACK: f64 = 1.3;
pub const FIT_EXTRA_LINES: usize = 2;

static TAG_RE: OnceLock<Regex> = OnceLock::new();
static MANA_RE: OnceLock<Regex> = OnceLock::new();
static NON_WORDS_RE: OnceLock<Regex> = OnceLock::new();
static PLACEHOLDER_RE: OnceLock<Regex> = OnceLock::new();

fn tag_re() -> &'static Regex {
    TAG_RE.get_or_init(|| Regex::new(r"<[^<>]{1,120}>").unwrap())
}
fn mana_re() -> &'static Regex {
    MANA_RE.get_or_init(|| Regex::new(r"\{[^}]{1,8}\}").unwrap())
}
fn non_words_re() -> &'static Regex {
    NON_WORDS_RE.get_or_init(|| Regex::new(r"<[^>]{1,80}>|\{[^}]{0,40}\}|\$/[^$]{1,200}\$").unwrap())
}
fn placeholder_re() -> &'static Regex {
    PLACEHOLDER_RE.get_or_init(|| Regex::new(r"\{[^}]{1,24}\}|%(?:\d+\$)?[sdif]").unwrap())
}

const JUNK: &[&str] = &[
    "terms of service", "terms and conditions", "privacy policy", "privacy notice",
    "end user license", "eula", "code of conduct", "terms of use", "cookie policy",
    "by clicking", "by using the service", "you agree", "governing law", "arbitration",
    "class action", "waive any right", "collect information about you", "personal data",
    "all rights reserved", "subject to change", "without notice",
    "copyright", "trademark", "©", "®", "™", "licensed", "license", "licence",
    "wizards of the coast", "hasbro", "third-party", "third party", "open source", "opensource",
    "unity technologies", "unreal engine", "patent", "credits", "special thanks",
    "build version", "server version", "compliance", "gdpr", "coppa", "california residents",
];

const JUNK_IDS: &[&str] = &[
    "/legal", "legal/", "eula", "privacy", "/credits", "credits/", "/license", "tos/",
    "/about", "about/", "/copyright", "acknowledg", "opensource", "/patent",
    "mainnav/countries/", "ui:fakething", "ui:font_",
];

const LANGUAGE_NAMES: &[&str] = &[
    "english", "deutsch", "français", "francais", "español", "espanol", "italiano",
    "português", "português brasileiro", "portugues brasileiro", "日本語", "한국어", "русский",
];

pub fn visible(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let no_tags = tag_re().replace_all(s, "");
    let compact_mana = mana_re().replace_all(&no_tags, "OO");
    compact_mana.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn budget(id: &str, en: &str) -> usize {
    let vis_len = visible(en).chars().count();
    if id.starts_with("name:") {
        ((vis_len as f64 * 1.8).round() as usize + 4).clamp(20, 50)
    } else if id.starts_with("text:") {
        let by_orig = (vis_len as f64 * 1.15).round() as usize + 4;
        let frame = CARD_LINES * CARD_WIDTH;
        if vis_len <= frame { by_orig.min(frame) } else { by_orig }
    } else {
        (vis_len + 8).max(8)
    }
}

pub fn lines(s: &str, width: usize) -> usize {
    let vis = visible(s);
    if vis.is_empty() {
        return 0;
    }
    let mut count = 1usize;
    let mut cur = 0usize;
    for word in vis.split(' ') {
        let w = word.chars().count();
        if cur == 0 {
            cur = w;
            while cur > width {
                count += 1;
                cur -= width;
            }
        } else if cur + 1 + w <= width {
            cur += 1 + w;
        } else {
            count += 1;
            cur = w;
            while cur > width {
                count += 1;
                cur -= width;
            }
        }
    }
    count
}

pub fn fits_ideal(id: &str, en: &str, ru: &str) -> bool {
    if !id.starts_with("text:") {
        return true;
    }
    let ru_len = visible(ru).chars().count();
    if ru_len > budget(id, en) + 2 {
        return false;
    }
    let allowed = CARD_LINES.max(lines(en, CARD_WIDTH));
    lines(ru, CARD_WIDTH) <= allowed + 1
}

pub fn fits_frame(id: &str, en: &str, ru: &str) -> bool {
    if !id.starts_with("text:") {
        return true;
    }
    let ru_len = visible(ru).chars().count();
    let max_len = (budget(id, en) as f64 * FIT_SLACK).round() as usize + 2;
    if ru_len > max_len {
        return false;
    }
    let allowed = CARD_LINES.max(lines(en, CARD_WIDTH));
    lines(ru, CARD_WIDTH) <= allowed + FIT_EXTRA_LINES
}

pub fn should_skip(id: &str, en: &str) -> bool {
    let t = en.trim();
    if t.is_empty() || t.len() > 1400 {
        return true;
    }
    let low = t.to_lowercase();
    if LANGUAGE_NAMES.contains(&low.as_str()) {
        return true;
    }
    if JUNK.iter().any(|j| low.contains(j)) {
        return true;
    }
    let id_low = id.to_ascii_lowercase();
    if JUNK_IDS.iter().any(|j| id_low.contains(j)) {
        return true;
    }
    // Check if there are actual Latin words after stripping tags/placeholders
    let stripped = non_words_re().replace_all(t, " ");
    let has_latin = stripped.chars().any(|c| c.is_ascii_alphabetic());
    let has_cyr = stripped.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    !has_latin || has_cyr
}

#[derive(Clone, Debug, Serialize)]
pub struct CheckIssue {
    pub en: String,
    pub ru: String,
    pub reason: String,
}

pub fn validate_pair(id: &str, en: &str, ru: &str) -> Result<(), String> {
    if en.starts_with(REGEX_PREFIX) {
        return Ok(());
    }
    let ru_t = ru.trim();
    if ru_t.is_empty() {
        return Err("пустой перевод".into());
    }
    // Must contain Cyrillic if original had Latin words
    let has_cyr = ru_t.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    if !has_cyr && en.chars().filter(|c| c.is_ascii_alphabetic()).count() >= 4 {
        return Err("нет кириллицы (осталось на английском)".into());
    }
    // Check brace/tag counts
    let en_l = en.matches('{').count();
    let en_r = en.matches('}').count();
    if ru_t.matches('{').count() != en_l || ru_t.matches('}').count() != en_r {
        return Err("не совпадает число фигурных скобок { }".into());
    }
    // Check placeholders & mana symbols preserved verbatim
    for m in placeholder_re().find_iter(en) {
        if !ru_t.contains(m.as_str()) {
            return Err(format!("потерян плейсхолдер {}", m.as_str()));
        }
    }
    if en.contains("CARDNAME") && !ru_t.contains("CARDNAME") {
        return Err("потерян CARDNAME".into());
    }
    if !fits_frame(id, en, ru_t) {
        return Err(format!(
            "не влезает в рамку ({} симв., {} строк)",
            visible(ru_t).chars().count(),
            lines(ru_t, CARD_WIDTH)
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize)]
pub struct ValidationReport {
    pub total: usize,
    pub checked: usize,
    pub ok: usize,
    pub issues: Vec<CheckIssue>,
}

pub fn validate_pack(pairs: &[(String, String)]) -> ValidationReport {
    let mut checked = 0usize;
    let mut ok = 0usize;
    let mut issues = Vec::new();

    for (en, ru) in pairs {
        if en.starts_with(REGEX_PREFIX) {
            continue;
        }
        checked += 1;
        match validate_pair("ui:", en, ru) {
            Ok(()) => ok += 1,
            Err(reason) => {
                if issues.len() < 200 {
                    issues.push(CheckIssue {
                        en: en.clone(),
                        ru: ru.clone(),
                        reason,
                    });
                }
            }
        }
    }
    ValidationReport {
        total: pairs.len(),
        checked,
        ok,
        issues,
    }
}
