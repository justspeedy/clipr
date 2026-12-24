//! ffmpeg (ddagrab -> NVENC -> MPEG-TS on stdout) + WASAPI loopback on stdin + RAM ring.
use crate::config::{app_dir, Config, SoundSource};
use crate::sound::{self, AppCapture};
use crate::ts::{Framer, Ring};
use anyhow::{bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Threading::{CreateMutexW, OpenMutexW};

pub const NO_WINDOW: u32 = 0x0800_0000;
/// Standard access right, enough to see that the mutex exists.
const SYNCHRONIZE: u32 = 0x0010_0000;

/// Named mutex that exists exactly while the tray process is recording.
/// The library window is a separate process and checks it to show the real state.
pub struct RecordingFlag(HANDLE);

fn flag_name() -> Vec<u16> {
    "Local\\clipr-recording\0".encode_utf16().collect()
}

impl RecordingFlag {
    pub fn raise() -> Self {
        Self(unsafe { CreateMutexW(std::ptr::null(), 0, flag_name().as_ptr()) })
    }
}

impl Drop for RecordingFlag {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

pub fn recorder_running() -> bool {
    let h = unsafe { OpenMutexW(SYNCHRONIZE, 0, flag_name().as_ptr()) };
    if h.is_null() {
        return false;
    }
    unsafe { CloseHandle(h) };
    true
}

pub struct Recorder {
    ring: Arc<Mutex<Ring>>,
    alive: Arc<AtomicBool>,
    child: Child,
    _audio: Option<AudioSource>,
    audio_error: Option<String>,
    volume: Arc<AtomicU32>,
    cfg: Config,
}

/// Keeps the sound capture running until dropped.
enum AudioSource {
    Everything { _stream: cpal::Stream },
    SomeApps { _capture: AppCapture },
}

struct Audio {
    source: AudioSource,
    rx: Receiver<Vec<f32>>,
    rate: u32,
    channels: u16,
}

fn start_audio(wanted: SoundSource) -> Result<Audio> {
    if wanted != SoundSource::AllExcept(vec![]) {
        let (tx, rx) = sync_channel::<Vec<f32>>(256);
        let source = AudioSource::SomeApps { _capture: AppCapture::start(wanted, tx)? };
        return Ok(Audio { source, rx, rate: sound::RATE, channels: sound::CHANNELS });
    }
    let dev = cpal::default_host()
        .default_output_device()
        .context("no output device")?;
    let sup = dev.default_output_config()?;
    if sup.sample_format() != cpal::SampleFormat::F32 {
        bail!("loopback format {:?} not supported", sup.sample_format());
    }
    let cfg = sup.config();
    let (tx, rx) = sync_channel::<Vec<f32>>(256);
    // Building an input stream on an output device = WASAPI loopback.
    let stream = dev.build_input_stream(
        cfg,
        move |d: &[f32], _: &cpal::InputCallbackInfo| {
            let _ = tx.try_send(d.to_vec());
        },
        |e| eprintln!("audio: {e}"),
        None,
    )?;
    stream.play()?;
    Ok(Audio { source: AudioSource::Everything { _stream: stream }, rx, rate: cfg.sample_rate, channels: cfg.channels })
}

/// Feeds loopback audio to ffmpeg, padding silence when nothing plays
/// (loopback delivers no packets then) so audio stays on wallclock.
fn pump_audio(mut out: impl Write, rx: Receiver<Vec<f32>>, rate: u32, ch: u16, volume: &AtomicU32) {
    let per_sec = rate as u64 * ch as u64;
    let slack = per_sec / 10; // tolerate 100 ms of jitter before padding
    let start = Instant::now();
    let mut written: u64 = 0;
    let zeros = vec![0u8; (per_sec / 50 * 4) as usize];
    loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(buf) => {
                let gain = volume.load(Ordering::Relaxed) as f32 / 100.0;
                let bytes: Vec<u8> = buf.iter().flat_map(|s| (s * gain).to_le_bytes()).collect();
                if out.write_all(&bytes).is_err() {
                    return;
                }
                written += buf.len() as u64;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            Err(_) => {}
        }
        let expected = start.elapsed().as_millis() as u64 * per_sec / 1000;
        while written + slack < expected {
            let n = ((expected - written) as usize * 4).min(zeros.len()) / (4 * ch as usize) * (4 * ch as usize);
            if n == 0 || out.write_all(&zeros[..n]).is_err() {
                return;
            }
            written += n as u64 / 4;
        }
    }
}

pub fn ffmpeg_args(cfg: &Config, audio: Option<(u32, u16)>) -> Vec<String> {
    let mut a: Vec<String> = vec!["-hide_banner", "-loglevel", "error", "-nostdin", "-f", "lavfi", "-i"]
        .into_iter()
        .map(String::from)
        .collect();
    a.push(format!("ddagrab=output_idx={}:framerate={}", cfg.monitor, cfg.fps));
    if let Some((rate, ch)) = audio {
        a.extend(["-f", "f32le", "-ar", &rate.to_string(), "-ac", &ch.to_string(), "-i", "pipe:0"].map(String::from));
    }
    let b = format!("{}M", cfg.bitrate_mbps);
    let g = cfg.fps.to_string();
    a.extend(["-c:v", &cfg.encoder, "-preset", "p4", "-rc", "cbr", "-b:v", &b, "-g", &g, "-bf", "0"].map(String::from));
    if audio.is_some() {
        a.extend(["-c:a", "aac", "-b:a", "160k"].map(String::from));
    }
    a.extend(["-f", "mpegts", "-mpegts_flags", "+resend_headers", "pipe:1"].map(String::from));
    a
}

impl Recorder {
    pub fn start(cfg: &Config) -> Result<Self> {
        let (audio, audio_error) = match cfg.sound_source() {
            SoundSource::Off => (None, None),
            wanted => match start_audio(wanted) {
                Ok(a) => (Some(a), None),
                Err(e) => {
                    eprintln!("audio disabled: {e:#}");
                    (None, Some(format!("{e:#}")))
                }
            },
        };
        let volume = Arc::new(AtomicU32::new(cfg.volume.min(100)));
        let log = std::fs::File::create(app_dir().join("ffmpeg.log"))?;
        let mut child = Command::new(&cfg.ffmpeg)
            .args(ffmpeg_args(cfg, audio.as_ref().map(|a| (a.rate, a.channels))))
            .stdin(if audio.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(log)
            .creation_flags(NO_WINDOW)
            .spawn()
            .context("ffmpeg not found (install it or set `ffmpeg` in config.toml)")?;

        let source = audio.map(|a| {
            let stdin = child.stdin.take().unwrap();
            let (rate, ch) = (a.rate, a.channels);
            let rx = a.rx;
            let volume = volume.clone();
            std::thread::spawn(move || pump_audio(std::io::BufWriter::new(stdin), rx, rate, ch, &volume));
            a.source
        });

        let ring = Arc::new(Mutex::new(Ring::new(cfg.buffer_seconds)));
        let mut stdout = child.stdout.take().unwrap();
        let r = ring.clone();
        let alive = Arc::new(AtomicBool::new(true));
        let running = alive.clone();
        std::thread::spawn(move || {
            let t0 = Instant::now();
            let mut framer = Framer::default();
            let mut buf = vec![0u8; 64 * 1024];
            while let Ok(n) = stdout.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let now = t0.elapsed().as_millis() as u64;
                let mut ring = r.lock().unwrap();
                framer.feed(&buf[..n], |p| ring.push(p, now));
            }
            running.store(false, Ordering::Relaxed);
            eprintln!("ffmpeg output ended, see {}", app_dir().join("ffmpeg.log").display());
        });
        Ok(Self { ring, alive, child, _audio: source, audio_error, volume, cfg: cfg.clone() })
    }

    /// Why sound is missing although it is switched on.
    pub fn audio_error(&self) -> Option<&str> {
        self.audio_error.as_deref()
    }

    /// Takes effect at once, without losing the replay.
    pub fn set_volume(&self, percent: u32) {
        self.volume.store(percent.min(100), Ordering::Relaxed);
    }

    /// False once ffmpeg has stopped delivering video.
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub fn buffered_bytes(&self) -> usize {
        self.ring.lock().unwrap().bytes()
    }

    /// Remuxes the buffer to MP4 without re-encoding. Blocks until written.
    pub fn save(&self) -> Result<PathBuf> {
        let ts = self.ring.lock().unwrap().snapshot().context("buffer still empty")?;
        let t = unsafe {
            let mut t = std::mem::zeroed();
            windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
            t
        };
        let name = format!(
            "clip_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}.mp4",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        );
        let out = self.cfg.clips_dir.join(name);
        let mut p = Command::new(&self.cfg.ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "mpegts", "-i", "pipe:0", "-c", "copy", "-movflags", "+faststart"])
            .arg(&out)
            .stdin(Stdio::piped())
            .creation_flags(NO_WINDOW)
            .spawn()?;
        p.stdin.take().unwrap().write_all(&ts)?;
        if !p.wait()?.success() {
            bail!("ffmpeg remux failed");
        }
        Ok(out)
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_flag_follows_its_owner() {
        // Skip when a real recorder is running on this PC.
        if recorder_running() {
            return;
        }
        let flag = RecordingFlag::raise();
        assert!(recorder_running());
        drop(flag);
        assert!(!recorder_running());
    }

    #[test]
    fn args_without_audio_have_one_input() {
        let a = ffmpeg_args(&Config::default(), None);
        assert_eq!(a.iter().filter(|s| *s == "-i").count(), 1);
        assert!(!a.contains(&"aac".to_string()));
    }

    #[test]
    fn args_with_audio() {
        let a = ffmpeg_args(&Config::default(), Some((48000, 2)));
        assert!(a.windows(2).any(|w| w == ["-ar", "48000"]));
        assert!(a.windows(2).any(|w| w == ["-g", "60"]));
    }

    #[test]
    fn pump_pads_silence_when_idle() {
        let (tx, rx) = sync_channel(1);
        let buf = Arc::new(Mutex::new(Vec::new()));
        struct W(Arc<Mutex<Vec<u8>>>);
        impl Write for W {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let w = W(buf.clone());
        let h = std::thread::spawn(move || pump_audio(w, rx, 1000, 2, &AtomicU32::new(100)));
        std::thread::sleep(Duration::from_millis(500));
        drop(tx);
        h.join().unwrap();
        let samples = buf.lock().unwrap().len() / 4;
        // ~500 ms * 2000 samples/s = 1000, minus up to 100 ms slack
        assert!((700..=1100).contains(&samples), "{samples}");
        assert_eq!(samples % 2, 0);
    }

    #[test]
    fn pump_applies_volume() {
        for (percent, expected) in [(100, 0.5f32), (50, 0.25), (0, 0.0)] {
            let (tx, rx) = sync_channel(1);
            tx.send(vec![0.5; 4]).unwrap();
            drop(tx);
            let mut out = Vec::new();
            pump_audio(&mut out, rx, 48000, 2, &AtomicU32::new(percent));
            assert_eq!(out[..4], expected.to_le_bytes(), "{percent} %");
        }
    }
}
