//! LLM translation (DeepSeek, Ollama Cloud, any OpenAI-compatible API) — port of Android
//! `Llm.java` + `Translate.java` (mtga-ru-launcher): same prompt, batching, robust parsing of
//! truncated answers, card-frame shortening pass, "smaller font" acceptance and validator.
//!
//! Progress is kept on disk (`llm-translations.json`, `llm-keep-english.json`) so an interrupted
//! run continues where it stopped; the pack and `dict.bin` are rebuilt once at the end.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::cards::UntranslatedItem;
use crate::rules;

pub const DEEPSEEK_URL: &str = "https://api.deepseek.com/v1";
pub const OLLAMA_URL: &str = "https://ollama.com/v1";

pub const DEFAULT_PROMPT: &str = "\
Ты переводишь игровой клиент MTG Arena (Magic: The Gathering) на русский язык.\n\
Каждая строка — фрагмент интерфейса этой игры, а не свободный текст. Тип строки указан в поле kind:\n\
\x20 [интерфейс] — кнопки, меню, подсказки: коротко, как в официальном русском клиенте;\n\
\x20 [название карты] — имя карты, официальное русское название из карточки MTG;\n\
\x20 [правила карты] — текст в рамке карты на столе; он обязан уместиться в эту рамку.\n\
\n\
РАМКА КАРТЫ — ГЛАВНОЕ ОГРАНИЧЕНИЕ. В MTG Arena это 3 строки по 38 символов; что длиннее — обрезается\n\
или уезжает за край. У каждой строки есть max — жёсткий предел видимых символов (теги <…> не считаются,\n\
символ маны {…} считается за 2) и max_lines — предел строк при переносе по 38 символов.\n\
Перед ответом посчитай длину каждого перевода. Если она больше max — перепиши короче, пока не влезет.\n\
Русский длиннее английского, поэтому сразу пиши в сжатом стиле правил MTG:\n\
\x20 «Whenever …» → «Когда …» (не «Каждый раз, когда»);\n\
\x20 «creatures you control» → «ваши существа», «another creature you control» → «другое ваше существо»;\n\
\x20 «enters» → «выходит» (без «на поле битвы»), «leaves the battlefield» → «покидает поле»;\n\
\x20 «until end of turn» → «до конца хода», «at the beginning of your upkeep» → «в начале вашего обслуживания»;\n\
\x20 «mill N» → «перемелите N», «draw a card» → «возьмите карту», «deals N damage to» → «наносит N урона»;\n\
\x20 «put a +1/+1 counter on» → «положите жетон +1/+1 на», «create a … token» → «создайте фишку …»;\n\
\x20 «noncreature spell» → «заклинание не существа», «each opponent» → «каждый оппонент».\n\
Убирай вводные слова и повторы, не добавляй пояснений, которых нет в оригинале. Смысл и все условия\n\
сохраняй полностью — сокращай формулировку, а не правило.\n\
\n\
Обязательно:\n\
1. Плейсхолдеры и разметка — дословно: {mana}, {card}, {player}, %s, %1$s, {T}, {C}, +1/+1,\n\
\x20  теги <#RRGGBB>, </color>, <b>, <i>, <nobr>, <size=..>, <sprite …>. Число { } < > в переводе = в оригинале.\n\
2. Символы маны не переводить: {W}, {U}, {B}, {R}, {G}, {X}, {2}, {W/P}, {oH}. Символ ~ оставлять как есть.\n\
3. Термины механик — как в официальном русском MTG: Flying — Полёт, Trample — Пробивной удар,\n\
\x20  Haste — Ускорение, First strike — Первый удар, Deathtouch — Смертельное касание, Lifelink — Цепь жизни,\n\
\x20  Menace — Угроза, Vigilance — Бдительность, Reach — Досягаемость, Flash — Миг, Scry — Предсказание,\n\
\x20  Ward — Оберег, Hexproof — Порчеустойчивость, Indestructible — Неразрушимость.\n\
4. Имена карт — официальные русские названия; если не знаешь — транслитерация, принятая у нас.\n\
5. CARDNAME — служебный плейсхолдер имени карты, оставлять дословно, не заменять на ~ и не убирать.\n\
\x20  Переводы строк (\\n) — ровно там же и столько же, сколько в оригинале; в однострочный текст не добавлять.\n\
6. Ответ — только JSON-объект {\"<id>\":\"<перевод>\"} с теми же id. Без markdown и комментариев.";

/// Previous desktop default prompt (≤ 1.4.6): a config that still has it unchanged gets the new one.
const LEGACY_DESKTOP_PROMPT_HEAD: &str = "Ты переводишь игровой клиент MTG Arena (Magic: The Gathering) на русский язык.\n\
Каждая строка — фрагмент интерфейса этой игры, а не свободный текст. Тип строки указан в поле kind:\n\
\x20 [интерфейс] — кнопки, меню, подсказки: коротко, как в официальном русском клиенте;\n\
\x20 [название карты] — имя карты, официальное русское название из карточки MTG;\n\
\x20 [правила карты] — текст в рамке карты на столе; он обязан уместиться в эту рамку.\n\
\n\
РАМКА КАРТЫ — ГЛАВНОЕ ОГРАНИЧЕНИЕ. В MTG Arena это 3 строки по 38 символов; что длиннее — обрезается\n\
или уезжает за край. У каждой строки есть max — жёсткий предел видимых символов (теги <…> не считаются,\n\
символ маны {…} считается за 2). Если перевод длиннее max — сократи формулировку, сохраняя смысл.";

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub prompt: String,
    pub temperature: f32,
    pub threads: usize,
    /// Send `reasoning_effort: "none"`: reasoning models otherwise spend the whole token budget thinking.
    #[serde(default = "default_true")]
    pub no_reasoning: bool,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: DEEPSEEK_URL.into(),
            api_key: String::new(),
            model: "deepseek-chat".into(),
            prompt: DEFAULT_PROMPT.into(),
            temperature: 0.2,
            threads: 2,
            no_reasoning: true,
        }
    }
}

impl LlmConfig {
    /// Prompt to use: an empty or untouched old default prompt is replaced by the current one.
    pub fn effective_prompt(&self) -> &str {
        let p = self.prompt.trim();
        if p.is_empty() || self.prompt.starts_with(LEGACY_DESKTOP_PROMPT_HEAD) {
            DEFAULT_PROMPT
        } else {
            &self.prompt
        }
    }

    pub fn configured(&self) -> bool {
        let local = self.base_url.contains("localhost") || self.base_url.contains("127.0.0.1");
        (!self.api_key.trim().is_empty() || local) && !self.base_url.trim().is_empty() && !self.model.trim().is_empty()
    }
}

/* ------------------------------------------------------------------ HTTP */

fn short_text(s: &str) -> String {
    let t = s.replace('\n', " ");
    let t = t.trim();
    if t.chars().count() > 300 {
        format!("{}…", t.chars().take(300).collect::<String>())
    } else {
        t.to_string()
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(90)) // 90 s per answer — otherwise a thread hangs for minutes
        .build()
}

fn base(cfg: &LlmConfig) -> String {
    cfg.base_url.trim().trim_end_matches('/').to_string()
}

/// Model list: `GET {base}/models`.
pub fn list_models(cfg: &LlmConfig) -> Result<Vec<String>, String> {
    let resp = agent()
        .get(&format!("{}/models", base(cfg)))
        .set("Authorization", &format!("Bearer {}", cfg.api_key.trim()))
        .set("Accept", "application/json")
        .call();
    let body = match resp {
        Ok(r) => r.into_string().map_err(|e| e.to_string())?,
        Err(ureq::Error::Status(code, r)) => {
            return Err(format!("HTTP {}: {}", code, short_text(&r.into_string().unwrap_or_default())))
        }
        Err(e) => return Err(e.to_string()),
    };
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|_| format!("не разобрал ответ: {}", short_text(&body)))?;
    let mut out: Vec<String> = v["data"]
        .as_array()
        .map(|a| a.iter().filter_map(|m| m["id"].as_str().map(String::from)).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    out.sort();
    Ok(out)
}

/// One chat request; returns the answer content.
pub fn chat(cfg: &LlmConfig, system: &str, user: &str, max_tokens: u32) -> Result<String, String> {
    match chat_once(cfg, system, user, max_tokens, cfg.no_reasoning) {
        Ok(s) => Ok(s),
        Err(e) => {
            if cfg.no_reasoning && e.starts_with("HTTP 400") && e.contains("reasoning") {
                // the server does not know reasoning_effort — retry without it
                return chat_once(cfg, system, user, max_tokens, false);
            }
            if e.contains("ушла в размышления") && max_tokens < 32768 {
                // the model spent the budget thinking — give it more room once
                return chat_once(cfg, system, user, (max_tokens * 2).min(32768), cfg.no_reasoning);
            }
            Err(e)
        }
    }
}

fn chat_once(cfg: &LlmConfig, system: &str, user: &str, max_tokens: u32, disable_reasoning: bool) -> Result<String, String> {
    let mut body = serde_json::json!({
        "model": cfg.model.trim(),
        "temperature": cfg.temperature,
        "max_tokens": max_tokens,
        "stream": false,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user }
        ]
    });
    if disable_reasoning {
        body["reasoning_effort"] = serde_json::Value::String("none".into());
    }
    let payload = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
    let mut req = agent()
        .post(&format!("{}/chat/completions", base(cfg)))
        .set("Content-Type", "application/json")
        .set("Accept", "application/json")
        .set("User-Agent", &format!("mtga-ru-desktop/{}", crate::APP_VERSION));
    if !cfg.api_key.trim().is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", cfg.api_key.trim()));
    }
    let text = match req.send_bytes(&payload) {
        Ok(r) => r.into_string().map_err(|e| e.to_string())?,
        Err(ureq::Error::Status(code, r)) => {
            return Err(format!("HTTP {}: {}", code, short_text(&r.into_string().unwrap_or_default())))
        }
        Err(e) => return Err(e.to_string()),
    };
    let v: serde_json::Value =
        serde_json::from_str(&text).map_err(|_| format!("не разобрал ответ: {}", short_text(&text)))?;
    let choice = &v["choices"][0];
    if choice.is_null() {
        return Err("пустой ответ".into());
    }
    let content = choice["message"]["content"].as_str().unwrap_or("");
    if content.is_empty() {
        let msg = &choice["message"];
        let r = msg["reasoning_content"].as_str().or(msg["reasoning"].as_str()).unwrap_or("");
        let fin = choice["finish_reason"].as_str().unwrap_or("?");
        let prefix = if r.is_empty() { "пустой content" } else { "модель ушла в размышления, пустой content" };
        return Err(format!(
            "{} (finish={}, reasoning={} симв.), хвост ответа: {}",
            prefix,
            fin,
            r.chars().count(),
            short_text(&text)
        ));
    }
    Ok(content.to_string())
}

/* ------------------------------------------------------------------ answer parsing */

/// Parses the model answer, robust to truncation: whole pairs are taken, the broken tail dropped.
pub fn parse_answer(answer: &str) -> IndexMap<String, String> {
    let mut out = IndexMap::new();
    let s: Vec<char> = answer.chars().collect();
    let Some(start) = find_json_start(&s) else { return out };
    let mut i = start + 1;
    let n = s.len();
    while i < n {
        while i < n && (s[i].is_whitespace() || s[i] == ',') {
            i += 1;
        }
        if i >= n || s[i] != '"' {
            break;
        }
        let Some(key_end) = end_of_string(&s, i) else { break };
        let key = unescape(&s[i + 1..key_end]);
        i = key_end + 1;
        while i < n && s[i].is_whitespace() {
            i += 1;
        }
        if i >= n || s[i] != ':' {
            break;
        }
        i += 1;
        while i < n && s[i].is_whitespace() {
            i += 1;
        }
        if i >= n || s[i] != '"' {
            break;
        }
        let Some(val_end) = end_of_string(&s, i) else { break }; // answer cut on this pair
        let val = unescape(&s[i + 1..val_end]);
        i = val_end + 1;
        if !key.is_empty() && !val.trim().is_empty() {
            out.insert(key, val);
        }
    }
    out
}

/// `{` followed (after whitespace) by a quoted key.
fn find_json_start(s: &[char]) -> Option<usize> {
    for (pos, &c) in s.iter().enumerate() {
        if c != '{' {
            continue;
        }
        let mut j = pos + 1;
        while j < s.len() && s[j].is_whitespace() {
            j += 1;
        }
        if j < s.len() && s[j] == '"' {
            return Some(pos);
        }
    }
    None
}

fn end_of_string(s: &[char], quote_at: usize) -> Option<usize> {
    let mut i = quote_at + 1;
    while i < s.len() {
        match s[i] {
            '\\' => i += 2,
            '"' => return Some(i),
            _ => i += 1,
        }
    }
    None
}

fn unescape(s: &[char]) -> String {
    let mut b = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c != '\\' || i + 1 >= s.len() {
            b.push(c);
            i += 1;
            continue;
        }
        i += 1;
        match s[i] {
            'n' => b.push('\n'),
            'r' => b.push('\r'),
            't' => b.push(' '),
            '"' => b.push('"'),
            '\\' => b.push('\\'),
            '/' => b.push('/'),
            'u' => {
                let hex: String = s.get(i + 1..i + 5).map(|h| h.iter().collect()).unwrap_or_default();
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(ch) if hex.len() == 4 => {
                        b.push(ch);
                        i += 4;
                    }
                    _ => b.push_str("\\u"),
                }
            }
            other => b.push(other),
        }
        i += 1;
    }
    b
}

/// Line breaks in the model answer: a one-line original gets one line; a multi-line one
/// (several abilities, "Choose one —" modes) keeps them in the original style (LF or CRLF).
pub fn fit_newlines(en: &str, ru: &str) -> String {
    let t = ru.replace("\r\n", "\n").replace('\r', "\n");
    let t = t.trim();
    if rules::newlines(en) == 0 {
        let one = t.replace('\n', " ");
        let mut out = String::with_capacity(one.len());
        let mut prev_space = false;
        for c in one.chars() {
            if c == ' ' {
                if !prev_space {
                    out.push(c);
                }
                prev_space = true;
            } else {
                out.push(c);
                prev_space = false;
            }
        }
        return out;
    }
    let sep = if en.contains("\r\n") { "\r\n" } else { "\n" };
    t.split('\n').map(|p| p.trim()).collect::<Vec<_>>().join(sep)
}

fn esc(s: &str) -> String {
    let mut b = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => b.push_str("\\\""),
            '\\' => b.push_str("\\\\"),
            '\n' => b.push_str("\\n"),
            '\r' => b.push_str("\\r"),
            '\t' => b.push_str("\\t"),
            c if (c as u32) < 0x20 => b.push_str(&format!("\\u{:04x}", c as u32)),
            c => b.push(c),
        }
    }
    b
}

fn max_lines(en: &str) -> usize {
    rules::CARD_LINES.max(rules::lines(en, rules::CARD_WIDTH)) + 1
}

fn user_message(batch: &[String], missing: &IndexMap<String, String>) -> String {
    let mut b = String::from(
        "Переведи строки клиента MTG Arena. У каждой строки есть kind (тип), max (предел видимых символов без тегов) и max_lines (для правил карты).\n\
         Верни только JSON-объект: ключи — те же id, значения — перевод строкой. Без пояснений.\n{\n",
    );
    for (i, id) in batch.iter().enumerate() {
        let en = &missing[id];
        if i > 0 {
            b.push_str(",\n");
        }
        b.push_str(&format!(
            "\"{}\":{{\"kind\":\"{}\",\"max\":{}",
            id,
            crate::cards::kind_label(id),
            rules::budget(id, en)
        ));
        if id.starts_with("text:") {
            b.push_str(&format!(",\"max_lines\":{}", max_lines(en)));
        }
        b.push_str(&format!(",\"en\":\"{}\"}}", esc(en)));
    }
    b.push_str("\n}");
    b
}

const SHORTEN_TASK: &str = "Эти переводы не помещаются в рамку карты MTG Arena. Перепиши каждый не длиннее max видимых\n\
символов (теги <…> не считаются, символ маны {…} — за 2) и не больше max_lines строк по 38 символов.\n\
Смысл и все условия правила сохраняй полностью, разметку и плейсхолдеры — дословно. Как сжимать:\n\
\x20 — короткие обороты правил MTG: «Когда …», «ваши существа», «выходит», «покидает поле»,\n\
\x20   «до конца хода», «возьмите карту», «наносит N урона», «фишку», «жетон +1/+1»;\n\
\x20 — «целевое существо под вашим контролем» → «целевое ваше существо»;\n\
\x20 — «не более чем одно» → «до одного», «любое количество» → «сколько угодно»;\n\
\x20 — «Вы можете» → «Можете», «в этот ход» → «в этом ходу», без «тогда», «при этом», «который»;\n\
\x20 — имя карты в тексте — через ~ или CARDNAME, если так в оригинале; без повторов слов;\n\
\x20 — режимы «Выберите одно —» и «•» сохраняй, сокращай текст внутри режимов.\n\
Перед ответом посчитай длину. Верни только JSON-объект с теми же ключами.\n";

/* ------------------------------------------------------------------ job */

#[derive(Clone, Debug, Default, Serialize)]
pub struct TranslateProgress {
    pub running: bool,
    pub phase: String,
    /// strings to translate in this run
    pub total: usize,
    /// strings processed (translated, rejected or kept English)
    pub done: usize,
    /// accepted translations
    pub accepted: usize,
    /// rejected by the validator or lost in a failed batch
    pub rejected: usize,
    /// skipped: nothing to translate (legal text, placeholders only)
    pub skipped: usize,
    pub errors: usize,
    pub last_message: String,
    pub error: String,
    pub log: String,
}

const BATCH_SHORT: usize = 20; // ui / names
const BATCH_LONG: usize = 12; // card rules text
const MAX_CHARS: usize = 3000; // payload limit of one request
const SAVE_EVERY: Duration = Duration::from_secs(15);
pub const MAX_THREADS: usize = 4;

pub fn progress_file(state_dir: &Path) -> PathBuf {
    state_dir.join("llm-translations.json")
}

fn keep_file(state_dir: &Path) -> PathBuf {
    state_dir.join("llm-keep-english.json")
}

/// Forget saved progress (after its pairs were merged into a pack).
pub fn clear_progress(state_dir: &Path) {
    let _ = fs::remove_file(progress_file(state_dir));
}

fn load_map(p: &Path) -> IndexMap<String, String> {
    fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_atomic(p: &Path, data: &str) {
    let tmp = p.with_extension("json.tmp");
    if fs::write(&tmp, data).is_ok() {
        let _ = fs::rename(&tmp, p);
    }
}

struct Job {
    cfg: LlmConfig,
    prompt: String,
    missing: IndexMap<String, String>,
    done: Mutex<IndexMap<String, String>>,
    keep: Mutex<HashSet<String>>,
    stop: Arc<AtomicBool>,
    progress: Arc<Mutex<TranslateProgress>>,
    last_save: Mutex<Instant>,
    state_dir: PathBuf,
}

impl Job {
    fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn log(&self, line: impl AsRef<str>) {
        let mut p = self.progress.lock().unwrap();
        p.log.push_str(line.as_ref());
        p.log.push('\n');
        if p.log.len() > 20000 {
            let cut = p.log.len() - 20000;
            let cut = (cut..p.log.len()).find(|&i| p.log.is_char_boundary(i)).unwrap_or(0);
            p.log.drain(..cut);
        }
        p.last_message = line.as_ref().to_string();
    }

    fn save(&self, force: bool) {
        let mut last = self.last_save.lock().unwrap();
        if !force && last.elapsed() < SAVE_EVERY {
            return;
        }
        *last = Instant::now();
        let done = serde_json::to_string(&*self.done.lock().unwrap()).unwrap_or_default();
        save_atomic(&progress_file(&self.state_dir), &done);
        let keep: Vec<String> = self.keep.lock().unwrap().iter().cloned().collect();
        save_atomic(&keep_file(&self.state_dir), &serde_json::to_string(&keep).unwrap_or_default());
    }

    fn translate_group(self: &Arc<Self>, ids: Vec<String>, batch_size: usize, label: &'static str) {
        if ids.is_empty() || self.cancelled() {
            return;
        }
        let mut batches: Vec<Vec<String>> = Vec::new();
        let mut cur = Vec::new();
        let mut chars = 0usize;
        for id in ids {
            let en = &self.missing[&id];
            if !rules::has_letters(en) || rules::skip(&id, en) {
                self.progress.lock().unwrap().skipped += 1;
                continue;
            }
            chars += en.encode_utf16().count() + 24;
            cur.push(id);
            if cur.len() >= batch_size || chars >= MAX_CHARS {
                batches.push(std::mem::take(&mut cur));
                chars = 0;
            }
        }
        if !cur.is_empty() {
            batches.push(cur);
        }
        let workers = self.cfg.threads.clamp(1, MAX_THREADS).min(batches.len().max(1));
        self.log(format!("{}: {} пачек, потоков {}", label, batches.len(), workers));
        let batches = Arc::new(batches);
        let next = Arc::new(AtomicUsize::new(0));
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let job = self.clone();
                let batches = batches.clone();
                let next = next.clone();
                std::thread::spawn(move || {
                    while !job.cancelled() {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= batches.len() {
                            return;
                        }
                        job.process_batch(&batches[i], label);
                    }
                })
            })
            .collect();
        for h in handles {
            let _ = h.join();
        }
    }

    fn process_batch(&self, batch: &[String], label: &str) {
        let user = user_message(batch, &self.missing);
        let mut answer = None;
        let mut last_err = String::new();
        for attempt in 0..3 {
            if self.cancelled() {
                break;
            }
            match chat(&self.cfg, &self.prompt, &user, 4096) {
                Ok(a) => {
                    answer = Some(a);
                    break;
                }
                Err(e) => {
                    self.log(format!("{}: попытка {} не удалась — {}", label, attempt + 1, e));
                    if e.contains("401") || e.contains("403") || e.contains("Unauthorized") {
                        let mut p = self.progress.lock().unwrap();
                        p.error = "ключ не принят провайдером — проверьте ключ и модель".into();
                        drop(p);
                        self.log("остановка: ключ не принят провайдером");
                        self.stop.store(true, Ordering::Relaxed);
                        last_err = e;
                        break;
                    }
                    last_err = e;
                    std::thread::sleep(Duration::from_millis(2000 * (attempt + 1) as u64));
                }
            }
        }
        let Some(answer) = answer else {
            let mut p = self.progress.lock().unwrap();
            p.rejected += batch.len();
            p.done += batch.len();
            p.errors += 1;
            if p.error.is_empty() {
                p.error = if last_err.is_empty() { "нет ответа".into() } else { last_err };
            }
            drop(p);
            self.log(format!("{}: пачка пропущена ({} строк)", label, batch.len()));
            return;
        };

        let got = parse_answer(&answer);
        if got.is_empty() {
            {
                let mut p = self.progress.lock().unwrap();
                p.rejected += batch.len();
                p.done += batch.len();
                p.errors += 1;
            }
            self.log(format!(
                "{}: ответ не разобрался как JSON, пачка пропущена ({} строк): {}",
                label,
                batch.len(),
                short_text(&answer).chars().take(60).collect::<String>()
            ));
            return;
        }

        let mut repair = Vec::new();
        let mut pending = IndexMap::<String, String>::new();
        let mut accepted = IndexMap::<String, String>::new();
        let mut failed = 0usize;
        let mut kept = 0usize;
        for id in batch {
            let en = &self.missing[id];
            let Some(ru) = got.get(id).filter(|r| !r.trim().is_empty()) else {
                failed += 1;
                continue;
            };
            let ru = fit_newlines(en, ru);
            if (!id.starts_with("text:") && !rules::has_cyrillic(&ru)) || ru.trim() == en.trim() {
                // proper name or brand left in Latin by the model — shown as is, not sent again
                self.keep.lock().unwrap().insert(id.clone());
                kept += 1;
                continue;
            }
            match rules::check(id, en, &ru) {
                Err(reason) if reason.starts_with("текст правил не влезает") => {
                    repair.push(id.clone());
                    pending.insert(id.clone(), ru);
                }
                Err(reason) => {
                    failed += 1;
                    self.log(format!("{}: отклонено — {}: {}", label, reason, cut60(en)));
                }
                Ok(()) if !rules::fits_ideal(id, en, &ru) => {
                    // fits only with a smaller font — ask to shorten first
                    repair.push(id.clone());
                    pending.insert(id.clone(), ru);
                }
                Ok(()) => {
                    accepted.insert(id.clone(), ru);
                }
            }
        }
        if !repair.is_empty() && !self.cancelled() {
            let fixed = self.shorten(&repair, &mut pending);
            accepted.extend(fixed);
        }
        let mut squeezed = 0;
        for (id, ru) in &pending {
            if accepted.contains_key(id) {
                continue;
            }
            if rules::check(id, &self.missing[id], ru).is_ok() {
                // could not shorten, but it fits the frame with a smaller font — take it
                accepted.insert(id.clone(), ru.clone());
                squeezed += 1;
            } else {
                failed += 1;
                self.log(format!("{}: не удалось уложить в рамку, пропущено: {}", label, cut60(&self.missing[id])));
            }
        }
        if squeezed > 0 {
            self.log(format!("{}: принято с уменьшением шрифта: {}", label, squeezed));
        }
        let mut new_n = 0;
        {
            let mut done = self.done.lock().unwrap();
            for (id, ru) in accepted {
                if !done.contains_key(&id) {
                    done.insert(id, ru);
                    new_n += 1;
                }
            }
        }
        {
            let mut p = self.progress.lock().unwrap();
            p.accepted += new_n;
            p.rejected += failed;
            p.done += batch.len();
            p.phase = format!("{}: {}/{}", label, p.done, p.total);
            p.last_message = format!(
                "Переведено {}/{} (принято {}, отклонено {}{})",
                p.done,
                p.total,
                p.accepted,
                p.rejected,
                if kept > 0 { format!(", оставлено по-английски {}", kept) } else { String::new() }
            );
        }
        self.save(false);
    }

    /// Shortening pass for strings that do not fit the frame at normal font. Up to two rounds:
    /// the second only for what still does not fit even with a smaller font.
    fn shorten(&self, ids: &[String], pending: &mut IndexMap<String, String>) -> IndexMap<String, String> {
        let mut fixed = IndexMap::new();
        let mut left: Vec<String> = ids.to_vec();
        for _ in 0..2 {
            if left.is_empty() || self.cancelled() {
                break;
            }
            self.shorten_once(&left, pending, &mut fixed);
            left.retain(|id| !fixed.contains_key(id) && rules::check(id, &self.missing[id], &pending[id]).is_err());
        }
        self.log(format!("сокращено под рамку: {} из {}", fixed.len(), ids.len()));
        fixed
    }

    fn shorten_once(&self, ids: &[String], pending: &mut IndexMap<String, String>, fixed: &mut IndexMap<String, String>) {
        let mut b = String::from(SHORTEN_TASK);
        b.push_str("{\n");
        for (i, id) in ids.iter().enumerate() {
            let en = &self.missing[id];
            if i > 0 {
                b.push_str(",\n");
            }
            b.push_str(&format!(
                "\"{}\":{{\"max\":{},\"max_lines\":{},\"en\":\"{}\",\"prev\":\"{}\"}}",
                id,
                rules::budget(id, en),
                max_lines(en),
                esc(en),
                esc(&pending[id])
            ));
        }
        b.push_str("\n}");
        let answer = match chat(&self.cfg, &self.prompt, &b, 3072) {
            Ok(a) => a,
            Err(e) => {
                self.log(format!("сокращение не удалось: {}", e));
                return;
            }
        };
        let got = parse_answer(&answer);
        for id in ids {
            let en = &self.missing[id];
            let Some(ru) = got.get(id).filter(|r| !r.trim().is_empty()) else { continue };
            let ru = fit_newlines(en, ru);
            if rules::check(id, en, &ru).is_err() {
                continue;
            }
            if rules::fits_ideal(id, en, &ru) {
                fixed.insert(id.clone(), ru);
            } else {
                let prev = &pending[id];
                if rules::visible(&ru).chars().count() < rules::visible(prev).chars().count()
                    || rules::check(id, en, prev).is_err()
                {
                    // not ideal but shorter than before (or the previous one was unusable) — keep as fallback
                    pending.insert(id.clone(), ru);
                }
            }
        }
    }
}

fn cut60(s: &str) -> String {
    if s.chars().count() > 60 {
        format!("{}…", s.chars().take(60).collect::<String>())
    } else {
        s.to_string()
    }
}

/// Runs LLM translation of `items` (ids `ui:` / `name:` / `text:` from `cards::export_for_translation`)
/// in `cfg.threads` threads. Order: interface, card names, card texts. Progress is saved to
/// `state_dir` every 15 s and continued on the next run unless `from_scratch`.
///
/// Returns accepted `(english, russian)` pairs for every item (including ones finished in an
/// earlier interrupted run) — the caller merges them into a pack once and then calls
/// [`clear_progress`].
pub fn run_translation(
    cfg: LlmConfig,
    items: Vec<UntranslatedItem>,
    state_dir: &Path,
    from_scratch: bool,
    stop: Arc<AtomicBool>,
    progress: Arc<Mutex<TranslateProgress>>,
) -> Vec<(String, String)> {
    let _ = fs::create_dir_all(state_dir);
    let missing: IndexMap<String, String> = items.into_iter().map(|it| (it.id, it.en)).collect();
    let done = if from_scratch { IndexMap::new() } else { load_map(&progress_file(state_dir)) };
    let keep: HashSet<String> = if from_scratch {
        HashSet::new()
    } else {
        fs::read_to_string(keep_file(state_dir))
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .map(|v| v.into_iter().collect())
            .unwrap_or_default()
    };

    let (mut ui, mut names, mut texts) = (Vec::new(), Vec::new(), Vec::new());
    let mut kept = 0;
    for id in missing.keys() {
        if done.contains_key(id) {
            continue;
        }
        if keep.contains(id) {
            kept += 1;
            continue;
        }
        if id.starts_with("ui:") {
            ui.push(id.clone());
        } else if id.starts_with("name:") {
            names.push(id.clone());
        } else {
            texts.push(id.clone());
        }
    }
    let total = ui.len() + names.len() + texts.len();
    let resumed = done.keys().filter(|id| missing.contains_key(*id)).count();
    {
        let mut p = progress.lock().unwrap();
        *p = TranslateProgress {
            running: true,
            phase: "перевод".into(),
            total,
            ..Default::default()
        };
    }
    let job = Arc::new(Job {
        prompt: cfg.effective_prompt().to_string(),
        cfg,
        missing,
        done: Mutex::new(done),
        keep: Mutex::new(keep),
        stop: stop.clone(),
        progress: progress.clone(),
        last_save: Mutex::new(Instant::now()),
        state_dir: state_dir.to_path_buf(),
    });
    job.log(format!(
        "— старт: {} / {}; {}",
        base(&job.cfg),
        job.cfg.model,
        if from_scratch { "режим: всё с нуля" } else { "режим: только то, чего нет в текущем переводе" }
    ));
    if resumed > 0 {
        job.log(format!("продолжаю прерванный перевод: уже готово {}", resumed));
    }
    if kept > 0 {
        job.log(format!("оставлено по-английски по решению модели (не повторяем): {}", kept));
    }
    job.log(format!("к переводу: интерфейс {}, имена {}, тексты {}", ui.len(), names.len(), texts.len()));

    job.translate_group(ui, BATCH_SHORT, "интерфейс");
    job.translate_group(names, BATCH_SHORT, "имена карт");
    job.translate_group(texts, BATCH_LONG, "тексты карт");
    job.save(true);

    let pairs: Vec<(String, String)> = {
        let done = job.done.lock().unwrap();
        done.iter()
            .filter_map(|(id, ru)| job.missing.get(id).map(|en| (en.clone(), ru.clone())))
            .collect()
    };
    let mut p = progress.lock().unwrap();
    p.running = false;
    p.phase = "простой".into();
    p.last_message = if stop.load(Ordering::Relaxed) {
        format!("Остановлено ({}/{}), прогресс сохранён: готово {} строк", p.done, p.total, pairs.len())
    } else if total == 0 && pairs.is_empty() {
        "Новых строк нет — перевод уже полный".into()
    } else {
        format!(
            "Завершено: принято {} (отклонено {}, пропущено {}, ошибок {})",
            p.accepted, p.rejected, p.skipped, p.errors
        )
    };
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_truncated_answer() {
        let a = "```json\n{\"ui:1\": \"Играть\", \"ui:2\":\"Сда\\\"ться\", \"ui:3\": \"Обр";
        let m = parse_answer(a);
        assert_eq!(m.len(), 2);
        assert_eq!(m["ui:2"], "Сда\"ться");
    }

    #[test]
    fn newlines_follow_original() {
        assert_eq!(fit_newlines("One line", "Одна\n  строка"), "Одна строка");
        assert_eq!(fit_newlines("A\r\nB", "А\nБ"), "А\r\nБ");
    }

    #[test]
    fn legacy_prompt_is_replaced() {
        let mut c = LlmConfig::default();
        c.prompt = format!("{}\n\nОбязательно:\n1. ...", LEGACY_DESKTOP_PROMPT_HEAD);
        assert_eq!(c.effective_prompt(), DEFAULT_PROMPT);
        c.prompt = "мой промт".into();
        assert_eq!(c.effective_prompt(), "мой промт");
    }
}
