//! 用两只回环音箱验证会话、声道同步、补包和退出。
use super::model::{device_key, Settings, Speaker};
use super::transport::{connect, FRAMES};
use cidermill_airplay::receiver::{audio::retransmit_request, PortKind, RealtimeReceiver, ReceiverConfig, ReceiverConnection, ReceiverEvent, ReceiverIdentity, SessionTiming};
use cidermill_airplay::timing::TimingPacket;
use cidermill_airplay::{NtpTimestamp, OsRng};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{channel, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;

fn udp() -> UdpSocket {
    let socket = UdpSocket::bind((LOCAL, 0)).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    socket
}

struct Mock {
    speaker: Speaker,
    setup: Receiver<cidermill_airplay::receiver::AudioStreamSetup>,
    data: UdpSocket,
    control: UdpSocket,
    server: JoinHandle<Vec<f64>>,
}

fn receiver() -> Mock {
    let tcp = TcpListener::bind((LOCAL, 0)).unwrap();
    let port = tcp.local_addr().unwrap().port();
    let identity = ReceiverIdentity::generate("Mock", &mut OsRng).with_model("AudioAccessory5,1");
    let speaker =
        Speaker { id: device_key(&identity.device_id), name: "Mock".into(), address: LOCAL, port, pair: "test".into(), room: "Room".into(), mini: true, volume: 0.2, delay_ms: 0, channel: 0 };
    let cfg = ReceiverConfig::builder(identity, port).allow_transient(true).build();
    let data = udp();
    let control = udp();
    let (data_port, control_port) = (data.local_addr().unwrap().port(), control.local_addr().unwrap().port());
    let (tx, setup) = channel();
    let server = thread::spawn(move || {
        let (mut stream, peer) = tcp.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        let events = TcpListener::bind((LOCAL, 0)).unwrap();
        let mut conn = ReceiverConnection::new(cfg, LOCAL.into(), Box::new(OsRng));
        conn.set_peer_ip(peer.ip());
        let mut ports = |kind| {
            Ok(match kind {
                PortKind::Event => events.local_addr().unwrap().port(),
                PortKind::AudioData => data_port,
                PortKind::AudioControl => control_port,
                _ => panic!("unexpected stream"),
            })
        };
        let clock = Instant::now();
        let mut buf = [0u8; 8192];
        let mut volumes = vec![];
        let mut session = false;
        let mut acknowledged = false;
        loop {
            let n = stream.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            let reply = conn.receive(&buf[..n], &mut ports, clock.elapsed()).unwrap();
            while let Some(event) = conn.poll_event() {
                match event {
                    ReceiverEvent::SessionSetup { timing: SessionTiming::Ntp { port }, .. } => {
                        assert!(conn.is_encrypted());
                        let timing = udp();
                        let req = TimingPacket::request(NtpTimestamp::now());
                        timing.send_to(&req.encode(), (LOCAL, port)).unwrap();
                        let mut packet = [0; 32];
                        let (n, _) = timing.recv_from(&mut packet).unwrap();
                        let answer = TimingPacket::parse(&packet[..n]).unwrap();
                        assert_eq!(answer.reftime, req.sendtime);
                        session = true;
                    }
                    ReceiverEvent::AudioStream(stream) => tx.send(stream).unwrap(),
                    ReceiverEvent::Volume(v) => volumes.push(v),
                    ReceiverEvent::Teardown { .. } => acknowledged = true,
                    _ => {}
                }
            }
            stream.write_all(&reply).unwrap();
        }
        assert!(session && acknowledged);
        volumes
    });
    Mock { speaker, setup, data, control, server }
}

#[test]
fn two_encrypted_receivers_share_timestamps_and_recover_a_missing_packet() {
    let mocks = [receiver(), receiver()];
    let mut cfg = Settings::default();
    for mock in &mocks {
        cfg.speakers.push(mock.speaker.clone());
        cfg.selected.push(mock.speaker.id.clone());
    }
    let (_, mut outputs) = connect(&cfg, &AtomicBool::new(false), super::transport::ConnectMode::Automatic).unwrap();
    let pcm: [i32; FRAMES * 2] = std::array::from_fn(|i| if i % 2 == 0 { 7 } else { -5 });
    let mut syncs = vec![];
    let mut stamps = vec![];
    cfg.muted = true;
    for mock in &mocks {
        let output = outputs.iter_mut().find(|o| o.id == mock.speaker.id).unwrap();
        let setup = mock.setup.recv_timeout(Duration::from_secs(2)).unwrap();
        let mut rx = RealtimeReceiver::new(setup.shared_key, setup.format).unwrap();
        output.send(Duration::ZERO, &pcm).unwrap();
        let mut packet = [0; 2048];
        let (n, _) = mock.control.recv_from(&mut packet).unwrap();
        assert!(rx.on_control(&packet[..n]).unwrap());
        syncs.push(packet[..n].to_vec());
        let (n, _) = mock.data.recv_from(&mut packet).unwrap();
        rx.on_data(&packet[..n]).unwrap();
        let first = rx.next_pcm().unwrap().unwrap();
        stamps.push(first.timestamp);
        assert!(first.samples.iter().zip(&pcm).all(|(&a, &b)| a as i32 == b));
        let lost = first.sequence.wrapping_add(1);
        output.send(Duration::from_millis(8), &pcm).unwrap();
        let _ = mock.data.recv_from(&mut packet).unwrap();
        mock.control.send_to(&retransmit_request(1, lost, 1), (LOCAL, setup.sender_control_port)).unwrap();
        output.send(Duration::from_millis(16), &pcm).unwrap();
        let (n, _) = mock.control.recv_from(&mut packet).unwrap();
        assert!(rx.on_control(&packet[..n]).unwrap());
        let retried = rx.next_pcm().unwrap().unwrap();
        assert_eq!(retried.sequence, lost);
        assert_eq!(retried.samples, first.samples);
        output.update(&cfg).unwrap();
        assert!(output.stats().1 > 0);
        assert_eq!(output.stats().3, 1);
    }
    assert_eq!(syncs[0], syncs[1]);
    assert_eq!(stamps[0], stamps[1]);
    drop(outputs);
    for mock in mocks {
        let volumes = mock.server.join().unwrap();
        assert_eq!(volumes, [-24., -144.]);
    }
}
