//! 按设备标识保存方案，沿用发现服务更新的地址和声道。
use super::{Failure, Route, Scene, Settings};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    selected: Vec<String>,
    volumes: BTreeMap<String, f32>,
    apps: BTreeMap<String, Route>,
    local_default: bool,
    scene: Scene,
    night: bool,
    resume: bool,
}

pub(super) fn defaults() -> Vec<Profile> {
    [("办公", "cloudmusic.exe", Scene::Recommended, false), ("观影", "msedge.exe", Scene::Movie, false), ("夜听", "cloudmusic.exe", Scene::Recommended, true)]
        .into_iter()
        .map(|(name, exe, scene, night)| Profile {
            name: name.into(),
            selected: vec![],
            volumes: BTreeMap::new(),
            apps: BTreeMap::from([(exe.into(), Route::Selected)]),
            local_default: true,
            scene,
            night,
            resume: true,
        })
        .collect()
}

impl Profile {
    pub(super) fn capture(name: String, cfg: &Settings) -> Self {
        Self {
            name,
            selected: cfg.selected.clone(),
            volumes: cfg.outputs().into_iter().filter_map(|id| Some((id.clone(), cfg.speaker(&id)?.volume))).collect(),
            apps: cfg.apps.clone(),
            local_default: cfg.local_default,
            scene: cfg.scene,
            night: cfg.night,
            resume: cfg.resume,
        }
    }

    pub fn modified(&self, cfg: &Settings) -> bool {
        *self != Self::capture(self.name.clone(), cfg)
    }

    fn restore(&self, cfg: &mut Settings) {
        cfg.selected.clone_from(&self.selected);
        cfg.apps.clone_from(&self.apps);
        cfg.local_default = self.local_default;
        cfg.scene = self.scene;
        cfg.night = self.night;
        cfg.resume = self.resume;
        for speaker in &mut cfg.speakers {
            if let Some(volume) = self.volumes.get(&speaker.id) {
                speaker.volume = volume.clamp(0., cfg.cap);
            }
        }
    }
}

impl Settings {
    pub(super) fn bind_profiles(&mut self) {
        if self.selected.is_empty() {
            return;
        }
        for p in &mut self.profiles {
            if p.resume && p.selected.is_empty() {
                p.selected.clone_from(&self.selected);
                for s in &self.speakers {
                    if p.selected.contains(&s.id) {
                        p.volumes.insert(s.id.clone(), if p.night { s.volume * 0.5 } else { s.volume });
                    }
                }
            }
        }
    }

    pub fn valid_profile_name(&self, name: &str) -> bool {
        !name.is_empty() && name.chars().count() <= 24 && !name.chars().any(char::is_control) && !self.profiles.iter().any(|p| p.name == name)
    }

    pub(super) fn save_profile(&mut self, name: String) {
        let profile = Profile::capture(name.clone(), self);
        if let Some(old) = self.profiles.iter_mut().find(|p| p.name == name) {
            *old = profile;
        } else if self.valid_profile_name(&name) {
            self.profiles.push(profile);
        } else {
            return;
        }
        self.active_profile = Some(name);
        self.retry_profile = None;
    }

    pub(super) fn rename_profile(&mut self, old: &str, name: String) {
        if !self.valid_profile_name(&name) {
            return;
        }
        if let Some(p) = self.profiles.iter_mut().find(|p| p.name == old) {
            p.name.clone_from(&name);
            if self.active_profile.as_deref() == Some(old) {
                self.active_profile = Some(name.clone());
            }
            if let Some((retry, _)) = self.retry_profile.as_mut().filter(|(n, _)| n == old) {
                *retry = name;
            }
        }
    }

    pub(super) fn delete_profile(&mut self, name: &str) {
        self.profiles.retain(|p| p.name != name);
        if self.active_profile.as_deref() == Some(name) {
            self.active_profile = None;
        }
        if self.retry_profile.as_ref().is_some_and(|(n, _)| n == name) {
            self.retry_profile = None;
        }
    }

    pub(super) fn apply_profile(&mut self, name: &str) -> Result<(), Failure> {
        if self.profiles.iter().any(|p| p.name == name && p.resume && p.selected.is_empty()) {
            let rooms = self.rooms();
            if let [room] = rooms.as_slice() {
                self.selected.clone_from(&room.members);
                self.selected.sort();
                self.bind_profiles();
            }
        }
        let profile = self.profiles.iter().find(|p| p.name == name).ok_or(Failure::Changed)?.clone();
        if profile.resume && profile.selected.is_empty() {
            return Err(Failure::Offline);
        }
        if profile.volumes.keys().chain(&profile.selected).any(|id| self.speaker(id).is_none()) {
            return Err(Failure::Offline);
        }
        profile.restore(self);
        self.active_profile = Some(name.into());
        self.retry_profile = None;
        Ok(())
    }

    pub(super) fn rollback(&mut self, previous: &Settings, failure: Failure) {
        self.retry_profile = self.active_profile.take().map(|name| (name, failure));
        self.active_profile.clone_from(&previous.active_profile);
        Profile::capture(String::new(), previous).restore(self);
        for s in &mut self.speakers {
            if let Some(old) = previous.speaker(&s.id) {
                s.volume = old.volume;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::homepod::{model::tests::pair, Cmd};

    #[test]
    fn presets_keep_existing_routes_until_selected_and_lower_each_night_volume() {
        let mut cfg = pair();
        cfg.change(Cmd::Route("player".into(), Route::Both));
        let mut old = serde_json::to_value(&cfg).unwrap();
        old.as_object_mut().unwrap().remove("profiles");
        let mut loaded: Settings = serde_json::from_value(old).unwrap();
        assert_eq!(loaded, cfg);
        loaded.bind_profiles();
        assert_eq!(loaded.apps, cfg.apps);
        assert_eq!(loaded.selected, cfg.selected);
        assert_eq!(loaded.active_profile, None);
        for (name, app, scene) in [("办公", "cloudmusic", Scene::Recommended), ("观影", "msedge", Scene::Movie), ("夜听", "cloudmusic", Scene::Recommended)] {
            loaded.apply_profile(name).unwrap();
            assert_eq!(loaded.route(&format!(r"C:\Apps\{app}.EXE")), Route::Selected);
            assert!(loaded.destinations(&loaded.route("other.exe")).is_empty());
            assert_eq!(loaded.scene, scene);
            assert_eq!(loaded.night, name == "夜听");
            for s in &loaded.speakers {
                assert_eq!(s.volume, cfg.speaker(&s.id).unwrap().volume * if loaded.night { 0.5 } else { 1. });
            }
        }
    }

    #[test]
    fn profiles_round_trip_independent_outputs_routes_and_last_choice() {
        let mut cfg = pair();
        cfg.bind_profiles();
        let ids = cfg.selected.clone();
        cfg.change(Cmd::Select(vec![ids[0].clone()]));
        cfg.change(Cmd::Route("music.exe".into(), Route::Speakers(vec![ids[1].clone()])));
        cfg.change(Cmd::Scene(Scene::Game));
        cfg.change(Cmd::SaveProfile("游戏".into()));
        cfg.change(Cmd::Speaker(ids[1].clone(), 0.07));
        assert!(cfg.profiles.last().unwrap().modified(&cfg));
        cfg.change(Cmd::SaveProfile("游戏".into()));
        cfg.change(Cmd::RenameProfile("游戏".into(), "双路".into()));
        assert_eq!(cfg.profiles.len(), 4);
        let mut cfg: Settings = serde_json::from_slice(&serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert_eq!(cfg.active_profile.as_deref(), Some("双路"));
        cfg.apply_profile("夜听").unwrap();
        cfg.music_offset_ms = 60;
        cfg.apply_profile("双路").unwrap();
        assert_eq!(cfg.outputs(), ids);
        assert_eq!(cfg.selected, ids[..1]);
        assert_eq!(cfg.speaker(&ids[1]).unwrap().volume, 0.07);
        assert_eq!(cfg.scene, Scene::Game);
        assert_eq!(cfg.music_offset_ms, 60);
        assert!(!cfg.profiles.last().unwrap().modified(&cfg));
        cfg.change(Cmd::DeleteProfile("双路".into()));
        assert_eq!(cfg.active_profile, None);
        assert_eq!(cfg.outputs(), ids);
    }

    #[test]
    fn failed_switch_restores_previous_profile_and_retries_requested_target() {
        let mut cfg = pair();
        cfg.bind_profiles();
        cfg.apply_profile("办公").unwrap();
        let before = cfg.clone();
        cfg.apply_profile("夜听").unwrap();
        cfg.rollback(&before, Failure::Network);
        assert_eq!(cfg.retry_profile.take(), Some(("夜听".into(), Failure::Network)));
        assert_eq!(cfg, before);
        cfg.speakers.pop();
        let old = cfg.clone();
        assert_eq!(cfg.apply_profile("观影"), Err(Failure::Offline));
        assert_eq!(cfg, old);
    }
}
