//! Translation pack store (`packs/<slug>/pack.json` + `dict.bin`) and persistent config.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::compiler::{self, CompileStats};
use crate::dict::{DEFAULT_FLAGS, FLAG_FIT, FLAG_FONT_FIX, FLAG_MARQUEE, FLAG_ORIGINAL, FLAG_TOUCH};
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
    pub show_orig: bool,
    pub packs: HashMap<String, PackMeta>,
    pub llm: LlmConfig,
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
            show_orig: false,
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
    ) -> Result<PackMeta, String> {
        let name = display_name
            .map(|s| s.to_string())
            .unwrap_or_else(|| src.file_name().unwrap_or_default().to_string_lossy().into_owned());
        let (new_pairs, files) = compiler::load_pairs_from_source(src)?;

        if merge && !self.config.active_pack.is_empty() {
            let stats = self.upsert_pairs(&new_pairs, port)?;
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

        let stats = compiler::compile_pairs_to_file(
            &new_pairs,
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

    /// Rebuilds `dict.bin` from `pack.json` of the active pack (e.g. after manual edits or LLM updates).
    pub fn rebuild_active(&mut self, port: u32) -> Result<CompileStats, String> {
        let slug = self.config.active_pack.clone();
        if slug.is_empty() {
            return Err("Нет активного пака перевода".into());
        }
        let pdir = self.pack_dir(&slug);
        let map = self.load_active_pairs();
        let pairs: Vec<(String, String)> = map.into_iter().collect();
        let files = self
            .config
            .packs
            .get(&slug)
            .map(|m| m.files.clone())
            .unwrap_or_default();
        let stats = compiler::compile_pairs_to_file(
            &pairs,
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
    pub fn upsert_pairs(&mut self, updates: &[(String, String)], port: u32) -> Result<CompileStats, String> {
        if self.config.active_pack.is_empty() {
            // Create a default pack if none exists yet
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
        self.rebuild_active(port)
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
}
