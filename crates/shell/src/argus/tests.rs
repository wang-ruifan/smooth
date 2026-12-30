use super::*;
use crate::state::{Act, What};
use crate::ui::tests::{screen, state, Easel};
use crate::views::widgets;

fn panel(island: Island) -> Request {
    Request::new(Some(island), None, None).unwrap()
}

#[test]
fn panel_has_priority_and_hover_does_not_reuse_a_selection() {
    assert_eq!(Request::new(None, None, None), None);
    assert_eq!(Request::new(Some(Island::Disk), Some(Island::Memory), None), None);
    assert_eq!(Request::new(Some(Island::Cpu), Some(Island::Gpu), None), Some(panel(Island::Cpu)));
    let hover = Request::new(None, Some(Island::Gpu), Some(123)).unwrap();
    assert!(!hover.panel);
    assert_eq!(hover.at, None);
    let watch = Watch { current: Some(panel(Island::Cpu)), tx: None };
    assert!(!watch.wants(hover));
    assert!(!watch.wants(Request { at: Some(123), ..panel(Island::Cpu) }));
}

#[test]
fn timestamps_include_offsets_and_midnight() {
    let at = timestamp("2026-12-29T00:00:00+08:00").unwrap();
    assert_eq!(iso(at), "2026-12-28T16:00:00Z");
    assert_eq!(timestamp("2026-12-28T10:30:00-05:30"), Some(at));
    assert_eq!(timestamp("broken"), None);
}

#[test]
fn missing_samples_preserve_gaps_and_do_not_turn_into_zeroes() {
    let end = timestamp("2026-12-28T16:00:00Z").unwrap();
    let data = json!({
        "at":[iso(end-900),iso(end-15),iso(end-10),iso(end)],
        "series":{"cpu":{"max":[100,92,null,0]}, "memUsed":{"max":[0,9,4,3]}, "memTotal":{"max":[1,10,0,5]}, "gpu":{"max":[1,null,null,24]}}
    });
    let cpu = history(&data, Island::Cpu, end);
    assert_eq!(cpu.points.len(), 2);
    assert_eq!(cpu.peak().unwrap().at, end - 15);
    assert_eq!(cpu.points[1].load, 0.0);
    let memory = history(&data, Island::Memory, end);
    assert_eq!(memory.points.len(), 2);
    assert_eq!(memory.peak().unwrap().load, 0.9);
    assert_eq!(history(&data, Island::Gpu, end).peak().unwrap().load, 0.24);
    assert!(history(&Value::Null, Island::Cpu, end).peak().is_none());
}

#[test]
fn readings_keep_units_and_skip_unmeasured_fields() {
    let raw = json!({"cpu":{"clockMHz":3510,"packageCelsius":null,"packageWatts":27.5},
        "programs":[{"name":"a","cpuPercent":null},{"name":"b","cpuPercent":0.0}],
        "processes":[{"name":"closed","memoryPeakMiB":40.5,"cpuAveragePercent":12.0,"gpuAveragePercent":9.0}]});
    assert_eq!(sensors(Island::Cpu, &raw), ["3.51 GHz", "27.5 W"]);
    assert_eq!(ranking(&raw, panel(Island::Cpu))[0].name, "b");
    for (island, expected) in [(Island::Cpu, 12.0), (Island::Gpu, 9.0), (Island::Memory, 40.5)] {
        let rows = ranking(&raw, Request { at: Some(5), ..panel(island) });
        assert_eq!(rows[0].name, "closed");
        assert_eq!(rows[0].value, expected);
    }
}

#[test]
fn argus_uses_automatic_card_and_restores_the_saved_choice() {
    let mut st = state();
    st.cfg.bar.card = "GPU 2".into();
    let request = panel(Island::Gpu);
    st.argus = Some(Snapshot { request, exe: "argus.exe".into(), sensors: vec![], rows: vec![], history: History::default() });
    assert_eq!(st.gpu_card(), "");
    st.argus = None;
    assert_eq!(st.gpu_card(), "GPU 2");
}

#[test]
fn peak_and_live_controls_disappear_on_disconnect() {
    let easel = Easel::new();
    let mut st = state();
    let w = What::Widget(Island::Cpu);
    let ctx = screen(1080.0);
    let draw = |s: &crate::state::State| easel.draw(s, ctx, widgets::size(s, ctx, &w), |ui| widgets::draw(ui, &w));
    let native = widgets::size(&st, ctx, &w);
    let request = panel(Island::Cpu);
    let at = 1798473600;
    st.argus = Some(Snapshot { request, exe: "argus.exe".into(), sensors: vec![], rows: vec![], history: History { end: at, points: vec![Point { at, load: 0.99 }] } });
    let out = draw(&st);
    assert_eq!(out.spots.iter().filter(|s| matches!(s.act, Act::InspectLoad(Some(t)) if t == at)).count(), 2);
    st.load_at = Some(at);
    assert!(draw(&st).spots.iter().any(|s| matches!(s.act, Act::InspectLoad(None))));
    st.argus = None;
    assert_eq!(widgets::size(&st, ctx, &w), native);
    assert!(!draw(&st).spots.iter().any(|s| matches!(s.act, Act::InspectLoad(_))));
}

#[test]
#[ignore = "需要本机 Argus 已启用只读访问并保存最近的历史记录"]
fn live_argus() {
    let mut session = Session::default();
    for island in [Island::Cpu, Island::Memory, Island::Gpu] {
        let request = panel(island);
        let now = session.read(request).expect("读取实时数据");
        let peak = now.history.peak().expect("读取十分钟历史");
        let past = session.read(Request { at: Some(peak.at), ..request }).expect("读取峰值");
        assert!(!past.rows.is_empty(), "{island:?}");
        assert!(!session.read(request).unwrap().rows.is_empty());
    }
}
