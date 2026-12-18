//! Self-updater via GitHub Releases `version.json` with SHA-256 verification.

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{APP_VERSION, GITHUB_REPO};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssetInfo {
    pub url: String,
    pub sha256: String,
    pub filename: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VersionManifest {
    pub version: String,
    pub notes: String,
    pub steamos: Option<AssetInfo>,
    pub macos: Option<AssetInfo>,
    pub windows: Option<AssetInfo>,
    #[serde(default)]
    pub linux: Option<AssetInfo>,
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateCheck {
    pub current: String,
    pub latest: String,
    pub available: bool,
    pub notes: String,
    pub download_url: String,
    pub sha256: String,
}

/// Стабильная версия старше любой предварительной; beta.2 старше beta.1.
fn parse_ver(v: &str) -> (u32, u32, u32, bool, Vec<(bool, u32, String)>) {
    let clean = v.trim().trim_start_matches('v').split('+').next().unwrap_or("");
    let (core, pre) = clean.split_once('-').unwrap_or((clean, ""));
    let mut parts = core.split('.').map(|s| s.parse::<u32>().unwrap_or(0));
    let preview = pre.split('.').filter(|s| !s.is_empty()).map(|s| {
        match s.parse::<u32>() {
            Ok(n) => (false, n, String::new()),
            Err(_) => (true, 0, s.to_owned()),
        }
    }).collect();
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        pre.is_empty(),
        preview,
    )
}

pub fn check_for_updates() -> Result<UpdateCheck, String> {
    let url = format!(
        "https://github.com/{}/releases/latest/download/version.json",
        GITHUB_REPO
    );
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(15))
        .build();
    let resp = agent
        .get(&url)
        .set("User-Agent", &format!("mtga-ru-desktop/{}", APP_VERSION))
        .call()
        .map_err(|e| format!("Не удалось проверить обновления: {}", e))?;
    let manifest: VersionManifest = resp
        .into_json()
        .map_err(|e| format!("Некорректный version.json: {}", e))?;

    let asset = if cfg!(target_os = "macos") {
        manifest.macos.as_ref()
    } else if cfg!(target_os = "windows") {
        manifest.windows.as_ref()
    } else if std::env::var_os("DECKY_PLUGIN_SETTINGS_DIR").is_some() {
        manifest.steamos.as_ref()
    } else {
        // портативная Linux-версия; в старых version.json её нет — тогда пакет SteamOS
        manifest.linux.as_ref().or(manifest.steamos.as_ref())
    };

    let available = parse_ver(&manifest.version) > parse_ver(APP_VERSION);
    Ok(UpdateCheck {
        current: APP_VERSION.to_string(),
        latest: manifest.version,
        available,
        notes: manifest.notes,
        download_url: asset.map(|a| a.url.clone()).unwrap_or_default(),
        sha256: asset.map(|a| a.sha256.clone()).unwrap_or_default(),
    })
}

pub fn download_and_verify(url: &str, expected_sha256: &str, dst: &Path) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(120))
        .build();
    let resp = agent
        .get(url)
        .set("User-Agent", &format!("mtga-ru-desktop/{}", APP_VERSION))
        .call()
        .map_err(|e| format!("Ошибка загрузки обновления: {}", e))?;

    let mut bytes = Vec::new();
    resp.into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Ошибка чтения обновления: {}", e))?;

    if !expected_sha256.is_empty() {
        let got = hex::encode(Sha256::digest(&bytes));
        if !got.eq_ignore_ascii_case(expected_sha256.trim()) {
            return Err(format!("SHA-256 не совпал (ожидалось {}, получено {})", expected_sha256, got));
        }
    }
    if let Some(p) = dst.parent() {
        let _ = fs::create_dir_all(p);
    }
    fs::write(dst, &bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::parse_ver;

    #[test]
    fn beta_is_older_than_release() {
        assert!(parse_ver("1.6.0") > parse_ver("1.6.0-beta.1"));
        assert!(parse_ver("1.6.0-beta.1") > parse_ver("1.5.1"));
        assert!(parse_ver("v1.5.1") == parse_ver("1.5.1"));
        assert!(parse_ver("1.6.0-beta.2") > parse_ver("1.6.0-beta.1"));
        assert!(parse_ver("1.6.0-beta.10") > parse_ver("1.6.0-beta.2"));
    }
}
