//! 兼容 HomePodCast 浏览器音画同步扩展的本机只读接口。
use super::playback::Stats;
use super::{Phase, Route, Snapshot};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

fn request(head: &str, port: u16) -> Result<Option<&str>, u16> {
    let mut lines = head.split("\r\n");
    let mut line = lines.next().unwrap_or("").split_ascii_whitespace();
    let method = line.next().unwrap_or("");
    let target = line.next().unwrap_or("");
    let mut hosts = lines.take_while(|s| !s.is_empty()).filter_map(|s| s.split_once(':')).filter(|(name, _)| name.trim().eq_ignore_ascii_case("Host")).map(|(_, host)| host.trim());
    let host = hosts.next().unwrap_or("");
    if hosts.next().is_some() {
        return Err(400);
    }
    if host != format!("127.0.0.1:{port}") && !host.eq_ignore_ascii_case(&format!("localhost:{port}")) {
        return Err(403);
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if method != "GET" || path != "/v1/status" {
        return Err(404);
    }
    Ok(query.split('&').find_map(|pair| pair.strip_prefix("app=")).filter(|s| s.len() <= 128))
}

fn payload(state: &Snapshot, stats: Stats, app: Option<&str>) -> Value {
    let cfg = &state.cfg;
    let mut route = Route::Follow;
    if let Some(name) = app {
        let key = name.trim_end_matches(".exe");
        if let Some((_, r)) = cfg.apps.iter().find(|(path, _)| path.rsplit('\\').next().unwrap_or(path).trim_end_matches(".exe").eq_ignore_ascii_case(key)) {
            route = r.clone();
        }
    }
    let ids = cfg.destinations(&route);
    let streaming = state.phase == Phase::Playing && !ids.is_empty();
    json!({
        "app":"HomePodCast", "engine":"Smooth", "version":env!("CARGO_PKG_VERSION"), "streaming": streaming,
        "device":if streaming {Some(cfg.label(ids))}else{None}, "latencyMs":cfg.scene.latency(),
        "videoDelayMs":if streaming {cfg.video_delay()}else{0}, "videoDelaySource":"estimate",
        "receivers":stats.outputs, "packets":stats.packets, "timing":stats.timing, "feedback":stats.feedback,
        "resent":stats.resent, "signalPackets":stats.non_silent, "state":format!("{:?}",state.phase)
    })
}

type Shared = Arc<Mutex<Option<(Snapshot, Stats)>>>;

fn reply(mut client: TcpStream, port: u16, latest: &Shared) -> std::io::Result<()> {
    let timeout = Duration::from_millis(200);
    client.set_read_timeout(Some(timeout))?;
    client.set_write_timeout(Some(timeout))?;
    let start = Instant::now();
    let mut buf = [0; 8192];
    let mut n = 0;
    while n < buf.len() && start.elapsed() < timeout {
        let read = client.read(&mut buf[n..])?;
        if read == 0 {
            return Ok(());
        }
        n += read;
        if buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let head = std::str::from_utf8(&buf[..n]).unwrap_or("");
    let (code, body) = match request(head, port) {
        Ok(app) if head.contains("\r\n\r\n") => {
            let value = latest.lock().ok().and_then(|v| v.as_ref().map(|(s, n)| payload(s, *n, app))).unwrap_or(Value::Null);
            ("200 OK", value.to_string())
        }
        Err(403) => ("403 Forbidden", "{}".into()),
        Err(404) => ("404 Not Found", "{}".into()),
        _ => ("400 Bad Request", "{}".into()),
    };
    write!(client, "HTTP/1.1 {code}\r\nConnection: close\r\nCache-Control: no-store\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n\r\n{body}", body.len())
}

pub(super) struct Server {
    latest: Shared,
    worker: Option<JoinHandle<()>>,
}

impl Server {
    pub fn open(port: u16, state: &Snapshot) -> Option<Self> {
        if port == 0 {
            return None;
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok()?;
        listener.set_nonblocking(true).ok()?;
        let latest = Arc::new(Mutex::new(Some((state.clone(), Stats::default()))));
        let data = latest.clone();
        let worker = thread::Builder::new()
            .name("HomePod video sync".into())
            .spawn(move || {
                while data.lock().is_ok_and(|v| v.is_some()) {
                    match listener.accept() {
                        Ok((client, _)) => {
                            let _ = reply(client, port, &data);
                        }
                        Err(_) => thread::park_timeout(Duration::from_millis(60)),
                    }
                }
            })
            .ok()?;
        Some(Self { latest, worker: Some(worker) })
    }
    pub fn update(&self, value: &Snapshot, stats: Stats) {
        if let Ok(mut latest) = self.latest.lock() {
            *latest = Some((value.clone(), stats));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Ok(mut value) = self.latest.lock() {
            *value = None;
        }
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_allow_local_read_only_status_and_respect_app_routes() {
        let get = "GET /v1/status?app=browser HTTP/1.1\r\nHost: 127.0.0.1:47100\r\n\r\n";
        assert_eq!(request(get, 47100), Ok(Some("browser")));
        assert_eq!(request(&get.replace("GET", "POST"), 47100), Err(404));
        assert_eq!(request(&get.replace("127.0.0.1", "outside.test"), 47100), Err(403));
        assert_eq!(request(&get.replace("Host:", "Host: localhost:47100\r\nHost:"), 47100), Err(400));
        let mut state = Snapshot { cfg: super::super::model::tests::pair(), phase: Phase::Playing, ..Default::default() };
        let info = payload(&state, Stats::default(), None);
        assert_eq!(info["videoDelayMs"], 532);
        state.cfg.apps.insert(r"c:\browser.exe".into(), Route::Computer);
        assert_eq!(payload(&state, Stats::default(), Some("browser"))["videoDelayMs"], 0);
    }
}
