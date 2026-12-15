//! Translation validator & card-frame budget rules — port of Android `Rules.java`
//! (mtga-ru-launcher). Lengths are counted in UTF-16 units, like Java `String.length()`.

use std::collections::BTreeMap;

use regex::Regex;
use serde::Serialize;
use std::sync::OnceLock;

/// Card text line width at normal font and number of lines in the card frame.
pub const CARD_WIDTH: usize = 38;
pub const CARD_LINES: usize = 3;
pub const CARD_WIDTH_NOTE: &str = "3 строки по 38 символов";
/// Pack key with this prefix is a regex (`r:"…"` from XUnity); the value is a replacement with `$1`.
pub const REGEX_PREFIX: &str = "r:";
/// Slack over the ideal budget: in game such text is squeezed by the auto-fit font (down to ~70%).
pub const FIT_SLACK: f64 = 1.3;
pub const FIT_EXTRA_LINES: usize = 2;

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}
static TAG_RE: OnceLock<Regex> = OnceLock::new();
static MANA_RE: OnceLock<Regex> = OnceLock::new();
static NON_WORDS_RE: OnceLock<Regex> = OnceLock::new();
static ID_LIKE_RE: OnceLock<Regex> = OnceLock::new();
static QUERY_RE: OnceLock<Regex> = OnceLock::new();
static MANA_SYM_RE: OnceLock<Regex> = OnceLock::new();
static GROUP_REF_RE: OnceLock<Regex> = OnceLock::new();

/// Java `\s` (ASCII whitespace only).
fn java_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r')
}

fn jlen(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Visible text on the card without rich-text tags (a mana symbol counts as 2 chars).
pub fn visible(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let no_tags = re(&TAG_RE, r"<[^<>]{1,120}>").replace_all(s, "");
    let compact = re(&MANA_RE, r"\{[^}]{1,8}\}").replace_all(&no_tags, "OO");
    let mut out = String::with_capacity(compact.len());
    let mut pend = false;
    for c in compact.chars() {
        if java_ws(c) {
            pend = !out.is_empty();
            continue;
        }
        if pend {
            out.push(' ');
            pend = false;
        }
        out.push(c);
    }
    out
}

fn vis_len(s: &str) -> usize {
    jlen(&visible(s))
}

/* ------------------------------------------------------------ budget and frame */

pub fn budget(id: &str, en: &str) -> usize {
    let v = vis_len(en) as f64;
    if id.starts_with("name:") {
        // Russian card names are usually 1.5–2× longer than English; the title is squeezed by auto-fit
        return ((v * 1.8).round() as usize + 4).clamp(20, 50);
    }
    if id.starts_with("text:") {
        let by_original = (v * 1.15).round() as usize + 4;
        let frame = CARD_LINES * CARD_WIDTH;
        return if (v as usize) <= frame { by_original.min(frame) } else { by_original };
    }
    (v as usize + 8).max(8)
}

/// How many lines visible text takes with word wrap in a frame of `width`.
pub fn lines(s: &str, width: usize) -> usize {
    let vis = visible(s);
    if vis.is_empty() {
        return 0;
    }
    let mut count = 1usize;
    let mut cur = 0usize;
    for word in vis.split(' ') {
        let w = jlen(word);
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

/// Ideal: fits the frame at normal font. This is what the model is asked for.
pub fn fits_ideal(id: &str, en: &str, ru: &str) -> bool {
    if !id.starts_with("text:") {
        return true;
    }
    if vis_len(ru) > budget(id, en) + 2 {
        return false;
    }
    let allowed = CARD_LINES.max(lines(en, CARD_WIDTH));
    lines(ru, CARD_WIDTH) <= allowed + 1
}

/// Acceptable: fits the frame with a smaller font. Longer — rejected.
pub fn fits_frame(id: &str, en: &str, ru: &str) -> bool {
    if !id.starts_with("text:") {
        return true;
    }
    // fits the 3×38 frame at normal font — length relative to the original no longer matters
    if lines(ru, CARD_WIDTH) <= CARD_LINES {
        return true;
    }
    if vis_len(ru) as f64 > (budget(id, en) as f64 * FIT_SLACK).round() + 2.0 {
        return false;
    }
    let allowed = CARD_LINES.max(lines(en, CARD_WIDTH));
    lines(ru, CARD_WIDTH) <= allowed + FIT_EXTRA_LINES
}

/* ------------------------------------------------------------ what we don't translate */

/// Legal texts and other boilerplate: not translated and not shown as "untranslated".
const JUNK: &[&str] = &[
    "terms of service", "terms and conditions", "privacy policy", "privacy notice",
    "end user license", "eula", "code of conduct", "terms of use", "cookie policy",
    "by clicking", "by using the service", "you agree", "governing law", "arbitration",
    "class action", "waive any right", "collect information about you", "personal data",
    "all rights reserved", "subject to change", "without notice",
    "copyright", "trademark", "\u{00a9}", "\u{00ae}", "\u{2122}", "licensed", "license", "licence",
    "wizards of the coast", "hasbro", "third-party", "third party", "open source", "opensource",
    "unity technologies", "unreal engine", "patent", "eula", "credits", "special thanks",
    "build version", "server version", "compliance", "gdpr", "coppa", "california residents",
];

/// Keys we also skip: license, credits, version screens. Unlike Android, Xsolla purchase
/// strings are translated: on PC/Mac the store goes through Xsolla. Apple (iOS) is skipped.
const JUNK_IDS: &[&str] = &[
    "/legal", "legal/", "eula", "privacy", "/credits", "credits/", "/license", "tos/",
    "/about", "about/", "/copyright", "acknowledg", "opensource", "/patent",
    "ui:apple/",
    "mainnav/countries/", "ui:fakething", "ui:font_",
];

/// Language names in the language menu are written in that language — not translated.
const LANGUAGE_NAMES: &[&str] = &[
    "english", "deutsch", "français", "francais", "español", "espanol", "italiano",
    "português", "português brasileiro", "portugues brasileiro", "日本語", "한국어", "русский",
];

pub fn skip(id: &str, en: &str) -> bool {
    if skip_text(en) {
        return true;
    }
    let low = id.to_lowercase();
    JUNK_IDS.iter().any(|j| low.contains(j))
}

/// Kept for compatibility with older callers.
pub fn should_skip(id: &str, en: &str) -> bool {
    skip(id, en)
}

pub fn skip_text(en: &str) -> bool {
    let t = en.trim_matches(|c: char| c <= ' ');
    if jlen(t) < 2 {
        return true;
    }
    if LANGUAGE_NAMES.contains(&t.to_lowercase().as_str()) {
        return true;
    }
    // smileys, "{x}/{y}", "$/MainNav/...$", "<Event Name>", "t:cat c<=WGB" — no words to translate
    let words = re(&NON_WORDS_RE, r"<[^>]{1,80}>|\{[^}]{0,40}\}|\$/[^$]{1,200}\$").replace_all(t, " ");
    if words.chars().filter(|c| c.is_alphabetic()).count() < 2 {
        return true;
    }
    if (re(&ID_LIKE_RE, r"^[a-z]{1,3}:\S.*$").is_match(t) && !t.contains(' '))
        || re(&QUERY_RE, r"(?i)^t:\w+.*[<>=].*$").is_match(t)
    {
        return true;
    }
    if jlen(t) > 600 {
        return true;
    }
    if t.contains("http://") || t.contains("https://") {
        return true;
    }
    let low = t.to_lowercase();
    JUNK.iter().any(|j| low.contains(j))
}

/* ------------------------------------------------------------ pair check */

/// Checks one pair. `Err(reason)` — rejected.
pub fn check(id: &str, en: &str, ru: &str) -> Result<(), String> {
    if en.trim().is_empty() {
        return Err("пустой оригинал".into());
    }
    if ru.trim().is_empty() {
        return Err("пустой перевод".into());
    }
    if let Some(pat) = en.strip_prefix(REGEX_PREFIX) {
        return check_regex(pat, ru);
    }
    if ru.trim() == en.trim() {
        return Err("перевод совпадает с оригиналом".into());
    }
    if has_mojibake(ru) {
        return Err("битая кодировка в переводе".into());
    }
    if visible(en).chars().any(|c| c.is_alphabetic()) && !has_cyrillic(ru) {
        return Err("в переводе нет кириллицы".into());
    }
    if count(en, '{') != count(ru, '{') || count(en, '}') != count(ru, '}') {
        return Err("не совпало число {…}-плейсхолдеров".into());
    }
    if en.matches("CARDNAME").count() != ru.matches("CARDNAME").count() {
        return Err("потерян плейсхолдер CARDNAME (имя карты)".into());
    }
    // <nobr> in the original only keeps a hyphenated word together; Russian may not need it
    let (en_t, ru_t) = (no_nobr(en), no_nobr(ru));
    if count(&en_t, '<') != count(&ru_t, '<') || count(&en_t, '>') != count(&ru_t, '>') {
        return Err("не совпало число rich-text тегов".into());
    }
    if count(en, '~') != count(ru, '~') {
        return Err("потерян или добавлен символ ~".into());
    }
    let (me, mr) = (mana_symbols(en), mana_symbols(ru));
    if me != mr {
        return Err(format!("изменены символы маны: было {}, стало {}", me, mr));
    }
    if id.starts_with("name:") && vis_len(ru) > budget(id, en) + 4 {
        return Err(format!("название карты длиннее {} символов", budget(id, en)));
    }
    if !fits_frame(id, en, ru) {
        return Err(format!(
            "текст правил не влезает в рамку карты ({}, у перевода {} строк и {} симв.)",
            CARD_WIDTH_NOTE,
            lines(ru, CARD_WIDTH),
            vis_len(ru)
        ));
    }
    Ok(())
}

/// Older name of [`check`].
pub fn validate_pair(id: &str, en: &str, ru: &str) -> Result<(), String> {
    check(id, en, ru)
}

/// Number of line breaks (CRLF, LF and a lone CR count as one).
pub fn newlines(s: &str) -> usize {
    s.replace("\r\n", "\n").chars().filter(|&c| c == '\n' || c == '\r').count()
}

/// XUnity regex: pattern must compile; replacement must be Russian and reference existing groups.
fn check_regex(pat: &str, ru: &str) -> Result<(), String> {
    let groups = match Regex::new(pat) {
        Ok(r) => r.captures_len() - 1,
        Err(_) => return Err("регулярное выражение не компилируется".into()),
    };
    if !has_cyrillic(ru) {
        return Err("в переводе нет кириллицы".into());
    }
    for c in re(&GROUP_REF_RE, r"\$(\d)").captures_iter(ru) {
        let n: usize = c[1].parse().unwrap_or(0);
        if n > groups {
            return Err(format!("в замене ссылка на несуществующую группу ${}", n));
        }
    }
    Ok(())
}

/* ------------------------------------------------------------ pack check */

#[derive(Clone, Debug, Serialize)]
pub struct CheckIssue {
    pub en: String,
    pub ru: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ValidationReport {
    pub total: usize,
    pub checked: usize,
    pub ok: usize,
    /// reason → count
    pub reasons: BTreeMap<String, usize>,
    /// up to 200 examples
    pub issues: Vec<CheckIssue>,
}

impl ValidationReport {
    pub fn rejected(&self) -> usize {
        self.checked - self.ok
    }

    pub fn text(&self) -> String {
        let mut b = format!(
            "проверено пар: {}, прошло: {}, отклонено: {}",
            self.checked,
            self.ok,
            self.rejected()
        );
        let mut rs: Vec<_> = self.reasons.iter().collect();
        rs.sort_by(|a, b| b.1.cmp(a.1));
        for (r, n) in rs {
            b.push_str(&format!("\n  • {} — {}", r, n));
        }
        for i in self.issues.iter().take(3) {
            b.push_str(&format!("\n  пример: {} → {}  ({})", cut(&i.en), cut(&i.ru), i.reason));
        }
        b
    }
}

/// Validates pairs; `kind_of(en)` gives "ui" / "name" / "text" (from game databases) so the card
/// frame is checked only on rules text. Returns the accepted pairs in the original order.
pub fn filter<F>(pairs: &[(String, String)], kind_of: F) -> (Vec<(String, String)>, ValidationReport)
where
    F: Fn(&str) -> &'static str,
{
    let mut rep = ValidationReport {
        total: pairs.len(),
        checked: pairs.len(),
        ..Default::default()
    };
    let mut out = Vec::with_capacity(pairs.len());
    for (en, ru) in pairs {
        let id = format!("{}:0", kind_of(en));
        match check(&id, en, ru) {
            Ok(()) => {
                rep.ok += 1;
                out.push((en.clone(), ru.clone()));
            }
            Err(reason) => {
                *rep.reasons.entry(reason.clone()).or_default() += 1;
                if rep.issues.len() < 200 {
                    rep.issues.push(CheckIssue {
                        en: en.clone(),
                        ru: ru.clone(),
                        reason,
                    });
                }
            }
        }
    }
    (out, rep)
}

/// Checks a whole pack with general rules (kind unknown → "ui").
pub fn validate_pack(pairs: &[(String, String)]) -> ValidationReport {
    filter(pairs, |_| "ui").1
}

/* ------------------------------------------------------------ helpers */

fn cut(s: &str) -> String {
    let t = s.replace('\n', " ");
    if t.chars().count() > 48 {
        format!("{}…", t.chars().take(48).collect::<String>())
    } else {
        t
    }
}

fn no_nobr(s: &str) -> String {
    if s.contains("nobr>") {
        s.replace("<nobr>", "").replace("</nobr>", "")
    } else {
        s.to_string()
    }
}

fn count(s: &str, c: char) -> usize {
    s.chars().filter(|&x| x == c).count()
}

/// Signs of double UTF-8 → Latin-1 encoding (ÐÑÐ»Ð¸) or broken U+FFFD characters.
fn has_mojibake(s: &str) -> bool {
    let v: Vec<char> = s.chars().collect();
    for (i, &c) in v.iter().enumerate() {
        if c == '\u{FFFD}' {
            return true;
        }
        if (c == '\u{D0}' || c == '\u{D1}') && i + 1 < v.len() && ('\u{80}'..='\u{BF}').contains(&v[i + 1]) {
            return true;
        }
    }
    false
}

pub fn has_cyrillic(s: &str) -> bool {
    s.chars().any(|c| ('А'..='я').contains(&c) || c == 'Ё' || c == 'ё')
}

pub fn has_letters(s: &str) -> bool {
    s.chars().any(|c| c.is_alphabetic())
}

/// Sorted multiset of mana/cost symbols (reordering phrase parts must not break the check).
fn mana_symbols(s: &str) -> String {
    let sym = re(&MANA_SYM_RE, r"^[WUBRGXCPTQESA0-9]+(/[WUBRGCPTQESA0-9]+){0,2}$");
    let mut syms = Vec::new();
    let mut rest = s;
    while let Some(open) = rest.find('{') {
        let after = &rest[open..];
        let Some(close) = after.find('}') else { break };
        let token = &after[..=close];
        let inner = token[1..token.len() - 1].to_uppercase();
        if sym.is_match(&inner) {
            syms.push(token.to_uppercase());
        }
        rest = &after[close + 1..];
    }
    syms.sort();
    syms.concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobr_dropped_in_russian_is_ok() {
        assert!(check(
            "text:1",
            "Each other <nobr>non-Human</nobr> creature gets +1/+1.",
            "Каждое другое существо не-Человек получает +1/+1."
        )
        .is_ok());
    }

    #[test]
    fn short_text_in_frame_is_ok() {
        assert!(check("text:1", "Draw a card.", "Возьмите одну карту из библиотеки.").is_ok());
    }

    #[test]
    fn rejects_lost_tags_and_mana() {
        assert!(check("ui:1", "<b>Play</b>", "Играть").is_err());
        assert!(check("text:1", "{T}: Add {G}.", "{T}: добавьте {R}.").is_err());
        assert!(check("text:1", "When CARDNAME enters", "Когда это выходит").is_err());
    }

    #[test]
    fn regex_groups() {
        assert!(check("ui:0", "r:^Starts in (.+)$", "Начало через $1").is_ok());
        assert!(check("ui:0", "r:^Starts in (.+)$", "Начало через $2").is_err());
    }

    #[test]
    fn skip_rules() {
        assert!(skip("ui:x", "X"));
        assert!(skip("ui:x", "{0}/{1}"));
        assert!(skip("ui:x", "English"));
        assert!(skip("ui:x", "Terms of Service apply"));
        assert!(skip("ui:legal/x", "Some text"));
        assert!(!skip("ui:xsolla/buy", "Buy gems"));
        assert!(!skip("ui:x", "Play now"));
    }

    #[test]
    fn budget_and_lines() {
        assert_eq!(budget("name:1", "Raging Redcap"), 27);
        assert_eq!(lines("aaaa bbbb", 4), 2);
        assert_eq!(visible("<b>Tap</b>  {T}:\n draw"), "Tap OO: draw");
    }
}
