use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Global hotkey, e.g. "F8" or "ctrl+shift+KeyS".
    pub hotkey: String,
    pub buffer_seconds: u32,
    pub fps: u32,
    pub bitrate_mbps: u32,
    /// h264_nvenc, hevc_nvenc or av1_nvenc.
    pub encoder: String,
    /// DXGI output index (0 = primary monitor).
    pub monitor: u32,
    /// Capture system audio (WASAPI loopback).
    pub audio: bool,
    pub clips_dir: PathBuf,
    /// Path to ffmpeg.exe (default: from PATH).
    pub ffmpeg: String,
}

impl Default for Config {
    fn default() -> Self {
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
        Self {
            hotkey: "F8".into(),
            buffer_seconds: 60,
            fps: 60,
            bitrate_mbps: 15,
            encoder: "h264_nvenc".into(),
            monitor: 0,
            audio: true,
            clips_dir: PathBuf::from(home).join("Videos").join("clipr"),
            ffmpeg: "ffmpeg".into(),
        }
    }
}

pub fn app_dir() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("clipr")
}

/// Loads %APPDATA%\clipr\config.toml, writing defaults on first run.
pub fn load() -> anyhow::Result<Config> {
    let path = app_dir().join("config.toml");
    let cfg = if path.exists() {
        toml::from_str(&std::fs::read_to_string(&path)?)?
    } else {
        let cfg = Config::default();
        save(&cfg)?;
        cfg
    };
    std::fs::create_dir_all(&cfg.clips_dir)?;
    Ok(cfg)
}

/// Writes `%APPDATA%\clipr\config.toml` and ensures the clips folder exists.
pub fn save(cfg: &Config) -> anyhow::Result<()> {
    save_to(&app_dir().join("config.toml"), cfg)
}

/// Atomically writes `cfg` to `path` (temp file + replace).
pub fn save_to(path: &std::path::Path, cfg: &Config) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, toml::to_string_pretty(cfg)?)?;
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::rename(&tmp, path)?;
    std::fs::create_dir_all(&cfg.clips_dir)?;
    Ok(())
}

/// Library window drops this file so the tray process can dump the RAM buffer.
pub fn save_request_path() -> PathBuf {
    app_dir().join("save.request")
}

/// Returns a short validation error, or `Ok` when the values can be persisted.
pub fn validate(cfg: &Config) -> Result<(), String> {
    if cfg.hotkey.trim().is_empty() {
        return Err("Save hotkey cannot be empty".into());
    }
    if !valid_hotkey(&cfg.hotkey) {
        return Err("Save hotkey is not a valid shortcut".into());
    }
    if !(10..=300).contains(&cfg.buffer_seconds) {
        return Err("Buffer length must be between 10 and 300 seconds".into());
    }
    if cfg.fps == 0 || cfg.fps > 240 {
        return Err("Frame rate must be between 1 and 240".into());
    }
    if !(1..=100).contains(&cfg.bitrate_mbps) {
        return Err("Bitrate must be between 1 and 100 Mbit/s".into());
    }
    if cfg.encoder.trim().is_empty() {
        return Err("Video encoder cannot be empty".into());
    }
    if cfg.clips_dir.as_os_str().is_empty() {
        return Err("Clips folder cannot be empty".into());
    }
    if cfg.ffmpeg.trim().is_empty() {
        return Err("ffmpeg path cannot be empty".into());
    }
    Ok(())
}

/// Encoded ring-buffer size in megabytes: round(bitrate × seconds / 8).
pub fn ram_estimate_mb(buffer_seconds: u32, bitrate_mbps: u32) -> u32 {
    ((buffer_seconds as f64 * bitrate_mbps as f64) / 8.0).round() as u32
}

/// True when `hotkey` parses with the same rules the tray uses.
pub fn valid_hotkey(hotkey: &str) -> bool {
    hotkey
        .trim()
        .parse::<global_hotkey::hotkey::HotKey>()
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_file_keeps_defaults() {
        let c: Config = toml::from_str("buffer_seconds = 30\nhotkey = \"F9\"").unwrap();
        assert_eq!(c.buffer_seconds, 30);
        assert_eq!(c.hotkey, "F9");
        assert_eq!(c.fps, Config::default().fps);
    }

    #[test]
    fn roundtrip() {
        let c = Config::default();
        let back: Config = toml::from_str(&toml::to_string_pretty(&c).unwrap()).unwrap();
        assert_eq!(c, back);
    }

    #[test]
    fn validates_ranges() {
        let mut c = Config::default();
        assert!(validate(&c).is_ok());
        c.buffer_seconds = 5;
        assert!(validate(&c).is_err());
        c.buffer_seconds = 60;
        c.hotkey.clear();
        assert!(validate(&c).is_err());
    }

    #[test]
    fn ram_estimate_matches_readme() {
        assert_eq!(ram_estimate_mb(60, 15), 113);
    }

    #[test]
    fn hotkey_parser_accepts_presets() {
        for key in ["F8", "F9", "Alt+F10", "Ctrl+Shift+S"] {
            assert!(valid_hotkey(key), "{key}");
        }
        assert!(!valid_hotkey(""));
        assert!(!valid_hotkey("NotAKey"));
    }

    #[test]
    fn save_to_roundtrip() {
        let dir = std::env::temp_dir().join("clipr-config-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("config.toml");
        let cfg = Config {
            hotkey: "F9".into(),
            buffer_seconds: 90,
            clips_dir: dir.join("clips"),
            ..Config::default()
        };
        save_to(&path, &cfg).unwrap();
        let back: Config = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back.hotkey, "F9");
        assert_eq!(back.buffer_seconds, 90);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
