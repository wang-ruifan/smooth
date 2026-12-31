//! 管理房间、应用去向和独立的投放偏好。
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum Scene {
    #[default]
    Recommended,
    Game,
    Movie,
    Music,
}

impl Scene {
    pub const ALL: [Self; 4] = [Self::Recommended, Self::Game, Self::Movie, Self::Music];

    pub fn latency(self) -> u32 {
        match self {
            Self::Recommended => 120,
            Self::Game => 105,
            Self::Movie => 200,
            Self::Music => 500,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Route {
    #[default]
    Follow,
    Selected,
    Computer,
    Both,
    Speakers(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Speaker {
    pub id: String,
    pub name: String,
    pub address: Ipv4Addr,
    pub port: u16,
    pub pair: String,
    pub room: String,
    pub mini: bool,
    pub volume: f32,
    pub delay_ms: i32,
    pub channel: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Room {
    pub members: Vec<String>,
    pub name: String,
    pub mini: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub profiles: Vec<super::Profile>,
    pub active_profile: Option<String>,
    #[serde(skip)]
    pub retry_profile: Option<(String, super::Failure)>,
    pub speakers: Vec<Speaker>,
    pub selected: Vec<String>,
    pub resume: bool,
    pub scene: Scene,
    pub night: bool,
    pub muted: bool,
    pub cap: f32,
    pub mute_computer: bool,
    pub volume_keys: bool,
    pub local_default: bool,
    pub apps: BTreeMap<String, Route>,
    pub api_port: u16,
    pub video_extra_ms: i32,
    pub buffer_ms: u32,
    pub music_offset_ms: i32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            profiles: super::profiles::defaults(),
            active_profile: None,
            retry_profile: None,
            speakers: vec![],
            selected: vec![],
            resume: false,
            scene: Scene::Recommended,
            night: false,
            muted: false,
            cap: 1.,
            mute_computer: true,
            volume_keys: true,
            local_default: false,
            apps: BTreeMap::new(),
            api_port: 0,
            video_extra_ms: 36,
            buffer_ms: 16,
            music_offset_ms: 0,
        }
    }
}

pub fn app_key(exe: &str) -> String {
    exe.replace('/', "\\").to_lowercase()
}

pub(super) fn device_key(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_hexdigit()).map(|c| c.to_ascii_uppercase()).collect()
}

pub(super) fn usable(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local()
}

fn path() -> PathBuf {
    crate::util::data_dir().join("homepod.json")
}

impl Settings {
    pub const MAX_MUSIC_OFFSET: i32 = 1000;

    pub(super) fn load() -> std::io::Result<Self> {
        let mut cfg = match std::fs::read(path()) {
            Ok(bytes) => serde_json::from_slice::<Self>(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let legacy =
                    std::env::var_os("APPDATA").map(PathBuf::from).and_then(|dir| std::fs::read(dir.join("HomePodCast/config.json")).ok()).and_then(|b| serde_json::from_slice::<Value>(&b).ok());
                legacy.as_ref().map(Self::import).unwrap_or_default()
            }
            Err(e) => return Err(e),
        };
        cfg.cap = cfg.cap.clamp(0., 1.);
        cfg.buffer_ms = cfg.buffer_ms.clamp(10, 200);
        cfg.video_extra_ms = cfg.video_extra_ms.clamp(-5000, 5000);
        cfg.music_offset_ms = cfg.music_offset_ms.clamp(-Self::MAX_MUSIC_OFFSET, Self::MAX_MUSIC_OFFSET);
        let mut found = std::collections::BTreeSet::new();
        cfg.speakers.retain(|s| usable(s.address) && s.port != 0 && s.id.len() == 12 && s.id == device_key(&s.id) && found.insert(s.id.clone()));
        for s in &mut cfg.speakers {
            s.volume = s.volume.clamp(0., cfg.cap);
            s.delay_ms = s.delay_ms.clamp(-500, 500);
        }
        cfg.selected.retain(|id| found.contains(id));
        cfg.selected.sort();
        cfg.selected.dedup();
        for route in cfg.apps.values_mut() {
            if let Route::Speakers(ids) = route {
                ids.retain(|id| found.contains(id));
                ids.sort();
                ids.dedup();
                if ids.is_empty() {
                    *route = Route::Computer;
                }
            }
        }
        cfg.resume &= !cfg.selected.is_empty();
        cfg.bind_profiles();
        Ok(cfg)
    }

    pub(super) fn save(&self) -> std::io::Result<()> {
        smooth_core::store::save(&path(), self)
    }

    /// 只读取投放设置，保留原程序的配置和配对记录。
    fn import(old: &Value) -> Self {
        let mut cfg = Self {
            scene: serde_json::from_value(old["Scene"].clone()).unwrap_or_default(),
            cap: (old["VolumeCapPercent"].as_f64().unwrap_or(100.) / 100.).clamp(0., 1.) as f32,
            night: old["NightMode"].as_bool().unwrap_or(false),
            mute_computer: old["MutePcWhileStreaming"].as_bool().unwrap_or(true),
            volume_keys: !matches!(old["VolumeKeys"].as_str(), Some("Off" | "Never")),
            api_port: old["LocalApiPort"].as_u64().and_then(|n| n.try_into().ok()).unwrap_or(0),
            video_extra_ms: old["VideoDelayExtraMs"].as_i64().unwrap_or(36).clamp(-5000, 5000) as i32,
            buffer_ms: old["FifoTargetMs"].as_u64().unwrap_or(16).clamp(10, 200) as u32,
            ..Self::default()
        };
        let selected = old["DeviceId"].as_str().unwrap_or_default();
        let pair = selected.strip_prefix("pair:").unwrap_or_default().to_ascii_lowercase();
        let room = old["DeviceName"].as_str().unwrap_or("HomePod");
        let volume = old["Volume"].as_f64().unwrap_or(15.);
        let mut rows: Vec<_> = old["GroupSpeakers"].as_array().into_iter().flatten().collect();
        let has_pair = !pair.is_empty() && rows.len() == 2 && rows.iter().any(|r| r["Host"] == old["Host"]);
        if pair.is_empty() {
            rows.push(old);
        }
        for (i, row) in rows.into_iter().enumerate() {
            let Some(address) = row["Host"].as_str().and_then(|s| s.parse().ok()).filter(|ip| usable(*ip)) else { continue };
            let original = row["DeviceId"].as_str().unwrap_or_default();
            let id = device_key(original);
            if id.len() != 12 || cfg.speaker(&id).is_some() {
                continue;
            }
            let offset = old["GroupVolumeOffsets"][original].as_f64().or_else(|| old["GroupVolumeOffsets"][&id].as_f64()).or_else(|| row["VolumeOffset"].as_f64()).unwrap_or_default();
            let channel = if has_pair && old["GroupSplitChannels"] == true {
                if (i == 0) ^ (old["GroupSwapChannels"] == true) {
                    1
                } else {
                    2
                }
            } else {
                match old["GroupCapturePositions"][original].as_str().or_else(|| old["GroupCapturePositions"][&id].as_str()).or_else(|| row["Position"].as_str()) {
                    Some("Left") => 1,
                    Some("Right") => 2,
                    _ => 0,
                }
            };
            if has_pair || id == device_key(selected) || id == device_key(old["MultiRoomDeviceId"].as_str().unwrap_or("")) {
                cfg.selected.push(id.clone());
            }
            cfg.speakers.push(Speaker {
                id,
                address,
                name: row["Name"].as_str().unwrap_or(room).to_owned(),
                port: row["Port"].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|p| *p != 0).unwrap_or(7000),
                pair: if has_pair { pair.clone() } else { String::new() },
                room: if has_pair { room.to_owned() } else { String::new() },
                mini: false,
                volume: ((volume + offset) as f32 / 100.).clamp(0., cfg.cap),
                delay_ms: row["DelayMs"].as_i64().unwrap_or(0).clamp(-500, 500) as i32,
                channel,
            });
        }
        if let Some(ids) = old["GroupCaptureDeviceIds"].as_array().filter(|v| !v.is_empty()) {
            cfg.selected = ids.iter().filter_map(Value::as_str).map(device_key).filter(|id| cfg.speaker(id).is_some()).collect();
        }
        if has_pair && cfg.selected.len() < 2 {
            cfg.selected.clear()
        }
        cfg.resume = old["AutoConnect"] == true && !cfg.selected.is_empty();
        let routes = &old["MixerRouting"];
        cfg.local_default = routes["Default"]["Output"]["Kind"] == "Local" || old["RouteDefault"] == "Local";
        if let Some(apps) = routes["Apps"].as_object().or_else(|| old["AppRoutes"].as_object()) {
            for (exe, rule) in apps {
                let route = match rule["Output"]["Kind"].as_str().or_else(|| rule.as_str()) {
                    Some("Local") => Route::Computer,
                    Some("Speaker") => {
                        let id = device_key(rule["Output"]["Id"].as_str().unwrap_or(""));
                        if cfg.speaker(&id).is_some() {
                            Route::Speakers(vec![id])
                        } else {
                            Route::Computer
                        }
                    }
                    Some("Both") => Route::Both,
                    _ if rule["AlsoLocal"] == true => Route::Both,
                    Some("Current" | "Remote" | "HomePod") => Route::Selected,
                    _ => Route::Computer,
                };
                cfg.apps.insert(app_key(exe), route);
            }
        }
        cfg
    }

    pub fn speaker(&self, id: &str) -> Option<&Speaker> {
        self.speakers.iter().find(|s| s.id == id)
    }

    pub fn rooms(&self) -> Vec<Room> {
        let mut rooms: Vec<Room> = vec![];
        for s in &self.speakers {
            if rooms.iter().any(|r| r.members.contains(&s.id)) {
                continue;
            }
            let mut members = vec![s.id.clone()];
            if !s.pair.is_empty() {
                members.extend(self.speakers.iter().filter(|o| o.id != s.id && o.pair == s.pair).map(|o| o.id.clone()));
            }
            let name = if members.len() > 1 && !s.room.is_empty() { &s.room } else { &s.name };
            rooms.push(Room { members, name: name.clone(), mini: s.mini });
        }
        rooms
    }

    pub fn label(&self, ids: &[String]) -> String {
        if let Some(room) = self.rooms().into_iter().find(|r| r.members.len() == ids.len() && ids.iter().all(|id| r.members.contains(id))) {
            return room.name;
        }
        let mut names = ids.iter().filter_map(|id| self.speaker(id).map(|s| s.name.clone()));
        let label = names.next().unwrap_or_default();
        match names.count() {
            0 => label,
            n => format!("{label} +{n}"),
        }
    }

    pub fn route(&self, app: &str) -> Route {
        let key = app_key(app);
        let name = key.rsplit('\\').next().unwrap_or(&key).trim_end_matches(".exe");
        self.apps.get(&key).or_else(|| self.apps.get(name)).or_else(|| self.apps.get(&format!("{name}.exe"))).cloned().unwrap_or(Route::Follow)
    }

    pub fn routed(&self) -> bool {
        self.local_default || !self.apps.is_empty()
    }

    pub(super) fn speaker_delay(&self, id: &str) -> i32 {
        let min = self.speakers.iter().filter(|s| self.selected.contains(&s.id)).map(|s| s.delay_ms).min().unwrap_or(0).min(0);
        (self.speaker(id).map_or(0, |s| s.delay_ms) - min).clamp(0, 1000)
    }

    pub fn destinations<'a>(&'a self, route: &'a Route) -> &'a [String] {
        match route {
            Route::Speakers(ids) => ids,
            Route::Computer => &[],
            Route::Follow if self.local_default => &[],
            _ => &self.selected,
        }
    }

    pub fn outputs(&self) -> Vec<String> {
        let mut ids = self.selected.clone();
        for route in self.apps.values() {
            if let Route::Speakers(extras) = route {
                for id in extras {
                    if !ids.contains(id) && self.speaker(id).is_some() {
                        ids.push(id.clone())
                    }
                }
            }
        }
        ids.sort();
        ids.dedup();
        ids
    }

    pub fn volume(&self) -> f32 {
        self.outputs().iter().filter_map(|id| self.speaker(id)).map(|s| s.volume).fold(0., f32::max)
    }

    pub(super) fn set_volume(&mut self, value: f32) {
        let value = value.clamp(0., self.cap);
        let before = self.volume();
        let outputs = self.outputs();
        for s in &mut self.speakers {
            if outputs.contains(&s.id) {
                s.volume = if before > 0. { (s.volume * value / before).min(self.cap) } else { value };
            }
        }
        self.muted = false;
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn pair() -> Settings {
        Settings::import(&json!({
            "DeviceId":"pair:test", "DeviceName":"客厅", "AutoConnect":true,
            "Host":"192.168.1.2", "Volume":16.4, "VolumeCapPercent":40,
            "Scene":"Music", "GroupSpeakers":[
                {"DeviceId":"02:00:00:00:00:01","Name":"左","Host":"192.168.1.2"},
                {"DeviceId":"02:00:00:00:00:02","Name":"右","Host":"192.168.1.3","VolumeOffset":-2}
            ], "Secret":"never copy"
        }))
    }

    #[test]
    fn import_pair_as_one_room_with_two_independent_speakers() {
        let mut cfg = pair();
        assert!(cfg.resume);
        assert_eq!(cfg.selected.len(), 2);
        assert_eq!(cfg.rooms().len(), 1);
        assert_eq!(cfg.label(&cfg.selected), "客厅");
        assert_eq!(cfg.scene.latency(), 500);
        assert!((cfg.volume() - 0.164).abs() < 0.0001);
        cfg.set_volume(0.9);
        assert_eq!(cfg.volume(), 0.4);
        assert!(cfg.speakers[1].volume < 0.4);
        assert!(!serde_json::to_string(&cfg).unwrap().contains("Secret"));
    }

    #[test]
    fn import_preserves_channel_delay_trim_and_program_names() {
        let cfg = Settings::import(&json!({
          "DeviceId":"02:00:00:00:00:01", "Host":"192.168.1.2", "Volume":30.,
          "GroupVolumeOffsets":{"02:00:00:00:00:01":-4},
          "GroupSpeakers":[{"DeviceId":"02:00:00:00:00:01","Host":"192.168.1.2","DelayMs":-10,"Position":"Left"}],
          "GroupCaptureDeviceIds":[], "MixerRouting":{"Default":{"Output":{"Kind":"Local"}},
          "Apps":{"Music.exe":{"Output":{"Kind":"Current"}},"browser":{"Output":{"Kind":"Local"}}}}
        }));
        assert_eq!(cfg.selected.len(), 1);
        assert!((cfg.volume() - 0.26).abs() < 1e-6);
        assert_eq!(cfg.speakers[0].delay_ms, -10);
        assert_eq!(cfg.speakers[0].channel, 1);
        assert_eq!(cfg.route(r"C:\Apps\MUSIC.EXE"), Route::Selected);
        assert_eq!(cfg.route("Browser.exe"), Route::Computer);
        assert!(cfg.local_default);
    }

    #[test]
    fn skip_non_local_or_unidentified_targets() {
        let cfg = Settings::import(&json!({"DeviceId":"00:00:00:00:00:01","Host":"198.51.100.10","AutoConnect":true}));
        assert!(cfg.outputs().is_empty());
        assert!(!cfg.resume);
    }
}
