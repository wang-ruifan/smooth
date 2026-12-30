use super::*;
use crate::argus::{History, Point, Row, Snapshot, STEP, WINDOW};
use smooth_core::date::clock_seconds;
use smooth_platform::util::to_local;

const PLOT: f32 = 152.0;
const ROW: f32 = 36.0;

pub(crate) fn active(st: &State, island: Island) -> Option<&Snapshot> {
    st.argus.as_ref().filter(|s| s.request.panel && s.request.island == island)
}

pub(crate) fn size(st: &State, island: Island, max: f32) -> (f32, f32) {
    let gpu = if island == Island::Gpu && !st.stats.gpus.is_empty() { CARD + st.stats.gpus.len().saturating_sub(1) as f32 * LINE } else { 0.0 };
    (340.0, (2.0 * PAD + 36.0 + PLOT + gpu + 42.0 + TOP as f32 * ROW).min(max))
}

fn value(island: Island, row: &Row) -> String {
    if island == Island::Memory {
        bytes((row.value * 1048576.0) as u64)
    } else {
        share((row.value / 100.0) as f32)
    }
}

pub(crate) fn tooltip(st: &State, label: &str, detail: &str) -> Option<String> {
    let data = st.argus.as_ref()?;
    let row = data.rows.first()?;
    Some(format!("{label} {detail} · {} {}", row.name, value(data.request.island, row)))
}

fn when(st: &State, at: i64) -> String {
    clock_seconds(to_local(at), st.h24())
}

pub(crate) fn draw(ui: &mut Ui, mut a: Rect, data: &Snapshot) {
    let (st, c) = (ui.st, ui.c);
    let s = &st.stats;
    let island = data.request.island;
    let (name, load) = match island {
        Island::Memory => (tr("Memory"), Some(part(s.mem_used, s.mem_total))),
        Island::Gpu => (tr("Graphics card"), s.gpus.first().map(|g| g.load)),
        _ => (tr("Processor"), Some(s.cpu)),
    };
    let mut head = a.cut_top(28.0);
    ui.button(head.cut_right(86.0), Some(g::SPEED), "Argus", Kind::Quiet, Act::Url(data.exe.clone()));
    ui.text(name, head, 15.0, 600, c.text);
    a.cut_top(8.0);
    let mut summary = a.cut_top(PLOT);
    summary.h -= 8.0;
    ui.card(summary);
    let mut q = summary.inset(14.0, 10.0);
    let mut now = q.cut_top(34.0);
    let reading = load.map(percent).unwrap_or_else(|| "–".into());
    ui.text(&reading, now.cut_left(82.0), 25.0, 600, c.text);
    let facts = match island {
        Island::Memory => format!("{} / {}", bytes(s.mem_used), bytes(s.mem_total)),
        _ => data.sensors.join("  ·  "),
    };
    ui.right(&facts, now, 12.5, 400, c.dim);
    q.cut_top(7.0);
    if let Some(peak) = data.history.peak() {
        let graph = q.cut_top(52.0);
        q.cut_top(6.0);
        let button = q.cut_right(134.0);
        ui.p.icon(g::CLOCK, q.cut_left(20.0), 12.0, c.dim);
        ui.text(&span(WINDOW), q, 12.0, 400, c.dim);
        let label = tr("Peak {}").replace("{}", &percent(peak.load));
        ui.right(&label, button, 12.5, 600, load_color(&c, peak.load));
        ui.spot(button, &label, 8.0, Act::InspectLoad(Some(peak.at))).tip = Some(when(st, peak.at));
        plot(ui, graph, &data.history, peak);
    } else {
        match island {
            Island::Cpu => curve(ui, q, &st.cpu, 60, 2.0),
            Island::Gpu => {
                if let Some(g) = s.gpus.first() {
                    curve(ui, q, st.gpu.of(g.id), 60, 2.0);
                }
            }
            _ => level(ui, rect(q.x, q.cy() - 4.0, q.w, 8.0), load.unwrap_or_default()),
        }
    }
    if island == Island::Gpu {
        if let Some((g, others)) = s.gpus.split_first() {
            let r = a.cut_top(CARD);
            card(ui, rect(r.x, r.y, r.w, r.h - 8.0), g);
            for other in others {
                let mut line = a.cut_top(LINE);
                ui.right(&percent(other.load), line.cut_right(54.0), 12.0, 600, c.dim);
                ui.text(&other.name, line, 12.0, 400, c.dim);
            }
        }
    }
    let mut line = a.cut_top(36.0);
    if let Some(at) = st.load_at {
        ui.button(line.cut_right(90.0).inset(0.0, 3.0), Some(g::BACK), tr("Live"), Kind::Normal, Act::InspectLoad(None));
        let point = data.history.points.iter().find(|p| p.at == at);
        let load = point.map_or(String::new(), |p| format!("  ·  {}", percent(p.load)));
        ui.text(&format!("{}{load}", when(st, at)), line, 13.0, 600, c.text);
    } else {
        let title = match island {
            Island::Cpu => tr("Works the hardest"),
            Island::Memory => tr("Takes the most memory"),
            _ => tr("Uses it the most"),
        };
        ui.text(title, line, 12.5, 600, c.dim);
    }
    a.cut_top(6.0);
    if data.request.at != st.load_at || data.rows.is_empty() {
        ui.center(if data.request.at != st.load_at { "…" } else { tr("No numbers yet") }, a, 13.0, 400, c.dim);
        return;
    }
    let highest = data.rows[0].value.max(0.01);
    for (i, row) in data.rows.iter().take((a.h / ROW) as usize).enumerate() {
        let mut r = a.cut_top(ROW);
        let rank = r.cut_left(24.0);
        ui.center(&(i + 1).to_string(), rank, 12.0, 600, c.dim);
        r.cut_left(5.0);
        ui.right(&value(island, row), r.cut_right(82.0), 12.5, 600, c.text);
        ui.text(&row.name, r, 13.0, 400, c.text);
        let width = r.w * (row.value / highest).clamp(0.0, 1.0) as f32;
        if width > 0.0 {
            ui.p.fill(rect(r.x, r.bottom() - 2.0, width, 2.0), 1.0, c.accent.alpha(0.55));
        }
    }
}

/// 保留记录中断的空白，按实际采样时间定位峰值。
fn plot(ui: &mut Ui, r: Rect, history: &History, peak: Point) {
    let (st, c) = (ui.st, ui.c);
    let x = |at: i64| r.right() - (history.end - at) as f32 / WINDOW as f32 * r.w;
    let y = |load: f32| r.bottom() - load * r.h;
    let points = &history.points;
    ui.p.fill(rect(r.x, r.bottom(), r.w, 1.0), 0.5, c.track);
    let mut start = 0;
    for (i, p) in points.iter().enumerate() {
        if points.get(i + 1).is_none_or(|next| next.at - p.at != STEP) {
            let values: Vec<_> = points[start..=i].iter().map(|p| p.load).collect();
            let left = x(points[start].at);
            if values.len() == 1 {
                ui.p.circle(left, y(p.load), 1.6, c.accent);
            } else {
                ui.p.chart(rect(left, r.y, x(p.at) - left, r.h), &values, 1.8, c.accent, true);
            }
            start = i + 1;
        }
        let pos = x(p.at);
        let left = if i == 0 { r.x } else { (pos + x(points[i - 1].at)) / 2.0 };
        let right = points.get(i + 1).map_or(r.right(), |next| (pos + x(next.at)) / 2.0);
        let l = left.max(pos - 6.0);
        let hit = rect(l, r.y - 2.0, right.min(pos + 6.0) - l, r.h + 4.0);
        let label = format!("{} · {}", when(st, p.at), percent(p.load));
        let spot = ui.spot(hit, &label, 1.0, Act::InspectLoad(Some(p.at)));
        spot.tip = Some(label);
        spot.role = Role::Radio(st.load_at == Some(p.at));
    }
    ui.p.circle(x(peak.at), y(peak.load), 3.5, load_color(&c, peak.load));
    if let Some(p) = points.iter().find(|p| Some(p.at) == st.load_at) {
        ui.p.fill(rect(x(p.at) - 0.5, r.y, 1.0, r.h), 0.5, c.text.alpha(0.7));
        ui.p.circle(x(p.at), y(p.load), 3.8, c.text);
    }
}
