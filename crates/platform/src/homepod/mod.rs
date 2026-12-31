//! 在 Smooth 进程内发现、连接并控制 HomePod。
mod capture;
mod discovery;
mod local;
mod mix;
mod model;
mod playback;
mod profiles;
pub use profiles::Profile;
mod transport;
pub(crate) use local::{read_level, write_level};

pub use model::{app_key, Room, Route, Scene, Settings, Speaker};
pub use transport::Failure;

mod status;
#[cfg(test)]
mod test_receiver;
use crate::Post;
use discovery::Discovery;
use playback::{Session, Stats};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Computer,
    Connecting,
    Playing,
    Failed(Failure),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProfileStatus {
    #[default]
    Idle,
    Probing,
    Waiting,
    Confirmed,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub cfg: Settings,
    pub phase: Phase,
    pub request: u64,
    pub profile_status: ProfileStatus,
}

impl Snapshot {
    fn confirm_profile(&mut self, settled: Option<u64>, revision: u64) -> bool {
        if self.profile_status != ProfileStatus::Waiting || settled != Some(revision) {
            return false;
        }
        self.profile_status = ProfileStatus::Confirmed;
        true
    }

    pub fn streaming(&self) -> bool {
        self.phase == Phase::Playing
    }

    /// 按当前应用最先出声的音箱计算进度和歌词延迟。
    pub fn music_delay(&self, exe: &str) -> Duration {
        if !self.streaming() {
            return Duration::ZERO;
        }
        let cfg = &self.cfg;
        let route = if cfg.routed() { cfg.route(exe) } else { Route::Follow };
        let Some(trim) = cfg.destinations(&route).iter().map(|id| cfg.speaker_delay(id)).min() else {
            return Duration::ZERO;
        };
        Duration::from_millis((cfg.video_delay() + trim + cfg.music_offset_ms).clamp(0, 10000) as u64)
    }

    pub fn preview(&mut self, cmd: &Cmd) {
        if matches!(cmd, Cmd::Volume(_) | Cmd::Speaker(..) | Cmd::Mute | Cmd::Night | Cmd::MusicOffset(_)) {
            self.cfg.change(cmd.clone());
        }
    }
    pub fn remote(&self) -> bool {
        matches!(self.phase, Phase::Connecting | Phase::Playing)
    }
    /// 从电脑直接指定应用的音箱时，保持其他应用在本机播放。
    fn change(&mut self, cmd: Cmd) {
        if !self.remote() {
            if let Cmd::Route(_, route @ (Route::Speakers(_) | Route::Selected | Route::Both)) = &cmd {
                let ids = self.cfg.destinations(route).to_vec();
                if !ids.is_empty() {
                    self.cfg.change(Cmd::Select(ids));
                    self.cfg.local_default = true;
                }
            }
        }
        self.cfg.change(cmd);
    }

    pub fn swap(&self) -> Cmd {
        if self.remote() {
            Cmd::Computer
        } else {
            Cmd::Select(self.cfg.selected.clone())
        }
    }
}

#[derive(Clone, Debug)]
pub enum Cmd {
    Apply(String),
    SaveProfile(String),
    RenameProfile(String, String),
    DeleteProfile(String),
    Computer,
    Select(Vec<String>),
    Volume(f32),
    Speaker(String, f32),
    Mute,
    Night,
    Scene(Scene),
    MusicOffset(i32),
    LocalDefault(bool),
    Route(String, Route),
    Refresh,
    Stop,
}

impl Settings {
    pub fn video_delay(&self) -> i32 {
        (self.scene.latency() as i32 + self.video_extra_ms + self.buffer_ms as i32 - 20 + if self.routed() { 35 } else { 0 }).clamp(0, 10000)
    }

    fn change(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Computer => self.resume = false,
            Cmd::Select(mut ids) => {
                ids.retain(|id| self.speaker(id).is_some());
                ids.sort();
                ids.dedup();
                if !ids.is_empty() {
                    self.selected = ids;
                    self.bind_profiles();
                    self.resume = true;
                }
            }
            Cmd::Volume(value) => self.set_volume(value),
            Cmd::Speaker(id, value) => {
                if let Some(speaker) = self.speakers.iter_mut().find(|s| s.id == id) {
                    speaker.volume = value.clamp(0., self.cap);
                    self.muted = false;
                }
            }
            Cmd::Mute => self.muted = !self.muted,
            Cmd::Night => self.night = !self.night,
            Cmd::Scene(scene) => self.scene = scene,
            Cmd::MusicOffset(ms) => self.music_offset_ms = ms.clamp(-Self::MAX_MUSIC_OFFSET, Self::MAX_MUSIC_OFFSET),
            Cmd::LocalDefault(v) => self.local_default = v,
            Cmd::Route(exe, route) => {
                let key = app_key(&exe);
                if let Some(name) = key.rsplit('\\').next() {
                    self.apps.remove(name.trim_end_matches(".exe"));
                    self.apps.remove(name);
                }
                if route == Route::Follow {
                    self.apps.remove(&key);
                } else {
                    self.apps.insert(key, route);
                }
            }
            Cmd::SaveProfile(name) => self.save_profile(name),
            Cmd::RenameProfile(old, name) => self.rename_profile(&old, name),
            Cmd::DeleteProfile(name) => self.delete_profile(&name),
            Cmd::Apply(_) | Cmd::Refresh | Cmd::Stop => {}
        }
    }
}

pub struct Service {
    tx: Sender<(Cmd, u64)>,
    worker: Option<JoinHandle<()>>,
}

impl Service {
    pub fn start(post: Post<Snapshot>) -> Option<Self> {
        let (tx, rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("HomePod".into())
            .spawn(move || {
                use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
                let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
                run(rx, post);
                if initialized {
                    unsafe {
                        CoUninitialize();
                    }
                }
            })
            .ok()?;
        Some(Self { tx, worker: Some(worker) })
    }
    pub fn send(&self, cmd: Cmd, request: u64) -> bool {
        self.tx.send((cmd, request)).is_ok()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.send(Cmd::Stop, 0);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run(rx: Receiver<(Cmd, u64)>, post: Post<Snapshot>) {
    let _ = local::recover();
    let Ok(cfg) = Settings::load() else {
        post(Snapshot { phase: Phase::Failed(Failure::Settings), ..Default::default() });
        return;
    };
    let mut state = Snapshot { cfg, ..Default::default() };
    let mut discovery = Discovery::start();
    let mut session: Option<Session> = None;
    let mut server = status::Server::open(state.cfg.api_port, &state);
    let mut api_check = Instant::now();
    let mut stats = Stats::default();
    let mut restart = state.cfg.resume.then(Instant::now);
    let mut mode = transport::ConnectMode::Automatic;
    let mut retries = 0u32;
    let mut save = Some(Instant::now());
    let mut changed = true;
    let mut revision = 0;
    let mut probe: Option<(String, Receiver<Result<(), Failure>>)> = None;
    let mut previous: Option<Settings> = None;
    loop {
        let mut publish = false;
        if discovery.as_mut().is_some_and(|d| d.poll(&mut state.cfg)) {
            save = Some(Instant::now());
            changed = true;
        }
        if let Some(active) = &mut session {
            if let Some(value) = active.status.try_iter().last().filter(|_| !active.cancelled()) {
                stats = value;
                changed |= state.confirm_profile(stats.settled, revision);
                if stats.settled == Some(revision) {
                    previous = None;
                }
                publish = true;
                if !state.streaming() {
                    state.phase = Phase::Playing;
                    changed = true;
                }
                if stats.feedback >= 3 {
                    retries = 0;
                }
            }
            if let Some(result) = active.finished() {
                stats = Stats::default();
                if !active.cancelled() {
                    if probe.is_none() {
                        state.profile_status = ProfileStatus::Idle;
                    }
                    let failure = result.err().unwrap_or(Failure::Closed);
                    if let Some(old) = previous.take() {
                        state.cfg.rollback(&old, failure);
                        restart = state.cfg.resume.then(Instant::now);
                        state.phase = if state.cfg.resume { Phase::Connecting } else { Phase::Computer };
                        mode = transport::ConnectMode::Automatic;
                        changed = true;
                        session = None;
                        continue;
                    }
                    state.phase = Phase::Failed(failure);
                    if state.cfg.resume && matches!(failure, Failure::Offline | Failure::Network | Failure::Capture | Failure::Timing) {
                        retries = retries.saturating_add(1);
                        restart = Some(Instant::now() + Duration::from_secs((1u64 << retries.min(5)).min(30)));
                    }
                }
                changed = true;
                session = None;
            }
        }
        if session.is_none() && restart.is_some_and(|time| time <= Instant::now()) {
            restart = None;
            if state.cfg.resume {
                match Session::start(state.cfg.clone(), std::mem::take(&mut mode), revision) {
                    Ok(s) => {
                        session = Some(s);
                        state.phase = Phase::Connecting;
                    }
                    Err(f) => {
                        if probe.is_none() {
                            state.profile_status = ProfileStatus::Idle;
                        }
                        if let Some(old) = previous.take() {
                            state.cfg.rollback(&old, f);
                            restart = state.cfg.resume.then(Instant::now);
                            state.phase = if state.cfg.resume { Phase::Connecting } else { Phase::Computer };
                        } else {
                            state.phase = Phase::Failed(f);
                        }
                    }
                }
                changed = true;
            }
        }
        if previous.is_none() && save.is_some_and(|t| t.elapsed() >= Duration::from_millis(350)) {
            save = None;
            if state.cfg.save().is_err() && session.is_none() {
                state.phase = Phase::Failed(Failure::Settings);
                changed = true;
            }
        }
        if state.cfg.api_port != 0 && server.is_none() && api_check.elapsed() >= Duration::from_secs(3) {
            server = status::Server::open(state.cfg.api_port, &state);
            api_check = Instant::now();
            publish = true;
        }
        if changed || publish {
            if let Some(api) = &server {
                api.update(&state, stats);
            }
            if changed {
                post(state.clone());
            }
            changed = false;
        }
        let checked = probe.as_ref().and_then(|(_, rx)| match rx.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(Failure::Network)),
            Err(mpsc::TryRecvError::Empty) => None,
        });
        let (cmd, request) = if let Some(result) = checked {
            let (name, _) = probe.take().unwrap();
            if let Err(f) = result {
                state.profile_status = ProfileStatus::Idle;
                state.cfg.retry_profile = Some((name, f));
                changed = true;
                continue;
            }
            (Cmd::Apply(name), state.request)
        } else {
            match rx.recv_timeout(Duration::from_millis(if session.is_some() { 80 } else { 250 })) {
                Ok((Cmd::Stop, _)) | Err(RecvTimeoutError::Disconnected) => break,
                Ok((Cmd::Refresh, _)) => {
                    if let Some(d) = &mut discovery {
                        d.refresh();
                    } else {
                        discovery = Discovery::start();
                    }
                    continue;
                }
                Ok(c) => c,
                Err(RecvTimeoutError::Timeout) => continue,
            }
        };
        let applying = matches!(cmd, Cmd::Apply(_));
        let display_only = matches!(cmd, Cmd::MusicOffset(_));
        let select = applying || matches!(cmd, Cmd::Select(_) | Cmd::Route(_, Route::Speakers(_) | Route::Selected | Route::Both));
        let explicit_computer = matches!(cmd, Cmd::Computer);
        let before = state.cfg.clone();
        if let Cmd::Apply(name) = cmd {
            probe = None;
            state.request = request;
            state.profile_status = ProfileStatus::Idle;
            changed = true;
            let mut target = before.clone();
            if let Err(f) = target.apply_profile(&name) {
                state.cfg.retry_profile = Some((name, f));
                changed = true;
                continue;
            }
            if checked.is_none() && state.streaming() && target.resume {
                let current = before.outputs();
                let extra: Vec<_> = target.outputs().iter().filter(|id| !current.contains(id)).filter_map(|id| target.speaker(id).cloned()).collect();
                if !extra.is_empty() {
                    let (tx, rx) = mpsc::channel();
                    probe = Some((name, rx));
                    state.profile_status = ProfileStatus::Probing;
                    let _ = thread::Builder::new().name("HomePod probe".into()).spawn(move || {
                        let _ = tx.send(transport::probe(extra));
                    });
                    continue;
                }
            }
            state.cfg = target;
            if state.cfg.resume {
                state.profile_status = ProfileStatus::Waiting;
            }
            if state.streaming() && state.cfg.resume && !Profile::capture(String::new(), &before).modified(&state.cfg) {
                changed = true;
                save = Some(Instant::now());
                continue;
            }
        } else {
            if matches!(cmd, Cmd::Computer | Cmd::Select(_) | Cmd::Scene(_) | Cmd::Route(..) | Cmd::LocalDefault(_)) {
                probe = None;
                state.profile_status = ProfileStatus::Idle;
                changed = true;
                previous = None;
                state.cfg.retry_profile = None;
            }
            if matches!(cmd, Cmd::DeleteProfile(_) | Cmd::RenameProfile(..) | Cmd::SaveProfile(_)) {
                probe = None;
                state.profile_status = ProfileStatus::Idle;
                if let Some(old) = &mut previous {
                    if !matches!(cmd, Cmd::SaveProfile(_)) {
                        old.change(cmd.clone());
                    }
                }
                state.change(cmd);
                if let Some(old) = &mut previous {
                    old.profiles.clone_from(&state.cfg.profiles);
                }
                save = Some(Instant::now());
                changed = true;
                continue;
            }
            state.change(cmd);
        }
        let computer = explicit_computer || (applying && !state.cfg.resume);
        if before == state.cfg && !computer && (!select || state.remote()) {
            continue;
        }
        if applying {
            revision += 1;
            if computer {
                previous = None;
            } else {
                previous.get_or_insert_with(|| before.clone());
            }
        }
        let reconnect = computer || (select && !state.remote()) || before.scene != state.cfg.scene || before.outputs() != state.cfg.outputs();
        save = Some(Instant::now());
        changed = true;
        if display_only {
            continue;
        }
        if reconnect && (select || computer || state.remote() || restart.is_some()) {
            mode = if select && !applying { transport::ConnectMode::Manual } else { transport::ConnectMode::Automatic };
            if let Some(s) = &session {
                s.cancel();
            }
            stats = Stats::default();
            retries = 0;
            restart = state.cfg.resume.then(|| Instant::now() + Duration::from_millis(if session.is_some() { 350 } else { 0 }));
            state.phase = if restart.is_some() { Phase::Connecting } else { Phase::Computer };
        } else if let Some(s) = &session {
            s.change(&state.cfg, revision);
        }
    }
    if save.is_some() {
        let _ = previous.as_ref().unwrap_or(&state.cfg).save();
    }
    drop(session);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_confirmation_requires_current_settled_revision_after_probe() {
        let mut state = Snapshot { phase: Phase::Playing, profile_status: ProfileStatus::Probing, ..Default::default() };
        assert!(!state.confirm_profile(Some(1), 1));
        state.profile_status = ProfileStatus::Waiting;
        assert!(!state.confirm_profile(None, 2));
        assert!(!state.confirm_profile(Some(1), 2));
        assert!(state.confirm_profile(Some(2), 2));
        assert!(!state.confirm_profile(Some(2), 2));
        state.profile_status = ProfileStatus::Idle;
        assert!(!state.confirm_profile(Some(2), 2));
    }

    #[test]
    fn music_offset_follows_scenes_and_survives_restart_without_changing_video() {
        let mut state = Snapshot { cfg: model::tests::pair(), phase: Phase::Playing, ..Default::default() };
        let delay = |s: &Snapshot| s.music_delay("music.exe").as_millis();
        for (scene, ms) in [(Scene::Recommended, 152), (Scene::Game, 137), (Scene::Movie, 232), (Scene::Music, 532)] {
            state.change(Cmd::Scene(scene));
            assert_eq!(delay(&state), ms);
        }
        state.preview(&Cmd::MusicOffset(20));
        assert_eq!(delay(&state), 552);
        state.cfg = serde_json::from_slice(&serde_json::to_vec(&state.cfg).unwrap()).unwrap();
        assert_eq!(delay(&state), 552);
        assert_eq!(state.cfg.video_delay(), 532);
        assert_eq!(state.cfg.scene.latency(), 500);
        state.change(Cmd::MusicOffset(-2000));
        assert_eq!(state.cfg.music_offset_ms, -1000);
        assert_eq!(delay(&state), 0);
        state.change(Cmd::MusicOffset(0));
        assert_eq!(delay(&state), 532);
        for phase in [Phase::Connecting, Phase::Failed(Failure::Network), Phase::Computer] {
            state.phase = phase;
            assert_eq!(delay(&state), 0);
        }
        let old: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.music_offset_ms, 0);
    }

    #[test]
    fn music_delay_tracks_the_app_destination_and_first_audible_speaker() {
        let mut state = Snapshot { cfg: model::tests::pair(), phase: Phase::Playing, ..Default::default() };
        let id = state.cfg.speakers[1].id.clone();
        state.cfg.speakers[1].delay_ms = 45;
        state.change(Cmd::LocalDefault(true));
        state.change(Cmd::MusicOffset(-20));
        let ms = |s: &Snapshot| s.music_delay("Music.exe").as_millis();
        assert_eq!(ms(&state), 0);
        for route in [Route::Both, Route::Selected] {
            state.change(Cmd::Route("music".into(), route));
            assert_eq!(ms(&state), 547);
        }
        state.change(Cmd::Route("music".into(), Route::Speakers(vec![id])));
        assert_eq!(ms(&state), 592);
        state.change(Cmd::LocalDefault(false));
        state.change(Cmd::Route("music".into(), Route::Computer));
        assert_eq!(ms(&state), 0);
        assert_eq!(state.music_delay("other.exe").as_millis(), 547);
    }

    #[test]
    fn selecting_a_speaker_from_the_pc_only_casts_the_chosen_app() {
        let mut state = Snapshot { cfg: model::tests::pair(), phase: Phase::Computer, ..Default::default() };
        state.change(Cmd::Computer);
        let selected = vec![state.cfg.selected[1].clone()];
        state.change(Cmd::Route(r"C:\Apps\Music.exe".into(), Route::Speakers(selected.clone())));
        assert_eq!(state.cfg.outputs(), selected);
        assert!(state.cfg.resume);
        assert!(state.cfg.destinations(&state.cfg.route("chat.exe")).is_empty());
        assert_eq!(state.cfg.destinations(&state.cfg.route("c:/apps/MUSIC.exe")), selected);
        state.change(Cmd::Computer);
        assert!(!state.cfg.resume);
    }

    #[test]
    fn switching_back_restores_the_previous_group_and_respects_per_speaker_volume() {
        let mut cfg = model::tests::pair();
        let ids = cfg.selected.clone();
        cfg.change(Cmd::Speaker(ids[0].clone(), 0.22));
        cfg.change(Cmd::Computer);
        assert!(!cfg.resume);
        assert_eq!(cfg.selected, ids);
        cfg.change(Cmd::Select(ids.clone()));
        assert!(cfg.resume);
        assert_eq!(cfg.volume(), 0.22);
        cfg.change(Cmd::LocalDefault(true));
        cfg.change(Cmd::Route("music.exe".into(), Route::Speakers(vec![ids[1].clone()])));
        assert!(cfg.destinations(&cfg.route("browser.exe")).is_empty());
        assert_eq!(cfg.destinations(&cfg.route("Music.exe")), &ids[1..]);
        cfg.change(Cmd::Route("music.exe".into(), Route::Follow));
        assert!(cfg.apps.is_empty());
    }
}
