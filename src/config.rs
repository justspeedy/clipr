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
    std::fs::create_dir_all(app_dir())?;
    std::fs::write(app_dir().join("config.toml"), toml::to_string_pretty(cfg)?)?;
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

/// Encoded ring-buffer size in megabytes: bitrate × seconds / 8.
pub fn ram_estimate_mb(buffer_seconds: u32, bitrate_mbps: u32) -> u32 {
    ((bitrate_mbps as u64 * buffer_seconds as u64) / 8) as u32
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
        assert_eq!(ram_estimate_mb(60, 15), 112);
    }
}
