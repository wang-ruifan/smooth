//! 合并 Windows 播放器和网易云，保留手动选择的来源。
use super::{netease, windows_media, Cmd, Player, Track, QUIET};
use crate::Post;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Sources {
    system: Option<Track>,
    players: Vec<Player>,
    cloud: Option<(Player, Track)>,
    picked: Option<u64>,
}

impl Sources {
    fn extra(&self) -> Option<&(Player, Track)> {
        self.cloud.as_ref().filter(|_| !self.players.iter().any(|p| netease::matches(&p.app)) && !self.system.as_ref().is_some_and(|t| netease::matches(&t.app)))
    }

    fn list(&self) -> Vec<Player> {
        let mut list = self.players.clone();
        if let Some((p, _)) = self.extra() {
            list.push(p.clone());
        }
        list
    }

    fn current(&self, quiet: &[String]) -> (Option<Track>, bool) {
        let Some((p, cloud)) = self.extra() else {
            let mut track = self.system.clone();
            if let (Some(t), Some((_, local))) = (&mut track, &self.cloud) {
                if netease::matches(&t.app) && t.title == local.title && t.artist == local.artist {
                    t.netease.clone_from(&local.netease);
                    if t.cover.is_none() {
                        t.cover.clone_from(&local.cover);
                    }
                    if t.duration <= 0.0 {
                        (t.duration, t.position, t.at) = (local.duration, local.position, local.at);
                    }
                }
            }
            return (track, false);
        };
        let choose = self.system.as_ref().is_none_or(|t| match self.picked {
            Some(id) => id == p.key,
            None => !quiet.contains(&p.app) && (quiet.contains(&t.app) || cloud.playing && !t.playing),
        });
        if choose {
            let mut t = cloud.clone();
            t.source = Some(self.players.len());
            t.sources = self.players.len() + 1;
            (Some(t), true)
        } else {
            let mut t = self.system.clone();
            if let Some(t) = &mut t {
                t.sources += 1;
            }
            (t, false)
        }
    }
}

pub fn start(post: Post<Option<Track>>, post_players: Post<Vec<Player>>) -> Sender<Cmd> {
    let inputs = Arc::new(Mutex::new(Sources::default()));
    let (tx, rx) = channel();
    macro_rules! report {
        ($field:ident) => {{
            let (inputs, tx) = (inputs.clone(), tx.clone());
            Arc::new(move |v| {
                inputs.lock().unwrap().$field = v;
                let _ = tx.send(Cmd::Changed);
            })
        }};
    }
    let system = windows_media(report!(system), report!(players));
    let cloud = netease::start(report!(cloud));
    crate::util::thread("media sources", move || {
        let (mut last, mut players, mut local) = (None, Vec::<Player>::new(), false);
        while let Ok(cmd) = rx.recv() {
            let mut s = inputs.lock().unwrap();
            let list = s.list();
            let key = s.extra().map(|(p, _)| p.key);
            if !list.iter().any(|p| Some(p.key) == s.picked) {
                s.picked = None;
            }
            match cmd {
                Cmd::Changed => {}
                Cmd::Source(i) => {
                    if let Some(p) = players.get(i).filter(|p| list.get(i).is_some_and(|v| v.key == p.key)) {
                        s.picked = Some(p.key);
                        if key != s.picked {
                            let _ = system.send(cmd);
                        }
                    }
                }
                Cmd::Preview(k, _) if key == Some(k) => { let _ = cloud.send(cmd); }
                Cmd::Toggle | Cmd::Next | Cmd::Prev | Cmd::Seek(_) if local => {
                    if key.is_some() {
                        let _ = cloud.send(cmd);
                    }
                }
                _ => { let _ = system.send(cmd); }
            }
            let (track, selected) = s.current(&QUIET.lock().unwrap());
            drop(s);
            local = selected;
            if players != list {
                players = list;
                post_players(players.clone());
            }
            if track != last {
                last = track.clone();
                post(track);
            }
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn sample(key: u64, app: &str, playing: bool) -> (Player, Track) {
        let player = Player { key, app: app.into(), playing, can_play_pause: true, can_next: true, can_prev: true };
        let track = Track {
            app: app.into(), title: "A".into(), artist: "B".into(), netease: None, cover: None,
            playing, position: 10.0, duration: 120.0, at: Instant::now(),
            can_next: true, can_prev: true, can_seek: true, source: Some(0), sources: 1,
        };
        (player, track)
    }

    #[test]
    fn netease_respects_playing_selected_and_excluded_sources() {
        let (player, track) = sample(1, "browser", false);
        let mut s = Sources { system: Some(track), players: vec![player], cloud: Some(sample(2, "cloudmusic.exe", true)), picked: None };
        let (t, local) = s.current(&[]);
        let t = t.unwrap();
        assert!(local);
        assert_eq!((t.source, t.sources, s.list().len()), (Some(1), 2, 2));
        assert!(!s.current(&["cloudmusic.exe".into()]).1);
        s.picked = Some(1);
        assert!(!s.current(&[]).1);
        s.picked = None;
        s.system.as_mut().unwrap().playing = true;
        assert!(!s.current(&[]).1);
        assert!(s.current(&["browser".into()]).1);
        s.picked = Some(2);
        assert!(s.current(&[]).1);
        s.cloud = None;
        assert_eq!(s.current(&[]).0.unwrap().sources, 1);
    }

    #[test]
    fn native_cloudmusic_is_listed_only_once() {
        let (p, mut track) = sample(3, r"C:\Music\CloudMusic.exe", true);
        track.duration = 0.0;
        let s = Sources { system: Some(track), players: vec![p], cloud: Some(sample(4, "cloudmusic.exe", true)), picked: None };
        assert_eq!(s.list().len(), 1);
        let (t, local) = s.current(&[]);
        assert!(!local);
        assert_eq!(t.unwrap().duration, 120.0);
        assert!(!netease::matches("othercloudmusic.exe"));
    }
}
