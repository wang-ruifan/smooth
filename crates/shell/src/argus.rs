//! 按需查询 Argus，保留 Smooth 独立的实时采样。
mod bridge;
#[cfg(test)]
mod tests;

use crate::jobs::{Link, Msg};
use bridge::Bridge;
use serde_json::{json, Value};
use smooth_core::config::Island;
use smooth_core::date::Date;
use smooth_platform::util;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

pub const WINDOW: i64 = 600;
pub const STEP: i64 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub island: Island,
    pub panel: bool,
    pub at: Option<i64>,
}

impl Request {
    pub fn new(panel: Option<Island>, hover: Option<Island>, at: Option<i64>) -> Option<Self> {
        let island = panel.or(hover)?;
        matches!(island, Island::Cpu | Island::Memory | Island::Gpu).then_some(Self { island, panel: panel.is_some(), at: panel.and(at) })
    }

    fn metric(self) -> &'static str {
        match self.island {
            Island::Memory => "memory",
            Island::Gpu => "gpu",
            _ => "cpu",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub name: String,
    pub value: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub at: i64,
    pub load: f32,
}

#[derive(Clone, Default, Debug)]
pub struct History {
    pub end: i64,
    pub points: Vec<Point>,
}

impl History {
    pub fn peak(&self) -> Option<Point> {
        self.points.iter().copied().max_by(|a, b| a.load.total_cmp(&b.load))
    }
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub request: Request,
    pub exe: String,
    pub sensors: Vec<String>,
    pub rows: Vec<Row>,
    pub history: History,
}

/// 拒收上一个面板或上一次选点的结果。
#[derive(Default)]
pub struct Watch {
    current: Option<Request>,
    tx: Option<Sender<Option<Request>>>,
}

impl Watch {
    pub fn wants(&self, request: Request) -> bool {
        self.current == Some(request)
    }

    pub fn watch(&mut self, link: &Link, request: Option<Request>) {
        if self.current == request {
            return;
        }
        self.current = request;
        let tx = self.tx.get_or_insert_with(|| {
            let (tx, rx) = channel();
            let link = link.clone();
            util::thread("argus", move || {
                let mut session = Session::default();
                let mut current = None;
                let mut delay = Duration::ZERO;
                loop {
                    match rx.recv_timeout(delay) {
                        Ok(next) => {
                            current = next;
                            while let Ok(newer) = rx.try_recv() {
                                current = newer;
                            }
                            if current.is_some_and(|r: Request| !r.panel) {
                                delay = Duration::from_millis(300);
                                continue;
                            }
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    let Some(request) = current else {
                        session = Session::default();
                        delay = Duration::from_secs(3600);
                        continue;
                    };
                    let snapshot = session.read(request);
                    if snapshot.is_none() {
                        session = Session::default();
                    }
                    delay = Duration::from_secs(if snapshot.is_some() { 2 } else { 5 });
                    link.send(Msg::Argus(request, snapshot));
                }
            });
            tx
        });
        let _ = tx.send(request);
    }
}

#[derive(Default)]
struct Session {
    bridge: Option<Bridge>,
    history: Option<(Island, Instant, History)>,
    selected: Option<(Island, i64, Vec<Row>)>,
}

impl Session {
    fn read(&mut self, request: Request) -> Option<Snapshot> {
        let island = request.island;
        if self.bridge.is_none() {
            self.bridge = Bridge::connect();
        }
        let bridge = self.bridge.as_mut()?;
        let overview = bridge.query("get_overview", json!({}))?;
        if !(0.0..=35.0).contains(&overview["sampleAgeSeconds"].as_f64()?) {
            return None;
        }
        let mut snapshot = Snapshot { request, exe: bridge.exe.clone(), sensors: sensors(island, &overview), rows: vec![], history: History::default() };
        if let Some(at) = request.at {
            if !self.selected.as_ref().is_some_and(|(i, t, _)| (*i, *t) == (island, at)) {
                let args = json!({"from":iso(at),"to":iso(at + STEP),"sortBy":request.metric(),"limit":6});
                let rows = bridge.query("get_history_processes", args).map(|v| ranking(&v, request)).unwrap_or_default();
                self.selected = Some((island, at, rows));
            }
            snapshot.rows = self.selected.as_ref()?.2.clone();
        } else {
            self.selected = None;
            let args = json!({"sortBy":request.metric(),"byName":true,"limit":if request.panel { 6 } else { 1 }});
            snapshot.rows = ranking(&bridge.query("list_processes", args)?, request);
            if snapshot.rows.is_empty() {
                return None;
            }
        }
        if request.panel {
            let refresh = self.history.as_ref().is_none_or(|(i, when, _)| *i != island || request.at.is_none() && when.elapsed() >= Duration::from_secs(10));
            if refresh {
                let end = util::now().div_euclid(STEP) * STEP;
                let keys: &[&str] = match island {
                    Island::Memory => &["memUsed", "memTotal"],
                    Island::Gpu => &["gpu"],
                    _ => &["cpu"],
                };
                let args = json!({"keys":keys,"from":iso(end-WINDOW),"to":iso(end),"points":200});
                let history = bridge.query("get_history_series", args).map(|v| history(&v, island, end)).unwrap_or_default();
                self.history = Some((island, Instant::now(), history));
            }
            snapshot.history = self.history.as_ref()?.2.clone();
        }
        Some(snapshot)
    }
}

fn sensors(island: Island, data: &Value) -> Vec<String> {
    let cpu = &data["cpu"];
    let mut facts = vec![];
    match island {
        Island::Cpu => {
            if let Some(mhz) = cpu["clockMHz"].as_f64().filter(|v| *v > 0.0) {
                facts.push(format!("{:.2} GHz", mhz / 1000.0));
            }
            if let Some(temp) = cpu["packageCelsius"].as_f64() {
                facts.push(format!("{temp:.0} °C"));
            }
            if let Some(watts) = cpu["packageWatts"].as_f64() {
                facts.push(format!("{watts:.1} W"));
            }
        }
        Island::Gpu => {
            if let Some(gpus) = data["gpus"].as_array().filter(|g| g.len() == 1) {
                if let Some(watts) = gpus[0]["watts"].as_f64() {
                    facts.push(format!("{watts:.1} W"));
                }
            }
        }
        _ => {}
    }
    facts
}

fn ranking(data: &Value, request: Request) -> Vec<Row> {
    let past = request.at.is_some();
    let key = match (request.island, past) {
        (Island::Memory, true) => "memoryPeakMiB",
        (Island::Memory, false) => "memoryMiB",
        (Island::Gpu, true) => "gpuAveragePercent",
        (Island::Gpu, false) => "gpuPercent",
        (_, true) => "cpuAveragePercent",
        (_, false) => "cpuPercent",
    };
    data[if past { "processes" } else { "programs" }]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let name = row["name"].as_str()?.trim();
            let value = row[key].as_f64()?;
            (!name.is_empty() && value >= 0.0).then(|| Row { name: name.chars().take(128).collect(), value })
        })
        .take(6)
        .collect()
}

fn iso(secs: i64) -> String {
    let s = secs.rem_euclid(86400);
    format!("{}T{:02}:{:02}:{:02}Z", Date::of(secs).key(), s / 3600, s / 60 % 60, s % 60)
}

/// 换算 Argus 返回的本地时间和时区偏移，保留跨日的采样间隔。
fn timestamp(s: &str) -> Option<i64> {
    let date = Date::parse(s.get(..10)?)?;
    let n = |i| s.get(i..i + 2)?.parse::<i64>().ok();
    let offset = match s.get(19..)? {
        "Z" => 0,
        zone if zone.len() == 6 && zone.starts_with(['+', '-']) => (n(20)? * 60 + n(23)?) * if zone.starts_with('-') { -1 } else { 1 },
        _ => return None,
    };
    Some(date.at(n(11)? * 60 + n(14)? - offset) + n(17)?)
}

fn history(data: &Value, island: Island, end: i64) -> History {
    let series = &data["series"];
    let mut points = vec![];
    for (i, t) in data["at"].as_array().into_iter().flatten().take(200).enumerate() {
        let Some(at) = t.as_str().and_then(timestamp).filter(|t| (end - WINDOW..=end).contains(t)) else { continue };
        let number = |key: &str| series[key]["max"][i].as_f64();
        let load = match island {
            Island::Memory => number("memUsed").zip(number("memTotal")).filter(|(_, total)| *total > 0.0).map(|(used, total)| used / total),
            Island::Gpu => number("gpu").map(|v| v / 100.0),
            _ => number("cpu").map(|v| v / 100.0),
        };
        if let Some(load) = load.filter(|load| (0.0..=1.0).contains(load)) {
            points.push(Point { at, load: load as f32 });
        }
    }
    History { end, points }
}
