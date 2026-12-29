//! 读取网易云桌面版的当前曲目，控制播放并校准时间。
mod controls;
mod timeline;

use super::{Cmd, Player, Track, QUIET};
use crate::{audio, image, sqlite::Db, util, web, wins, Post};
use controls::Controls;
use smooth_core::{lyrics::Song, netease::Recording};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::w;
use windows::Win32::Foundation::HWND;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::UI::WindowsAndMessaging::FindWindowExW;

const APP: &str = "cloudmusic.exe";
static ONLINE: AtomicBool = AtomicBool::new(false);

pub fn online(on: bool) {
    ONLINE.store(on, Relaxed);
}

pub(super) fn matches(app: &str) -> bool {
    let id = app.rsplit('\\').next().unwrap_or_default().to_ascii_lowercase();
    matches!(id.as_str(), "cloudmusic.exe" | "cloudmusic" | "netease.cloudmusic") || id.starts_with("netease.cloudmusic_")
}

fn root() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"NetEase\CloudMusic"))
}

fn latest(caption: &str) -> Option<Recording> {
    let db = Db::open(&root()?.join(r"Library\webdb.dat"))?;
    let mut rows = db.rows(c"SELECT playtime, jsonStr FROM historyTracks ORDER BY playtime DESC LIMIT 1", 0)?;
    let [time, json] = <[String; 2]>::try_from(rows.pop()?).ok()?;
    Recording::read(&json, caption, time.parse().ok()?)
}

/// 只用本次播放刚生成的唯一歌词文件，短时间连续切歌时按歌曲 ID 查询。
fn cached(song: &Recording) -> Option<Song> {
    if song.started_ms == 0 {
        return None;
    }
    let dir = root()?.join("Temp");
    let db = Db::open(&dir.join("index.dat"))?;
    let rows = db.rows(c"SELECT id FROM cache WHERE abs(CAST(strftime('%s',time) AS INTEGER) - ?1) <= 2 LIMIT 2", song.started_ms / 1000)?;
    let [row] = rows.as_slice() else { return None };
    let name = row.first()?;
    if name.len() != 32 || !name.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    song.lyrics(&util::read(dir.join(name))?)
}

pub fn lyrics(song: &Recording) -> Option<Song> {
    cached(song).or_else(|| {
        let url = format!("https://music.163.com/api/song/lyric?id={}&lv=-1", song.id);
        song.lyrics(&web::get_up_to(&url, 1 << 20).ok()?)
    })
}

fn window() -> Option<HWND> {
    let h = unsafe { FindWindowExW(None, None, w!("OrpheusBrowserHost"), None).ok()? };
    matches(&util::process_path(wins::pid(h))?).then_some(h)
}

fn elapsed(started_ms: i64, duration: f64) -> f64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
    let age = now.saturating_sub(started_ms) as f64 / 1000.0;
    if (0.0..duration).contains(&age) { age } else { 0.0 }
}

fn reset(t: &mut Track, value: f64, playing: bool) {
    t.position = value.clamp(0.0, t.duration);
    t.playing = playing;
    t.at = Instant::now();
}

struct Watch {
    h: HWND,
    pid: u32,
    key: u64,
    controls: Option<Controls>,
    meter: Option<IAudioMeterInformation>,
    audible: Instant,
    caption: String,
    track: Option<Track>,
    retry: Instant,
    calibrate: Instant,
    buttons: bool,
    seekable: bool,
    discover: Instant,
    cover: Option<Receiver<Option<image::Pixels>>>,
}

impl Watch {
    fn new(h: HWND, key: u64) -> Self {
        let now = Instant::now();
        Self {
            h, pid: wins::pid(h), key, controls: Controls::new(), meter: None, audible: now,
            caption: String::new(), track: None, retry: now, calibrate: now, cover: None, buttons: false, seekable: false, discover: now,
        }
    }

    fn playing(&mut self, changed: bool) -> (bool, bool) {
        let now = Instant::now();
        let state = self.controls.as_mut().and_then(|c| {
            if controls::hidden(self.h) || !changed && now < self.discover {
                return None;
            }
            c.playing(self.h).or_else(|| if !self.buttons { c.reveal(self.h) } else { None })
        });
        if let Some(playing) = state {
            self.buttons = true;
            if playing {
                self.audible = Instant::now();
            } else {
                self.audible = now - Duration::from_secs(2);
            }
            return (playing, true);
        }
        if now >= self.discover {
            self.discover = now + Duration::from_millis(1200);
        }
        if self.meter.is_none() {
            self.meter = audio::player_meter(self.pid);
        }
        match self.meter.as_ref().map(|m| unsafe { m.GetPeakValue() }) {
            Some(Ok(v)) if v > 0.00001 => self.audible = Instant::now(),
            Some(Err(_)) => self.meter = None,
            _ => {}
        }
        (self.audible.elapsed() < Duration::from_millis(1200), false)
    }

    fn command(&mut self, cmd: Cmd) {
        if self.caption != wins::title(util::id(self.h)) || wins::pid(self.h) != self.pid {
            return;
        }
        if let Cmd::Preview(key, _) = cmd {
            if key != self.key {
                return;
            }
        }
        controls::with_controls(self.h, || self.operate(cmd));
    }

    fn operate(&mut self, cmd: Cmd) {
        let (Some(t), Some(c)) = (&mut self.track, &mut self.controls) else { return };
        self.discover = Instant::now();
        let Some(playing) = c.playing(self.h).or_else(|| c.reveal(self.h)) else { return };
        if self.caption != wins::title(util::id(self.h)) || wins::pid(self.h) != self.pid {
            return;
        }
        if t.duration > 0.0 && matches!(cmd, Cmd::Toggle | Cmd::Preview(_, super::Button::Pause | super::Button::Play)) {
            if let Some(f) = c.fraction(self.h) {
                reset(t, f * t.duration, playing);
            }
        }
        if let Cmd::Seek(to) = cmd {
            if t.can_seek && c.seek(self.h, to / t.duration).is_some() {
                reset(t, to, t.playing);
            }
        } else if c.press(cmd).is_some() && matches!(cmd, Cmd::Toggle | Cmd::Preview(_, super::Button::Pause | super::Button::Play)) {
            std::thread::sleep(Duration::from_millis(120));
            if let Some(playing) = c.playing(self.h) {
                reset(t, t.now(), playing);
                self.audible = if playing { Instant::now() } else { Instant::now() - Duration::from_secs(2) };
            }
        }
        self.calibrate = Instant::now() + Duration::from_millis(700);
    }

    fn read(&mut self) -> Option<(Player, Track)> {
        let caption = wins::title(util::id(self.h));
        let (title, artist) = caption.rsplit_once(" - ").filter(|(t, a)| !t.is_empty() && !a.is_empty())?;
        let now = Instant::now();
        let changed = self.caption != caption;
        let (playing, controls) = self.playing(changed);
        let due = now >= self.retry && self.track.as_ref().is_none_or(|t| t.netease.as_ref().is_none_or(|r| r.started_ms == 0) || t.now() >= t.duration);
        if changed || due {
            let recording = latest(&caption).or_else(|| {
                if changed { return None }
                Recording::queued(&util::read(root()?.join(r"webdata\file\playingList"))?, &caption)
            }).map(Arc::new);
            self.retry = now + if changed { Duration::from_millis(300) } else { Duration::from_secs(5) };
            if changed || recording.is_some() && self.track.as_ref().and_then(|t| t.netease.as_ref()) != recording.as_ref() {
                let duration = recording.as_ref().map_or(0.0, |r| r.duration);
                self.track = Some(Track {
                    app: APP.into(),
                    title: recording.as_ref().map_or_else(|| title.into(), |r| r.title.clone()),
                    artist: recording.as_ref().map_or_else(|| artist.into(), |r| r.artist.clone()),
                    cover: None, playing, duration, at: now,
                    position: recording.as_ref().map_or(0.0, |r| elapsed(r.started_ms, duration)),
                    netease: recording, can_next: controls, can_prev: controls, can_seek: false, source: None, sources: 1,
                });
                self.caption = caption;
                self.cover = None;
                self.calibrate = now;
            }
        }
        let t = self.track.as_mut()?;
        if t.playing != playing {
            reset(t, t.now(), playing);
            self.calibrate = now;
        }
        let c = self.controls.as_ref();
        let hidden = controls::hidden(self.h);
        t.can_next = self.buttons || hidden && self.controls.is_some();
        t.can_prev = t.can_next;
        if controls {
            self.seekable = c.is_some_and(|c| c.bar(self.h).is_some());
        }
        t.can_seek = (self.seekable || hidden && self.controls.is_some()) && t.duration > 0.0;
        if controls && t.can_seek && now >= self.calibrate {
            let foreground = wins::foreground() == util::id(self.h);
            self.calibrate = now + Duration::from_secs(if foreground { 2 } else { 12 });
            if let Some(f) = c.and_then(|c| c.fraction(self.h)) {
                reset(t, f * t.duration, playing);
            }
        }
        if self.cover.is_none() && ONLINE.load(Relaxed) && !QUIET.lock().unwrap().contains(&t.app) {
            if let Some(url) = t.netease.as_ref().and_then(|r| r.cover.clone()) {
                let (tx, rx) = channel();
                util::thread("netease cover", move || {
                    let _ = tx.send(web::fetch(&url, 2 << 20, |_| {}).ok().and_then(|bytes| image::decode(&bytes, 400).ok()));
                });
                self.cover = Some(rx);
            }
        }
        if let Some(Ok(cover)) = self.cover.as_ref().map(Receiver::try_recv) {
            t.cover = cover.map(Arc::new);
        }
        let player = Player { key: self.key, app: t.app.clone(), playing, can_play_pause: t.can_next, can_next: t.can_next, can_prev: t.can_prev };
        Some((player, t.clone()))
    }
}

pub(super) fn start(post: Post<Option<(Player, Track)>>) -> Sender<Cmd> {
    let (tx, rx) = channel();
    util::thread("netease", move || {
        let mut watch: Option<Watch> = None;
        let mut last = None;
        let mut key = u64::MAX;
        loop {
            let h = window();
            if watch.as_ref().map(|w| (w.h, w.pid)) != h.map(|h| (h, wins::pid(h))) {
                key -= 1;
                watch = h.map(|h| Watch::new(h, key));
            }
            let next = watch.as_mut().and_then(Watch::read);
            if next != last {
                last = next.clone();
                post(next);
            }
            let delay = if watch.is_some() { 350 } else { 3000 };
            match rx.recv_timeout(Duration::from_millis(delay)) {
                Ok(cmd) => {
                    if let Some(w) = &mut watch {
                        w.command(cmd);
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    tx
}
