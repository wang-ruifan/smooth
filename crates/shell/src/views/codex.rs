//! 汇总 Codex 状态、额度和对话排行的显示内容。
use super::bar::{limit, percent, utc};
use crate::state::{Act, State};
use crate::ui::{g, tenths, Pulse, Role, Ui};
use smooth_core::agents::Phase;
use smooth_core::codex::Chat;
use smooth_core::color::rgb;
use smooth_core::date::{minutes, Date, DAY};
use smooth_core::i18n::{language_code, span, tr};
use smooth_core::usage::{Plan, Window};
use smooth_core::Rect;
use smooth_platform::util::to_local;

const FIVE: i64 = 5 * 3600;
const WEEK: i64 = 7 * DAY;
const ROW: f32 = 38.0;
const HEADER: f32 = 40.0;

pub fn enabled(st: &State, plan: &Plan) -> bool {
    st.cfg.ai.codex && plan.id == "codex"
}

fn standard(w: &Window) -> bool {
    w.label.is_empty() && matches!(w.length, FIVE | WEEK)
}

pub fn window_name(w: &Window) -> String {
    let name = super::widgets::window_name(w);
    if standard(w) {
        format!("{name} · {}", if w.length == FIVE { "5h" } else { "7d" })
    } else {
        name
    }
}

pub fn windows(plan: &Plan) -> impl Iterator<Item = (&'static str, Option<&Window>)> {
    [("5h", FIVE), ("7d", WEEK)].into_iter().filter_map(move |(label, length)| {
        let window = plan.windows.iter().find(|w| standard(w) && w.length == length);
        (length == WEEK || window.is_some()).then_some((label, window))
    })
}

pub fn status(st: &State) -> String {
    let waiting = st.codex.waiting();
    if waiting != 0 {
        return match language_code() {
            "zh-cn" => format!("{waiting} 个待处理"),
            "zh-tw" => format!("{waiting} 個待處理"),
            _ => format!("{waiting} pending"),
        };
    }
    let label = match st.codex.phase {
        Some(Phase::Working) => tr("At work"),
        Some(Phase::Approval) => tr("Approval needed"),
        Some(Phase::Question) => tr("Input needed"),
        Some(Phase::Failed) => tr("Failed"),
        Some(Phase::Idle | Phase::Done) => tr("Idle"),
        None => tr("Unknown"),
    };
    if st.codex.count > 1 {
        format!("{label} ×{}", st.codex.count)
    } else {
        label.into()
    }
}

pub fn reset(at: i64, now: i64) -> String {
    if at == 0 {
        return "—".into();
    }
    let left = at - now;
    if left <= 0 {
        return tr("just reset").into();
    }
    if left >= DAY {
        let local = to_local(at);
        let (day, m) = (Date::of(local), minutes(local));
        return format!("{}/{} {:02}:{:02}", day.m, day.d, m / 60, m % 60);
    }
    span(((left + 59) / 60) * 60)
}

pub fn compact(tokens: Option<u64>) -> String {
    tokens.map_or_else(|| "--".into(), |n| token_amount(n, language_code(), false))
}

fn token_amount(n: u64, lang: &str, panel: bool) -> String {
    let suffixes = match lang {
        "zh-cn" => ["万", "百万", "千万", "亿"],
        "zh-tw" => ["萬", "百萬", "千萬", "億"],
        _ if panel => return exact(n),
        _ => {
            for (unit, suffix) in [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "K")] {
                if n >= unit {
                    return format!("{}{suffix}", tenths(n as f64 / unit as f64));
                }
            }
            return n.to_string();
        }
    };
    if n < 10_000 {
        return n.to_string();
    }
    // 按显示精度四舍五入，进位后切换到更大的单位。
    let units = [10_000, 1_000_000, 10_000_000, 100_000_000];
    let scale = if panel { 1000 } else { 10 };
    let mut i = units.partition_point(|&unit| unit <= n) - 1;
    let step = units[i] / scale;
    let mut value = n.saturating_add(step / 2) / step;
    if i + 1 < units.len() && value == units[i + 1] / step {
        i += 1;
        value = scale;
    }
    let suffix = suffixes[i];
    if panel {
        format!("{}.{:03}{suffix}", value / scale, value % scale)
    } else {
        format!("{}{suffix}", tenths(value as f64 / scale as f64))
    }
}

fn exact(n: u64) -> String {
    let value = n.to_string();
    let mut result = String::new();
    for (i, c) in value.chars().enumerate() {
        if i != 0 && (value.len() - i) % 3 == 0 {
            result.push(',');
        }
        result.push(c);
    }
    result
}

pub fn detail(st: &State, plan: &Plan) -> String {
    let now = utc(st);
    let n = st.codex.tokens.map_or_else(|| "--".into(), exact);
    let mut parts = vec![format!("Codex · {}", status(st)), format!("{} {n} Token", tr("Today"))];
    for (label, window) in windows(plan) {
        parts.push(match window {
            Some(w) => {
                let amount = limit(&st.cfg.ai, w.current(now).used);
                format!("{label} {amount} · {}", reset(w.resets_at, now))
            }
            None => format!("{label} —"),
        });
    }
    parts.join("  ·  ")
}

pub fn bar_indicator(ui: &mut Ui, area: Rect) {
    task_icon(ui, area, ui.st.codex.phase, true);
}

fn task_icon(ui: &mut Ui, area: Rect, phase: Option<Phase>, animate: bool) {
    let c = ui.c;
    if !animate && phase == Some(Phase::Approval) {
        ui.p.icon(g::SHIELD, area, 15.0, c.warn);
        return;
    }
    let (color, pulse) = match phase {
        Some(Phase::Approval | Phase::Question) => {
            let color = if c.edge.is_some() { c.warn } else { rgb(if c.dark { 0xf5be60 } else { 0x975509 }) };
            let bubble = [
                (4.2, 2.0),
                (11.8, 2.0),
                (13.0, 2.3),
                (13.9, 3.2),
                (14.2, 4.4),
                (14.2, 9.4),
                (13.9, 10.6),
                (13.0, 11.5),
                (11.8, 11.8),
                (7.2, 11.8),
                (2.8, 14.2),
                (3.3, 11.5),
                (2.1, 10.6),
                (1.8, 9.4),
                (1.8, 4.4),
                (2.1, 3.2),
                (3.0, 2.3),
                (4.2, 2.0),
            ];
            ui.p.polyline(area, &bubble, 1.45, color);
            (color, Pulse::Typing)
        }
        _ => {
            let color = match phase {
                Some(Phase::Working) if c.edge.is_some() => c.good,
                Some(Phase::Working) => rgb(if c.dark { 0x51d39e } else { 0x087957 }),
                Some(Phase::Failed) => c.bad,
                _ => c.faint,
            };
            ui.p.polyline(area, &[(1.6, 3.7), (6.1, 8.0), (1.6, 12.3)], 1.75, color);
            (color, Pulse::Cursor)
        }
    };
    if animate && matches!(phase, Some(Phase::Working | Phase::Approval | Phase::Question)) && ui.st.moves() && !ui.st.saving() {
        ui.out.pulse = Some((area, color, pulse));
    } else {
        pulse.paint(ui.p, area, color);
    }
}

pub fn indicator(ui: &mut Ui, area: Rect) {
    let c = ui.c;
    let (color, pulse) = match ui.st.codex.phase {
        Some(Phase::Approval | Phase::Question) => (c.warn, Some(Pulse::Double)),
        Some(Phase::Failed) => (c.bad, None),
        Some(Phase::Working) => (c.good, Some(Pulse::Breathe)),
        _ => (c.faint, None),
    };
    let dot = area.center(area.w, area.w);
    if let Some(pulse) = pulse.filter(|_| ui.st.moves() && !ui.st.saving()) {
        ui.out.pulse = Some((dot, color, pulse));
    } else {
        ui.p.circle(dot.cx(), dot.cy(), dot.w / 2.0, color);
    }
}

pub fn missing_week(plan: &Plan) -> bool {
    !plan.windows.iter().any(|w| standard(w) && w.length == WEEK)
}

fn rows(st: &State) -> &[Chat] {
    if st.codex_recent {
        &st.codex.recent
    } else {
        &st.codex.top
    }
}

pub fn height(st: &State) -> f32 {
    if !st.codex_pending {
        return HEADER + ROW * rows(st).len() as f32;
    }
    let n = st.codex.tasks.len();
    let waiting = st.codex.waiting();
    HEADER + TASK_ROW * n.max(1) as f32 + GROUP * ((waiting > 0) as u8 + (waiting < n) as u8) as f32
}

const TASK_ROW: f32 = 46.0;
const GROUP: f32 = 24.0;

pub(super) fn pending_label() -> &'static str {
    localized("待处理", "待處理", "Pending")
}

pub(super) fn localized(cn: &'static str, tw: &'static str, en: &'static str) -> &'static str {
    match language_code() {
        "zh-cn" => cn,
        "zh-tw" => tw,
        _ => en,
    }
}

fn tasks(ui: &mut Ui, area: &mut Rect) {
    let (st, c) = (ui.st, ui.c);
    if st.codex.tasks.is_empty() {
        ui.center(tr("Nothing here yet"), area.cut_top(TASK_ROW), 12.5, 400, c.dim);
        return;
    }
    let now = utc(st);
    let mut group = None;
    for task in &st.codex.tasks {
        let working = task.phase == Phase::Working;
        if group != Some(working) {
            let label = if working { localized("正在运行", "正在執行", "Running") } else { localized("等待我处理", "等待我處理", "Needs attention") };
            ui.text(label, area.cut_top(GROUP), 12.0, 600, c.dim);
            group = Some(working);
        }
        let state = match task.phase {
            Phase::Question => localized("等你回复", "等你回覆", tr("Input needed")),
            Phase::Approval => localized("等你批准", "等你批准", tr("Approval needed")),
            _ => localized("运行中", "執行中", tr("At work")),
        };
        let detail = if task.project.is_empty() { state.into() } else { format!("{} · {state}", task.project) };
        let elapsed = span((now - task.since_ms / 1000).max(1));
        let full = area.cut_top(TASK_ROW);
        let mut row = full.inset(2.0, 3.0);
        task_icon(ui, row.cut_left(16.0).center(16.0, 16.0), Some(task.phase), false);
        row.cut_left(10.0);
        ui.p.icon(g::RIGHT, row.cut_right(14.0), 11.0, c.faint);
        row.cut_right(6.0);
        let mut top = row.cut_top(21.0);
        let width = ui.p.measure(&elapsed, 12.0, 400) + 10.0;
        ui.right(&elapsed, top.cut_right(width), 12.0, 400, c.dim);
        ui.text(&task.title, top, 13.0, 600, c.text);
        ui.text(&detail, row, 12.0, 400, c.dim);
        let spot = ui.spot(full, &task.title, 8.0, Act::CodexThread(task.id.clone()));
        spot.detail = format!("{detail} · {elapsed}");
        spot.tip = Some(format!("{} · {}", task.title, spot.detail));
    }
}

pub fn chats(ui: &mut Ui, area: &mut Rect) {
    let (st, c) = (ui.st, ui.c);
    let mut head = area.cut_top(HEADER);
    let amount = |n| token_amount(n, language_code(), true);
    let sum = format!("{} Token", st.codex.tokens.map_or_else(|| "--".into(), amount));
    let width = ui.p.measure(&sum, 12.5, 600) + 8.0;
    let value = head.cut_right(width);
    ui.right(&sum, value, 12.5, 600, c.text);
    let sorts: [(String, bool, Act); 3] = [
        (pending_label().into(), st.codex_pending, Act::CodexPending),
        (tr("Usage").into(), !st.codex_pending && !st.codex_recent, Act::CodexRecent(false)),
        (tr("Latest").into(), !st.codex_pending && st.codex_recent, Act::CodexRecent(true)),
    ];
    let tabs = sorts.iter().map(|(s, _, _)| ui.p.measure(s, 12.5, 600) + 20.0).sum::<f32>().max(168.0);
    ui.segments(head.cut_left(tabs.min(head.w)).inset(0.0, 5.0), &sorts);
    if let Some(n) = st.codex.tokens {
        let spot = ui.spot(value, tr("Today's chats"), 0.0, Act::None);
        (spot.role, spot.value, spot.glow) = (Role::Progress, 1.0, None);
        spot.detail = format!("{} Token", exact(n));
        spot.tip = Some(spot.detail.clone());
    }
    if st.codex_pending {
        return tasks(ui, area);
    }
    let total = st.codex.tokens.unwrap_or_default().max(1) as f32;
    let time_width = if st.codex_recent { ui.p.measure(&st.clock(12 * 60 + 58), 12.0, 400) + 12.0 } else { 0.0 };
    for (i, Chat { title, tokens, last_active }) in rows(st).iter().enumerate() {
        let full = area.cut_top(ROW);
        let mut row = full;
        let n = amount(*tokens);
        let width = ui.p.measure(&n, 12.5, 600) + 9.0;
        let when = st.clock(minutes(to_local(*last_active)));
        if st.codex_recent {
            ui.text(&when, row.cut_left(time_width), 12.0, 400, c.dim);
        } else {
            ui.text(&(i + 1).to_string(), row.cut_left(22.0), 12.5, 400, c.faint);
        }
        ui.right(&n, row.cut_right(width), 12.5, 600, c.text);
        ui.text(title, row, 13.0, 400, c.text);
        let spot = ui.spot(full, title, 0.0, Act::None);
        (spot.role, spot.value, spot.glow) = (Role::Progress, *tokens as f32 / total, None);
        spot.detail = format!("{when} · {} Token · {}", exact(*tokens), percent(spot.value));
        spot.tip = Some(format!("{title} · {}", spot.detail));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::{screen, state, Easel};
    use crate::views::{bar, widgets};
    use smooth_core::config::{Island, Showing};

    #[test]
    fn codex_time_and_numbers() {
        assert_eq!(reset(0, 10), "—");
        assert_eq!(reset(10, 10), tr("just reset"));
        assert_eq!(reset(11, 10), span(60));
        assert_eq!(reset(3601, 1), span(3600));
        assert_eq!(reset(3602, 1), span(3660));
        assert_eq!(exact(12345678), "12,345,678");
        assert_eq!(compact(None), "--");
    }

    #[test]
    fn codex_chinese_token_units() {
        let panel = |n| token_amount(n, "zh-cn", true);
        assert_eq!(panel(0), "0");
        assert_eq!(panel(9_999), "9999");
        assert_eq!(panel(10_000), "1.000万");
        assert_eq!(panel(24_680), "2.468万");
        assert_eq!(panel(999_995), "1.000百万");
        assert_eq!(panel(1_264_810), "1.265百万");
        assert_eq!(panel(10_000_000), "1.000千万");
        assert_eq!(panel(83_900_000), "8.390千万");
        assert_eq!(panel(99_999_999), "1.000亿");
        assert_eq!(panel(468_610_000), "4.686亿");
        assert_eq!(token_amount(468_610_000, "zh-cn", false), "4.7亿");
        assert_eq!(token_amount(12_350_000, "zh-tw", true), "1.235千萬");
        assert_eq!(token_amount(12_350_000, "en", true), "12,350,000");
    }

    #[test]
    fn codex_indicator_respects_activity_and_motion_settings() {
        use smooth_core::config::{Animations, Saving};
        let mut st = state();
        st.accounts.push(Plan { id: "codex".into(), ..Default::default() });
        let easel = Easel::new();
        let ctx = screen(1080.0);
        let pulse = |st: &State| {
            let size = bar::size(st, &easel.gfx.shared, ctx, Island::Ai);
            easel.draw(st, ctx, size, |ui| bar::draw(ui, Island::Ai)).pulse
        };
        let icon = smooth_core::rect(10.0, 12.0, 16.0, 16.0);
        for (phase, color, motion) in [(Phase::Working, rgb(0x51d39e), Pulse::Cursor), (Phase::Question, rgb(0xf5be60), Pulse::Typing), (Phase::Approval, rgb(0xf5be60), Pulse::Typing)] {
            st.codex.phase = Some(phase);
            st.cfg.look.saving = Saving::Never;
            assert_eq!(pulse(&st), Some((icon, color, motion)));
            st.cfg.look.animations = Animations::Off;
            assert_eq!(pulse(&st), None);
            st.cfg.look.animations = Animations::On;
            st.cfg.look.saving = Saving::Always;
            assert_eq!(pulse(&st), None);
        }
        st.cfg.look.saving = Saving::Never;
        for phase in [None, Some(Phase::Idle), Some(Phase::Done), Some(Phase::Failed)] {
            st.codex.phase = phase;
            assert_eq!(pulse(&st), None);
        }
    }

    #[test]
    fn codex_terminal_cursor_and_chat_dots_keep_their_static_positions() {
        use smooth_core::config::Animations;
        let mut st = state();
        let easel = Easel::new();
        let paint = |st: &State| {
            easel
                .gfx
                .offscreen(32, 32, 2.0, |p| {
                    let mut ui = Ui::new(p, st, screen(1080.0));
                    bar_indicator(&mut ui, smooth_core::rect(0.0, 0.0, 16.0, 16.0));
                    if let Some((r, color, pulse)) = ui.done().pulse {
                        pulse.paint(p, r, color);
                    }
                })
                .unwrap()
        };
        for (phase, points) in [(Phase::Working, &[(11, 16), (23, 24)][..]), (Phase::Question, &[(16, 4), (9, 14), (16, 14), (22, 14)][..])] {
            st.codex.phase = Some(phase);
            st.cfg.look.animations = Animations::On;
            let active = paint(&st);
            for &(x, y) in points {
                assert!(active[(y * 32 + x) * 4 + 3] > 0);
            }
            assert_eq!(active[(18 * 32 + 16) * 4 + 3], 0);
            st.cfg.look.animations = Animations::Off;
            assert_eq!(paint(&st), active);
            st.rtl = true;
            assert_eq!(paint(&st), active);
            st.rtl = false;
        }
    }

    #[test]
    fn pending_rows_target_original_threads_even_with_identical_titles() {
        let mut st = state();
        st.accounts.push(Plan { id: "codex".into(), maker: "Codex".into(), name: "Codex".into(), ..Default::default() });
        st.codex_pending = true;
        st.codex_recent = true;
        for (i, phase) in [Phase::Question, Phase::Approval, Phase::Working].into_iter().enumerate() {
            st.codex.tasks.push(smooth_core::codex::Task { id: format!("00000000-0000-0000-0000-{i:012}"), title: "Same".into(), project: "Smooth".into(), phase, since_ms: (utc(&st) - 120) * 1000 });
        }
        assert!(status(&st).contains('2'));
        let panel = crate::state::What::Widget(Island::Ai);
        let ctx = screen(1080.0);
        let easel = Easel::new();
        for grouped in [false, true] {
            st.cfg.ai.grouped = grouped;
            let size = widgets::size(&st, ctx, &panel);
            let (_, body) = easel.draw(&st, ctx, size, |ui| widgets::draw(ui, &panel)).body.unwrap();
            let out = easel.draw(&st, ctx, (size.0 - 36.0, body), |ui| widgets::body(ui, &panel));
            assert!(out.spots.iter().any(|s| matches!(s.act, Act::CodexPending) && matches!(s.role, Role::Radio(true))));
            let rows: Vec<_> = out.spots.iter().filter(|s| s.label == "Same").collect();
            assert_eq!(rows.len(), 3);
            for (spot, task) in rows.iter().zip(&st.codex.tasks) {
                assert!(matches!(&spot.act, Act::CodexThread(id) if id == &task.id));
                assert!(matches!(spot.role, Role::Button) && spot.detail.contains("Smooth") && spot.r.bottom() <= body);
            }
        }
    }

    #[test]
    fn codex_visibility_and_missing_windows() {
        let mut st = state();
        let mut plan = Plan { id: "codex".into(), name: "Codex".into(), maker: "Codex".into(), ..Default::default() };
        assert_eq!(windows(&plan).collect::<Vec<_>>(), [("7d", None)]);
        plan.windows.push(Window { label: String::new(), length: FIVE, used: 100.0, resets_at: 0, ..Default::default() });
        assert_eq!(windows(&plan).count(), 2);
        assert!(detail(&st, &plan).contains("5h 0%"));
        st.accounts.push(plan);
        st.codex.phase = Some(Phase::Working);
        st.codex.tokens = Some(24680);
        st.codex.top = vec![Chat { title: "Example".into(), tokens: 24680, last_active: 1000 }];
        st.codex.recent = st.codex.top.clone();
        let ctx = screen(1080.0);
        let easel = Easel::new();
        let draw = |st: &State| easel.draw(st, ctx, (340.0, 40.0), |ui| bar::draw(ui, Island::Ai)).spots.remove(0).detail;
        assert!(draw(&st).contains("24,680"));
        let panel = crate::state::What::Widget(Island::Ai);
        let (w, h) = widgets::size(&st, ctx, &panel);
        let (_, body) = easel.draw(&st, ctx, (w, h), |ui| widgets::draw(ui, &panel)).body.unwrap();
        let out = easel.draw(&st, ctx, (w - 36.0, body), |ui| widgets::body(ui, &panel));
        assert_eq!(out.pulse.map(|(r, _, _)| (r.w, r.h)), Some((6.0, 6.0)));
        assert!(st.wanted.borrow().contains(crate::icons::CHATGPT));
        let sum = out.spots.iter().find(|s| s.label == tr("Today's chats")).unwrap();
        assert_eq!(sum.tip.as_deref(), Some("24,680 Token"));
        let chat = out.spots.iter().find(|s| s.label == "Example").unwrap();
        assert!(chat.detail.contains("24,680") && chat.r.bottom() <= body);
        assert!(out.spots.iter().any(|s| matches!(s.act, Act::CodexRecent(false)) && matches!(s.role, Role::Radio(true))));
        st.codex.recent[0].title = "Latest chat".into();
        st.codex_recent = true;
        let recent = easel.draw(&st, ctx, (w - 36.0, body), |ui| widgets::body(ui, &panel));
        assert!(recent.spots.iter().any(|s| matches!(s.act, Act::CodexRecent(true)) && matches!(s.role, Role::Radio(true))));
        assert!(recent.spots.iter().any(|s| s.label == "Latest chat" && s.detail.contains("24,680")));
        assert!(!recent.spots.iter().any(|s| s.label == "Example"));
        st.cfg.ai.grouped = true;
        let extent = widgets::size(&st, ctx, &panel);
        let (_, grouped) = easel.draw(&st, ctx, extent, |ui| widgets::draw(ui, &panel)).body.unwrap();
        let out = easel.draw(&st, ctx, (extent.0 - 36.0, grouped), |ui| widgets::body(ui, &panel));
        assert!(out.spots.iter().any(|s| s.label == "Latest chat" && s.r.bottom() <= grouped));
        st.cfg.ai.grouped = false;
        st.cfg.ai.codex_status = false;
        assert!(!draw(&st).contains("24,680"));
        st.cfg.ai.codex_status = true;
        st.cfg.ai.accounts.insert("codex".into(), Showing::Panel);
        assert!(draw(&st).is_empty());
        assert_eq!(widgets::size(&st, ctx, &panel), (w, h));
        st.cfg.ai.accounts.insert("codex".into(), Showing::Hidden);
        assert_ne!(widgets::size(&st, ctx, &panel), (w, h));
    }
}
