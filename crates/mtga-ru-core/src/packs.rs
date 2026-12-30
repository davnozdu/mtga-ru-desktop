//! Translation pack store (`packs/<slug>/pack.json` + `dict.bin`) and persistent config.

use std::collections::HashMap;
use std::fs;

use indexmap::IndexMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::compiler::{self, CompileStats};
use crate::dict::{
    FLAG_FIT, FLAG_FONT_FIX, FLAG_GAMEPAD, FLAG_MARQUEE, FLAG_ORIGINAL, FLAG_TOUCH,
};
use crate::llm::LlmConfig;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PackMeta {
    pub slug: String,
    pub name: String,
    pub pairs: u32,
    pub regex_count: u32,
    pub bytes: usize,
    pub files: Vec<String>,
    pub updated_at: u64,
    /// pairs rejected by the validator on the last import
    #[serde(default)]
    pub rejected: u32,
    /// validator report of the last import
    #[serde(default)]
    pub report: String,
}

/// Pack pairs in file order (`pack.json` keeps this order).
pub type PackPairs = IndexMap<String, String>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppConfig {
    pub custom_game_dir: String,
    pub active_pack: String,
    pub fit: bool,
    pub font_fix: bool,
    pub marquee: bool,
    pub original: bool,
    #[serde(default)]
    pub touch_mode: bool,
    #[serde(default)]
    pub gamepad_mode: bool,
    pub show_orig: bool,
    #[serde(default = "default_sync_url")]
    pub dict_sync_url: String,
    #[serde(default)]
    pub dict_sync_token: String,
    pub packs: HashMap<String, PackMeta>,
    pub llm: LlmConfig,
}

pub fn default_sync_url() -> String {
    "https://github.com/davnozdu/mtga-ru-launcher/releases/download/dict-master/dict-master.zip"
        .to_string()
}

/// Словари проекта: все лежат в одном релизе `dict-master` и ставятся отдельными переводами.
pub const DEFAULT_PACKS: [(&str, &str, &str); 4] = [
    ("dict-master", "dict-master.zip", "https://github.com/davnozdu/mtga-ru-launcher/releases/download/dict-master/dict-master.zip"),
    ("dict-claude", "dict-claude.zip", "https://github.com/davnozdu/mtga-ru-launcher/releases/download/dict-master/dict-claude.zip"),
    ("dict-gpt", "dict-gpt.zip", "https://github.com/davnozdu/mtga-ru-launcher/releases/download/dict-master/dict-gpt.zip"),
    ("dict-gemini", "dict-gemini.zip", "https://github.com/davnozdu/mtga-ru-launcher/releases/download/dict-master/dict-gemini.zip"),
];

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            custom_game_dir: String::new(),
            active_pack: String::new(),
            fit: true,
            font_fix: true,
            marquee: false,
            original: true,
            touch_mode: cfg!(target_os = "linux"), // На SteamOS тач-режим включён по умолчанию
            gamepad_mode: cfg!(any(target_os = "linux", target_os = "windows")), // ROG Ally / Steam Deck / Xbox (на ПК не мешает мыши)
            show_orig: false,
            dict_sync_url: default_sync_url(),
            dict_sync_token: String::new(),
            packs: HashMap::new(),
            llm: LlmConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn flags(&self) -> u32 {
        let mut f = 0;
        if self.fit { f |= FLAG_FIT; }
        if self.font_fix { f |= FLAG_FONT_FIX; }
        if self.marquee { f |= FLAG_MARQUEE; }
        if self.original { f |= FLAG_ORIGINAL; }
        if self.touch_mode { f |= FLAG_TOUCH; }
        if self.gamepad_mode { f |= FLAG_GAMEPAD; }
        f
    }
}

pub struct PackStore {
    pub data_dir: PathBuf,
    pub packs_dir: PathBuf,
    pub config_path: PathBuf,
    pub config: AppConfig,
}

fn now_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn slugify(name: &str) -> String {
    let base = name
        .trim_end_matches(".zip")
        .trim_end_matches(".ZIP")
        .trim_end_matches(".txt")
        .trim_end_matches(".json")
        .trim_end_matches(".bin");
    let mut s = String::new();
    let mut prev_dash = false;
    for ch in base.chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '-' {
            for lc in ch.to_lowercase() {
                s.push(lc);
            }
            prev_dash = false;
        } else if !prev_dash && !s.is_empty() {
            s.push('-');
            prev_dash = true;
        }
    }
    let s = s.trim_matches('-').chars().take(60).collect::<String>();
    if s.is_empty() {
        format!("pack-{}", now_ts())
    } else {
        s
    }
}

impl PackStore {
    pub fn open(data_dir: PathBuf) -> Self {
        let packs_dir = data_dir.join("packs");
        let config_path = data_dir.join("config.json");
        let _ = fs::create_dir_all(&packs_dir);
        let config = fs::read_to_string(&config_path)
            .ok()
            .and_then(|s| serde_json::from_str::<AppConfig>(&s).ok())
            .unwrap_or_default();
        Self {
            data_dir,
            packs_dir,
            config_path,
            config,
        }
    }

    pub fn save_config(&self) -> Result<(), String> {
        let tmp = self.config_path.with_extension("json.tmp");
        let txt = serde_json::to_string_pretty(&self.config).map_err(|e| e.to_string())?;
        fs::write(&tmp, txt).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &self.config_path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn pack_dir(&self, slug: &str) -> PathBuf {
        self.packs_dir.join(slug)
    }

    pub fn active_dict_bin(&self) -> Option<PathBuf> {
        if self.config.active_pack.is_empty() {
            return None;
        }
        let p = self.pack_dir(&self.config.active_pack).join("dict.bin");
        if p.is_file() { Some(p) } else { None }
    }

    pub fn load_active_pairs(&self) -> PackPairs {
        if self.config.active_pack.is_empty() {
            return PackPairs::new();
        }
        self.load_pack(&self.config.active_pack)
    }

    pub fn load_pack(&self, slug: &str) -> PackPairs {
        let p = self.pack_dir(slug).join("pack.json");
        fs::read_to_string(p)
            .ok()
            .and_then(|s| compiler::parse_pack_json(&s).ok())
            .map(|v| v.into_iter().collect())
            .unwrap_or_default()
    }

    fn write_pack_json(dir: &Path, map: &PackPairs) -> Result<(), String> {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let txt = serde_json::to_string(map).map_err(|e| e.to_string())?;
        let tmp = dir.join("pack.json.tmp");
        fs::write(&tmp, txt).map_err(|e| e.to_string())?;
        fs::rename(&tmp, dir.join("pack.json")).map_err(|e| e.to_string())
    }

    /// Imports `.zip` / `.txt` / `pack.json` / folder. Every pair goes through the validator
    /// (kind of string from the game databases, so the card frame is checked on rules text only).
    /// `merge` — keep the active pack and put new pairs over it; otherwise a new pack is created.
    pub fn import_source(
        &mut self,
        src: &Path,
        display_name: Option<&str>,
        port: u32,
        merge: bool,
        game_dir: Option<&Path>,
    ) -> Result<PackMeta, String> {
        self.import_source_with_activation(src, display_name, port, merge, game_dir, true)
    }

    fn import_source_with_activation(
        &mut self,
        src: &Path,
        display_name: Option<&str>,
        port: u32,
        merge: bool,
        game_dir: Option<&Path>,
        activate: bool,
    ) -> Result<PackMeta, String> {
        let name = display_name
            .map(|s| s.to_string())
            .unwrap_or_else(|| src.file_name().unwrap_or_default().to_string_lossy().into_owned());
        let (raw, files) = compiler::load_pairs_from_source(src)?;
        // repeated keys: the last file/line wins, position of the first is kept
        let incoming: PackPairs = raw.into_iter().filter(|(k, v)| !k.is_empty() && !v.is_empty()).collect();
        let incoming: Vec<(String, String)> = incoming.into_iter().collect();

        let kinds = crate::cards::kind_index(game_dir);
        let (checked, report) = crate::rules::filter(&incoming, |en| kinds.get(en).copied().unwrap_or("ui"));
        if checked.is_empty() {
            return Err(format!("ни одна строка не прошла проверку — {}", report.text()));
        }

        let merging = merge && !self.config.active_pack.is_empty();
        let mut map = if merging { self.load_active_pairs() } else { PackPairs::new() };
        for (k, v) in checked {
            map.insert(k, v);
        }
        let slug = if merging { self.config.active_pack.clone() } else { slugify(&name) };
        let meta_name = if merging {
            self.config.packs.get(&slug).map(|m| m.name.clone()).unwrap_or(name)
        } else {
            name
        };
        Self::write_pack_json(&self.pack_dir(&slug), &map)?;
        let prev_files = if merging {
            self.config.packs.get(&slug).map(|m| m.files.clone()).unwrap_or_default()
        } else {
            Vec::new()
        };
        self.config.packs.insert(
            slug.clone(),
            PackMeta {
                slug: slug.clone(),
                name: meta_name,
                pairs: map.len() as u32,
                regex_count: 0,
                bytes: 0,
                files: prev_files.into_iter().chain(files).collect(),
                updated_at: now_ts(),
                rejected: report.rejected() as u32,
                report: if report.rejected() > 0 { report.text() } else { String::new() },
            },
        );
        if activate || self.config.active_pack.is_empty() || self.active_dict_bin().is_none() {
            self.config.active_pack = slug.clone();
        }
        self.rebuild_pack(&slug, port, game_dir)?;
        Ok(self.config.packs.get(&slug).cloned().unwrap())
    }

    /// Saves pairs as a new active pack (LLM "translate everything from scratch").
    pub fn save_new_pack(
        &mut self,
        name: &str,
        pairs: &[(String, String)],
        port: u32,
        game_dir: Option<&Path>,
    ) -> Result<PackMeta, String> {
        let slug = slugify(name);
        let map: PackPairs = pairs.iter().cloned().collect();
        Self::write_pack_json(&self.pack_dir(&slug), &map)?;
        self.config.packs.insert(
            slug.clone(),
            PackMeta {
                slug: slug.clone(),
                name: name.to_string(),
                pairs: map.len() as u32,
                regex_count: 0,
                bytes: 0,
                files: vec![],
                updated_at: now_ts(),
                rejected: 0,
                report: String::new(),
            },
        );
        self.config.active_pack = slug.clone();
        self.save_config()?;
        self.rebuild_active(port, game_dir)?;
        Ok(self.config.packs.get(&slug).cloned().unwrap())
    }

    /// Rebuilds `dict.bin` from `pack.json` of the active pack (automatically expanding `{oX}` and `CARDNAME`).
    pub fn rebuild_active(&mut self, port: u32, game_dir: Option<&Path>) -> Result<CompileStats, String> {
        let slug = self.config.active_pack.clone();
        if slug.is_empty() {
            return Err("Нет активного пака перевода".into());
        }
        self.rebuild_pack(&slug, port, game_dir)
    }

    fn rebuild_pack(&mut self, slug: &str, port: u32, game_dir: Option<&Path>) -> Result<CompileStats, String> {
        let pdir = self.pack_dir(slug);
        let pairs: Vec<(String, String)> = self.load_pack(slug).into_iter().collect();
        let expanded = crate::cards::expand_for_runtime(&pairs, game_dir);
        let files = self
            .config
            .packs
            .get(slug)
            .map(|m| m.files.clone())
            .unwrap_or_default();
        let stats = compiler::compile_pairs_to_file(
            &expanded,
            &pdir.join("dict.bin"),
            self.config.flags(),
            port,
            files,
        )?;
        if let Some(m) = self.config.packs.get_mut(slug) {
            m.pairs = stats.pairs;
            m.regex_count = stats.regex_count;
            m.bytes = stats.bytes;
            m.updated_at = now_ts();
        }
        self.save_config()?;
        Ok(stats)
    }

    /// Merges new/edited `(en, ru)` pairs into the active pack and rebuilds `dict.bin`.
    pub fn upsert_pairs(
        &mut self,
        updates: &[(String, String)],
        port: u32,
        game_dir: Option<&Path>,
    ) -> Result<CompileStats, String> {
        if self.config.active_pack.is_empty() {
            let slug = "custom".to_string();
            let pdir = self.pack_dir(&slug);
            fs::create_dir_all(&pdir).map_err(|e| e.to_string())?;
            Self::write_pack_json(&pdir, &PackPairs::new())?;
            self.config.packs.insert(
                slug.clone(),
                PackMeta {
                    slug: slug.clone(),
                    name: "Пользовательский перевод".into(),
                    pairs: 0,
                    regex_count: 0,
                    bytes: 0,
                    files: vec![],
                    updated_at: now_ts(),
                    rejected: 0,
                    report: String::new(),
                },
            );
            self.config.active_pack = slug;
        }
        let slug = self.config.active_pack.clone();
        let pdir = self.pack_dir(&slug);
        let mut map = self.load_active_pairs();
        for (en, ru) in updates {
            if ru.trim().is_empty() {
                map.shift_remove(en);
            } else {
                map.insert(en.clone(), ru.clone());
            }
        }
        Self::write_pack_json(&pdir, &map)?;
        self.rebuild_active(port, game_dir)
    }

    pub fn delete_pack(&mut self, slug: &str) -> Result<(), String> {
        let pdir = self.pack_dir(slug);
        if pdir.is_dir() {
            let _ = fs::remove_dir_all(&pdir);
        }
        self.config.packs.remove(slug);
        if self.config.active_pack == slug {
            self.config.active_pack = self.config.packs.keys().next().cloned().unwrap_or_default();
        }
        self.save_config()
    }

    /// Exports the active pack as one `.zip`: `pack.json` (SteamOS / macOS / Windows) and
    /// `Text/mtga-ru-full.txt` in XUnity format (Android, BepInEx) — the same layout as the
    /// master dictionary and the Android launcher export.
    pub fn export_active_zip(&self) -> Result<Vec<u8>, String> {
        use std::io::{Cursor, Write};
        use zip::write::SimpleFileOptions;

        if self.config.active_pack.is_empty() {
            return Err("Нет активного пака перевода для экспорта".into());
        }
        let pack_json = self.pack_dir(&self.config.active_pack).join("pack.json");
        if !pack_json.is_file() {
            return Err("Файл pack.json не найден".into());
        }
        let map = self.load_active_pairs();
        let mut txt = String::with_capacity(map.len() * 96);
        for (k, v) in &map {
            if let Some(pat) = k.strip_prefix(crate::rules::REGEX_PREFIX) {
                let pat = pat.replace('\n', "\\n").replace('\r', "\\r").replace('=', "\\=");
                txt.push_str(&format!("r:{}={}\n", pat, compiler::escape_xunity(v)));
            } else {
                txt.push_str(&format!("{}={}\n", compiler::escape_xunity(k), compiler::escape_xunity(v)));
            }
        }
        let mut cursor = Cursor::new(Vec::<u8>::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            zw.start_file("pack.json", opts).map_err(|e| e.to_string())?;
            zw.write_all(&fs::read(&pack_json).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            zw.start_file("Text/mtga-ru-full.txt", opts).map_err(|e| e.to_string())?;
            zw.write_all(txt.as_bytes()).map_err(|e| e.to_string())?;
            zw.finish().map_err(|e| e.to_string())?;
        }
        Ok(cursor.into_inner())
    }

    /// Downloads a translation archive from GitHub Releases or custom server/LAN URL and imports it.
    pub fn pull_from_url(
        &mut self,
        url: &str,
        token: &str,
        merge: bool,
        port: u32,
        game_dir: Option<&Path>,
    ) -> Result<PackMeta, String> {
        let (bytes, fname) = download_dict(url, token)?;
        self.import_downloaded(&bytes, &fname, merge, port, game_dir)
    }

    /// Собирает словарь из уже скачанного архива (скачивание — без блокировки хранилища).
    pub fn import_downloaded(
        &mut self,
        bytes: &[u8],
        fname: &str,
        merge: bool,
        port: u32,
        game_dir: Option<&Path>,
    ) -> Result<PackMeta, String> {
        self.import_downloaded_with_activation(bytes, fname, merge, port, game_dir, true)
    }

    pub fn has_default_pack(&self, slug: &str) -> bool {
        self.config.packs.contains_key(slug)
            && self.pack_dir(slug).join("pack.json").is_file()
            && self.pack_dir(slug).join("dict.bin").is_file()
    }

    pub fn import_default_pack(
        &mut self, bytes: &[u8], fname: &str, port: u32, game_dir: Option<&Path>,
    ) -> Result<PackMeta, String> {
        self.import_downloaded_with_activation(bytes, fname, false, port, game_dir, false)
    }

    fn import_downloaded_with_activation(
        &mut self, bytes: &[u8], fname: &str, merge: bool, port: u32,
        game_dir: Option<&Path>, activate: bool,
    ) -> Result<PackMeta, String> {
        let dl_dir = self.data_dir.join("uploads");
        let _ = fs::create_dir_all(&dl_dir);
        let tmp_path = dl_dir.join(fname);
        fs::write(&tmp_path, bytes).map_err(|e| e.to_string())?;
        let res = self.import_source_with_activation(&tmp_path, Some(fname), port, merge, game_dir, activate);
        let _ = fs::remove_file(&tmp_path);
        res
    }
}

/// Скачивает архив словаря по ссылке. Возвращает байты и имя файла.
pub fn download_dict(url: &str, token: &str) -> Result<(Vec<u8>, String), String> {
    use std::io::Read;
    use std::time::Duration;

    let clean_url = url.trim();
    if clean_url.is_empty() {
        return Err("Не указан URL для синхронизации словаря".into());
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(120))
        .build();
    let mut req = agent
        .get(clean_url)
        .set("User-Agent", &format!("mtga-ru-desktop/{}", crate::APP_VERSION));
    if !token.trim().is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", token.trim()));
    }
    let resp = req
        .call()
        .map_err(|e| format!("Не удалось скачать словарь с {}: {}", clean_url, e))?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Ошибка чтения ответа: {}", e))?;
    if bytes.is_empty() {
        return Err("Сервер вернул пустой файл".into());
    }
    let fname = clean_url
        .split('?')
        .next()
        .unwrap_or(clean_url)
        .rsplit('/')
        .next()
        .filter(|s| s.contains('.'))
        .unwrap_or("dict-sync.zip")
        .to_string();
    Ok((bytes, fname))
}
