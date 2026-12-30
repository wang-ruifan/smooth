//! 按音箱出声时间显示进度和歌词，保留播放器原始时间用于控制。
use super::State;
use smooth_platform::audio::LevelSource;
use smooth_platform::media::Track;
use std::time::{Duration, Instant};

/// 保存音箱缓冲中每段播放或暂停的起点和校时量。
pub(super) struct Before {
    at: Instant,
    until: Instant,
    position: f64,
    playing: bool,
    error: f64,
}

// 限制校时速度，保证正常播放时高亮始终向前。
const ADJUST: f64 = 0.25;

fn residual(error: f64, elapsed: f64) -> f64 {
    error.signum() * (error.abs() - elapsed.max(0.) * ADJUST).max(0.)
}

pub struct Playback {
    /// 保留开头的负值，等音箱出声再点亮零秒歌词。
    pub seconds: f64,
    pub playing: bool,
    pub change: Option<Instant>,
    pub(super) delay: Duration,
    pub(super) error: f64,
}

impl Playback {
    pub fn position(&self) -> f64 {
        self.seconds.max(0.0)
    }

    /// 把歌词时间换算成实际等待时间，校准完毕后恢复原速。
    pub fn wait(&self, distance: f64) -> Duration {
        let rate = 1. + self.error.signum() * ADJUST;
        let adjusting = (distance / rate).min(self.error.abs() / ADJUST);
        Duration::from_secs_f64(adjusting + (distance - adjusting * rate).max(0.))
    }

    pub fn next_second(&self) -> u64 {
        (self.wait(self.position().floor() + 1.0 - self.seconds).as_secs_f64() * 1000.0).ceil() as u64
    }
}

impl State {
    pub fn media_exe<'a>(&'a self, source: &str, paths: impl Iterator<Item = &'a str>) -> Option<&'a str> {
        let app = self.apps.iter().find(|a| a.id.eq_ignore_ascii_case(source));
        let windows = self.wins.iter().flat_map(|w| [w.aumid.as_str(), self.owner.get(&w.hwnd).map_or("", String::as_str)].map(|id| (id, w.exe.as_str())));
        let programs = windows.chain(app.map(|a| (a.id.as_str(), a.target.as_str())));
        smooth_core::tasks::media_audio(source, paths, programs, app.map_or("", |a| a.place.trim_end_matches('\\')))
    }

    fn music_exe<'a>(&'a self, t: &'a Track) -> &'a str {
        let pod = &self.homepod;
        if !pod.streaming() || pod.cfg.apps.is_empty() {
            return &t.app;
        }
        let source = t.audio_source();
        self.media_exe(source, self.sound.sessions.iter().map(|s| s.exe.as_str())).or_else(|| self.media_exe(source, pod.cfg.apps.keys().map(String::as_str))).unwrap_or(source)
    }

    fn music_delay(&self, t: &Track) -> Duration {
        self.homepod.music_delay(self.music_exe(t))
    }

    pub fn spectrum_source(&self, t: &Track) -> LevelSource {
        let pod = &self.homepod;
        if pod.streaming() && pod.cfg.routed() {
            let exe = self.music_exe(t);
            if !pod.cfg.destinations(&pod.cfg.route(exe)).is_empty() {
                return LevelSource::HomePod(exe.into());
            }
        }
        LevelSource::Output(t.app.clone())
    }

    pub fn set_track(&mut self, next: Option<Track>) {
        let same = self.track.as_ref().zip(next.as_ref()).filter(|(a, b)| a.app == b.app && a.title == b.title && a.artist == b.artist && a.at <= b.at);
        if same.is_none() {
            self.spectrum.reset(next.as_ref().map_or_else(Instant::now, |t| t.at));
        }
        if let Some((old, new)) = same.filter(|_| self.homepod.streaming()) {
            while self.buffered.front().is_some_and(|b| new.at.duration_since(b.until) >= Duration::from_secs(10)) {
                self.buffered.pop_front();
            }
            self.buffered.push_back(Before { at: old.at, until: new.at, position: old.position, playing: old.playing, error: self.clock_error });
        } else {
            self.buffered.clear();
        }
        // 只校准同一首网易云歌曲的连续播放，切歌、暂停和跳转沿用原始位置。
        self.clock_error = same
            .filter(|(a, b)| a.playing && b.playing && a.netease.is_some() && a.netease == b.netease)
            .map(|(old, new)| {
                let elapsed = new.at.duration_since(old.at).as_secs_f64();
                let shown = old.position + elapsed - residual(self.clock_error, elapsed);
                new.position - shown
            })
            .filter(|error| error.abs() < 1.)
            .unwrap_or(0.);
        self.track = next;
    }

    /// 立即预览跳转目标，等新音频到达后再走时。
    pub fn seek_track(&mut self, to: f64, at: Instant) {
        let Some(t) = &mut self.track else { return };
        (t.position, t.at) = (to, at);
        self.clock_error = 0.;
        self.spectrum.reset(at);
        self.buffered.clear();
        if self.homepod.streaming() {
            self.buffered.push_back(Before { at, until: at, position: to, playing: false, error: 0. });
        }
    }

    pub fn playback(&self, t: &Track) -> Playback {
        self.playback_at(t, Instant::now())
    }

    pub(crate) fn playback_at(&self, t: &Track, now: Instant) -> Playback {
        let delay = self.music_delay(t);
        let (at, position, playing, error, change) = if let Some(b) = self.buffered.iter().find(|b| b.until + delay > now) {
            (b.at, b.position, b.playing, b.error, Some(b.until + delay))
        } else {
            (t.at, t.position, t.playing, self.clock_error, None)
        };
        let elapsed = if playing { now.duration_since(at).as_secs_f64() - delay.as_secs_f64() } else { 0. };
        let error = residual(error, elapsed);
        let seconds = position + elapsed - error;
        if t.duration > 0.0 && seconds >= t.duration {
            return Playback { seconds: t.duration, playing: false, change, delay, error: 0. };
        }
        Playback { seconds, playing, change, delay, error }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests::track;
    use crate::ui::tests::state;
    use smooth_core::lyrics::{line_at, Line};
    use smooth_platform::homepod::{Phase, Route, Scene};

    fn music() -> State {
        let mut st = state();
        st.homepod.phase = Phase::Playing;
        st.homepod.cfg.scene = Scene::Music;
        st.homepod.cfg.selected.push("speaker".into());
        st.set_track(Some(track("cloudmusic.exe", true)));
        st
    }

    fn at(st: &State, time: Instant) -> Playback {
        st.playback_at(st.track.as_ref().unwrap(), time)
    }

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-6, "{a} != {b}");
    }

    #[test]
    fn netease_lyrics_follow_clock_corrections_without_skipping_or_rewinding() {
        let mut st = state();
        let mut t = track("cloudmusic.exe", true);
        t.at -= Duration::from_secs(10);
        t.netease = Some(smooth_core::netease::Recording { id: 7, started_ms: 1, duration: t.duration });
        let ms = |n| t.at + Duration::from_millis(n);
        let lines = smooth_core::lyrics::parse("[00:00.8]甲乙丙丁\n[00:01.2]戊己");
        let lyric = |clock: Playback| {
            let p = smooth_core::lyrics::progress(&lines, clock.seconds, t.duration);
            (p.index, p.from)
        };
        st.set_track(Some(t.clone()));
        for (time, position, expected) in [(1000, 0.5, 1.), (1200, 1.5, 1.15), (1400, 1.55, 1.4)] {
            let before = at(&st, ms(time));
            let next = Track { at: ms(time), position, ..t.clone() };
            assert_ne!(next, *st.track.as_ref().unwrap());
            st.set_track(Some(next));
            let clock = at(&st, ms(time));
            close(clock.seconds, expected);
            close(clock.seconds, before.seconds);
            for distance in [0.075, 0.25, 1., 3.] {
                close(at(&st, ms(time) + clock.wait(distance)).seconds, expected + distance);
            }
            assert_eq!(lyric(clock), lyric(before));
        }
        close(at(&st, ms(2200)).seconds, 2.35);
        st.seek_track(0.9, ms(2300));
        close(at(&st, ms(2300)).seconds, 0.9);
        st.set_track(Some(Track { at: ms(2500), position: 35., ..t.clone() }));
        close(at(&st, ms(2500)).seconds, 35.);
        st.set_track(Some(Track { at: ms(2600), position: 34.8, playing: false, ..t.clone() }));
        close(at(&st, ms(2800)).seconds, 34.8);
    }

    #[test]
    fn netease_clock_correction_reaches_homepod_with_the_audio() {
        let mut st = music();
        let mut t = st.track.clone().unwrap();
        t.netease = Some(smooth_core::netease::Recording { id: 7, started_ms: 1, duration: t.duration });
        st.track = Some(t.clone());
        let ms = |n| t.at + Duration::from_millis(n);
        st.set_track(Some(Track { at: ms(1000), position: 0.5, ..t.clone() }));
        st.set_track(Some(Track { at: ms(1200), position: 1.5, ..t.clone() }));
        close(at(&st, ms(1500)).seconds, 0.968);
        close(at(&st, ms(1532)).seconds, 1.);
        close(at(&st, ms(1632)).seconds, 1.075);
        close(at(&st, ms(1732)).seconds, 1.15);
        close(at(&st, ms(1832)).seconds, 1.275);
        st.seek_track(0.1, ms(1900));
        close(at(&st, ms(2100)).seconds, 0.1);
        close(at(&st, ms(2532)).seconds, 0.2);
    }

    fn sync_spectrum(st: &mut State, now: Instant) {
        let clock = at(st, now);
        st.spectrum.sync(Some(&clock), now);
    }

    #[test]
    fn spectrum_follows_the_homepod_player_even_with_zero_delay() {
        let mut st = music();
        let song = track("NetEase.CloudMusic", true);
        let output = LevelSource::Output(song.app.clone());
        assert_eq!(st.spectrum_source(&song), output);
        st.homepod.cfg.apps.insert("msedge.exe".into(), Route::Computer);
        assert_eq!(st.spectrum_source(&song), LevelSource::HomePod("cloudmusic.exe".into()));
        assert_eq!(st.spectrum_source(&track("msedge.exe", true)), LevelSource::Output("msedge.exe".into()));
        let exe = r"C:\Music\cloudmusic.exe";
        st.sound.sessions.push(smooth_platform::audio::Session { exe: exe.into(), volume: 1., muted: false, playing: true });
        assert_eq!(st.music_delay(&song).as_millis(), 567);
        st.homepod.cfg.music_offset_ms = -1000;
        assert!(st.music_delay(&song).is_zero());
        assert_eq!(st.spectrum_source(&song), LevelSource::HomePod(exe.into()));
        st.homepod.cfg.apps.insert("cloudmusic.exe".into(), Route::Computer);
        assert_eq!(st.spectrum_source(&song), output);
        st.homepod.cfg.apps.remove("cloudmusic.exe");
        st.homepod.phase = Phase::Computer;
        assert_eq!(st.spectrum_source(&song), output);
    }

    #[test]
    fn spectrum_shares_music_scene_and_retimes_pending_frames_on_adjustment() {
        let mut st = music();
        let start = st.track.as_ref().unwrap().at;
        let ms = |n| start + Duration::from_millis(n);
        sync_spectrum(&mut st, start);
        let beat = [0.8, 0.6, 0.4, 0.2, 0.1];
        st.spectrum.push(start, beat);
        assert_eq!(st.spectrum.poll(ms(531)), (None, Some(ms(532))));
        st.homepod.preview(&smooth_platform::homepod::Cmd::MusicOffset(20));
        sync_spectrum(&mut st, ms(531));
        assert_eq!(st.spectrum.poll(ms(532)), (None, Some(ms(552))));
        assert_eq!(st.spectrum.poll(ms(552)), (Some(beat), None));
        st.spectrum.push(ms(600), beat);
        st.homepod.cfg.scene = Scene::Game;
        st.homepod.cfg.music_offset_ms = -20;
        sync_spectrum(&mut st, ms(650));
        assert_eq!(st.spectrum.poll(ms(716)), (None, Some(ms(717))));
        assert_eq!(st.spectrum.poll(ms(717)), (Some(beat), None));
    }

    #[test]
    fn spectrum_returns_to_live_on_local_route_or_computer_without_replaying_old_frames() {
        for local_app in [false, true] {
            let mut st = music();
            let start = st.track.as_ref().unwrap().at;
            sync_spectrum(&mut st, start);
            st.spectrum.push(start, [0.7; 5]);
            if local_app {
                st.homepod.cfg.apps.insert("cloudmusic.exe".into(), Route::Computer);
            } else {
                st.homepod.phase = Phase::Computer;
            }
            let now = start + Duration::from_millis(100);
            sync_spectrum(&mut st, now);
            st.spectrum.push(start, [0.8; 5]);
            assert_eq!(st.spectrum.poll(now), (None, None));
            st.spectrum.push(now, [0.2; 5]);
            assert_eq!(st.spectrum.poll(now), (Some([0.2; 5]), None));
            assert_eq!(st.spectrum.poll(now + Duration::from_secs(1)), (None, None));
        }
    }

    #[test]
    fn spectrum_drains_on_pause_and_drops_old_beats_on_seek_or_song_change() {
        let mut st = music();
        let t = st.track.clone().unwrap();
        let ms = |n| t.at + Duration::from_millis(n);
        sync_spectrum(&mut st, ms(0));
        st.spectrum.push(ms(80), [0.7; 5]);
        st.set_track(Some(Track { at: ms(100), position: 0.1, playing: false, ..t.clone() }));
        sync_spectrum(&mut st, ms(100));
        assert_eq!(st.spectrum.poll(ms(612)), (Some([0.7; 5]), None));
        sync_spectrum(&mut st, ms(632));
        assert_eq!(st.spectrum.poll(ms(632)), (Some([0.; 5]), None));
        st.set_track(Some(Track { at: ms(700), position: 0.1, ..t.clone() }));
        sync_spectrum(&mut st, ms(700));
        st.spectrum.push(ms(700), [0.5; 5]);
        assert_eq!(st.spectrum.poll(ms(900)), (None, Some(ms(1232))));
        sync_spectrum(&mut st, ms(1232));
        assert_eq!(st.spectrum.poll(ms(1232)), (Some([0.5; 5]), None));
        st.spectrum.push(ms(1300), [0.9; 5]);
        st.seek_track(60., ms(1310));
        assert_eq!(st.spectrum.poll(ms(1310)), (Some([0.; 5]), None));
        st.spectrum.push(ms(1400), [0.6; 5]);
        st.set_track(Some(Track { at: ms(1410), title: "Next".into(), ..t.clone() }));
        assert_eq!(st.spectrum.poll(ms(2000)), (None, None));
    }

    #[test]
    fn homepod_time_progress_and_lyrics_follow_the_output() {
        let mut st = music();
        let start = st.track.as_ref().unwrap().at;
        let lines = [0.0, 10.0].map(|at| Line::new(at, ""));
        let first = at(&st, start);
        assert_eq!(first.position(), 0.);
        assert_eq!(line_at(&lines, first.seconds), None);
        assert_eq!(first.next_second(), 1532);
        let now = start + Duration::from_millis(10_300);
        let clock = at(&st, now);
        close(clock.position(), 9.768);
        assert_eq!(line_at(&lines, clock.seconds), Some(0));
        assert!((232..=233).contains(&clock.next_second()));
        st.homepod.cfg.music_offset_ms = 20;
        close(at(&st, now).position(), 9.748);
        st.homepod.phase = Phase::Computer;
        close(at(&st, now).position(), 10.3);
        assert_eq!(line_at(&lines, at(&st, now).seconds), Some(1));
        assert_eq!(st.track.as_ref().unwrap().position, 0.);
    }

    #[test]
    fn homepod_pause_drains_then_resume_waits_for_audio() {
        let mut st = music();
        let t = st.track.clone().unwrap();
        let pause = t.at + Duration::from_secs(15);
        let resume = pause + Duration::from_millis(200);
        st.set_track(Some(Track { at: pause, position: 15., playing: false, ..t.clone() }));
        st.set_track(Some(Track { at: resume, position: 15., ..t }));
        let buffered = at(&st, resume);
        assert!(buffered.playing);
        assert_eq!(buffered.change, Some(pause + Duration::from_millis(532)));
        close(buffered.position(), 14.668);
        let stopped = at(&st, pause + Duration::from_millis(600));
        assert!(!stopped.playing);
        close(stopped.position(), 15.);
        assert_eq!(stopped.change, Some(resume + Duration::from_millis(532)));
        close(at(&st, resume + Duration::from_millis(1032)).position(), 15.5);
    }

    #[test]
    fn homepod_seek_keeps_the_target_and_new_song_drops_old_audio() {
        let mut st = music();
        let now = Instant::now();
        st.seek_track(80., now);
        assert_eq!(st.track.as_ref().unwrap().position, 80.);
        close(at(&st, now).position(), 80.);
        close(at(&st, now + Duration::from_millis(532)).position(), 80.);
        close(at(&st, now + Duration::from_millis(632)).position(), 80.1);
        let next = Track { title: "Next".into(), at: now, ..track("cloudmusic.exe", true) };
        st.set_track(Some(next));
        close(at(&st, now).position(), 0.);
        assert_eq!(at(&st, now).change, None);
        close(at(&st, now + Duration::from_millis(200_200)).position(), 199.668);
        close(at(&st, now + Duration::from_secs(201)).position(), 200.);
    }

    #[test]
    fn homepod_maps_netease_to_the_routed_executable_even_with_the_mixer_closed() {
        let mut st = music();
        st.homepod.cfg.local_default = true;
        st.homepod.cfg.apps.insert(r"c:\apps\cloudmusic.exe".into(), Route::Selected);
        let t = track("NetEase.CloudMusic", true);
        assert_eq!(st.music_delay(&t).as_millis(), 567);
        assert_eq!(st.music_delay(&track("other.exe", true)), Duration::ZERO);
        st.sound.sessions.push(smooth_platform::audio::Session { exe: r"D:\Music\cloudmusic.exe".into(), volume: 1., muted: false, playing: true });
        assert_eq!(st.music_delay(&t), Duration::ZERO);
    }
}
