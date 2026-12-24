//! Records the sound of chosen apps (Windows process loopback), and lists apps with sound.
use crate::config::SoundSource;
use anyhow::{Context, Result, anyhow};
use std::collections::{HashMap, VecDeque};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, SyncSender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    CreateEventW, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HRESULT, HSTRING, IUnknown, Interface, PWSTR, Ref, implement, w};

/// Windows converts to this format, whatever the output device uses.
pub const RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
/// Samples held back per app so that uneven delivery does not cause gaps (40 ms).
const HOLD: usize = (RATE / 25) as usize * CHANNELS as usize;

/// Process id -> (parent id, exe name).
type Processes = HashMap<u32, (u32, String)>;

fn processes() -> Processes {
    let mut out = Processes::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
            let name = String::from_utf16_lossy(&e.szExeFile[..len]);
            out.insert(e.th32ProcessID, (e.th32ParentProcessID, name));
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// The app's first process. Apps like Discord play sound from a child of it.
fn root_pid(all: &Processes, app: &str) -> Option<u32> {
    let is_app = |pid: &u32| all.get(pid).is_some_and(|p| p.1.eq_ignore_ascii_case(app));
    all.iter()
        .filter(|(pid, (parent, _))| is_app(pid) && !is_app(parent))
        .map(|(pid, _)| *pid)
        .min()
}

/// True when `pid` was started by `ancestor`, directly or through other processes.
fn descends(all: &Processes, mut pid: u32, ancestor: u32) -> bool {
    // Process ids are reused, so a chain could loop.
    for _ in 0..32 {
        match all.get(&pid) {
            Some((parent, _)) if *parent == ancestor => return true,
            Some((parent, _)) => pid = *parent,
            None => return false,
        }
    }
    false
}

/// What to capture. Windows always takes a process together with the ones it started.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Only(u32),
    AllExcept(u32),
}

/// Picks the captures for `source`. `sessions` are the processes that have a sound stream.
fn plan(source: &SoundSource, all: &Processes, sessions: &[u32]) -> Vec<Target> {
    let has = |list: &[String], exe: &str| list.iter().any(|a| a.eq_ignore_ascii_case(exe));
    let wanted = |pid: u32| {
        all.get(&pid).is_some_and(|(_, exe)| match source {
            SoundSource::Off => false,
            SoundSource::Only(apps) => has(apps, exe),
            SoundSource::AllExcept(apps) => !has(apps, exe),
        })
    };
    if let SoundSource::AllExcept(apps) = source {
        let roots: Vec<u32> = apps.iter().filter_map(|a| root_pid(all, a)).collect();
        match roots[..] {
            // clipr itself makes no sound, so leaving it out records everything.
            [] => return vec![Target::AllExcept(std::process::id())],
            [root]
                if !sessions
                    .iter()
                    .any(|p| wanted(*p) && descends(all, *p, root)) =>
            {
                return vec![Target::AllExcept(root)];
            }
            _ => {}
        }
    }
    let picked: Vec<u32> = sessions.iter().copied().filter(|p| wanted(*p)).collect();
    let mut out = vec![];
    for &p in &picked {
        // Already part of another capture, or it would bring in an app that is switched off.
        let covered = picked.iter().any(|o| descends(all, p, *o));
        let leaks = |p| sessions.iter().any(|s| !wanted(*s) && descends(all, *s, p));
        if covered && !picked.iter().any(|o| descends(all, p, *o) && leaks(*o)) || leaks(p) {
            continue;
        }
        if !out.contains(&Target::Only(p)) {
            out.push(Target::Only(p));
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct SoundApp {
    pub exe: String,
    pub name: String,
}

/// Readable name for an exe when the app gives none: "Discord.exe" becomes "Discord".
pub fn app_label(exe: &str) -> String {
    let name = exe.rsplit_once('.').map_or(exe, |(name, _)| name);
    let name = name.strip_suffix("-Win64-Shipping").unwrap_or(name);
    let mut chars = name.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The product description stored in the exe, such as "Google Chrome".
fn description(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut path, mut len) = ([0u16; 1024], 1024);
        let found = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        found.ok()?;
        let path = HSTRING::from_wide(&path[..len as usize]);
        let size = GetFileVersionInfoSizeW(&path, None);
        // u32 items keep the block aligned.
        let mut block = vec![0u32; size as usize / 4 + 1];
        GetFileVersionInfoW(&path, None, size, block.as_mut_ptr().cast()).ok()?;
        let block = block.as_ptr().cast();
        let (mut data, mut n) = (std::ptr::null_mut(), 0);
        let lang = w!("\\VarFileInfo\\Translation");
        if !VerQueryValueW(block, lang, &mut data, &mut n).as_bool() || n < 4 {
            return None;
        }
        let [lang, page] = *data.cast::<[u16; 2]>();
        let key = format!("\\StringFileInfo\\{lang:04x}{page:04x}\\FileDescription");
        if !VerQueryValueW(block, &HSTRING::from(key), &mut data, &mut n).as_bool() {
            return None;
        }
        let text = std::slice::from_raw_parts(data.cast::<u16>(), n as usize);
        let text = String::from_utf16_lossy(text);
        let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
        (1..=40)
            .contains(&text.chars().count())
            .then(|| text.into())
    }
}

/// Apps that have a sound stream right now, sorted by name.
pub fn apps_with_sound() -> Vec<SoundApp> {
    static NAMES: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    let mut names = NAMES.get_or_init(Default::default).lock().unwrap();
    // Own thread: the caller may use a different COM mode.
    let pids = std::thread::spawn(|| {
        let mut pids = vec![];
        let _ = unsafe { session_pids(&mut pids) };
        pids
    });
    let pids = pids.join().unwrap_or_default();
    let all = processes();
    let mut apps: Vec<SoundApp> = vec![];
    for pid in pids {
        let Some((_, exe)) = all.get(&pid) else {
            continue;
        };
        if exe.eq_ignore_ascii_case("clipr.exe")
            || !exe.to_lowercase().ends_with(".exe")
            || apps.iter().any(|a| a.exe.eq_ignore_ascii_case(exe))
        {
            continue;
        }
        let name = names
            .entry(exe.clone())
            .or_insert_with(|| description(pid).unwrap_or_else(|| app_label(exe)));
        apps.push(SoundApp {
            exe: exe.clone(),
            name: name.clone(),
        });
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

unsafe fn session_pids(out: &mut Vec<u32>) -> windows::core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for d in 0..devices.GetCount()? {
            let Ok(manager) = devices
                .Item(d)
                .and_then(|dev| dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None))
            else {
                continue;
            };
            let sessions = manager.GetSessionEnumerator()?;
            for s in 0..sessions.GetCount()? {
                let control = sessions.GetSession(s)?.cast::<IAudioSessionControl2>()?;
                // Id 0 is the system sounds session.
                out.extend(control.GetProcessId().ok().filter(|p| *p != 0));
            }
        }
        Ok(())
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(Sender<windows::core::Result<IAudioClient>>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        op: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let get = || -> windows::core::Result<IAudioClient> {
            let (mut hr, mut out) = (HRESULT(0), None::<IUnknown>);
            unsafe { op.ok()?.GetActivateResult(&mut hr, &mut out)? };
            hr.ok()?;
            out.ok_or_else(windows::core::Error::empty)?.cast()
        };
        let _ = self.0.send(get());
        Ok(())
    }
}

/// A running capture of one target.
struct Capture {
    client: IAudioClient,
    reader: IAudioCaptureClient,
    event: HANDLE,
}

impl Capture {
    fn open(target: Target) -> Result<Self> {
        let (pid, mode) = match target {
            Target::Only(p) => (p, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE),
            Target::AllExcept(p) => (p, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE),
        };
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: mode,
                },
            },
        };
        // Never dropped: dropping a PROPVARIANT would free `params`, which lives on the stack.
        let variant = ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    Anonymous: PROPVARIANT_0_0_0 {
                        blob: BLOB {
                            cbSize: size_of_val(&params) as u32,
                            pBlobData: (&raw mut params).cast(),
                        },
                    },
                    ..Default::default()
                }),
            },
        });
        let (tx, rx) = channel();
        let handler: IActivateAudioInterfaceCompletionHandler = Activated(tx).into();
        let frame = CHANNELS * 4;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
            nChannels: CHANNELS,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * frame as u32,
            nBlockAlign: frame,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        unsafe {
            let _op = ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(&*variant),
                &handler,
            )?;
            let client = rx
                .recv_timeout(Duration::from_secs(3))
                .context("Windows did not answer")??;
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                1_000_000,
                0,
                &format,
                None,
            )?;
            let reader = client.GetService()?;
            let event = CreateEventW(None, false, false, None)?;
            let capture = Self {
                client,
                reader,
                event,
            };
            capture.client.SetEventHandle(event)?;
            capture.client.Start()?;
            Ok(capture)
        }
    }

    /// Hands every ready packet to `sink`.
    fn read(&self, mut sink: impl FnMut(&[f32])) -> windows::core::Result<()> {
        unsafe {
            let mut zeros = vec![];
            while self.reader.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                self.reader
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let n = frames as usize * CHANNELS as usize;
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                if zeros.len() < n {
                    zeros.resize(n, 0.0);
                }
                sink(if silent || data.is_null() {
                    &zeros[..n]
                } else {
                    std::slice::from_raw_parts(data.cast::<f32>(), n)
                });
                self.reader.ReleaseBuffer(frames)?;
            }
            Ok(())
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            let _ = CloseHandle(self.event);
        }
    }
}

/// One app on its way into the mix.
struct Voice {
    target: Target,
    capture: Capture,
    queue: VecDeque<f32>,
    playing: bool,
}

/// Adds up the next `n` samples of every queue. A queue that ran dry waits for `HOLD` again.
fn mix<'a>(
    queues: impl Iterator<Item = (&'a mut VecDeque<f32>, &'a mut bool)>,
    n: usize,
) -> Vec<f32> {
    let mut out = vec![0.0f32; n];
    for (queue, playing) in queues {
        *playing |= queue.len() >= HOLD;
        if !*playing {
            continue;
        }
        // Drop what piled up, or this app would drift behind the picture.
        if queue.len() > n + 5 * HOLD {
            queue.drain(..queue.len() - n - HOLD);
        }
        *playing = queue.len() >= n;
        let take = queue.len().min(n);
        for (o, s) in out.iter_mut().zip(queue.drain(..take)) {
            *o += s;
        }
    }
    out.iter_mut().for_each(|s| *s = s.clamp(-1.0, 1.0));
    out
}

/// Records on its own thread until dropped.
pub struct AppCapture(Arc<AtomicBool>);

impl Drop for AppCapture {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl AppCapture {
    /// Sends the sound that `source` asks for to `tx`. Apps may start, quit or restart.
    pub fn start(source: SoundSource, tx: SyncSender<Vec<f32>>) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (ready_tx, ready) = channel();
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            // Shows right away whether this Windows can do it, even if no chosen app is open.
            let probe = Capture::open(Target::AllExcept(std::process::id()));
            let works = probe.is_ok();
            let _ = ready_tx.send(probe.map(drop));
            if works {
                run(&source, &tx, &stopped);
            }
        });
        ready
            .recv()
            .map_err(|_| anyhow!("sound thread stopped"))?
            .context("this Windows version cannot choose apps")?;
        Ok(Self(stop))
    }
}

fn run(source: &SoundSource, tx: &SyncSender<Vec<f32>>, stopped: &AtomicBool) {
    let mut voices: Vec<Voice> = vec![];
    let mut checked: Option<Instant> = None;
    let start = Instant::now();
    let mut sent = 0;
    while !stopped.load(Ordering::Relaxed) {
        if checked.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            checked = Some(Instant::now());
            let mut sessions = vec![];
            let _ = unsafe { session_pids(&mut sessions) };
            let targets = plan(source, &processes(), &sessions);
            voices.retain(|v| targets.contains(&v.target));
            for target in targets {
                if voices.iter().any(|v| v.target == target) {
                    continue;
                }
                // A failure is tried again next time; until then the app is silent.
                if let Ok(capture) = Capture::open(target) {
                    voices.push(Voice {
                        target,
                        capture,
                        queue: VecDeque::new(),
                        playing: false,
                    });
                }
            }
        }
        std::thread::sleep(Duration::from_millis(10));
        voices.retain_mut(|v| v.capture.read(|d| v.queue.extend(d)).is_ok());
        // The mix follows the clock, like the picture.
        let due = (start.elapsed().as_micros() * RATE as u128 / 1_000_000) as usize;
        let n = (due - sent) * CHANNELS as usize;
        sent = due;
        let queues = voices.iter_mut().map(|v| (&mut v.queue, &mut v.playing));
        let _ = tx.try_send(mix(queues, n));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    fn list(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn plans_captures() {
        let all: Processes = [
            (10, (1, "explorer.exe")),
            (20, (10, "Discord.exe")),
            (21, (20, "Discord.exe")),
            (30, (10, "steam.exe")),
            (31, (30, "game.exe")),
            (40, (10, "firefox.exe")),
        ]
        .map(|(pid, (parent, name))| (pid, (parent, name.to_owned())))
        .into();
        let me = std::process::id();
        let sound = [21, 31, 40];
        let except = |apps: &[&str], s: &[u32]| plan(&SoundSource::AllExcept(list(apps)), &all, s);
        let only = |apps: &[&str], s: &[u32]| plan(&SoundSource::Only(list(apps)), &all, s);
        use Target::*;

        assert_eq!(root_pid(&all, "discord.exe"), Some(20));
        assert_eq!(except(&[], &sound), [AllExcept(me)]);
        assert_eq!(except(&["closed.exe"], &sound), [AllExcept(me)]);
        assert_eq!(except(&["discord.exe"], &sound), [AllExcept(20)]);
        // Leaving out two apps means capturing each of the others.
        assert_eq!(except(&["Discord.exe", "firefox.exe"], &sound), [Only(31)]);
        // Leaving out Steam must not silence the game it started.
        assert_eq!(
            except(&["steam.exe"], &sound),
            [Only(21), Only(31), Only(40)]
        );

        assert_eq!(
            only(&["discord.exe", "game.exe"], &sound),
            [Only(21), Only(31)]
        );
        assert_eq!(only(&["closed.exe"], &sound), []);
        // Steam and its game are one capture, so the game is not heard twice.
        assert_eq!(only(&["steam.exe", "game.exe"], &[30, 31]), [Only(30)]);
        // Steam alone would bring in the game that is switched off.
        assert_eq!(only(&["steam.exe"], &[30, 31]), []);
    }

    #[test]
    fn mixes_apps_without_drifting() {
        let mut a: VecDeque<f32> = vec![0.25; HOLD].into();
        let mut b: VecDeque<f32> = vec![0.5; HOLD - 2].into();
        let (mut pa, mut pb) = (false, false);
        let mut run = |a: &mut _, b: &mut _, n| mix([(a, &mut pa), (b, &mut pb)].into_iter(), n);
        assert_eq!(run(&mut a, &mut b, 4), [0.25; 4], "b has too little yet");
        b.extend([0.5; 2]);
        assert_eq!(run(&mut a, &mut b, 4), [0.75; 4]);
        b.extend(vec![0.9; HOLD * 10]);
        run(&mut a, &mut b, 4);
        assert_eq!(b.len(), HOLD, "a backlog is dropped");
        assert_eq!(run(&mut a, &mut b, 2), [1.0; 2], "never louder than full");
    }

    #[test]
    fn app_labels() {
        assert_eq!(app_label("Discord.exe"), "Discord");
        assert_eq!(app_label("firefox.exe"), "Firefox");
        assert_eq!(
            app_label("FortniteClient-Win64-Shipping.exe"),
            "FortniteClient"
        );
        assert_eq!(app_label(""), "");
    }

    /// Strength of the 15 kHz and 13 kHz test tones in about 2 seconds of recording.
    fn tones(source: SoundSource) -> [f64; 2] {
        let (tx, rx) = sync_channel(4096);
        let capture = AppCapture::start(source, tx).unwrap();
        std::thread::sleep(Duration::from_millis(2500));
        drop(capture);
        let left: Vec<f32> = rx.iter().flatten().step_by(2).skip(12_000).collect();
        assert!(left.len() > 90_000, "only {} samples", left.len());
        [15_000.0, 13_000.0].map(|hz| {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, s) in left.iter().enumerate() {
                let a = std::f64::consts::TAU * hz * i as f64 / RATE as f64;
                re += *s as f64 * a.cos();
                im += *s as f64 * a.sin();
            }
            re.hypot(im) * 2.0 / left.len() as f64
        })
    }

    /// Needs an output device, a quiet 15 kHz tone from tone-a.exe and 13 kHz from tone-b.exe.
    #[test]
    #[ignore]
    fn records_only_the_chosen_apps() {
        let open: Vec<_> = apps_with_sound();
        println!("{open:?}");
        assert!(open.iter().any(|a| a.exe == "tone-a.exe"));
        let (a, b) = ("tone-a.exe", "tone-b.exe");
        for (source, expected) in [
            (SoundSource::AllExcept(vec![]), [true, true]),
            (SoundSource::AllExcept(list(&[a])), [false, true]),
            (SoundSource::AllExcept(list(&[a, b])), [false, false]),
            (SoundSource::Only(list(&[b])), [false, true]),
            (SoundSource::Only(list(&[a, b])), [true, true]),
        ] {
            let got = tones(source.clone());
            println!("{source:?}: {:.6} {:.6}", got[0], got[1]);
            for (level, on) in got.into_iter().zip(expected) {
                assert!(if on { level > 0.002 } else { level < 0.0001 }, "{level}");
            }
        }
    }
}
