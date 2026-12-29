//! 在同一采样位置分发每个应用，独立处理各个房间的声道和延迟。
use super::model::Settings;
use super::transport::{FRAMES, RATE};
use std::collections::{BTreeMap, VecDeque};

pub(super) type Frame = [f32; 2];
const SILENCE: Frame = [0.; 2];
type Block = [Frame; FRAMES];

pub(super) struct Source {
    pub targets: Vec<String>,
    queue: VecDeque<Frame>,
    rate: usize,
    target: usize,
    position: f64,
    playing: bool,
    drift: f64,
}

impl Source {
    pub fn new(targets: Vec<String>, rate: usize, buffer_ms: u32) -> Self {
        let target = rate * buffer_ms as usize / 1000;
        Self { targets, rate, target, queue: VecDeque::with_capacity(target + rate / 10), position: 0., playing: false, drift: 0. }
    }

    pub fn push(&mut self, frames: &[Frame]) {
        self.queue.extend(frames.iter().copied());
        let max = self.target + self.rate / 16;
        if self.queue.len() > max {
            self.queue.drain(..self.queue.len() - self.target);
            self.position = 0.;
        }
    }

    fn pull(&mut self, block: &mut Block) -> bool {
        if !self.playing && self.queue.len() < self.target {
            return false;
        }
        self.playing = true;
        let error = (self.queue.len() as f64 - self.target as f64) / self.rate as f64;
        self.drift = self.drift * 0.995 + error.clamp(-0.015, 0.015) * 0.005;
        let step = self.rate as f64 / RATE as f64 * (1. + (self.drift * 0.1).clamp(-0.001, 0.001));
        for (i, frame) in block.iter_mut().enumerate() {
            let at = self.position as usize;
            let Some(b) = self.queue.get(at + 1) else {
                block[i..].fill(SILENCE);
                self.playing = false;
                self.position = 0.;
                self.queue.clear();
                return i > 0;
            };
            let a = self.queue[at];
            let frac = self.position.fract() as f32;
            for c in 0..2 {
                frame[c] = a[c] + (b[c] - a[c]) * frac;
            }
            self.position += step;
        }
        let used = (self.position as usize).min(self.queue.len());
        self.queue.drain(..used);
        self.position -= used as f64;
        true
    }
}

pub(super) type Inputs = BTreeMap<u32, Source>;

pub(super) struct Mix {
    pub id: String,
    channel: u8,
    delay: VecDeque<Frame>,
    block: Block,
    gain_db: f32,
    pub pcm: [i32; FRAMES * 2],
}

impl Mix {
    pub fn new(cfg: &Settings, id: &str) -> Self {
        let speaker = cfg.speaker(id);
        let min = cfg.speakers.iter().filter(|s| cfg.selected.contains(&s.id)).map(|s| s.delay_ms).min().unwrap_or(0).min(0);
        let trim = (speaker.map_or(0, |s| s.delay_ms) - min).clamp(0, 1000);
        Self {
            id: id.into(),
            channel: speaker.map_or(0, |s| s.channel),
            delay: VecDeque::from(vec![SILENCE; trim as usize * RATE / 1000]),
            block: [SILENCE; FRAMES],
            gain_db: 0.,
            pcm: [0; FRAMES * 2],
        }
    }

    pub fn combine(sources: &mut Inputs, mixes: &mut [Self]) -> bool {
        for mix in mixes.iter_mut() {
            mix.block.fill(SILENCE);
        }
        let mut samples = [SILENCE; FRAMES];
        let mut audible = false;
        for source in sources.values_mut() {
            if !source.pull(&mut samples) {
                continue;
            }
            audible |= samples.iter().flatten().any(|s| s.abs() > 0.0001);
            for mix in mixes.iter_mut().filter(|m| source.targets.contains(&m.id)) {
                for (dst, sample) in mix.block.iter_mut().zip(&samples) {
                    dst[0] += sample[0];
                    dst[1] += sample[1];
                }
            }
        }
        audible
    }

    /// 压低夜间的突发峰值，保留左右声道的音量比例。
    fn night(&mut self, enabled: bool) {
        if !enabled && self.gain_db.abs() < 0.01 {
            self.gain_db = 0.;
            return;
        }
        for block in self.block.chunks_mut(16) {
            let peak = block.iter().flatten().fold(0_f32, |p, v| p.max(v.abs()));
            let db = 20. * peak.max(0.0000001).log10();
            let over = db + 30.;
            let reduction = if over <= -5. {
                0.
            } else if over >= 5. {
                over * 0.75
            } else {
                (over + 5.).powi(2) * 0.0375
            };
            let target = if enabled && db >= -70. { (8. - reduction).min(-1. - db) } else { 0. };
            let start = 10_f32.powf(self.gain_db * 0.05);
            self.gain_db += (target - self.gain_db) * if target < self.gain_db { 1. } else { 0.00145 };
            let delta = (10_f32.powf(self.gain_db * 0.05) - start) / block.len() as f32;
            for (i, frame) in block.iter_mut().enumerate() {
                for sample in frame {
                    *sample *= start + (i + 1) as f32 * delta;
                    if enabled {
                        *sample = sample.clamp(-0.89125, 0.89125);
                    }
                }
            }
        }
    }

    pub fn encode(&mut self, night: bool) {
        self.night(night);
        for (i, original) in self.block.iter().enumerate() {
            let mut frame = *original;
            if !self.delay.is_empty() {
                if let Some(past) = self.delay.pop_front() {
                    self.delay.push_back(frame);
                    frame = past;
                }
            }
            for c in 0..2 {
                let ch = match self.channel {
                    1 => 0,
                    2 => 1,
                    _ => c,
                };
                self.pcm[i * 2 + c] = (frame[ch].clamp(-1., 1.) * 32767.).round() as i32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::tests::pair;
    use super::*;

    #[test]
    fn app_routes_feed_only_the_chosen_speakers_on_the_same_frame() {
        let cfg = pair();
        let mut mixes = cfg.selected.iter().map(|id| Mix::new(&cfg, id)).collect::<Vec<_>>();
        let mut sources = Inputs::new();
        for (pid, ids, frame) in [(1, cfg.selected.clone(), [0.05, -0.05]), (2, vec![cfg.selected[0].clone()], [0.2, 0.1]), (3, vec![], [1., 1.])] {
            let mut input = Source::new(ids, 48_000, 16);
            input.push(&[frame; 1000]);
            sources.insert(pid, input);
        }
        assert!(Mix::combine(&mut sources, &mut mixes));
        for mix in &mut mixes {
            mix.encode(false);
        }
        assert_eq!(mixes[0].pcm[0], 8192);
        assert_eq!(mixes[1].pcm[0], 1638);
        assert_eq!(mixes[1].pcm[1], -1638);
        assert_eq!(sources[&1].queue.len(), sources[&2].queue.len());
    }

    #[test]
    fn night_limits_loud_transients_and_fades_back() {
        let cfg = pair();
        let mut mix = Mix::new(&cfg, &cfg.selected[0]);
        mix.block.fill([1., -1.]);
        mix.encode(true);
        assert!(mix.pcm.iter().all(|v| v.abs() <= 29205));
        assert!(mix.pcm[FRAMES] < 10000);
        for _ in 0..300 {
            mix.block.fill([1., -1.]);
            mix.encode(false);
        }
        assert_eq!(mix.pcm[0], 32767);
    }

    #[test]
    fn warm_up_and_drain_without_repeating_old_audio() {
        let mut input = Source::new(vec![], RATE, 16);
        input.push(&[[0.1, 0.2]; FRAMES]);
        let mut block = [SILENCE; FRAMES];
        assert!(!input.pull(&mut block));
        input.push(&[[0.1, 0.2]; FRAMES * 2]);
        assert!(input.pull(&mut block));
        for _ in 0..4 {
            input.pull(&mut block);
        }
        assert!(!input.pull(&mut block));
        assert!(!input.playing);
    }
}
