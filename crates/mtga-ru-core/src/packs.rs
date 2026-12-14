//! Translation pack store (`packs/<slug>/pack.json` + `dict.bin`) and persistent config.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::compiler::{self, CompileStats};
use crate::dict::{
    DEFAULT_FLAGS, FLAG_FIT, FLAG_FONT_FIX, FLAG_GAMEPAD, FLAG_MARQUEE, FLAG_ORIGINAL, FLAG_TOUCH,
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
}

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

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            custom_game_dir: String::new(),
            active_pack: String::new(),
            fit: true,
            font_fix: true,
            marquee: false,
            original: true,
            touch_mode: cfg!(target_os = "linux"), // On SteamOS (Steam Deck / ROG Ally), touch mode enabled by default
            gamepad_mode: cfg!(target_os = "linux"), // On SteamOS, native gamepad (D-Pad + XYAB) enabled by default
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
        if f == 0 { DEFAULT_FLAGS } else { f }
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

    pub fn load_active_pairs(&self) -> HashMap<String, String> {
        if self.config.active_pack.is_empty() {
            return HashMap::new();
        }
        let p = self.pack_dir(&self.config.active_pack).join("pack.json");
        fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn import_source(
        &mut self,
        src: &Path,
        display_name: Option<&str>,
        port: u32,
        merge: bool,
        game_dir: Option<&Path>,
    ) -> Result<PackMeta, String> {
        let name = display_name
            .map(|s| s.to_string())
            .unwrap_or_else(|| src.file_name().unwrap_or_default().to_string_lossy().into_owned());
        let (new_pairs, files) = compiler::load_pairs_from_source(src)?;

        if merge && !self.config.active_pack.is_empty() {
            let stats = self.upsert_pairs(&new_pairs, port, game_dir)?;
            let slug = self.config.active_pack.clone();
            let meta = self.config.packs.get(&slug).cloned().unwrap_or(PackMeta {
                slug,
                name,
                pairs: stats.pairs,
                regex_count: stats.regex_count,
                bytes: stats.bytes,
                files: stats.files,
                updated_at: now_ts(),
            });
            return Ok(meta);
        }

        let slug = slugify(&name);
        let pdir = self.pack_dir(&slug);
        fs::create_dir_all(&pdir).map_err(|e| e.to_string())?;

        let map: HashMap<String, String> = new_pairs.iter().cloned().collect();
        let json_txt = serde_json::to_string(&map).map_err(|e| e.to_string())?;
        fs::write(pdir.join("pack.json"), json_txt).map_err(|e| e.to_string())?;

        let expanded = crate::cards::expand_for_runtime(&new_pairs, game_dir);
        let stats = compiler::compile_pairs_to_file(
            &expanded,
            &pdir.join("dict.bin"),
            self.config.flags(),
            port,
            files,
        )?;
        let meta = PackMeta {
            slug: slug.clone(),
            name,
            pairs: stats.pairs,
            regex_count: stats.regex_count,
            bytes: stats.bytes,
            files: stats.files,
            updated_at: now_ts(),
        };
        self.config.packs.insert(slug.clone(), meta.clone());
        self.config.active_pack = slug;
        self.save_config()?;
        Ok(meta)
    }

    /// Rebuilds `dict.bin` from `pack.json` of the active pack (automatically expanding `{oX}` and `CARDNAME`).
    pub fn rebuild_active(&mut self, port: u32, game_dir: Option<&Path>) -> Result<CompileStats, String> {
        let slug = self.config.active_pack.clone();
        if slug.is_empty() {
            return Err("Нет активного пака перевода".into());
        }
        let pdir = self.pack_dir(&slug);
        let map = self.load_active_pairs();
        let pairs: Vec<(String, String)> = map.into_iter().collect();
        let expanded = crate::cards::expand_for_runtime(&pairs, game_dir);
        let files = self
            .config
            .packs
            .get(&slug)
            .map(|m| m.files.clone())
            .unwrap_or_default();
        let stats = compiler::compile_pairs_to_file(
            &expanded,
            &pdir.join("dict.bin"),
            self.config.flags(),
            port,
            files,
        )?;
        if let Some(m) = self.config.packs.get_mut(&slug) {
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
            fs::write(pdir.join("pack.json"), "{}").map_err(|e| e.to_string())?;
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
                },
            );
            self.config.active_pack = slug;
        }
        let slug = self.config.active_pack.clone();
        let pdir = self.pack_dir(&slug);
        let mut map = self.load_active_pairs();
        for (en, ru) in updates {
            if ru.trim().is_empty() {
                map.remove(en);
            } else {
                map.insert(en.clone(), ru.clone());
            }
        }
        let json_txt = serde_json::to_string(&map).map_err(|e| e.to_string())?;
        fs::write(pdir.join("pack.json"), json_txt).map_err(|e| e.to_string())?;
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

    /// Exports the active translation pack (`pack.json` + `dict.bin`) as a `.zip` archive in memory.
    pub fn export_active_zip(&self) -> Result<Vec<u8>, String> {
        use std::io::{Cursor, Write};
        use zip::write::SimpleFileOptions;

        if self.config.active_pack.is_empty() {
            return Err("Нет активного пака перевода для экспорта".into());
        }
        let pdir = self.pack_dir(&self.config.active_pack);
        let pack_json = pdir.join("pack.json");
        if !pack_json.is_file() {
            return Err("Файл pack.json не найден".into());
        }
        let mut cursor = Cursor::new(Vec::<u8>::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            zw.start_file("pack.json", opts).map_err(|e| e.to_string())?;
            zw.write_all(&fs::read(&pack_json).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;

            let dict_bin = pdir.join("dict.bin");
            if dict_bin.is_file() {
                zw.start_file("dict.bin", opts).map_err(|e| e.to_string())?;
                zw.write_all(&fs::read(&dict_bin).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            }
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

        let dl_dir = self.data_dir.join("uploads");
        let _ = fs::create_dir_all(&dl_dir);
        let tmp_path = dl_dir.join(&fname);
        fs::write(&tmp_path, &bytes).map_err(|e| e.to_string())?;
        let res = self.import_source(&tmp_path, Some(&fname), port, merge, game_dir);
        let _ = fs::remove_file(&tmp_path);
        res
    }
}
