//! 按播放时钟显示五个频段的高度。
use super::playback::Playback;
use smooth_platform::audio::BANDS;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

type Levels = [f32; BANDS];
const SILENCE: Levels = [0.; BANDS];
// 容纳最长 10 秒补偿期间每 33 毫秒采集的频谱。
const MAX_FRAMES: usize = 320;

#[derive(Default)]
pub struct Spectrum {
    frames: VecDeque<(Instant, Levels)>,
    since: Option<Instant>,
    delay: Duration,
    audible: bool,
    lit: bool,
    clear: bool,
}

impl Spectrum {
    /// 丢弃切歌或跳转前采集的频谱，包括还在消息队列里的帧。
    pub(super) fn reset(&mut self, at: Instant) {
        self.frames.clear();
        self.since = Some(at);
        self.clear = self.lit;
    }

    pub fn sync(&mut self, clock: Option<&Playback>, now: Instant) {
        let delay = clock.map_or(Duration::ZERO, |c| c.delay);
        if clock.is_none() || self.delay.is_zero() != delay.is_zero() {
            self.reset(now);
        }
        self.delay = delay;
        self.audible = clock.is_some_and(|c| c.playing);
    }

    pub fn push(&mut self, at: Instant, levels: Levels) {
        if self.since.is_some_and(|start| at < start) {
            return;
        }
        if self.frames.len() == MAX_FRAMES {
            self.frames.pop_front();
        }
        self.frames.push_back((at, levels));
    }

    /// 只显示最新到期帧，微调后按新的延迟计算剩余帧的显示时间。
    pub fn poll(&mut self, now: Instant) -> (Option<Levels>, Option<Instant>) {
        let mut frame = None;
        while self.frames.front().is_some_and(|(at, _)| *at + self.delay <= now) {
            frame = self.frames.pop_front().map(|(_, levels)| levels);
        }
        let next = self.frames.front().map(|(at, _)| *at + self.delay);
        if !self.audible {
            frame = None;
        }
        if self.lit && (self.clear || !self.audible) && frame.is_none() {
            frame = Some(SILENCE);
        }
        self.clear = false;
        if let Some(levels) = frame {
            self.lit = levels != SILENCE;
        }
        (frame, next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spectrum_skips_missed_frames_and_stops_when_hidden() {
        let mut spectrum = Spectrum::default();
        let clock = Playback { seconds: 5., playing: true, change: None, delay: Duration::from_millis(200), error: 0. };
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        spectrum.sync(Some(&clock), start);
        for i in 1..=4 {
            spectrum.push(ms(i * 33), [i as f32 / 4.; BANDS]);
        }
        assert_eq!(spectrum.poll(ms(300)), (Some([0.75; BANDS]), Some(ms(332))));
        spectrum.sync(None, ms(310));
        assert_eq!(spectrum.poll(ms(310)), (Some(SILENCE), None));
        spectrum.sync(Some(&clock), ms(330));
        assert_eq!(spectrum.poll(ms(332)), (None, None));
    }
}
