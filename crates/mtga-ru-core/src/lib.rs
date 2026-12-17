pub mod dict;
pub mod typeline;

#[cfg(feature = "full")]
pub mod compiler;
#[cfg(feature = "full")]
pub mod rules;
#[cfg(feature = "full")]
pub mod cards;
#[cfg(feature = "full")]
pub mod llm;
#[cfg(feature = "full")]
pub mod packs;
#[cfg(feature = "full")]
pub mod patcher;
#[cfg(feature = "full")]
pub mod updater;
#[cfg(feature = "full")]
pub mod journal;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GITHUB_REPO: &str = "davnozdu/mtga-ru-desktop";
