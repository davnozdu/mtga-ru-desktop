//! Multi-threaded LLM translator (DeepSeek, Ollama Cloud, or any OpenAI-compatible API).
//!
//! Uses the exact same MTG Arena card-frame prompt and validation rules as Android `Llm.java` + `Translate.java`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::cards::UntranslatedItem;
use crate::rules;

pub const DEEPSEEK_URL: &str = "https://api.deepseek.com/v1";
pub const OLLAMA_URL: &str = "https://ollama.com/v1";

pub const DEFAULT_PROMPT: &str = "\
Ты переводишь игровой клиент MTG Arena (Magic: The Gathering) на русский язык.\n\
Каждая строка — фрагмент интерфейса этой игры, а не свободный текст. Тип строки указан в поле kind:\n\
  [интерфейс] — кнопки, меню, подсказки: коротко, как в официальном русском клиенте;\n\
  [название карты] — имя карты, официальное русское название из карточки MTG;\n\
  [правила карты] — текст в рамке карты на столе; он обязан уместиться в эту рамку.\n\
\n\
РАМКА КАРТЫ — ГЛАВНОЕ ОГРАНИЧЕНИЕ. В MTG Arena это 3 строки по 38 символов; что длиннее — обрезается\n\
или уезжает за край. У каждой строки есть max — жёсткий предел видимых символов (теги <…> не считаются,\n\
символ маны {…} считается за 2). Если перевод длиннее max — сократи формулировку, сохраняя смысл.\n\
\n\
Обязательно:\n\
1. Плейсхолдеры и разметка — дословно: {mana}, {card}, {player}, %s, %1$s, {T}, {C}, +1/+1, теги <#RRGGBB>, </color>, <b>, <i>, <nobr>, <sprite …>.\n\
2. Символы маны не переводить: {W}, {U}, {B}, {R}, {G}, {X}, {2}, {W/P}. Символ ~ и CARDNAME оставлять дословно.\n\
3. Термины механик — как в официальном русском MTG (Flying — Полёт, Trample — Пробивной удар, Haste — Ускорение, First strike — Первый удар, Deathtouch — Смертельное касание, Lifelink — Цепь жизни, Menace — Угроза, Vigilance — Бдительность, Reach — Досягаемость, Flash — Миг, Scry — Предсказание, Ward — Оберег, Hexproof — Порчеустойчивость, Indestructible — Неразрушимость).\n\
4. Ответ — только JSON-объект {\"<id>\":\"<перевод>\"} с теми же id. Без markdown и комментариев.";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub prompt: String,
    pub temperature: f32,
    pub threads: usize,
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
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TranslateProgress {
    pub running: bool,
    pub total: usize,
    pub done: usize,
    pub accepted: usize,
    pub rejected: usize,
    pub errors: usize,
    pub last_message: String,
}

#[derive(Serialize)]
struct BatchRow<'a> {
    id: &'a str,
    kind: &'a str,
    max: usize,
    en: &'a str,
}

fn strip_code_fences(s: &str) -> &str {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("```") {
        let rest = rest.strip_prefix("json").unwrap_or(rest).trim_start();
        if let Some(inner) = rest.strip_suffix("```") {
            return inner.trim();
        }
    }
    t
}

fn call_chat_batch(cfg: &LlmConfig, batch: &[UntranslatedItem], shorten: bool) -> Result<HashMap<String, String>, String> {
    let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
    let rows: Vec<BatchRow> = batch
        .iter()
        .map(|it| BatchRow {
            id: &it.id,
            kind: &it.kind,
            max: it.max_chars,
            en: &it.en,
        })
        .collect();
    let user_msg = if shorten {
        format!(
            "Сократи переводы так, чтобы каждый строго уложился в max символов. Верни JSON {{\"id\":\"перевод\"}}:\n{}",
            serde_json::to_string(&rows).unwrap_or_default()
        )
    } else {
        serde_json::to_string(&rows).unwrap_or_default()
    };

    let body = serde_json::json!({
        "model": cfg.model,
        "temperature": cfg.temperature,
        "response_format": { "type": "json_object" },
        "messages": [
            { "role": "system", "content": cfg.prompt },
            { "role": "user", "content": user_msg }
        ]
    });

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(90))
        .build();

    let mut req = agent.post(&url).set("Content-Type", "application/json");
    if !cfg.api_key.trim().is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", cfg.api_key.trim()));
    }

    let resp = req
        .send_json(body)
        .map_err(|e| format!("HTTP ошибка LLM: {}", e))?;
    let json: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("Невалидный JSON от LLM: {}", e))?;

    let content = json["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| "Пустой ответ от LLM".to_string())?;
    let clean = strip_code_fences(content);
    serde_json::from_str::<HashMap<String, String>>(clean)
        .map_err(|e| format!("LLM вернула не JSON-объект: {}", e))
}

/// Runs multi-threaded batch translation with stop flag, live progress, and incremental save callback.
pub fn run_translation<F>(
    cfg: LlmConfig,
    items: Vec<UntranslatedItem>,
    stop: Arc<AtomicBool>,
    progress: Arc<Mutex<TranslateProgress>>,
    on_batch: F,
) where
    F: Fn(Vec<(String, String)>) + Send + Sync + 'static,
{
    let total = items.len();
    {
        let mut p = progress.lock().unwrap();
        *p = TranslateProgress {
            running: true,
            total,
            done: 0,
            accepted: 0,
            rejected: 0,
            errors: 0,
            last_message: format!("Старт перевода: {} строк в {} поток(а)", total, cfg.threads.clamp(1, 4)),
        };
    }

    let chunks: Vec<Vec<UntranslatedItem>> = items.chunks(20).map(|c| c.to_vec()).collect();
    let next_chunk = Arc::new(AtomicUsize::new(0));
    let chunks = Arc::new(chunks);
    let on_batch = Arc::new(on_batch);
    let threads = cfg.threads.clamp(1, 4);

    let mut handles = Vec::with_capacity(threads);
    for _ in 0..threads {
        let cfg = cfg.clone();
        let stop = stop.clone();
        let progress = progress.clone();
        let chunks = chunks.clone();
        let next_chunk = next_chunk.clone();
        let on_batch = on_batch.clone();

        handles.push(std::thread::spawn(move || {
            loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let idx = next_chunk.fetch_add(1, Ordering::Relaxed);
                if idx >= chunks.len() {
                    break;
                }
                let batch = &chunks[idx];
                match call_chat_batch(&cfg, batch, false) {
                    Ok(mut map) => {
                        let mut accepted_pairs = Vec::new();
                        let mut too_long = Vec::new();
                        let mut rej = 0usize;

                        for it in batch {
                            if let Some(ru) = map.remove(&it.id) {
                                match rules::validate_pair(&it.id, &it.en, &ru) {
                                    Ok(()) => accepted_pairs.push((it.en.clone(), ru)),
                                    Err(reason) if reason.contains("рамку") => too_long.push(it.clone()),
                                    Err(_) => rej += 1,
                                }
                            } else {
                                rej += 1;
                            }
                        }

                        // 2nd pass shortening for strings that overflowed the card frame
                        if !too_long.is_empty() && !stop.load(Ordering::Relaxed) {
                            if let Ok(mut map2) = call_chat_batch(&cfg, &too_long, true) {
                                for it in &too_long {
                                    if let Some(ru) = map2.remove(&it.id) {
                                        if rules::validate_pair(&it.id, &it.en, &ru).is_ok() {
                                            accepted_pairs.push((it.en.clone(), ru));
                                        } else {
                                            rej += 1;
                                        }
                                    } else {
                                        rej += 1;
                                    }
                                }
                            } else {
                                rej += too_long.len();
                            }
                        }

                        let acc_n = accepted_pairs.len();
                        if !accepted_pairs.is_empty() {
                            on_batch(accepted_pairs);
                        }
                        let mut p = progress.lock().unwrap();
                        p.done += batch.len();
                        p.accepted += acc_n;
                        p.rejected += rej;
                        p.last_message = format!("Переведено {}/{} (принято {}, отклонено {})", p.done, p.total, p.accepted, p.rejected);
                    }
                    Err(e) => {
                        let mut p = progress.lock().unwrap();
                        p.done += batch.len();
                        p.errors += 1;
                        p.last_message = e;
                    }
                }
            }
        }));
    }

    for h in handles {
        let _ = h.join();
    }

    let mut p = progress.lock().unwrap();
    p.running = false;
    if stop.load(Ordering::Relaxed) {
        p.last_message = format!("Остановлено пользователем ({}/{})", p.done, p.total);
    } else {
        p.last_message = format!("Завершено! Принято {} переводов (отклонено {}, ошибок {})", p.accepted, p.rejected, p.errors);
    }
}
