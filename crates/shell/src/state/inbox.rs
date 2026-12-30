//! 合并 Windows 通知和本次运行期间收到的应用消息。
use super::State;
use smooth_platform::{dingtalk, notify::Note};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug)]
pub enum LocalNote {
    /// 保留已从系统消失的消息原编号。
    Saved(u32),
    Balloon,
    DingTalk(dingtalk::Popup),
}

impl State {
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
    pub fn merge_notes(&mut self, live: &mut Vec<Note>, fresh: &mut Vec<u32>) {
        let ids: HashSet<_> = live.iter().map(|n| n.id).collect();
        let mut paired = HashSet::new();
        let mut saved = Vec::new();
        for i in 0..self.notes.len() {
            let mut old = self.notes[i].clone();
            let origin = self.local_notes.get(&old.id).copied();
            match origin {
                None | Some(LocalNote::Saved(_)) => {
                    let id = if let Some(LocalNote::Saved(id)) = origin { id } else { old.id };
                    if let Some(n) = live.iter_mut().find(|n| n.id == id && n.aumid == old.aumid && n.at == old.at) {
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
                Some(LocalNote::Balloon | LocalNote::DingTalk(_)) => {
                    if let Some(n) = live.iter_mut().find(|n| fresh.contains(&n.id) && !paired.contains(&n.id) && self.same_delivery(&old, n)) {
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
        let windows = self.local_notes.remove(&id).is_none() && self.notes.iter().any(|n| n.id == id);
        self.notes.retain(|n| n.id != id);
        windows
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
