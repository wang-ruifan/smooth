//! 只恢复本次投放接管的电脑静音和应用音量。
use super::transport::Failure;
use crate::{audio, util::take};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Win32::Media::Audio::{Endpoints::IAudioEndpointVolume, IAudioSessionControl2, IMMDevice, ISimpleAudioVolume};
use windows::Win32::System::Com::CLSCTX_ALL;

const QUIET: f32 = 0.00001;
const CONFIRM: Duration = Duration::from_millis(110);
static OWNED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

type Result<T> = std::result::Result<T, Failure>;

pub(super) fn session_id(c: &IAudioSessionControl2) -> windows::core::Result<String> {
    unsafe { c.GetSessionInstanceIdentifier().map(take) }
}

fn ours(c: &IAudioSessionControl2) -> bool {
    let Ok(held) = OWNED.lock() else { return false };
    !held.is_empty() && session_id(c).is_ok_and(|id| held.contains(&id))
}

fn logical(raw: f32) -> f32 {
    if raw <= QUIET * 1.01 {
        (raw / QUIET).clamp(0., 1.)
    } else {
        raw
    }
}

pub(crate) fn read_level(c: &IAudioSessionControl2, value: f32) -> f32 {
    if value <= QUIET * 1.01 && ours(c) {
        logical(value)
    } else {
        value
    }
}

pub(crate) fn write_level(c: &IAudioSessionControl2, value: f32) -> f32 {
    if ours(c) {
        value * QUIET
    } else {
        value
    }
}

/// 限制补偿到音量稳定、整包采样都已衰减的时段。
pub(super) fn gain(quiet: bool, confirmed: bool, peak: f32) -> f32 {
    if !quiet {
        1.
    } else if confirmed && peak <= 4. * QUIET {
        1. / QUIET
    } else {
        0.
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Journal {
    device: String,
    muted: bool,
    sessions: BTreeSet<String>,
}

fn path() -> PathBuf {
    crate::util::data_dir().join("homepod-audio.json")
}

fn restore(v: &ISimpleAudioVolume) -> windows::core::Result<()> {
    unsafe {
        let raw = v.GetMasterVolume()?;
        if raw > 0. && raw <= QUIET * 1.01 {
            v.SetMasterVolume(logical(raw), std::ptr::null())?;
        }
    }
    Ok(())
}

pub(super) fn recover() -> Result<()> {
    let journal: Journal = match std::fs::read(path()) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(Failure::Settings),
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| Failure::Settings)?,
    };
    if !journal.device.is_empty() {
        unsafe {
            let device = audio::enumerator().and_then(|e| e.GetDevice(&HSTRING::from(&journal.device))).map_err(|_| Failure::Capture)?;
            if journal.muted {
                let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).map_err(|_| Failure::Capture)?;
                volume.SetMute(false, std::ptr::null()).map_err(|_| Failure::Capture)?;
            }
            if !journal.sessions.is_empty() {
                for (c, v, _) in audio::controls(&device).map_err(|_| Failure::Routing)? {
                    if session_id(&c).is_ok_and(|id| journal.sessions.contains(&id)) {
                        restore(&v).map_err(|_| Failure::Routing)?;
                    }
                }
            }
        }
    }
    std::fs::remove_file(path()).map_err(|_| Failure::Settings)
}

struct Held {
    root: u32,
    value: ISimpleAudioVolume,
    since: Instant,
}

#[derive(Default)]
pub(super) struct Local {
    device: String,
    master: Option<IAudioEndpointVolume>,
    held: BTreeMap<String, Held>,
    saved: bool,
}

impl Local {
    pub fn new(device: &str) -> Self {
        Self { device: device.into(), master: None, held: BTreeMap::new(), saved: false }
    }

    fn record(&mut self, muted: bool) -> Result<()> {
        let sessions = self.held.keys().cloned().collect();
        let journal = Journal { device: self.device.clone(), muted, sessions };
        smooth_core::store::save(&path(), &journal).map_err(|_| Failure::Settings)?;
        self.saved = true;
        if let Ok(mut held) = OWNED.lock() {
            *held = journal.sessions;
        }
        Ok(())
    }

    pub fn mute(&mut self, device: &IMMDevice) -> Result<()> {
        unsafe {
            let v: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).map_err(|_| Failure::Capture)?;
            if !v.GetMute().map_err(|_| Failure::Capture)?.as_bool() {
                self.record(true)?;
                v.SetMute(true, std::ptr::null()).map_err(|_| Failure::Capture)?;
                self.master = Some(v);
            }
        }
        Ok(())
    }

    pub fn track(&mut self, sessions: BTreeMap<String, (u32, ISimpleAudioVolume)>) -> Result<()> {
        if self.held.len() == sessions.len() && sessions.iter().all(|(id, (root, _))| self.held.get(id).is_some_and(|h| h.root == *root)) {
            return Ok(());
        }
        for (id, h) in &self.held {
            if !sessions.contains_key(id) {
                restore(&h.value).map_err(|_| Failure::Routing)?;
            }
        }
        self.held.retain(|id, _| sessions.contains_key(id));
        for (id, (root, value)) in sessions {
            let held = self.held.entry(id).or_insert_with(|| Held { root, value, since: Instant::now() });
            held.root = root;
        }
        self.record(false)
    }

    pub fn confirm(&mut self, root: u32) -> Result<bool> {
        let mut found = false;
        let mut stable = true;
        for h in self.held.values_mut().filter(|h| h.root == root) {
            found = true;
            unsafe {
                let raw = h.value.GetMasterVolume().map_err(|_| Failure::Routing)?;
                if raw > QUIET * 1.01 {
                    h.value.SetMasterVolume(raw * QUIET, std::ptr::null()).map_err(|_| Failure::Routing)?;
                    h.since = Instant::now();
                }
                stable &= h.since.elapsed() >= CONFIRM;
            }
        }
        Ok(found && stable)
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        if let Ok(mut ids) = OWNED.lock() {
            ids.clear();
        }
        let mut ok = true;
        if let Some(master) = self.master.take() {
            ok &= unsafe { master.SetMute(false, std::ptr::null()).is_ok() };
        }
        for h in self.held.values() {
            ok &= restore(&h.value).is_ok();
        }
        if self.saved && ok {
            let _ = std::fs::remove_file(path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_amplify_an_unconfirmed_or_unattenuated_packet() {
        assert_eq!(gain(true, false, QUIET), 0.);
        assert_eq!(gain(true, true, 0.05), 0.);
        assert_eq!(gain(true, true, f32::NAN), 0.);
        assert_eq!(gain(false, true, 0.1), 1.);
        let v = 0.35;
        assert!((logical(v * QUIET) - v).abs() < 1e-6);
        assert!((v * QUIET * gain(true, true, QUIET) - v).abs() < 1e-6);
    }
}
