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
        std::fs::create_dir_all(app_dir())?;
        std::fs::write(&path, toml::to_string_pretty(&cfg)?)?;
        cfg
    };
    std::fs::create_dir_all(&cfg.clips_dir)?;
    Ok(cfg)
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
}
