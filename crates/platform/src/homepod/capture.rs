//! 使用 WASAPI 回环采集默认输出或指定应用的进程树。
use super::local::{self, Local};
use super::mix::{Frame, Inputs, Source};
use super::model::{Route, Settings};
use super::transport::{Failure, RATE};
use crate::{audio, util::take};
use std::collections::{BTreeMap, HashMap};
use std::mem::{size_of, ManuallyDrop};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::{implement, Interface, Ref, HRESULT};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Variant::VT_BLOB;

type Result<T> = std::result::Result<T, Failure>;

impl From<windows::core::Error> for Failure {
    fn from(_: windows::core::Error) -> Self {
        Failure::Capture
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated {
    done: mpsc::Sender<()>,
    _parameters: Box<AUDIOCLIENT_ACTIVATION_PARAMS>,
    _variant: Box<ManuallyDrop<PROPVARIANT>>,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        let _ = self.done.send(());
        Ok(())
    }
}

fn process_client(pid: u32) -> Result<IAudioClient> {
    let mut params = Box::new(AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: pid, ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE },
        },
    });
    // 让回调持有参数，超时后也由同一个对象释放内存。
    let blob = BLOB { cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32, pBlobData: std::ptr::from_mut(&mut *params).cast() };
    let variant = Box::new(ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 { Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 { vt: VT_BLOB, wReserved1: 0, wReserved2: 0, wReserved3: 0, Anonymous: PROPVARIANT_0_0_0 { blob } }) },
    }));
    let ptr = std::ptr::from_ref(&**variant);
    let (done, rx) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Activated { done, _parameters: params, _variant: variant }.into();
    unsafe {
        let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(ptr), &handler).map_err(|_| Failure::Routing)?;
        rx.recv_timeout(Duration::from_secs(3)).map_err(|_| Failure::Routing)?;
        let (mut status, mut object) = (HRESULT(0), None);
        op.GetActivateResult(&mut status, &mut object).map_err(|_| Failure::Routing)?;
        status.ok().map_err(|_| Failure::Routing)?;
        object.ok_or(Failure::Routing)?.cast().map_err(|_| Failure::Routing)
    }
}

struct Loopback {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    channels: usize,
    rate: usize,
    quiet: bool,
    scratch: Vec<Frame>,
}

impl Loopback {
    fn endpoint(device: &IMMDevice) -> Result<Self> {
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let mix = client.GetMixFormat()?;
            let format = *mix;
            let init = client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_NOPERSIST, 2_000_000, 0, mix, None);
            CoTaskMemFree(Some(mix.cast()));
            init?;
            Self::start(client, format, false)
        }
    }

    fn process(pid: u32, quiet: bool) -> Result<Self> {
        let client = process_client(pid)?;
        let fmt = WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: RATE as u32, nAvgBytesPerSec: RATE as u32 * 8, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 };
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        unsafe {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 600_000, 0, &fmt, None).map_err(|_| Failure::Routing)?;
        }
        Self::start(client, fmt, quiet)
    }

    fn start(client: IAudioClient, fmt: WAVEFORMATEX, quiet: bool) -> Result<Self> {
        let (channels, rate) = (fmt.nChannels as usize, fmt.nSamplesPerSec as usize);
        if !(1..=32).contains(&channels) || !(8000..=384000).contains(&rate) || fmt.wBitsPerSample != 32 || fmt.nBlockAlign as usize != channels * 4 {
            return Err(Failure::Capture);
        }
        let capture = unsafe { client.GetService()? };
        unsafe {
            client.Start()?;
        }
        Ok(Self { client, capture, channels, rate, quiet, scratch: Vec::with_capacity(rate / 8) })
    }

    fn read(&mut self, confirmed: bool) -> Result<&[Frame]> {
        self.scratch.clear();
        unsafe {
            for _ in 0..32 {
                if self.capture.GetNextPacketSize()? == 0 {
                    break;
                }
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let start = self.scratch.len();
                if data.is_null() || flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    self.scratch.resize(start + frames as usize, [0.; 2]);
                } else {
                    let src = std::slice::from_raw_parts(data.cast::<f32>(), frames as usize * self.channels);
                    self.scratch.extend(src.chunks_exact(self.channels).map(stereo));
                }
                self.capture.ReleaseBuffer(frames)?;
                if self.quiet {
                    restore_packet(&mut self.scratch[start..], confirmed);
                }
            }
        }
        Ok(&self.scratch)
    }
}

fn restore_packet(packet: &mut [Frame], confirmed: bool) {
    let peak = packet.iter().flatten().fold(0_f32, |v, x| v.max(x.abs()));
    let gain = local::gain(true, confirmed, peak);
    for value in packet.iter_mut().flatten() {
        *value *= gain;
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

fn stereo(src: &[f32]) -> Frame {
    let clean = |i| src.get(i).copied().filter(|v: &f32| v.is_finite()).unwrap_or_default();
    if src.len() == 1 {
        return [clean(0); 2];
    }
    let mut out = [clean(0), clean(1)];
    if src.len() > 2 {
        let center = if src.len() == 4 { 0. } else { clean(2) * 0.707 };
        for (i, x) in out.iter_mut().enumerate() {
            let sides = if src.len() == 4 { clean(2 + i) } else { clean(4 + i) + clean(6 + i) };
            *x += center + sides * 0.5;
        }
    }
    out
}

type Parents = HashMap<u32, (u32, Vec<u16>)>;

fn parents() -> Result<Parents> {
    let mut entries = HashMap::new();
    unsafe {
        let handle = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut p = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(handle, &mut p).is_ok() {
            loop {
                let end = p.szExeFile.iter().position(|&x| x == 0).unwrap_or(p.szExeFile.len());
                entries.insert(p.th32ProcessID, (p.th32ParentProcessID, p.szExeFile[..end].to_vec()));
                if Process32NextW(handle, &mut p).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(handle);
    }
    Ok(entries)
}

fn root_of(mut pid: u32, tree: &Parents) -> u32 {
    for _ in 0..32 {
        let Some((parent, name)) = tree.get(&pid) else { break };
        if *parent == 0 || *parent == pid || !tree.get(parent).is_some_and(|(_, n)| n == name) {
            break;
        }
        pid = *parent;
    }
    pid
}

fn session_route(pid: u32, exe: &str, tree: &Parents, cfg: &Settings) -> Option<(u32, Route)> {
    // 排除自身的回环会话，避免再次压低所有投放应用的音量。
    if pid == 0 || pid == std::process::id() || exe.is_empty() {
        return None;
    }
    Some((root_of(pid, tree), cfg.route(exe)))
}

fn owner(pid: u32, tree: &Parents, plans: &BTreeMap<u32, Route>) -> u32 {
    let mut target = pid;
    let mut ancestor = pid;
    for _ in 0..32 {
        let Some(&(parent, _)) = tree.get(&ancestor) else { break };
        if parent == 0 || parent == ancestor {
            break;
        }
        if plans.contains_key(&parent) {
            target = parent;
        }
        ancestor = parent;
    }
    target
}

struct Recorder {
    device: IMMDevice,
    id: String,
    sources: BTreeMap<u32, Loopback>,
    apps: BTreeMap<u32, Vec<String>>,
    local: Local,
    inputs: Arc<Mutex<Inputs>>,
}

impl Recorder {
    fn open(cfg: &Settings, inputs: Arc<Mutex<Inputs>>) -> Result<Self> {
        let device = unsafe { audio::enumerator()?.GetDefaultAudioEndpoint(eRender, eMultimedia)? };
        let id = take(unsafe { device.GetId()? });
        let local = Local::new(&id);
        let mut this = Self { device, id, sources: BTreeMap::new(), apps: BTreeMap::new(), local, inputs };
        if cfg.routed() {
            this.route(cfg)?;
        } else {
            let stream = Loopback::endpoint(&this.device)?;
            this.inputs.lock().map_err(|_| Failure::Capture)?.insert(0, Source::new(cfg.selected.clone(), stream.rate, cfg.buffer_ms));
            this.sources.insert(0, stream);
            if cfg.mute_computer {
                this.local.mute(&this.device)?;
            }
        }
        Ok(this)
    }

    fn route(&mut self, cfg: &Settings) -> Result<()> {
        let tree = parents()?;
        let mut active = Vec::new();
        let mut plans = BTreeMap::new();
        for (c, v, exe) in audio::controls(&self.device)? {
            if unsafe { c.GetState()? } != AudioSessionStateActive {
                continue;
            }
            let pid = unsafe { c.GetProcessId()? };
            let Some((root, route)) = session_route(pid, &exe, &tree, cfg) else { continue };
            plans.insert(root, route);
            active.push((root, local::session_id(&c)?, v, exe));
        }
        let mut held = BTreeMap::new();
        let mut needed = BTreeMap::new();
        self.apps.clear();
        for (root, id, v, exe) in active {
            let outer = owner(root, &tree, &plans);
            let route = &plans[&outer];
            let ids = cfg.destinations(route);
            if root != outer && cfg.destinations(&plans[&root]) != ids {
                return Err(Failure::Routing);
            }
            if ids.is_empty() {
                continue;
            }
            let quiet = cfg.mute_computer && *route != Route::Both;
            if quiet {
                held.insert(id, (outer, v));
            }
            self.apps.entry(outer).or_default().push(super::app_key(&exe));
            needed.insert(outer, (quiet, ids));
        }
        self.sources.retain(|pid, _| needed.contains_key(pid));
        self.inputs.lock().map_err(|_| Failure::Capture)?.retain(|pid, _| needed.contains_key(pid));
        for (&pid, &(quiet, ids)) in &needed {
            if !self.sources.contains_key(&pid) {
                let stream = Loopback::process(pid, quiet)?;
                let input = Source::new(ids.to_vec(), stream.rate, cfg.buffer_ms);
                self.inputs.lock().map_err(|_| Failure::Capture)?.insert(pid, input);
                self.sources.insert(pid, stream);
            }
        }
        self.local.track(held)
    }

    fn collect(&mut self) -> Result<()> {
        for (&pid, capture) in &mut self.sources {
            let confirmed = capture.quiet && self.local.confirm(pid)?;
            let samples = capture.read(confirmed)?;
            if samples.is_empty() {
                continue;
            }
            if let Some(apps) = self.apps.get(&pid) {
                audio::routed_samples(apps, samples, RATE);
            }
            let mut inputs = self.inputs.lock().map_err(|_| Failure::Capture)?;
            if let Some(source) = inputs.get_mut(&pid) {
                source.push(samples);
            }
        }
        Ok(())
    }

    fn run(mut self, mut cfg: Settings, stop: &AtomicBool, changes: mpsc::Receiver<(Settings, mpsc::Sender<()>)>) -> Result<()> {
        let mut check = Instant::now();
        while !stop.load(Relaxed) {
            if let Some((next, ready)) = changes.try_iter().last() {
                let shared = self.inputs.clone();
                shared.lock().map_err(|_| Failure::Capture)?.clear();
                if cfg.routed() && next.routed() {
                    self.sources.clear();
                    self.route(&next)?;
                } else {
                    drop(self);
                    self = Recorder::open(&next, shared)?;
                }
                cfg = next;
                let _ = ready.send(());
                check = Instant::now();
            }
            if check.elapsed() >= Duration::from_millis(if cfg.routed() { 250 } else { 750 }) {
                let current = unsafe { audio::enumerator()?.GetDefaultAudioEndpoint(eRender, eMultimedia)? };
                if take(unsafe { current.GetId()? }) != self.id {
                    return Err(Failure::Capture);
                }
                if cfg.routed() {
                    self.route(&cfg)?;
                }
                check = Instant::now();
            }
            self.collect()?;
            thread::sleep(Duration::from_millis(4));
        }
        Ok(())
    }
}

pub(super) struct Capture {
    changes: mpsc::Sender<(Settings, mpsc::Sender<()>)>,
    pending: Option<mpsc::Receiver<()>>,
    pub inputs: Arc<Mutex<Inputs>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<()>>>,
}

impl Capture {
    pub fn start(cfg: Settings) -> Result<Self> {
        let inputs = Arc::new(Mutex::new(Inputs::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, finish) = (inputs.clone(), stop.clone());
        let (started, ready) = mpsc::channel();
        let (changes, receive) = mpsc::channel();
        let worker = thread::Builder::new().name("HomePod WASAPI".into()).spawn(move || {
            unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            }
            let result = (|| {
                local::recover()?;
                let recorder = Recorder::open(&cfg, shared)?;
                let _ = started.send(());
                recorder.run(cfg, &finish, receive)
            })();
            unsafe {
                CoUninitialize();
            }
            result
        })?;
        let mut capture = Self { inputs, stop, thread: Some(worker), pending: None, changes };
        if ready.recv_timeout(Duration::from_secs(6)).is_err() {
            capture.stop.store(true, Relaxed);
            return Err(capture.join().err().unwrap_or(Failure::Capture));
        }
        Ok(capture)
    }

    pub fn change(&mut self, cfg: Settings) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.changes.send((cfg, tx)).map_err(|_| Failure::Capture)
    }

    pub fn ready(&mut self) -> bool {
        if self.pending.as_ref().is_some_and(|rx| rx.try_recv().is_ok()) {
            self.pending = None;
        }
        self.pending.is_none()
    }

    fn join(&mut self) -> Result<()> {
        if let Some(worker) = self.thread.take() {
            worker.join().map_err(|_| Failure::Capture)??;
        }
        Ok(())
    }

    pub fn check(&mut self) -> Result<()> {
        if self.thread.as_ref().is_some_and(JoinHandle::is_finished) {
            self.join()?;
            return Err(Failure::Capture);
        }
        Ok(())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        let _ = self.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_edge_keeps_netease_on_homepods_without_attenuating_the_recorder() {
        let mut cfg = super::super::model::tests::pair();
        cfg.apps.insert("msedge.exe".into(), Route::Computer);
        let recorder = std::process::id();
        let tree = HashMap::from([(1, (0, vec![1])), (2, (1, vec![1])), (3, (0, vec![2]))]);
        let sessions = [(2, "msedge.exe"), (3, "cloudmusic.exe"), (recorder, "smooth.exe")];
        let plans: BTreeMap<_, _> = sessions.iter().filter_map(|&(pid, exe)| session_route(pid, exe, &tree, &cfg)).collect();
        assert!(!plans.contains_key(&recorder));
        assert!(cfg.destinations(&plans[&1]).is_empty());
        assert_eq!(cfg.destinations(&plans[&3]), cfg.selected);
    }

    #[test]
    fn routed_spectrum_moves_after_restoring_the_quiet_session() {
        let (tx, rx) = mpsc::channel();
        let apps = [super::super::app_key(r"C:\Apps\CloudMusic.exe")];
        let mut packet: Vec<_> = (0..1500).map(|i| [(std::f32::consts::TAU * 700. * i as f32 / RATE as f32).sin() * 0.000005; 2]).collect();
        audio::listen(
            audio::LevelSource::HomePod("cloudmusic.exe".into()),
            Arc::new(move |v| {
                let _ = tx.send(v);
            }),
        );
        let read = |samples: &[Frame]| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(2) {
                audio::routed_samples(&apps, samples, RATE);
                if let Ok(v) = rx.recv_timeout(Duration::from_millis(20)) {
                    return Some(v);
                }
            }
            None
        };
        let quiet = read(&packet);
        restore_packet(&mut packet, true);
        let restored = read(&packet);
        audio::stop_listening();
        assert_eq!(quiet, Some([0.; audio::BANDS]));
        assert!(restored.unwrap()[2] > 0.5);
    }

    #[test]
    fn skip_duplicate_process_trees() {
        let tree = HashMap::from([(1, (0, vec![2])), (2, (1, vec![2])), (3, (2, vec![4]))]);
        assert_eq!(root_of(2, &tree), 1);
        assert_eq!(root_of(3, &tree), 3);
        let plans = BTreeMap::from([(1, Route::Follow), (3, Route::Follow)]);
        assert_eq!(owner(3, &tree, &plans), 1);
    }

    #[test]
    fn downmix_and_ignore_invalid_samples() {
        assert_eq!(stereo(&[0.25]), [0.25, 0.25]);
        assert_eq!(stereo(&[f32::NAN, f32::INFINITY]), [0., 0.]);
        assert_eq!(stereo(&[0., 0., 1., 0., 0., 0.]), [0.707; 2]);
    }

    #[test]
    #[ignore = "仅在有音频输出的本机验证 WASAPI，丢弃采样并保持当前静音状态"]
    fn open_local_and_process_loopback_without_sending() {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
        }
        let device = unsafe { audio::enumerator().unwrap().GetDefaultAudioEndpoint(eRender, eMultimedia).unwrap() };
        let mut endpoint = Loopback::endpoint(&device).unwrap();
        let mut process = Loopback::process(std::process::id(), false).unwrap();
        thread::sleep(Duration::from_millis(36));
        endpoint.read(false).unwrap();
        process.read(false).unwrap();
        drop((endpoint, process, device));
        unsafe {
            CoUninitialize();
        }
    }
}
