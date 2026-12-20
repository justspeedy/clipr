//! ffmpeg (ddagrab -> NVENC -> MPEG-TS on stdout) + WASAPI loopback on stdin + RAM ring.
use crate::config::{app_dir, Config};
use crate::ts::{Framer, Ring};
use anyhow::{bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const NO_WINDOW: u32 = 0x0800_0000;

pub struct Recorder {
    ring: Arc<Mutex<Ring>>,
    child: Child,
    _audio: Option<cpal::Stream>,
    cfg: Config,
}

struct Audio {
    stream: cpal::Stream,
    rx: Receiver<Vec<f32>>,
    rate: u32,
    channels: u16,
}

fn start_audio() -> Result<Audio> {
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
        cfg.clone(),
        move |d: &[f32], _: &cpal::InputCallbackInfo| {
            let _ = tx.try_send(d.to_vec());
        },
        |e| eprintln!("audio: {e}"),
        None,
    )?;
    stream.play()?;
    Ok(Audio { stream, rx, rate: cfg.sample_rate, channels: cfg.channels })
}

/// Feeds loopback audio to ffmpeg, padding silence when nothing plays
/// (loopback delivers no packets then) so audio stays on wallclock.
fn pump_audio(mut out: impl Write, rx: Receiver<Vec<f32>>, rate: u32, ch: u16) {
    let per_sec = rate as u64 * ch as u64;
    let slack = per_sec / 10; // tolerate 100 ms of jitter before padding
    let start = Instant::now();
    let mut written: u64 = 0;
    let zeros = vec![0u8; (per_sec / 50 * 4) as usize];
    loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(buf) => {
                let bytes: Vec<u8> = buf.iter().flat_map(|s| s.to_le_bytes()).collect();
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
        let audio = if cfg.audio {
            start_audio().map_err(|e| eprintln!("audio disabled: {e}")).ok()
        } else {
            None
        };
        let log = std::fs::File::create(app_dir().join("ffmpeg.log"))?;
        let mut child = Command::new(&cfg.ffmpeg)
            .args(ffmpeg_args(cfg, audio.as_ref().map(|a| (a.rate, a.channels))))
            .stdin(if audio.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(log)
            .creation_flags(NO_WINDOW)
            .spawn()
            .context("ffmpeg not found (install it or set `ffmpeg` in config.toml)")?;

        let stream = audio.map(|a| {
            let stdin = child.stdin.take().unwrap();
            let (rate, ch) = (a.rate, a.channels);
            let rx = a.rx;
            std::thread::spawn(move || pump_audio(std::io::BufWriter::new(stdin), rx, rate, ch));
            a.stream
        });

        let ring = Arc::new(Mutex::new(Ring::new(cfg.buffer_seconds)));
        let mut stdout = child.stdout.take().unwrap();
        let r = ring.clone();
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
            eprintln!("ffmpeg output ended, see {}", app_dir().join("ffmpeg.log").display());
        });
        Ok(Self { ring, child, _audio: stream, cfg: cfg.clone() })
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
        let h = std::thread::spawn(move || pump_audio(w, rx, 1000, 2));
        std::thread::sleep(Duration::from_millis(500));
        drop(tx);
        h.join().unwrap();
        let samples = buf.lock().unwrap().len() / 4;
        // ~500 ms * 2000 samples/s = 1000, minus up to 100 ms slack
        assert!((700..=1100).contains(&samples), "{samples}");
        assert_eq!(samples % 2, 0);
    }
}
