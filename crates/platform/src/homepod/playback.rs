//! 在独立线程按声卡时钟发送音频，控制请求和窗口绘制不占用发包线程。
use super::capture::Capture;
use super::mix::Mix;
use super::model::Settings;
use super::transport::{self, Failure, FRAMES, RATE};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Stats {
    pub settled: Option<u64>,
    pub outputs: usize,
    pub packets: u64,
    pub timing: u64,
    pub feedback: u64,
    pub resent: u64,
    pub non_silent: u64,
}

pub(super) struct Session {
    stop: Arc<AtomicBool>,
    settings: Sender<(Settings, u64)>,
    pub status: Receiver<Stats>,
    worker: Option<JoinHandle<Result<(), Failure>>>,
}

impl Session {
    pub fn start(cfg: Settings, mode: transport::ConnectMode, revision: u64) -> Result<Self, Failure> {
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let (settings, changes) = mpsc::channel();
        let (send, status) = mpsc::channel();
        let worker = thread::Builder::new().name("HomePod RTP".into()).spawn(move || play(cfg, &done, changes, send, mode, revision)).map_err(|_| Failure::Network)?;
        Ok(Self { stop, settings, status, worker: Some(worker) })
    }

    pub fn change(&self, cfg: &Settings, revision: u64) {
        let _ = self.settings.send((cfg.clone(), revision));
    }
    pub fn cancel(&self) {
        self.stop.store(true, Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.stop.load(Relaxed)
    }

    pub fn finished(&mut self) -> Option<Result<(), Failure>> {
        if !self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            return None;
        }
        Some(self.worker.take()?.join().unwrap_or(Err(Failure::Network)))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Priority(Option<HANDLE>, bool);
impl Priority {
    fn audio() -> Self {
        unsafe { Self(AvSetMmThreadCharacteristicsW(w!("Audio"), &mut 0).ok(), timeBeginPeriod(1) == 0) }
    }
}

impl Drop for Priority {
    fn drop(&mut self) {
        unsafe {
            if let Some(task) = self.0 {
                let _ = AvRevertMmThreadCharacteristics(task);
            }
            if self.1 {
                timeEndPeriod(1);
            }
        }
    }
}

fn play(mut cfg: Settings, stop: &AtomicBool, changes: Receiver<(Settings, u64)>, post: Sender<Stats>, mode: transport::ConnectMode, mut revision: u64) -> Result<(), Failure> {
    let (start, mut outputs) = transport::connect(&cfg, stop, mode)?;
    if stop.load(Relaxed) {
        return Ok(());
    }
    let _priority = Priority::audio();
    let mut capture = Capture::start(cfg.clone())?;
    let mut mixes = outputs.iter().map(|o| Mix::new(&cfg, &o.id)).collect::<Vec<_>>();
    let mut fade = if cfg.active_profile.is_some() { 0.0 } else { 1.0 };
    let mut raise_at = None;
    let mut packet = 0u64;
    let mut next_report = Duration::ZERO;
    let mut non_silent = 0;
    while !stop.load(Relaxed) {
        if let Some((latest, next)) = changes.try_iter().last() {
            if revision != next {
                revision = next;
                fade = 0.;
                // 等音箱播完原来的缓冲后再升高音量。
                raise_at = Some(Instant::now() + Duration::from_millis(cfg.scene.latency() as u64));
            }
            if cfg.apps != latest.apps || cfg.local_default != latest.local_default || cfg.selected != latest.selected {
                capture.change(latest.clone())?;
                for mix in &mut mixes {
                    *mix = Mix::new(&latest, &mix.id);
                }
            }
            cfg = latest;
            for output in &mut outputs {
                output.set_target(&cfg, raise_at.is_none())?;
            }
        }
        capture.check()?;
        let deadline = start + Duration::from_secs_f64(packet as f64 * FRAMES as f64 / RATE as f64);
        let now = Instant::now();
        if raise_at.is_some_and(|until| now >= until) {
            raise_at = None;
            for output in &mut outputs {
                output.update(&cfg)?;
            }
        }
        if now < deadline {
            thread::sleep((deadline - now).min(Duration::from_millis(8)));
            continue;
        }
        if now - deadline > Duration::from_millis(250) {
            return Err(Failure::Network);
        }
        let elapsed = now - start;
        let ready = capture.ready();
        if ready {
            fade = (fade + FRAMES as f32 / (RATE as f32 * 0.45)).min(1.);
            let mut inputs = capture.inputs.lock().map_err(|_| Failure::Capture)?;
            non_silent += u64::from(Mix::combine(&mut inputs, &mut mixes));
        }
        for (output, mix) in outputs.iter_mut().zip(&mut mixes) {
            mix.encode(cfg.night);
            if !ready {
                mix.pcm.fill(0);
            } else if fade < 1. {
                for sample in &mut mix.pcm {
                    *sample = (*sample as f32 * fade) as i32;
                }
            }
            output.send(elapsed, &mix.pcm)?;
        }
        packet += 1;
        if elapsed >= next_report {
            let mut stats = Stats { outputs: outputs.len(), packets: u64::MAX, timing: u64::MAX, feedback: u64::MAX, non_silent, ..Default::default() };
            for output in &outputs {
                let (packets, timing, feedback, resent) = output.stats();
                stats.packets = stats.packets.min(packets);
                stats.timing = stats.timing.min(timing);
                stats.feedback = stats.feedback.min(feedback);
                stats.resent += resent;
            }
            if ready && raise_at.is_none() && fade >= 1. && stats.feedback > 0 {
                stats.settled = Some(revision);
            }
            if post.send(stats).is_err() {
                return Ok(());
            }
            next_report = elapsed + Duration::from_millis(500);
        }
    }
    Ok(())
}
