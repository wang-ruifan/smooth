//! 按音箱出声时间显示进度和歌词，保留播放器原始时间用于控制。
use super::State;
use smooth_platform::media::Track;
use std::time::{Duration, Instant};

/// 保存缓冲中一段播放或暂停结束时的位置。
pub(super) struct Before {
    until: Instant,
    position: f64,
    playing: bool,
}

pub struct Playback {
    /// 保留开头的负值，等音箱出声再点亮零秒歌词。
    pub seconds: f64,
    pub playing: bool,
    pub change: Option<Instant>,
    pub(super) delay: Duration,
}

impl Playback {
    pub fn position(&self) -> f64 {
        self.seconds.max(0.0)
    }

    pub fn next_second(&self) -> u64 {
        ((self.position().floor() + 1.0 - self.seconds) * 1000.0).ceil() as u64
    }
}

impl State {
    pub fn media_exe<'a>(&'a self, source: &str, paths: impl Iterator<Item = &'a str>) -> Option<&'a str> {
        let app = self.apps.iter().find(|a| a.id.eq_ignore_ascii_case(source));
        let windows = self.wins.iter().flat_map(|w| [w.aumid.as_str(), self.owner.get(&w.hwnd).map_or("", String::as_str)].map(|id| (id, w.exe.as_str())));
        let programs = windows.chain(app.map(|a| (a.id.as_str(), a.target.as_str())));
        smooth_core::tasks::media_audio(source, paths, programs, app.map_or("", |a| a.place.trim_end_matches('\\')))
    }

    fn music_delay(&self, t: &Track) -> Duration {
        let pod = &self.homepod;
        if !pod.streaming() || pod.cfg.apps.is_empty() {
            return pod.music_delay(&t.app);
        }
        let source = t.audio_source();
        let exe = self.media_exe(source, self.sound.sessions.iter().map(|s| s.exe.as_str())).or_else(|| self.media_exe(source, pod.cfg.apps.keys().map(String::as_str))).unwrap_or(source);
        pod.music_delay(exe)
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
            let elapsed = if old.playing { new.at.duration_since(old.at).as_secs_f64() } else { 0.0 };
            self.buffered.push_back(Before { until: new.at, position: old.position + elapsed, playing: old.playing });
        } else {
            self.buffered.clear();
        }
        self.track = next;
    }

    /// 立即预览跳转目标，等新音频到达后再走时。
    pub fn seek_track(&mut self, to: f64, at: Instant) {
        let Some(t) = &mut self.track else { return };
        (t.position, t.at) = (to, at);
        self.spectrum.reset(at);
        self.buffered.clear();
        if self.homepod.streaming() {
            self.buffered.push_back(Before { until: at, position: to, playing: false });
        }
    }

    pub fn playback(&self, t: &Track) -> Playback {
        self.playback_at(t, Instant::now())
    }

    fn playback_at(&self, t: &Track, now: Instant) -> Playback {
        let delay = self.music_delay(t);
        let (seconds, playing, change) = if let Some(b) = self.buffered.iter().find(|b| b.until + delay > now) {
            let end = b.until + delay;
            let left = if b.playing { (end - now).as_secs_f64() } else { 0.0 };
            (b.position - left, b.playing, Some(end))
        } else {
            let elapsed = if t.playing { now.duration_since(t.at).as_secs_f64() - delay.as_secs_f64() } else { 0.0 };
            (t.position + elapsed, t.playing, None)
        };
        if t.duration > 0.0 && seconds >= t.duration {
            return Playback { seconds: t.duration, playing: false, change, delay };
        }
        Playback { seconds, playing, change, delay }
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

    fn sync_spectrum(st: &mut State, now: Instant) {
        let clock = at(st, now);
        st.spectrum.sync(Some(&clock), now);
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
