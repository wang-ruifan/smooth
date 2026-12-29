//! 用 Bonjour 找到同一房间的 HomePod，并跟随 DHCP 地址变化。
use super::model::{device_key, usable, Settings, Speaker};
use mdns_sd::{Receiver, ServiceDaemon, ServiceEvent};
use std::collections::HashMap;

const SERVICE: &str = "_airplay._tcp.local.";

pub(super) struct Discovery {
    daemon: ServiceDaemon,
    events: Receiver<ServiceEvent>,
    live: HashMap<String, String>,
}

impl Discovery {
    pub fn start() -> Option<Self> {
        let daemon = ServiceDaemon::new().ok()?;
        let events = match daemon.browse(SERVICE) {
            Ok(events) => events,
            Err(_) => {
                let _ = daemon.shutdown();
                return None;
            }
        };
        Some(Self { daemon, events, live: HashMap::new() })
    }

    pub fn refresh(&mut self) {
        let _ = self.daemon.stop_browse(SERVICE);
        if let Ok(events) = self.daemon.browse(SERVICE) {
            self.events = events;
        }
    }

    pub fn poll(&mut self, cfg: &mut Settings) -> bool {
        let mut changed = false;
        while let Ok(event) = self.events.try_recv() {
            match event {
                ServiceEvent::ServiceResolved(info) => {
                    let txt = |key| info.get_property_val_str(key).unwrap_or_default();
                    let model = txt("model");
                    if !model.starts_with("AudioAccessory") && !model.starts_with("HomePod") {
                        continue;
                    }
                    let id = device_key(txt("deviceid"));
                    if id.len() != 12 || info.get_port() == 0 {
                        continue;
                    }
                    let Some(address) = info.get_addresses_v4().into_iter().filter(|ip| usable(*ip)).min_by_key(|ip| (ip.is_link_local(), *ip)) else { continue };
                    let full = info.get_fullname();
                    let raw = full.strip_suffix(SERVICE).unwrap_or(full).trim_end_matches('.');
                    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).take(64).collect::<String>();
                    let found = Speaker {
                        id: id.clone(),
                        address,
                        port: info.get_port(),
                        pair: clean(txt("tsid")).to_ascii_lowercase(),
                        room: clean(txt("gpn")),
                        mini: model.starts_with("AudioAccessory5") || model.contains("mini"),
                        name: clean(raw),
                        volume: 0.15_f32.min(cfg.cap),
                        delay_ms: 0,
                        channel: 0,
                    };
                    changed |= update(cfg, found);
                    self.live.insert(full.to_string(), id);
                }
                ServiceEvent::ServiceRemoved(_, full) => {
                    if let Some(id) = self.live.remove(&full) {
                        if !cfg.outputs().contains(&id) && !self.live.values().any(|v| v == &id) {
                            cfg.speakers.retain(|s| s.id != id);
                            changed = true;
                        }
                    }
                }
                _ => {}
            }
        }
        changed
    }
}

fn update(cfg: &mut Settings, mut speaker: Speaker) -> bool {
    if let Some(old) = cfg.speakers.iter_mut().find(|s| s.id == speaker.id) {
        speaker.volume = old.volume;
        speaker.delay_ms = old.delay_ms;
        speaker.channel = old.channel;
        if speaker.pair == old.pair && speaker.room.is_empty() {
            speaker.room.clone_from(&old.room);
        }
        if *old == speaker {
            return false;
        }
        *old = speaker;
    } else {
        if cfg.speakers.len() >= 64 {
            return false;
        }
        cfg.speakers.push(speaker);
    }
    true
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dhcp_updates_address_without_losing_room_volume() {
        let mut settings = super::super::model::tests::pair();
        let mut speaker = settings.speakers[0].clone();
        let v = speaker.volume;
        speaker.volume = 0.1;
        speaker.address = [192, 168, 1, 7].into();
        assert!(update(&mut settings, speaker.clone()));
        assert!(!update(&mut settings, speaker));
        assert_eq!(settings.speakers.len(), 2);
        assert_eq!(settings.speakers[0].volume, v);
    }
}
