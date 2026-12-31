//! 通过 AirPlay 2 发送实时音频。沿用 HomePodCast 1.5 的 NTP、分组和延迟约定。
use super::model::{device_key, Settings, Speaker};
use ap::audio::{AudioSendConfig, RealtimeSender, SendTimeline, StreamFormat, StreamSetupResponse, StreamType, TimingMode};
use ap::pairing::TransientStyle;
use ap::session::events::{Decoded, EventDecoder};
use ap::session::{EventChannel, SetupResponse};
use ap::timing::TimingPacket;
use ap::{Auth, ControlChannel, NtpTimestamp, OsRng, Protocol, Request, RtpTimestamp};
use cidermill_airplay as ap;
use plist::{Dictionary, Value};
use std::net::{IpAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::GUID;

pub(super) const FORMAT: StreamFormat = StreamFormat::PCM_44100_16_STEREO;
pub(super) const FRAMES: usize = FORMAT.frames_per_packet as usize;
pub(super) const RATE: usize = FORMAT.sample_rate as usize;
const TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Offline,
    Changed,
    Busy,
    Pairing,
    Setup,
    Timing,
    Closed,
    Network,
    Capture,
    Routing,
    Settings,
}

type Result<T> = std::result::Result<T, Failure>;

impl From<std::io::Error> for Failure {
    fn from(_: std::io::Error) -> Self {
        Self::Network
    }
}

impl From<ap::AirPlayError> for Failure {
    fn from(_: ap::AirPlayError) -> Self {
        Self::Setup
    }
}

#[derive(Clone, Copy)]
struct Clock {
    time: Instant,
    origin: NtpTimestamp,
}

impl Clock {
    fn new() -> Self {
        Self { time: Instant::now(), origin: NtpTimestamp::now() }
    }
    fn now(&self) -> NtpTimestamp {
        self.origin.wrapping_add(self.time.elapsed())
    }
}

struct Timing {
    port: u16,
    replies: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Timing {
    fn start(local: IpAddr, peer: IpAddr, clock: Clock) -> Result<Self> {
        let socket = UdpSocket::bind((local, 0))?;
        socket.set_read_timeout(Some(Duration::from_millis(100)))?;
        let port = socket.local_addr()?.port();
        let replies = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (done, count) = (stop.clone(), replies.clone());
        let worker = thread::Builder::new().name("HomePod NTP".into()).spawn(move || {
            let mut packet = [0u8; 256];
            while !done.load(Relaxed) {
                match socket.recv_from(&mut packet) {
                    Ok((n, from)) if from.ip() == peer => {
                        if let Ok(req) = TimingPacket::parse(&packet[..n]) {
                            if req.is_request() && socket.send_to(&TimingPacket::reply_to(&req, clock.now()).encode(), from).is_ok() {
                                count.fetch_add(1, Relaxed);
                            }
                        }
                    }
                    Err(e) if !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::ConnectionReset) => break,
                    _ => {}
                }
            }
        })?;
        Ok(Self { port, replies, stop, worker: Some(worker) })
    }
}

impl Drop for Timing {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn uuid() -> Result<String> {
    GUID::new().map(|g| format!("{g:?}")).map_err(|_| Failure::Setup)
}

fn setup(channel: &mut ControlChannel, body: Dictionary) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    Value::Dictionary(body).to_writer_binary(&mut bytes).map_err(|_| Failure::Setup)?;
    let mut request = Request::new("SETUP", channel.session_uri(), Protocol::Rtsp, bytes);
    request.headers.set("Content-Type", "application/x-apple-binary-plist");
    let response = channel.session_request(request)?;
    if response.status == 453 {
        return Err(Failure::Busy);
    }
    if !response.is_success() {
        return Err(Failure::Setup);
    }
    Ok(response.body)
}

fn session_body(port: u16, group: &Group) -> Result<Dictionary> {
    let mut body = Dictionary::new();
    for (key, value) in [
        ("deviceID", group.device.as_str()),
        ("macAddress", group.device.as_str()),
        ("name", "Smooth"),
        ("model", "Smooth"),
        ("osName", "Windows"),
        ("osVersion", "10.0"),
        ("sourceVersion", "690.7.1"),
        ("timingProtocol", "NTP"),
    ] {
        body.insert(key.into(), value.into());
    }
    body.insert("sessionUUID".into(), uuid()?.into());
    if group.count > 1 {
        body.insert("groupUUID".into(), group.uuid.clone().into());
    }
    body.insert("timingPort".into(), port.into());
    body.insert("isMultiSelectAirPlay".into(), true.into());
    for key in ["groupContainsGroupLeader", "senderSupportsRelay", "statsCollectionEnabled"] {
        body.insert(key.into(), false.into());
    }
    Ok(body)
}

fn stream_body(cfg: &AudioSendConfig, latency_ms: u32) -> Dictionary {
    let mut stream = cfg.stream.stream_dictionary();
    let frames = (latency_ms * FORMAT.sample_rate / 1000).max(4 * FORMAT.frames_per_packet);
    stream.insert("latencyMin".into(), frames.into());
    stream.insert("latencyMax".into(), frames.max(88200).into());
    let mut body = Dictionary::new();
    body.insert("streams".into(), Value::Array(vec![Value::Dictionary(stream)]));
    body
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) enum ConnectMode {
    #[default]
    Automatic,
    Manual,
}

fn verify(info: &ap::DeviceInfo, speaker: &Speaker, mode: ConnectMode) -> Result<()> {
    let model = info.model.as_deref().unwrap_or_default();
    if !model.starts_with("AudioAccessory") && !model.starts_with("HomePod") {
        return Err(Failure::Changed);
    }
    if ![&info.device_id, &info.mac_address].iter().any(|v| v.as_deref().is_some_and(|s| device_key(s) == speaker.id)) {
        return Err(Failure::Changed);
    }
    let flags = info.status_flags.ok_or(Failure::Offline)?;
    if mode == ConnectMode::Automatic && flags & (1 << 17) != 0 {
        return Err(Failure::Busy);
    }
    if flags & ((1 << 3) | (1 << 9)) != 0 {
        return Err(Failure::Pairing);
    }
    Ok(())
}

fn inspect(speaker: &Speaker, mode: ConnectMode) -> Result<ControlChannel> {
    let mut channel = ControlChannel::builder(speaker.address.to_string()).client_name("Smooth").port(speaker.port).timeout(TIMEOUT).connect().map_err(|_| Failure::Offline)?;
    let info = channel.device_info().map_err(|_| Failure::Offline)?;
    verify(&info, speaker, mode)?;
    Ok(channel)
}

pub(super) fn probe(speakers: Vec<Speaker>) -> Result<()> {
    thread::scope(|scope| {
        let tasks = speakers.iter().map(|s| scope.spawn(|| inspect(s, ConnectMode::Automatic).map(drop))).collect::<Vec<_>>();
        for task in tasks {
            task.join().map_err(|_| Failure::Setup)??;
        }
        Ok(())
    })
}

fn db(volume: f32) -> f32 {
    if volume <= 0. {
        -144.
    } else {
        -30. + 30. * volume.min(1.)
    }
}

fn set_volume(channel: &mut ControlChannel, volume: f32) -> Result<()> {
    let data = format!("volume: {:.6}", db(volume)).into_bytes();
    let mut req = Request::new("SET_PARAMETER", channel.session_uri(), Protocol::Rtsp, data);
    req.headers.set("Content-Type", "text/parameters");
    if !channel.session_request(req)?.is_success() {
        return Err(Failure::Network);
    }
    Ok(())
}

struct Group {
    device: String,
    uuid: String,
    count: usize,
    base: RtpTimestamp,
    clock: Clock,
    latency: u32,
}

impl Group {
    fn new(count: usize, latency: u32) -> Result<Self> {
        let uuid = uuid()?;
        let hex = uuid.replace('-', "");
        let device = format!("02:{}:{}:{}:{}:{}", &hex[0..2], &hex[2..4], &hex[4..6], &hex[6..8], &hex[8..10]);
        let base = RtpTimestamp::new(u32::from_str_radix(&hex[0..8], 16).map_err(|_| Failure::Setup)?);
        Ok(Self { device, uuid, count, base, clock: Clock::new(), latency })
    }
}

struct Control {
    rtsp: ControlChannel,
    events: EventChannel,
    timing: Timing,
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = self.rtsp.get_ref().set_read_timeout(Some(Duration::from_millis(450)));
        let _ = self.rtsp.teardown();
    }
}

impl Control {
    fn keep_alive(&mut self, changes: Receiver<f32>, feedback: &AtomicU64) -> Result<()> {
        let mut decoder = EventDecoder::new();
        let mut next = Instant::now();
        loop {
            match changes.recv_timeout(Duration::from_millis(80)) {
                Ok(first) => set_volume(&mut self.rtsp, changes.try_iter().last().unwrap_or(first))?,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let bytes = self.events.poll().map_err(|_| Failure::Closed)?;
            decoder.push(&bytes);
            while let Some(frame) = decoder.next_frame() {
                match frame {
                    Decoded::Frame(frame) => self.events.respond(&frame.request.acknowledgement())?,
                    _ => return Err(Failure::Closed),
                }
            }
            if Instant::now() >= next {
                let req = self.rtsp.connection().feedback_request();
                if !self.rtsp.request(req).is_ok_and(|res| res.is_success()) {
                    return Err(Failure::Network);
                }
                feedback.fetch_add(1, Relaxed);
                next = Instant::now() + Duration::from_secs(2);
            }
        }
    }
}

struct Prepared {
    control: Control,
    config: AudioSendConfig,
    ports: StreamSetupResponse,
    socket: UdpSocket,
    data: UdpSocket,
    peer: IpAddr,
    id: String,
    volume: f32,
}

impl Prepared {
    fn open(mut rtsp: ControlChannel, speaker: &Speaker, group: &Group, muted: bool, stop: &AtomicBool) -> Result<Self> {
        if stop.load(Relaxed) {
            return Err(Failure::Closed);
        }
        let peer = IpAddr::V4(speaker.address);
        let local = rtsp.connection().local_ip();
        rtsp.connection_mut().set_protocol(Protocol::Http);
        let start = rtsp.connection().pin_start_request(Some("4"));
        rtsp.request(start).map_err(|_| Failure::Pairing)?;
        rtsp.authenticate(Auth::Transient(TransientStyle::Ios26WithoutVerifyProbes), &mut OsRng).map_err(|_| Failure::Pairing)?;
        rtsp.connection_mut().set_protocol(Protocol::Rtsp);
        if stop.load(Relaxed) {
            return Err(Failure::Closed);
        }
        let timing = Timing::start(local, peer, group.clock)?;
        let reply = SetupResponse::parse(&setup(&mut rtsp, session_body(timing.port, group)?)?)?;
        let events = rtsp.open_event_channel(reply.event_port)?;
        let mut control = Control { rtsp, events, timing };
        let socket = UdpSocket::bind((local, 0))?;
        socket.set_nonblocking(true)?;
        let data = UdpSocket::bind((local, 0))?;
        let config = AudioSendConfig::generate(control.rtsp.connection(), StreamType::Realtime, FORMAT, socket.local_addr()?.port(), TimingMode::Ntp, &mut OsRng).with_first_timestamp(group.base);
        let body = setup(&mut control.rtsp, stream_body(&config, group.latency)).map_err(|e| if e != Failure::Busy && control.timing.replies.load(Relaxed) == 0 { Failure::Timing } else { e })?;
        let ports = StreamSetupResponse::parse(&body)?;
        if ports.control_port == 0 {
            return Err(Failure::Setup);
        }
        data.connect((peer, ports.data_port))?;
        if stop.load(Relaxed) {
            return Err(Failure::Closed);
        }
        control.rtsp.record()?;
        let mut flush = Request::new("FLUSH", control.rtsp.session_uri(), Protocol::Rtsp, vec![]);
        flush.headers.set("Session", "0");
        flush.headers.set("Range", "npt=0-");
        flush.headers.set("RTP-Info", format!("seq={};rtptime={}", config.first_sequence, group.base.get()));
        if !control.rtsp.session_request(flush)?.is_success() {
            return Err(Failure::Setup);
        }
        let volume = if muted { 0. } else { speaker.volume };
        set_volume(&mut control.rtsp, volume)?;
        Ok(Self { control, config, ports, socket, data, peer, id: speaker.id.clone(), volume })
    }

    fn start(self, timeline: SendTimeline) -> Result<Output> {
        let mut control = self.control;
        let timing = control.timing.replies.clone();
        let feedback = Arc::new(AtomicU64::new(0));
        let count = feedback.clone();
        let (tx, rx) = channel();
        let sender = RealtimeSender::new(self.config.packetizer()?, self.peer, self.ports.control_port, Duration::ZERO)?.with_latency_frames(0).with_timeline(timeline, 0);
        let worker = thread::Builder::new().name("HomePod RTSP".into()).spawn(move || control.keep_alive(rx, &count))?;
        Ok(Output { id: self.id, sender, data: self.data, socket: self.socket, timing, feedback, volume: self.volume, tx: Some(tx), worker: Some(worker) })
    }
}

pub(super) struct Output {
    pub id: String,
    sender: RealtimeSender,
    socket: UdpSocket,
    data: UdpSocket,
    volume: f32,
    tx: Option<Sender<f32>>,
    worker: Option<JoinHandle<Result<()>>>,
    feedback: Arc<AtomicU64>,
    timing: Arc<AtomicU64>,
}

impl Output {
    pub fn update(&mut self, cfg: &Settings) -> Result<()> {
        self.set_target(cfg, true)
    }

    pub fn set_target(&mut self, cfg: &Settings, allow_raise: bool) -> Result<()> {
        let value = if cfg.muted { 0. } else { cfg.speaker(&self.id).ok_or(Failure::Changed)?.volume };
        if value != self.volume && (allow_raise || value < self.volume) {
            self.tx.as_ref().ok_or(Failure::Closed)?.send(value).map_err(|_| Failure::Closed)?;
            self.volume = value;
        }
        Ok(())
    }

    pub fn send(&mut self, now: Duration, pcm: &[i32]) -> Result<()> {
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            if let Some(worker) = self.worker.take() {
                worker.join().map_err(|_| Failure::Network)??
            }
            return Err(Failure::Closed);
        }
        let mut request = [0; 128];
        for _ in 0..10 {
            let Ok((n, from)) = self.socket.recv_from(&mut request) else { break };
            self.sender.receive_control(&request[..n], from);
        }
        for _ in 0..24 {
            let Some(out) = self.sender.poll_transmit(now, NtpTimestamp::now()) else { break };
            self.socket.send_to(out.data, out.to)?;
        }
        self.data.send(self.sender.packet(pcm)?)?;
        Ok(())
    }

    pub fn stats(&self) -> (u64, u64, u64, u64) {
        let stats = self.sender.stats();
        (stats.packets_built, self.timing.load(Relaxed), self.feedback.load(Relaxed), stats.packets_retransmitted)
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(thread) = self.worker.take() {
            let _ = thread.join();
        }
    }
}

/// 核对成员身份，共用播放时间线。仅手动切换可接管正在使用的音箱。
pub(super) fn connect(cfg: &Settings, stop: &AtomicBool, mode: ConnectMode) -> Result<(Instant, Vec<Output>)> {
    let ids = cfg.outputs();
    if ids.is_empty() || ids.len() > 16 {
        return Err(Failure::Setup);
    }
    let speakers = ids.iter().map(|id| cfg.speaker(id).ok_or(Failure::Changed)).collect::<Result<Vec<_>>>()?;
    let group = Group::new(speakers.len(), cfg.scene.latency())?;
    let channels = thread::scope(|scope| {
        let tasks = speakers.iter().map(|s| scope.spawn(|| inspect(s, mode))).collect::<Vec<_>>();
        tasks.into_iter().map(|task| task.join().map_err(|_| Failure::Setup)?).collect::<Result<Vec<_>>>()
    })?;
    let prepared = thread::scope(|scope| {
        let tasks = channels
            .into_iter()
            .zip(speakers)
            .map(|(ch, speaker)| {
                let group = &group;
                scope.spawn(move || Prepared::open(ch, speaker, group, cfg.muted, stop))
            })
            .collect::<Vec<_>>();
        tasks.into_iter().map(|task| task.join().map_err(|_| Failure::Setup)?).collect::<Result<Vec<_>>>()
    })?;
    let lead = Duration::from_millis(200);
    let timeline = SendTimeline::new(group.clock.now().wrapping_add(lead), group.base, FORMAT.sample_rate);
    let start = Instant::now() + lead;
    let outputs = prepared.into_iter().map(|p| p.start(timeline)).collect::<Result<_>>()?;
    Ok((start, outputs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_switches_can_take_over_a_busy_speaker() {
        let cfg = super::super::model::tests::pair();
        let speaker = &cfg.speakers[0];
        let mut info = ap::DeviceInfo::default();
        info.model = Some("AudioAccessory".into());
        info.device_id = Some(speaker.id.clone());
        info.status_flags = Some(1 << 17);
        assert_eq!(verify(&info, speaker, ConnectMode::Automatic), Err(Failure::Busy));
        assert_eq!(verify(&info, speaker, ConnectMode::Manual), Ok(()));
        info.status_flags = Some((1 << 17) | (1 << 9));
        assert_eq!(verify(&info, speaker, ConnectMode::Manual), Err(Failure::Pairing));
        info.device_id = None;
        assert_eq!(verify(&info, speaker, ConnectMode::Manual), Err(Failure::Changed));
    }

    #[test]
    fn rooms_share_a_clock_and_receivers_add_latency_once() {
        let group = Group::new(2, 500).unwrap();
        let one = session_body(12001, &group).unwrap();
        let two = session_body(12002, &group).unwrap();
        assert_eq!(one["groupUUID"], two["groupUUID"]);
        assert_ne!(one["sessionUUID"], two["sessionUUID"]);
        let conn = ControlChannel::builder("127.0.0.1").sans_io([127, 0, 0, 1].into());
        let cfg = AudioSendConfig::generate(&conn, StreamType::Realtime, FORMAT, 12001, TimingMode::Ntp, &mut OsRng);
        let body = stream_body(&cfg, 500);
        let stream = body["streams"].as_array().unwrap()[0].as_dictionary().unwrap();
        assert_eq!(stream["latencyMin"].as_unsigned_integer(), Some(22050));
        assert_eq!(stream["spf"].as_unsigned_integer(), Some(352));
        assert_eq!(db(0.), -144.);
        assert_eq!(db(0.5), -15.);
    }

    #[test]
    #[ignore = "仅手动检查本机已保存的音箱，不配对、不发送音频"]
    fn check_saved_receivers_read_only() {
        let cfg = Settings::load().unwrap();
        assert!(!cfg.selected.is_empty());
        for id in &cfg.selected {
            let s = cfg.speaker(id).unwrap();
            let result = inspect(s, ConnectMode::Automatic);
            println!("GET /info: {:?}", result.as_ref().map(|_| "ready"));
            assert!(matches!(result, Ok(_) | Err(Failure::Busy)));
        }
    }
}
