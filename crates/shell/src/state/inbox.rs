//! 合并 Windows 通知、应用消息和本地保留的未处理记录。
use super::State;
use smooth_core::store::{KeptNote, NoteHistory};
use smooth_platform::{dingtalk, notify::Note};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug)]
pub enum LocalNote {
    /// 保留已从系统消失的消息原编号。
    Saved(u32),
    /// 恢复已失去原窗口或图标的应用消息。
    Archived,
    Balloon,
    DingTalk(dingtalk::Popup),
}

impl State {
    /// 识别已失去原点击入口的钉钉通知。
    pub fn dingtalk_history(&self, n: &Note) -> bool {
        matches!(self.local_notes.get(&n.id), Some(LocalNote::Saved(_) | LocalNote::Archived)) && (n.aumid.eq_ignore_ascii_case(dingtalk::AUMID) || self.app(&n.aumid).is_some_and(dingtalk::launcher))
    }

    pub(crate) fn windows_id(&self, id: u32) -> Option<u32> {
        match self.local_notes.get(&id) {
            None => Some(id),
            Some(LocalNote::Saved(original)) => Some(*original),
            _ => None,
        }
    }

    fn kept_notes(&self) -> Vec<KeptNote> {
        self.notes
            .iter()
            .map(|n| KeptNote { windows: self.windows_id(n.id), at: n.at, aumid: n.aumid.clone(), app: n.app.clone(), source: n.source.clone(), title: n.title.clone(), body: n.body.clone() })
            .collect()
    }

    pub fn note_history(&self) -> NoteHistory {
        let notes = if self.cfg.home.notifications { self.kept_notes() } else { self.history.notes.clone() };
        NoteHistory { notes, dismissed: self.history.dismissed.clone() }
    }

    pub fn load_history(&mut self, history: NoteHistory) {
        self.history = history;
        if self.cfg.home.notifications {
            self.resume_history();
        }
    }

    /// 暂停收录时保留旧记录，继续让系统通知显示横幅。
    pub fn pause_history(&mut self) {
        self.history.notes = self.kept_notes();
        self.drop_local_notes();
    }

    fn drop_local_notes(&mut self) {
        self.toast.take_if(|t| self.local_notes.contains_key(&t.note.id));
        self.notes.retain(|n| !self.local_notes.contains_key(&n.id));
        self.local_notes.clear();
    }

    /// 分配临时编号，等 Windows 确认原通知仍有效再恢复按钮。
    pub fn resume_history(&mut self) -> bool {
        self.drop_local_notes();
        let mut live = std::mem::take(&mut self.notes);
        let used = live.iter().map(|n| n.id).collect();
        for n in std::mem::take(&mut self.history.notes) {
            let id = self.local_id(&used);
            self.local_notes.insert(id, n.windows.map_or(LocalNote::Archived, LocalNote::Saved));
            self.notes.push(Note {
                id,
                at: n.at,
                aumid: n.aumid,
                app: n.app,
                source: n.source,
                title: n.title,
                body: n.body,
                face: None,
                tray: None,
                click: None,
                controls: Default::default(),
                asks: false,
            });
        }
        if !live.is_empty() {
            let changed = self.merge_notes(&mut live, &mut Vec::new());
            self.notes = live;
            return changed;
        }
        false
    }

    fn same_delivery(&self, app: &Note, system: &Note) -> bool {
        self.same_message(app, system) && (self.sender(app) == self.sender(system) || !app.app.is_empty() && app.app == system.app)
    }

    fn local_id(&mut self, used: &HashSet<u32>) -> u32 {
        loop {
            let id = self.next_local_note;
            self.next_local_note = id.checked_sub(1).filter(|i| *i != 0).unwrap_or(u32::MAX);
            if !used.contains(&id) && !self.local_notes.contains_key(&id) {
                return id;
            }
        }
    }

    /// 合并 Windows 和托盘先后报告的同一条消息。
    pub fn remember(&mut self, mut n: Note, origin: LocalNote) -> Option<Note> {
        if n.title.trim().is_empty() && n.body.trim().is_empty() {
            return None;
        }
        if let Some(i) = self.notes.iter().position(|w| !self.local_notes.contains_key(&w.id) && w.tray.is_none() && self.same_delivery(&n, w)) {
            let w = &mut self.notes[i];
            if n.tray.is_some() {
                w.tray = n.tray;
                if let Some(t) = self.toast.as_mut().filter(|t| t.note.id == w.id) {
                    t.note.tray = w.tray.clone();
                }
            }
            return None;
        }
        n.id = self.local_id(&self.notes.iter().map(|w| w.id).collect());
        self.local_notes.insert(n.id, origin);
        self.notes.insert(0, n.clone());
        Some(n)
    }

    /// 保留未处理的消息，让失效的系统按钮随原通知一起过期。
    pub fn merge_notes(&mut self, live: &mut Vec<Note>, fresh: &mut Vec<u32>) -> bool {
        let mut changed = false;
        // 仅在首次读取时核对，后续快照会省略本次运行中已清除的通知。
        if std::mem::take(&mut self.first_note_scan) {
            self.history.dismissed.retain(|(id, at, app)| live.iter().any(|n| n.id == *id && n.at == *at && n.aumid == *app));
        }
        if !self.history.dismissed.is_empty() {
            live.retain(|n| !self.history.dismissed.contains(&(n.id, n.at, n.aumid.clone())));
        }
        let by_id: HashMap<_, _> = live.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
        let ids: HashSet<_> = by_id.keys().copied().collect();
        fresh.retain(|id| ids.contains(id));
        let mut paired: HashSet<_> = self
            .notes
            .iter()
            .filter_map(|old| {
                let id = self.windows_id(old.id)?;
                let n = &live[*by_id.get(&id)?];
                (n.aumid == old.aumid && n.at == old.at).then_some(id)
            })
            .collect();
        let mut saved = Vec::new();
        for i in 0..self.notes.len() {
            let mut old = self.notes[i].clone();
            let origin = self.local_notes.get(&old.id).copied();
            match origin {
                None | Some(LocalNote::Saved(_)) => {
                    let id = if let Some(LocalNote::Saved(id)) = origin { id } else { old.id };
                    if let Some(n) = by_id.get(&id).map(|&i| &mut live[i]).filter(|n| n.aumid == old.aumid && n.at == old.at) {
                        if n.title == old.title && n.body == old.body {
                            n.tray = old.tray;
                        }
                        self.local_notes.remove(&old.id);
                        continue;
                    }
                    if origin.is_none() {
                        if !self.cfg.home.notifications {
                            continue;
                        }
                        old.controls = Default::default();
                        old.asks = false;
                        self.local_notes.insert(old.id, LocalNote::Saved(id));
                    }
                }
                Some(LocalNote::Archived | LocalNote::Balloon | LocalNote::DingTalk(_)) => {
                    if let Some(n) = live.iter_mut().find(|n| (matches!(origin, Some(LocalNote::Archived)) || fresh.contains(&n.id)) && !paired.contains(&n.id) && self.same_delivery(&old, n)) {
                        changed |= self.bind_message(&old, n);
                        n.tray = old.tray.take();
                        paired.insert(n.id);
                        self.local_notes.remove(&old.id);
                        if let Some(t) = self.toast.as_mut().filter(|t| t.note.same_notification(&old)) {
                            t.note = n.clone();
                        }
                        continue;
                    }
                }
            }
            if ids.contains(&old.id) {
                let Some(source) = self.local_notes.remove(&old.id) else { continue };
                old.id = self.local_id(&ids);
                self.local_notes.insert(old.id, source);
            }
            saved.push(old);
        }
        fresh.retain(|id| !paired.contains(id));
        live.extend(saved);
        live.sort_by_key(|n| std::cmp::Reverse(n.at));
        changed
    }

    /// 找到点击送达前已从 Windows 消失的那条消息。
    pub fn saved_copy(&self, n: &Note) -> Option<u32> {
        self.notes.iter().find_map(|old| {
            let LocalNote::Saved(id) = self.local_notes.get(&old.id)? else { return None };
            (*id == n.id && old.at == n.at && old.aumid == n.aumid && old.click == n.click && old.title == n.title && old.body == n.body).then_some(old.id)
        })
    }

    /// 移除列表项，仅对仍在系统里的通知返回真。
    pub fn forget_note(&mut self, id: u32) -> bool {
        if let Some(original) = self.windows_id(id) {
            if let Some(n) = self.notes.iter().find(|n| n.id == id) {
                self.history.dismissed.insert((original, n.at, n.aumid.clone()));
                self.history.notes.retain(|old| old.windows != Some(original) || old.at != n.at || old.aumid != n.aumid);
            }
        }
        let windows = self.local_notes.remove(&id).is_none() && self.notes.iter().any(|n| n.id == id);
        self.notes.retain(|n| n.id != id);
        windows
    }

    pub fn clear_notes(&mut self) {
        for n in &self.notes {
            if let Some(id) = self.windows_id(n.id) {
                self.history.dismissed.insert((id, n.at, n.aumid.clone()));
            }
        }
        self.notes.clear();
        self.local_notes.clear();
        self.history.notes.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smooth_platform::util::SystemLook;

    fn state() -> State {
        State::new(Default::default(), SystemLook { dark: true, transparency: true, animations: true, h24: true, language: "zh-cn", accent: None })
    }

    fn note(id: u32, at: i64, body: &str) -> Note {
        Note {
            id,
            app: "聊天".into(),
            aumid: "chat".into(),
            title: "工作群".into(),
            body: body.into(),
            at,
            face: None,
            click: None,
            source: None,
            tray: None,
            controls: Default::default(),
            asks: false,
        }
    }

    fn refresh(st: &mut State, mut live: Vec<Note>) -> Vec<u32> {
        let mut fresh = live.iter().map(|n| n.id).collect();
        st.merge_notes(&mut live, &mut fresh);
        st.notes = live;
        fresh
    }

    fn restart(st: &State) -> State {
        let mut next = state();
        let data = serde_json::to_vec(&st.note_history()).unwrap();
        next.load_history(serde_json::from_slice(&data).unwrap());
        next
    }

    #[test]
    fn dingtalk_history_opens_main_only_after_the_original_is_gone() {
        let mut st = state();
        let ding = Note { app: "钉钉".into(), aumid: dingtalk::AUMID.into(), click: Some(smooth_core::toast::Click::Native), ..note(7, 1, "旧消息") };
        let other = Note { app: "钉钉".into(), ..note(8, 2, "同名应用") };
        refresh(&mut st, vec![ding.clone(), other.clone()]);
        assert!(!st.dingtalk_history(&ding));
        refresh(&mut st, vec![]);
        assert!(st.dingtalk_history(&ding));
        assert!(!st.dingtalk_history(&other));

        let mut st = restart(&st);
        let saved = st.notes.iter().find(|n| n.at == ding.at).unwrap();
        assert!(st.dingtalk_history(saved));
        refresh(&mut st, vec![ding.clone()]);
        assert!(!st.dingtalk_history(&ding));
        refresh(&mut st, vec![]);
        assert!(st.dingtalk_history(&ding));
        assert!(!st.forget_note(ding.id));
        let mut st = restart(&st);
        refresh(&mut st, vec![ding, other.clone()]);
        assert_eq!(st.notes, [other]);
    }

    #[test]
    fn restored_dingtalk_popup_uses_main_even_without_a_launcher() {
        let mut st = state();
        let chat = Note { app: "钉钉".into(), aumid: dingtalk::AUMID.into(), ..note(0, 1, "群聊消息") };
        st.remember(chat, LocalNote::Archived).unwrap();
        let mut st = restart(&st);
        assert!(st.apps.is_empty());
        assert!(st.dingtalk_history(&st.notes[0]));
        assert!(!st.forget_note(st.notes[0].id));
        assert!(restart(&st).notes.is_empty());
    }

    #[test]
    fn encrypted_history_restores_only_unhandled_messages_without_replaying_banners() {
        use smooth_core::{store, toast::Click};
        use smooth_platform::vault;
        let mut st = state();
        let native = Note { click: Some(Click::Native), asks: true, ..note(6, 1, "系统消息") };
        refresh(&mut st, vec![native.clone(), note(8, 2, "已过期")]);
        let tray = st.remember(note(0, 3, "托盘消息"), LocalNote::Balloon).unwrap();
        let chat = Note { app: "钉钉".into(), aumid: "ali.dingtalk.release".into(), ..note(0, 4, "群聊消息") };
        st.remember(chat, LocalNote::Archived).unwrap();
        st.forget_note(tray.id);
        let path = std::env::temp_dir().join(format!("smooth-inbox-{}.dat", std::process::id()));
        let writer = store::Writer::new(|_| panic!("通知保存失败"));
        writer.write(path.clone(), serde_json::to_vec(&st.note_history()).unwrap(), vault::seal_private).unwrap();
        writer.finish();
        let bytes = std::fs::read(&path).unwrap();
        let secret = "群聊消息".as_bytes();
        assert!(!bytes.windows(secret.len()).any(|b| b == secret));
        assert!(vault::unseal_private(b"{}".to_vec()).is_err());
        let mut next = state();
        next.load_history(store::load_with(&path, vault::unseal_private));
        std::fs::remove_file(path).unwrap();
        assert_eq!(next.unread(), 3);
        assert!(next.notes.iter().all(|n| n.tray.is_none() && n.click.is_none() && !n.asks));
        assert!(next.toast.is_none());
        assert!(refresh(&mut next, vec![native.clone()]).is_empty());
        assert_eq!(next.note(6), Some(&native));
        assert_eq!(next.notes.iter().map(|n| n.body.as_str()).collect::<Vec<_>>(), ["群聊消息", "已过期", "系统消息"]);
        assert!(matches!(next.local_notes[&next.notes[0].id], LocalNote::Archived));
        assert!(matches!(next.local_notes[&next.notes[1].id], LocalNote::Saved(8)));
        assert_eq!(restart(&next).unread(), 3);
    }

    #[test]
    fn dismissed_and_cleared_notifications_stay_gone_across_restarts_without_hiding_reused_ids() {
        let mut st = state();
        let one = note(1, 10, "一");
        let two = note(2, 11, "二");
        refresh(&mut st, vec![one.clone(), two.clone()]);
        assert!(st.forget_note(1));
        let mut st = restart(&st);
        assert!(refresh(&mut st, vec![one.clone(), two.clone()]).is_empty());
        assert_eq!(st.notes, [two.clone()]);
        st.remember(note(0, 12, "托盘消息"), LocalNote::Balloon).unwrap();
        st.clear_notes();
        assert!(st.note_history().notes.is_empty());
        let mut st = restart(&st);
        assert!(refresh(&mut st, vec![one, two]).is_empty());
        assert_eq!(st.unread(), 0);
        let mut st = restart(&st);
        let newer = note(1, 15, "一");
        let other = Note { aumid: "other".into(), ..note(2, 11, "二") };
        assert_eq!(refresh(&mut st, vec![newer, other]), [1, 2]);
        assert_eq!(st.unread(), 2);
        assert!(st.note_history().dismissed.is_empty());
    }

    #[test]
    fn restored_tray_matches_the_first_system_scan_once() {
        let mut st = state();
        st.remember(note(0, 2, "相同"), LocalNote::Balloon).unwrap();
        st.remember(note(0, 3, "相同"), LocalNote::Balloon).unwrap();
        let mut st = restart(&st);
        let mut live = vec![note(9, 3, "相同")];
        st.merge_notes(&mut live, &mut Vec::new());
        st.notes = live;
        assert_eq!(st.unread(), 2);
        assert_eq!(st.local_notes.len(), 1);
        let mut st = restart(&st);
        refresh(&mut st, vec![note(9, 3, "相同")]);
        assert_eq!(st.unread(), 2);
    }

    #[test]
    fn hiding_the_list_does_not_erase_saved_history_or_save_new_messages() {
        let mut st = state();
        st.remember(note(0, 1, "保留"), LocalNote::Balloon).unwrap();
        st.cfg.home.notifications = false;
        st.pause_history();
        refresh(&mut st, vec![note(12, 9, "暂不记录")]);
        assert_eq!(st.note_history().notes.len(), 1);
        assert_eq!(st.note_history().notes[0].body, "保留");
        st.cfg.home.notifications = true;
        st.resume_history();
        assert_eq!(st.unread(), 2);
        assert_eq!(st.notes[1].body, "保留");
    }

    #[test]
    fn unclicked_windows_and_tray_messages_survive_refresh_until_dismissed() {
        let mut st = state();
        refresh(&mut st, vec![note(4, 1, "旧消息")]);
        let a = st.remember(note(0, 2, "相同内容"), LocalNote::Balloon).unwrap();
        let b = st.remember(note(0, 3, "相同内容"), LocalNote::Balloon).unwrap();
        assert_ne!(a.id, b.id);
        assert!(refresh(&mut st, vec![]).is_empty());
        assert_eq!(st.notes.iter().map(|n| n.at).collect::<Vec<_>>(), [3, 2, 1]);
        assert!(!st.forget_note(a.id));
        assert!(!st.forget_note(4));
        refresh(&mut st, vec![note(8, 4, "新消息")]);
        assert_eq!(st.notes, [note(8, 4, "新消息"), b]);
        assert!(st.forget_note(8));
        refresh(&mut st, vec![]);
        assert_eq!(st.unread(), 1);
    }

    #[test]
    fn system_and_balloon_pair_in_either_order_without_merging_other_senders() {
        let mut st = state();
        st.remember(note(0, 1, "消息"), LocalNote::Balloon).unwrap();
        assert!(refresh(&mut st, vec![note(9, 2, "消息")]).is_empty());
        assert!(st.local_notes.is_empty());
        assert_eq!(st.unread(), 1);
        let mut st = state();
        refresh(&mut st, vec![note(8, 5, "消息")]);
        assert!(st.remember(note(0, 5, "消息"), LocalNote::Balloon).is_none());
        let other = Note { app: "邮件".into(), aumid: "mail".into(), ..note(0, 6, "消息") };
        assert!(st.remember(other, LocalNote::Balloon).is_some());
        assert_eq!(st.unread(), 2);
    }

    #[test]
    fn reused_windows_ids_never_remove_an_unrelated_message() {
        let mut st = state();
        refresh(&mut st, vec![note(10, 1, "甲")]);
        let balloon = st.remember(note(0, 2, "乙"), LocalNote::Balloon).unwrap();
        refresh(&mut st, vec![note(10, 4, "丙"), note(balloon.id, 3, "丁")]);
        assert_eq!(st.unread(), 4);
        assert_eq!(st.saved_copy(&note(10, 1, "甲")), Some(st.notes[3].id));
        assert_eq!(st.saved_copy(&note(10, 4, "丙")), None);
        assert_eq!(st.notes.iter().map(|n| n.id).collect::<HashSet<_>>().len(), 4);
        assert!(!st.forget_note(st.notes[3].id));
        assert_eq!(st.note(10).unwrap().body, "丙");
        assert_eq!(st.note(balloon.id).unwrap().body, "丁");
    }
}
