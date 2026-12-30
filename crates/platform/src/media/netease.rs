//! 为系统媒体会话匹配网易云歌词。
use super::Track;
use crate::{sqlite::Db, util, web};
use smooth_core::{lyrics::Song, netease::Recording};
use std::path::PathBuf;

pub(super) fn matches(app: &str) -> bool {
    let id = app.rsplit('\\').next().unwrap_or_default();
    ["cloudmusic.exe", "cloudmusic", "netease.cloudmusic"].iter().any(|v| id.eq_ignore_ascii_case(v))
        || id.split_once('_').is_some_and(|(name, _)| name.eq_ignore_ascii_case("netease.cloudmusic"))
}

/// 复用同一首歌的匹配结果，进度和播放状态更新时跳过磁盘读取。
pub(super) fn attach(track: &mut Track, last: Option<&Track>, refresh: bool, lookup: impl FnOnce(&Track) -> Option<Recording>) {
    if track.duration <= 0.0 || !matches(&track.app) {
        return;
    }
    let same = last.filter(|p| p.app == track.app && p.title == track.title && p.artist == track.artist && p.duration == track.duration);
    track.netease = match same {
        Some(prev) if prev.netease.is_some() || !refresh => prev.netease,
        _ => lookup(track),
    };
}

fn root() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"NetEase\CloudMusic"))
}

pub(super) fn lookup(t: &Track, album: &str) -> Option<Recording> {
    let dir = root()?;
    let latest = || {
        let db = Db::open(&dir.join(r"Library\webdb.dat"))?;
        let mut rows = db.rows(c"SELECT playtime, jsonStr FROM historyTracks ORDER BY playtime DESC LIMIT 1", 0)?;
        let [time, json] = <[String; 2]>::try_from(rows.pop()?).ok()?;
        Recording::read(&json, &t.title, &t.artist, album, t.duration, time.parse().ok()?)
    };
    latest().or_else(|| Recording::queued(&util::read(dir.join(r"webdata\file\playingList"))?, &t.title, &t.artist, album, t.duration))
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

    #[test]
    fn netease_keeps_smtc_controls_and_timeline() {
        let mut current = track("cloudmusic.exe");
        let before = current.clone();
        attach(&mut current, None, true, |_| Some(Recording { id: 7, started_ms: 100, duration: 180.1 }));
        assert_eq!(current.netease.take().unwrap().id, 7);
        assert_eq!(current, before);
        assert_eq!((current.position, current.at), (before.position, before.at));
        let mut other = track("other.exe");
        attach(&mut other, None, true, |_| panic!());
        assert!(other.netease.is_none());
    }

    #[test]
    fn netease_skips_lookup_on_pause_and_seek() {
        let mut prev = track("CloudMusic.EXE");
        let mut next = prev.clone();
        next.playing = false;
        next.position = 91.0;
        attach(&mut next, Some(&prev), false, |_| panic!());
        let song = Recording { id: 23, started_ms: 42, duration: 180.0 };
        prev.netease = Some(song);
        attach(&mut next, Some(&prev), false, |_| panic!());
        assert_eq!(next.netease, Some(song));
        next.title = "C".into();
        attach(&mut next, Some(&prev), true, |_| Some(Recording { id: 27, ..song }));
        assert_eq!(next.netease.unwrap().id, 27);
    }
}
