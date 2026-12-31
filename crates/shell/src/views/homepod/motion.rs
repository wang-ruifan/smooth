use super::*;
use smooth_platform::homepod::{ProfileStatus, Snapshot};
use std::time::{Duration, Instant};

const HOLD: Duration = Duration::from_millis(1300);

#[derive(Default)]
pub struct ProfileMotion {
    pub request: u64,
    pub speed: Duration,
    pub next: Option<Instant>,
    pub(super) pending: Option<String>,
    connected: Option<Instant>,
    start: Option<Instant>,
    // 依次记录背景位置、宽度、三个文字色阶、音量和夜间高亮。
    tracks: [Option<Tween>; 7],
    routes: [Option<Destination>; 2],
    animate_volume: bool,
}

struct Destination {
    current: (String, char),
    old: Option<(String, char)>,
    since: Instant,
}

struct Tween {
    from: f32,
    to: f32,
    since: Instant,
}

fn progress(now: Instant, since: Instant, duration: Duration) -> f32 {
    if duration.is_zero() {
        return 1.;
    }
    let t = (now.duration_since(since).as_secs_f32() / duration.as_secs_f32()).min(1.);
    t * t * (3. - 2. * t)
}

impl Tween {
    fn sample(&mut self, now: Instant, target: f32, duration: Duration) -> f32 {
        let t = progress(now, self.since, duration);
        let value = if duration.is_zero() { target } else if t == 1. { self.to } else { self.from + (self.to - self.from) * t };
        if target != self.to || duration.is_zero() {
            *self = Self { from: value, to: target, since: now };
        }
        value
    }
}

impl ProfileMotion {
    pub fn begin(&mut self, request: u64, name: String) {
        self.request = request;
        self.pending = Some(name);
        self.connected = None;
        self.start = Some(Instant::now());
    }

    pub fn receive(&mut self, state: &Snapshot, now: Instant) {
        if state.request != self.request {
            return;
        }
        if self.pending.is_some() && state.profile_status != ProfileStatus::Probing {
            self.animate_volume = true;
        }
        match state.profile_status {
            ProfileStatus::Confirmed if state.streaming() => {
                if self.pending.take().is_some() {
                    self.connected = Some(now);
                }
            }
            ProfileStatus::Idle | ProfileStatus::Confirmed => {
                self.pending = None;
                self.connected = None;
            }
            _ => {}
        }
    }

    fn wake(&mut self, at: Instant) {
        self.next = Some(self.next.map_or(at, |t| t.min(at)));
    }

    fn frame(&mut self, now: Instant) {
        if !self.speed.is_zero() {
            self.wake(now + Duration::from_millis(16));
        }
    }

    fn value(&mut self, index: usize, target: f32, now: Instant, duration: Duration) -> f32 {
        let track = self.tracks[index].get_or_insert(Tween { from: target, to: target, since: now });
        let v = track.sample(now, target, duration);
        if v != target {
            self.frame(now);
        }
        v
    }

    pub(super) fn volume(&mut self, target: f32, now: Instant) -> f32 {
        let animate = std::mem::take(&mut self.animate_volume) || self.tracks[5].as_ref().is_some_and(|v| v.to == target);
        self.value(5, target, now, if animate { self.speed.mul_f32(2.3) } else { Duration::ZERO })
    }

    pub(super) fn night(&mut self, on: bool, now: Instant) -> f32 {
        self.value(6, on as u8 as f32, now, self.speed.mul_f32(2.))
    }

    pub(super) fn header(&mut self, ui: &Ui, r: Rect, now: Instant) {
        self.next = None;
        if ui.st.saving() || !ui.st.moves() {
            self.speed = Duration::ZERO;
        }
        let waiting = self.pending.is_some();
        let success = self.connected.filter(|at| now.duration_since(*at) < HOLD);
        if !waiting && success.is_none() {
            let name = if ui.st.homepod.streaming() { destination(ui.st) } else { "AirPlay".into() };
            ui.center(&name, r, 16., 600, ui.c.text);
            return;
        }
        let label = if waiting { t("连接中", "Connecting") } else { t("已连接", "Connected") };
        let mut line = r.center(ui.p.measure(label, 14., 600) + 26., r.h);
        let icon = line.cut_left(20.);
        line.cut_left(6.);
        if let Some(at) = success {
            let p = progress(now, at, self.speed.mul_f32(2.));
            let scale = if p < 0.55 { 0.8 + p * 0.65 } else { 1. + (1. - p) * 0.35 };
            ui.p.icon(g::CHECK, icon, 15. * scale, if ui.c.dark { rgb(0x50d985) } else { rgb(0x168647) });
            if p < 1. {
                self.frame(now);
            }
            self.wake(at + HOLD);
        } else {
            let seconds = now.duration_since(self.start.unwrap_or(now)).as_secs_f32();
            let turn = if self.speed.is_zero() { 0. } else { seconds / (self.speed.as_secs_f32() * 5.) };
            ui.p.arc(icon.cx(), icon.cy(), 6., 1.8, turn, turn + 0.72, tint(ui.c));
            self.frame(now);
        }
        ui.center(label, line, 14., 600, ui.c.text);
    }

    pub(super) fn highlight(&mut self, ui: &Ui, mut cell: Rect, now: Instant) {
        let time = self.speed.mul_f32(2.3);
        cell.x = self.value(0, cell.x, now, time);
        cell.w = self.value(1, cell.w, now, time);
        let c = ui.c;
        let radius = 13_f32.min(cell.h * 0.5).min(cell.w * 0.5);
        // 用超椭圆让四角的曲率平滑过渡到直边。
        let mut points = Vec::with_capacity(52);
        for (i, (x, y)) in [(cell.w - radius, cell.h - radius), (radius, cell.h - radius), (radius, radius), (cell.w - radius, radius)].into_iter().enumerate() {
            for j in 0..=12 {
                let (s, c) = ((i * 12 + j) as f32 * std::f32::consts::TAU / 48.).sin_cos();
                let bend = |v: f32| radius * v.signum() * v.abs().powf(0.7);
                points.push((x + bend(c), y + bend(s)));
            }
        }
        let shape = [points];
        if c.edge.is_none() {
            ui.p.contours(&shape, cell.offset(0., 1.5), Color::BLACK.alpha(0.06));
            ui.p.contours(&shape, cell.offset(0., 0.75), Color::BLACK.alpha(0.08));
        }
        ui.p.contours(&shape, cell, if c.edge.is_some() { c.accent } else { c.raised });
    }

    pub(super) fn ink(&mut self, i: usize, on: bool, now: Instant, c: Palette) -> Color {
        let amount = self.value(2 + i, on as u8 as f32, now, self.speed);
        c.dim.mix(if c.edge.is_some() { c.on_accent } else { c.text }, amount)
    }

    pub(super) fn route(&mut self, ui: &Ui, i: usize, r: Rect, target: (String, char), now: Instant) {
        let row = self.routes[i].get_or_insert_with(|| Destination { current: target.clone(), old: None, since: now });
        if row.current != target {
            row.old = Some(std::mem::replace(&mut row.current, target));
            row.since = now;
        }
        let paint = |(name, glyph): &(String, char), dy, alpha| {
            let mut line = r.offset(0., dy);
            let text = line.cut_right((ui.p.measure(name, 13., 500) + 2.).min(r.w - 21.));
            let color = ui.c.dim.alpha(ui.c.dim.a * alpha);
            ui.p.icon(*glyph, line.cut_right(21.), 13., color);
            ui.right(name, text, 13., 500, color);
        };
        let p = progress(now, row.since, self.speed.mul_f32(1.6));
        if let Some(old) = row.old.as_ref().filter(|_| p < 1.) {
            paint(old, -5. * p, 1. - p);
            paint(&row.current, 5. * (1. - p), p);
            self.frame(now);
        } else {
            row.old = None;
            paint(&row.current, 0., 1.);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_profile_ignores_stale_success_and_failure_even_for_same_name() {
        let mut m = ProfileMotion::default();
        let now = Instant::now();
        m.begin(1, "办公".into());
        m.begin(2, "夜听".into());
        m.begin(3, "办公".into());
        let mut state = Snapshot { request: 1, phase: Phase::Playing, profile_status: ProfileStatus::Confirmed, ..Default::default() };
        m.receive(&state, now);
        state.request = 2;
        state.profile_status = ProfileStatus::Idle;
        m.receive(&state, now);
        state.request = 3;
        state.profile_status = ProfileStatus::Waiting;
        m.receive(&state, now);
        assert_eq!(m.pending.as_deref(), Some("办公"));
        assert!(m.connected.is_none());
        state.profile_status = ProfileStatus::Confirmed;
        m.receive(&state, now);
        m.receive(&state, now + HOLD);
        assert_eq!(m.connected, Some(now));
        assert!(m.pending.is_none());
        m.begin(4, "观影".into());
        state.request = 4;
        state.profile_status = ProfileStatus::Idle;
        m.receive(&state, now);
        assert!(m.pending.is_none() && m.connected.is_none());
    }

    #[test]
    fn profile_motion_retargets_without_jumps_and_keeps_manual_volume_direct() {
        let time = Duration::from_millis(150);
        let mut m = ProfileMotion { speed: time, ..Default::default() };
        let now = Instant::now();
        assert_eq!(m.value(0, 0., now, time), 0.);
        assert_eq!(m.value(0, 100., now, time), 0.);
        assert_eq!(m.value(0, 20., now + time / 2, time), 50.);
        assert_eq!(m.value(0, 20., now + time * 2, time), 20.);
        assert_eq!(m.volume(1., now), 1.);
        m.animate_volume = true;
        assert_eq!(m.volume(0., now), 1.);
        assert!((0.3..0.8).contains(&m.volume(0., now + time)));
        assert_eq!(m.volume(0.9, now + time), 0.9);
        m.speed = Duration::ZERO;
        m.animate_volume = true;
        assert_eq!(m.volume(0.1, now + time), 0.1);
        assert_eq!(m.night(false, now), 0.);
        assert_eq!(m.night(true, now), 1.);
    }
}
