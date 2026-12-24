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
    /// Recorded loudness in percent, 0 to 100.
    pub volume: u32,
    /// Whether apps in neither list below are recorded, also ones opened later.
    pub other_apps: bool,
    /// Exe names that are recorded when `other_apps` is off.
    pub record_apps: Vec<String>,
    /// Exe names that are left out when `other_apps` is on.
    pub skip_apps: Vec<String>,
    /// Older setting for a single app, moved to `skip_apps` when read.
    #[serde(skip_serializing)]
    pub skip_app: String,
    pub clips_dir: PathBuf,
    /// Path to ffmpeg.exe (default: from PATH).
    pub ffmpeg: String,
    /// Clipr's window is light instead of dark.
    pub light_theme: bool,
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
            volume: 100,
            other_apps: true,
            record_apps: vec![],
            skip_apps: vec![],
            skip_app: String::new(),
            clips_dir: PathBuf::from(home).join("Videos").join("clipr"),
            ffmpeg: "ffmpeg".into(),
            light_theme: false,
        }
    }
}

pub fn app_dir() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("clipr")
}

/// Which sound ends up in the clips. Apps are exe names.
#[derive(Clone, Debug, PartialEq)]
pub enum SoundSource {
    Off,
    AllExcept(Vec<String>),
    Only(Vec<String>),
}

fn has(list: &[String], exe: &str) -> bool {
    list.iter().any(|a| a.eq_ignore_ascii_case(exe))
}

impl Config {
    fn parse(text: &str) -> Result<Self, toml::de::Error> {
        let mut cfg: Self = toml::from_str(text)?;
        let old = std::mem::take(&mut cfg.skip_app);
        if !old.trim().is_empty() && !has(&cfg.skip_apps, old.trim()) {
            cfg.skip_apps.push(old.trim().into());
        }
        Ok(cfg)
    }

    pub fn sound_source(&self) -> SoundSource {
        match (self.audio, self.other_apps) {
            (false, _) => SoundSource::Off,
            (true, true) => SoundSource::AllExcept(self.skip_apps.clone()),
            (true, false) => SoundSource::Only(self.record_apps.clone()),
        }
    }

    pub fn records_app(&self, exe: &str) -> bool {
        if self.other_apps {
            !has(&self.skip_apps, exe)
        } else {
            has(&self.record_apps, exe)
        }
    }

    pub fn set_app(&mut self, exe: &str, record: bool) {
        // `skip_apps` also remembers switched-off apps while `other_apps` is off.
        for (list, keep) in [
            (&mut self.skip_apps, !record),
            (&mut self.record_apps, record && !self.other_apps),
        ] {
            if !keep {
                list.retain(|a| !a.eq_ignore_ascii_case(exe));
            } else if !has(list, exe) {
                list.push(exe.into());
            }
        }
    }

    /// Switches all other apps. The apps in `listed` keep the state they have.
    pub fn set_other_apps<'a>(&mut self, on: bool, listed: impl Iterator<Item = &'a str>) {
        let states: Vec<_> = listed.map(|exe| (exe, self.records_app(exe))).collect();
        self.other_apps = on;
        for (exe, record) in states {
            self.set_app(exe, record);
        }
    }

    /// True when the recorder has to start again to follow `other`.
    pub fn needs_new_capture(&self, other: &Config) -> bool {
        self.sound_source() != other.sound_source() || self.monitor != other.monitor
    }

    /// Takes over the settings that apply while recording.
    pub fn copy_live_from(&mut self, other: &Config) {
        self.audio = other.audio;
        self.volume = other.volume;
        self.other_apps = other.other_apps;
        self.record_apps = other.record_apps.clone();
        self.skip_apps = other.skip_apps.clone();
        self.monitor = other.monitor;
    }
}

/// Reads the saved settings without creating anything. `None` while the file is being replaced.
pub fn read_saved() -> Option<Config> {
    Config::parse(&std::fs::read_to_string(app_dir().join("config.toml")).ok()?).ok()
}

/// Changes whenever config.toml is saved.
pub fn saved_stamp() -> Option<std::time::SystemTime> {
    std::fs::metadata(app_dir().join("config.toml"))
        .ok()?
        .modified()
        .ok()
}

/// Loads %APPDATA%\clipr\config.toml, writing defaults on first run.
pub fn load() -> anyhow::Result<Config> {
    let path = app_dir().join("config.toml");
    let cfg = if path.exists() {
        Config::parse(&std::fs::read_to_string(&path)?)?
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
    if cfg.volume > 100 {
        return Err("Sound volume must be between 0 and 100 percent".into());
    }
    if cfg.sound_source() == SoundSource::Only(vec![]) {
        return Err("Switch on at least one app, or switch off Record sound".into());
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
        // Files from before the sound settings keep recording everything at full volume.
        assert_eq!(
            (c.sound_source(), c.volume),
            (SoundSource::AllExcept(vec![]), 100)
        );
    }

    #[test]
    fn old_single_app_setting_moves_to_the_list() {
        let c = Config::parse("skip_app = \"Discord.exe\"").unwrap();
        assert_eq!(c.skip_apps, ["Discord.exe"]);
        let saved = toml::to_string_pretty(&c).unwrap();
        assert!(!saved.contains("skip_app ="), "{saved}");
        assert_eq!(Config::parse(&saved).unwrap(), c);
    }

    #[test]
    fn choosing_apps() {
        let mut c = Config::default();
        c.set_app("Discord.exe", false);
        c.set_app("firefox.exe", false);
        assert!(!c.records_app("discord.exe") && c.records_app("game.exe"));
        c.set_app("DISCORD.exe", true);
        assert_eq!(
            c.sound_source(),
            SoundSource::AllExcept(vec!["firefox.exe".into()])
        );
        c.set_app("firefox.exe", true);
        assert_eq!(c, Config::default(), "switching back leaves no trace");

        c.other_apps = false;
        assert!(validate(&c).is_err(), "no app at all");
        c.set_app("game.exe", true);
        c.set_app("Discord.exe", true);
        assert!(validate(&c).is_ok());
        assert!(c.records_app("Discord.exe") && !c.records_app("firefox.exe"));
        c.set_app("Discord.exe", false);
        assert_eq!(c.sound_source(), SoundSource::Only(vec!["game.exe".into()]));
        c.audio = false;
        assert_eq!(c.sound_source(), SoundSource::Off);
    }

    #[test]
    fn switching_all_other_apps_keeps_the_listed_ones() {
        let mut c = Config::default();
        c.set_app("music.exe", false);
        c.set_app("Discord.exe", false);
        let before = c.clone();
        let listed = ["Discord.exe", "game.exe", "music.exe"];
        c.set_other_apps(false, listed.into_iter());
        assert_eq!(c.sound_source(), SoundSource::Only(vec!["game.exe".into()]));
        c.set_other_apps(true, listed.into_iter());
        assert_eq!(c, before);
    }

    #[test]
    fn live_settings() {
        let mut running = Config {
            fps: 30,
            ..Config::default()
        };
        let mut new = Config {
            volume: 40,
            ..Config::default()
        };
        assert!(!running.needs_new_capture(&new));
        new.monitor = 1;
        assert!(running.needs_new_capture(&new));
        running.copy_live_from(&new);
        assert_eq!((running.volume, running.monitor, running.fps), (40, 1, 30));
        new.volume = 101;
        assert!(validate(&new).is_err());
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
