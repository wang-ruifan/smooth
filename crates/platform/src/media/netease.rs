//! 为系统媒体会话补充网易云封面和歌词。
use super::{Cmd, Track};
use crate::image::{self, Pixels};
use crate::{sqlite::Db, util, web};
use smooth_core::lyrics::Song;
use smooth_core::netease::{LocalTrack, Recording};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;

pub(super) fn matches(app: &str) -> bool {
    let id = app.rsplit('\\').next().unwrap_or_default();
    ["cloudmusic.exe", "cloudmusic", "netease.cloudmusic"].iter().any(|v| id.eq_ignore_ascii_case(v))
        || id.split_once('_').is_some_and(|(name, _)| name.eq_ignore_ascii_case("netease.cloudmusic"))
}

pub(super) fn needed(track: &Track, quiet: &[String], music: bool, lyrics: bool) -> bool {
    music && (lyrics || track.cover.is_none()) && !quiet.contains(&track.app) && track.duration > 0.0 && matches(&track.app)
}

#[derive(Default)]
pub(super) enum Cover {
    #[default]
    Empty,
    Url(String),
    Pending(Receiver<Pixels>),
    Ready(Arc<Pixels>),
}

impl Cover {
    /// 只补缺失的封面，每首歌最多发起一次请求。
    pub(super) fn fill(&mut self, track: &mut Track, fetch: impl FnOnce(String) -> Receiver<Pixels>) {
        if track.cover.is_some() {
            return;
        }
        if let Self::Url(url) = self {
            *self = Self::Pending(fetch(std::mem::take(url)));
        }
        if let Self::Pending(rx) = self {
            *self = match rx.try_recv() {
                Ok(image) => Self::Ready(Arc::new(image)),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Self::Empty,
            };
        }
        if let Self::Ready(image) = self {
            track.cover = Some(image.clone());
        }
    }
}

/// 在后台下载图片，完成后唤醒媒体线程。
pub(super) fn fetch_cover(url: String, wake: Sender<Cmd>) -> Receiver<Pixels> {
    let (tx, rx) = channel();
    util::thread("netease cover", move || {
        let Some(image) = web::fetch(&url, 2 << 20, |_| {}).ok().and_then(|b| image::decode(&b, 400).ok()) else { return };
        if tx.send(image).is_ok() {
            let _ = wake.send(Cmd::Changed);
        }
    });
    rx
}

/// 复用同一首歌的匹配结果，进度和播放状态更新时跳过磁盘读取。
pub(super) fn attach(track: &mut Track, last: Option<&Track>, refresh: bool, cover: &mut Cover, lookup: impl FnOnce(&Track) -> Option<LocalTrack>) {
    let same = last.filter(|p| p.app == track.app && p.title == track.title && p.artist == track.artist && p.duration == track.duration);
    track.netease = match same {
        Some(prev) if prev.netease.is_some() || !refresh => prev.netease,
        _ => {
            // 切歌时丢弃旧接收端，避免迟到的图片覆盖新歌。
            let mut local = lookup(track);
            *cover = local.as_mut().and_then(|l| l.cover.take()).map_or(Cover::Empty, Cover::Url);
            local.map(|l| l.recording)
        }
    };
}

fn root() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"NetEase\CloudMusic"))
}

pub(super) fn lookup(t: &Track, album: &str) -> Option<LocalTrack> {
    let dir = root()?;
    let latest = || {
        let db = Db::open(&dir.join(r"Library\webdb.dat"))?;
        let mut rows = db.rows(c"SELECT playtime, jsonStr FROM historyTracks ORDER BY playtime DESC LIMIT 1", 0)?;
        let [time, json] = <[String; 2]>::try_from(rows.pop()?).ok()?;
        LocalTrack::read(&json, &t.title, &t.artist, album, t.duration, time.parse().ok()?)
    };
    latest().or_else(|| LocalTrack::queued(&util::read(dir.join(r"webdata\file\playingList"))?, &t.title, &t.artist, album, t.duration))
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
        let url = format!("https://music.163.com/api/song/lyric?id={}&lv=-1&yv=0", song.id);
        song.lyrics(&web::get_up_to(&url, 1 << 20).ok()?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn track(app: &str) -> Track {
        Track {
            app: app.into(), title: "A".into(), artist: "B".into(), cover: None, duration: 180.0, position: 12.0, at: Instant::now(),
            playing: true, can_next: true, can_prev: true, can_seek: true, source: Some(0), sources: 1, netease: None,
        }
    }

    fn local(id: u64) -> LocalTrack {
        LocalTrack {
            recording: Recording { id, started_ms: 100, duration: 180.1 },
            cover: Some(format!("https://p3.music.126.net/album/{id}.jpg?param=400y400")),
        }
    }

    fn pixel(value: u8) -> Pixels {
        Pixels { w: 1, h: 1, bgra: vec![value, 0, 0, 255] }
    }

    #[test]
    fn netease_keeps_smtc_controls_and_timeline() {
        let mut current = track("cloudmusic.exe");
        let before = current.clone();
        let mut cover = Cover::default();
        attach(&mut current, None, true, &mut cover, |_| Some(local(7)));
        assert_eq!(current.netease.take().unwrap().id, 7);
        assert_eq!(current, before);
        assert_eq!((current.position, current.at), (before.position, before.at));
        assert!(!needed(&track("other.exe"), &[], true, true));
    }

    #[test]
    fn netease_cover_works_without_lyrics_and_respects_exclusions() {
        let mut current = track("cloudmusic.exe");
        assert!(needed(&current, &[], true, false));
        assert!(!needed(&current, &[], false, true));
        assert!(!needed(&current, std::slice::from_ref(&current.app), true, true));
        current.cover = Some(Arc::new(pixel(1)));
        assert!(!needed(&current, &[], true, false));
        assert!(needed(&current, &[], true, true));
    }

    #[test]
    fn netease_skips_lookup_on_pause_and_seek() {
        let mut prev = track("CloudMusic.EXE");
        let mut next = prev.clone();
        next.playing = false;
        next.position = 91.0;
        let mut cover = Cover::default();
        attach(&mut next, Some(&prev), false, &mut cover, |_| panic!());
        let song = Recording { id: 23, started_ms: 42, duration: 180.0 };
        prev.netease = Some(song);
        attach(&mut next, Some(&prev), false, &mut cover, |_| panic!());
        assert_eq!(next.netease, Some(song));
        next.title = "C".into();
        attach(&mut next, Some(&prev), true, &mut cover, |_| Some(local(27)));
        assert_eq!(next.netease.unwrap().id, 27);
    }

    #[test]
    fn netease_cover_only_fills_missing_art_once_and_keeps_windows_priority() {
        let mut current = track("cloudmusic.exe");
        let mut cover = Cover::default();
        current.cover = Some(Arc::new(pixel(1)));
        attach(&mut current, None, true, &mut cover, |_| Some(local(7)));
        cover.fill(&mut current, |_| panic!());
        let windows = current.cover.take().unwrap();
        let (tx, rx) = channel();
        cover.fill(&mut current, |url| {
            assert_eq!(Some(url), local(7).cover);
            rx
        });
        assert!(current.cover.is_none());
        cover.fill(&mut current, |_| panic!());
        tx.send(pixel(2)).unwrap();
        cover.fill(&mut current, |_| panic!());
        let image = current.cover.take().unwrap();
        assert_eq!(*image, pixel(2));
        let mut paused = current.clone();
        paused.playing = false;
        attach(&mut paused, Some(&current), false, &mut cover, |_| panic!());
        cover.fill(&mut paused, |_| panic!());
        assert!(Arc::ptr_eq(paused.cover.as_ref().unwrap(), &image));
        paused.cover = Some(windows.clone());
        cover.fill(&mut paused, |_| panic!());
        assert!(Arc::ptr_eq(paused.cover.as_ref().unwrap(), &windows));
    }

    #[test]
    fn netease_cover_drops_late_results_on_song_or_album_change() {
        for album_changed in [false, true] {
            let mut first = track("cloudmusic.exe");
            let mut cover = Cover::default();
            attach(&mut first, None, true, &mut cover, |_| Some(local(7)));
            let (tx, rx) = channel();
            cover.fill(&mut first, |_| rx);
            let mut next = track("cloudmusic.exe");
            if !album_changed {
                next.title = "C".into();
            }
            attach(&mut next, Some(&first).filter(|_| !album_changed), true, &mut cover, |_| Some(local(8)));
            assert!(tx.send(pixel(1)).is_err());
            cover.fill(&mut next, |url| {
                assert_eq!(Some(url), local(8).cover);
                channel().1
            });
            cover.fill(&mut next, |_| panic!());
            assert!(next.cover.is_none());
        }
    }
}
