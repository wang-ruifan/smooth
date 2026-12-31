//! 将通知保存为独立的加密待办。
use crate::acts::At;
use crate::app::{App, Tick};
use crate::state::*;
use crate::views::topic;
use smooth_core::date::{minutes, Date};
use smooth_core::edit::TextBox;
use smooth_core::store::{Delay, KeptNote, MessageTask};
use smooth_platform::{dingtalk, notify::Note, util};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Target {
    New(u32, i64),
    Existing(u64),
}

#[derive(Clone, Copy)]
pub enum Command {
    Schedule(Target, Delay),
    Show(u64),
    Original(u64),
    Edit(u64),
    Save(Field),
    Cancel,
    Toggle(u64),
    Remove(u64),
    Undo(u64),
    Snooze(u64),
}

pub const DELAYS: [(Delay, &str); 6] =
    [(Delay::Quarter, "15 分钟后"), (Delay::Half, "30 分钟后"), (Delay::Hour, "1 小时后"), (Delay::Tomorrow, "明天上午 9 点"), (Delay::Custom, "自定义时间…"), (Delay::Off, "不提醒")];

pub fn eligible(n: &Note) -> bool {
    let text = format!("{} {}", n.title, n.body).to_lowercase();
    !text.trim().is_empty()
        && smooth_core::codes::find(&text).is_none()
        && ![
            "验证码",
            "驗證碼",
            "校验码",
            "安全码",
            "动态码",
            "口令",
            "密码",
            "密碼",
            "登录",
            "登入",
            "登陆",
            "兩步驗證",
            "二次验证",
            "身份验证",
            "验证请求",
            "认证码",
            "授权码",
            "otp",
            "passcode",
            "password",
            "verification code",
            "security code",
            "login",
            "log in",
            "sign in",
            "sign-in",
            "two-factor",
            "authentication",
            "one-time",
            "magic link",
            "recovery code",
        ]
        .iter()
        .any(|s| text.contains(s))
}

pub fn sender(t: &MessageTask) -> String {
    let n = &t.original;
    if n.title.is_empty() || n.title == n.app {
        n.app.clone()
    } else {
        format!("{} · {}", n.title, n.app)
    }
}

pub fn stamp(utc: i64) -> String {
    let at = util::to_local(utc);
    format!("{} {}", Date::of(at).key(), smooth_core::date::clock(minutes(at), true))
}

fn deadline(delay: Delay, now: i64, input: &str) -> Option<i64> {
    let today = Date::of(util::to_local(now));
    let local = match delay {
        Delay::Quarter => return Some(now + 900),
        Delay::Half => return Some(now + 1800),
        Delay::Hour => return Some(now + 3600),
        Delay::Tomorrow => today.add(1).at(540),
        Delay::Off => return None,
        Delay::Custom => {
            let (date, time) = match input.trim().rsplit_once(' ') {
                Some((d, t)) => {
                    if d.len() != 10 {
                        return None;
                    }
                    let date = Date::parse(d)?;
                    if date.key() != d || !(1970..=9999).contains(&date.y) {
                        return None;
                    }
                    (date, t)
                }
                None => (today, input.trim()),
            };
            let (h, m) = time.split_once(':')?;
            if h.len() > 2 || m.len() != 2 {
                return None;
            }
            let (h, m) = (h.parse::<u8>().ok()?, m.parse::<u8>().ok()?);
            if h > 23 || m > 59 {
                return None;
            }
            date.at(h as i64 * 60 + m as i64)
        }
    };
    let guess = now + local - util::to_local(now);
    let utc = guess + local - util::to_local(guess);
    (utc > now && util::to_local(utc) == local).then_some(utc)
}

fn snapshot(n: &Note, windows: Option<u32>) -> KeptNote {
    KeptNote { windows, at: n.at, aumid: n.aumid.clone(), app: n.app.clone(), source: n.source.clone(), title: n.title.clone(), body: n.body.clone() }
}

fn restored(t: &MessageTask) -> Note {
    let n = &t.original;
    Note {
        id: n.windows.unwrap_or(0),
        at: n.at,
        app: n.app.clone(),
        aumid: n.aumid.clone(),
        title: n.title.clone(),
        body: n.body.clone(),
        source: n.source.clone(),
        click: t.click.clone(),
        controls: t.controls.clone(),
        tray: None,
        face: None,
        asks: false,
    }
}

impl State {
    pub fn message_for(&self, n: &Note) -> Option<u64> {
        let windows = self.windows_id(n.id);
        self.messages
            .items
            .iter()
            .find(|t| {
                let a = &t.original;
                a.at == n.at
                    && a.windows == windows
                    && a.aumid == n.aumid
                    && a.title == n.title
                    && a.body == n.body
                    && a.source == n.source
                    && a.app == n.app
                    && (n.click.is_none() || t.click.is_none() || n.click == t.click)
            })
            .map(|t| t.id)
    }

    /// 在托盘气泡与系统通知合并时沿用同一条待办。
    pub fn bind_message(&mut self, old: &Note, live: &Note) -> bool {
        let Some(id) = self.message_for(old) else { return false };
        let Some(t) = self.messages.items.iter_mut().find(|t| t.id == id) else { return false };
        t.original = snapshot(live, Some(live.id));
        t.click = live.click.clone();
        t.controls = live.controls.clone();
        true
    }

    pub fn message(&self, id: u64) -> Option<&MessageTask> {
        self.messages.items.iter().find(|t| t.id == id)
    }

    fn schedule_message(&mut self, target: Target, delay: Delay, now: i64, input: &str) -> Option<u64> {
        let due = deadline(delay, now, input);
        if delay != Delay::Off && due.is_none() {
            return None;
        }
        match target {
            Target::Existing(id) => {
                let t = self.messages.items.iter_mut().find(|t| t.id == id && !t.done)?;
                t.due = due;
                Some(id)
            }
            Target::New(key, at) => {
                let n = self.notes.iter().find(|n| n.id == key && n.at == at && eligible(n))?;
                if let Some(id) = self.message_for(n) {
                    return Some(id);
                }
                let id = self.messages.serial.checked_add(1)?;
                let original = snapshot(n, self.windows_id(key));
                let text = if n.body.trim().is_empty() { n.title.clone() } else { n.body.clone() };
                let task = MessageTask { id, original, click: n.click.clone(), controls: n.controls.clone(), text, done: false, due };
                if let Some(LocalNote::DingTalk(p)) = self.local_notes.get(&key) {
                    self.message_popups.insert(id, *p);
                }
                self.messages.serial = id;
                self.messages.last = delay;
                self.messages.items.insert(0, task);
                self.undo_message = Some(id);
                Some(id)
            }
        }
    }

    fn remove_message(&mut self, id: u64) {
        self.messages.items.retain(|t| t.id != id);
        self.message_popups.remove(&id);
        self.drafts.remove(&Field::MessageText(id));
        self.drafts.remove(&Field::MessageTime(Target::Existing(id)));
        if self.undo_message == Some(id) {
            self.undo_message = None;
        }
    }

    fn toggle_message(&mut self, id: u64) {
        if let Some(t) = self.messages.items.iter_mut().find(|t| t.id == id) {
            t.done = !t.done;
            t.due = None;
        }
    }

    pub fn take_reminder(&mut self, now: i64) -> Option<(u64, String, String)> {
        let t = self.messages.items.iter().filter(|t| !t.done && t.due.is_some_and(|d| d <= now) && !self.mutes(&restored(t))).min_by_key(|t| (t.due, t.id))?;
        let result = (t.id, sender(t), t.text.clone());
        self.messages.items.iter_mut().find(|t| t.id == result.0)?.due = None;
        Some(result)
    }
}

impl App {
    fn changed_message(&mut self, id: u64) {
        self.st.toast.take_if(|t| t.to == To::Message(id));
        self.unsaved.messages = true;
        self.after(Tick::Save, 50);
        self.after(Tick::MessageDue, 500);
        self.dirty |= topic::LISTS | topic::NOTES | topic::VIEW;
    }

    pub(crate) fn show_message(&mut self, id: u64, monitor: Option<isize>) {
        let Some(i) = self.st.messages.items.iter().position(|t| t.id == id) else { return };
        self.st.messages.items[..=i].rotate_right(1);
        self.st.toast.take_if(|t| t.to == To::Message(id));
        self.st.tab = Tab::Todo;
        self.st.month = false;
        self.set_field(None);
        if self.panel() != Some(&What::Home) {
            self.open(What::Home, monitor, None);
        }
        self.dirty |= topic::VIEW | topic::NOTES;
    }

    fn edit_message(&mut self, f: Field, text: &str) {
        let mut draft = TextBox::new(text);
        draft.select_all();
        self.show_focus(None);
        self.st.drafts.insert(f, draft);
        self.set_field(Some(f));
        self.dirty |= topic::VIEW;
    }

    pub fn save_message_field(&mut self, f: Field) {
        let text = self.st.draft(f).trim().to_owned();
        match f {
            Field::MessageText(id) if !text.is_empty() => {
                if let Some(t) = self.st.messages.items.iter_mut().find(|t| t.id == id) {
                    t.text = text;
                    self.changed_message(id);
                }
            }
            Field::MessageTime(target) => {
                let Some(id) = self.st.schedule_message(target, Delay::Custom, util::now(), &text) else {
                    self.say("请输入未来时间", "YYYY-MM-DD HH:MM");
                    return;
                };
                self.changed_message(id);
                self.show_message(id, None);
            }
            _ => return,
        }
        self.set_field(None);
        self.st.drafts.remove(&f);
    }

    pub fn message_command(&mut self, cmd: Command, at: At) {
        use Command::*;
        match cmd {
            Schedule(target, Delay::Custom) => {
                let due = match target {
                    Target::Existing(id) => self.st.message(id).and_then(|t| t.due),
                    _ => None,
                };
                self.edit_message(Field::MessageTime(target), &stamp(due.unwrap_or_else(|| util::now() + 900)));
            }
            Schedule(target, delay) => {
                if let Some(id) = self.st.schedule_message(target, delay, util::now(), "") {
                    self.changed_message(id);
                    self.show_message(id, Some(at.monitor));
                }
            }
            Edit(id) => {
                if let Some(t) = self.st.message(id) {
                    let text = t.text.clone();
                    self.edit_message(Field::MessageText(id), &text);
                }
            }
            Cancel => self.set_field(None),
            Save(f) => self.save_message_field(f),
            Show(id) => self.show_message(id, Some(at.monitor)),
            Original(id) => {
                let Some(t) = self.st.message(id) else { return };
                let n = restored(t);
                let ding = n.aumid.eq_ignore_ascii_case(dingtalk::AUMID) || self.st.app(&n.aumid).is_some_and(dingtalk::launcher);
                let live =
                    self.st.notes.iter().find(|v| self.st.message_for(v) == Some(id) && !matches!(self.st.local_notes.get(&v.id), Some(LocalNote::Saved(_) | LocalNote::Archived))).map(|v| v.id);
                if let Some(key) = live {
                    if let Some(current) = self.st.note(key).filter(|v| !self.st.local_notes.contains_key(&key) && v.click.is_some() && !ding) {
                        self.hand_over(current.clone(), Some(id));
                    } else {
                        self.act(Act::NoteOpen(key), at);
                    }
                } else if let Some(p) = self.st.message_popups.get(&id).copied() {
                    self.open_popup(p, n);
                } else if ding {
                    self.show_dingtalk();
                } else if n.id != 0 && n.click.is_some() {
                    self.hand_over(n, Some(id));
                } else {
                    self.show_message(id, Some(at.monitor));
                }
            }
            Toggle(id) => {
                self.st.toggle_message(id);
                self.changed_message(id);
            }
            Remove(id) | Undo(id) => {
                self.st.remove_message(id);
                self.changed_message(id);
                if matches!(cmd, Undo(_)) {
                    self.act(Act::Tab(Tab::Notes), at);
                }
            }
            Snooze(id) => {
                if self.st.schedule_message(Target::Existing(id), Delay::Quarter, util::now(), "").is_some() {
                    self.changed_message(id);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smooth_core::{store, toast::Click};
    use smooth_platform::vault;

    const NOW: i64 = 1_800_000_000;
    const NEW: Target = Target::New(4, NOW);

    fn state() -> State {
        let mut st = State::new(Default::default(), util::SystemLook { dark: true, transparency: true, animations: true, h24: true, language: "zh-cn", accent: None });
        st.cfg.home.notifications = true;
        st.notes.push(Note {
            id: 4,
            at: NOW,
            app: "聊天".into(),
            aumid: "chat".into(),
            title: "小林".into(),
            body: "开会前把新版截图发给我。".into(),
            source: None,
            click: Some(Click::Codex { args: "test-thread".into(), arrival_ms: NOW * 1000 }),
            controls: Default::default(),
            face: None,
            tray: None,
            asks: false,
        });
        st
    }

    #[test]
    fn convert_once_undo_and_keep_manual_todos() {
        let mut st = state();
        st.todos.push(store::Todo { text: "手动".into(), done: false, day: st.today() });
        assert_eq!(st.messages.last, Delay::Quarter);
        let id = st.schedule_message(NEW, Delay::Half, NOW, "").unwrap();
        assert_eq!(st.schedule_message(NEW, Delay::Off, NOW, ""), Some(id));
        assert_eq!(st.messages.items.len(), 1);
        assert_eq!(st.message(id).unwrap().due, Some(NOW + 1800));
        assert_eq!(st.message_for(&st.notes[0]), Some(id));
        assert_eq!(st.undo_message, Some(id));
        st.remove_message(id);
        assert!(st.take_reminder(NOW + 3600).is_none());
        assert_eq!(st.notes.len(), 1);
        assert_eq!(st.todos[0].text, "手动");
        let new = st.schedule_message(NEW, Delay::Off, NOW, "").unwrap();
        assert_ne!(id, new);
        assert_eq!(st.message(new).unwrap().due, None);
    }

    #[test]
    fn encrypted_message_tasks_recover_overdue_once_after_clear() {
        let mut st = state();
        let id = st.schedule_message(NEW, Delay::Hour, NOW, "").unwrap();
        let original = st.notes[0].clone();
        st.messages.items[0].text = "发新版".into();
        st.clear_notes();
        let path = std::env::temp_dir().join(format!("smooth-tasks-{}.dat", std::process::id()));
        let bytes = vault::seal_private(serde_json::to_vec(&st.messages).unwrap()).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("test-thread"));
        store::write_atomic(&path, &bytes).unwrap();
        let mut next = state();
        next.notes.clear();
        next.messages = store::load_with(&path, vault::unseal_private);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(next.messages.last, Delay::Hour);
        assert!(original.same_notification(&restored(next.message(id).unwrap())));
        assert_eq!(next.take_reminder(NOW + 3599), None);
        assert_eq!(next.take_reminder(NOW + 86400), Some((id, "小林 · 聊天".into(), "发新版".into())));
        next.messages = serde_json::from_slice(&serde_json::to_vec(&next.messages).unwrap()).unwrap();
        assert_eq!(next.take_reminder(NOW + 86401), None);
    }

    #[test]
    fn archived_message_stays_linked_but_reused_ids_do_not() {
        let mut st = state();
        let id = st.schedule_message(NEW, Delay::Quarter, NOW, "").unwrap();
        let history = st.note_history();
        let mut replacement = st.notes.pop().unwrap();
        st.load_history(history);
        assert_ne!(st.notes[0].id, 4);
        assert_eq!(st.message_for(&st.notes[0]), Some(id));
        replacement.click = Some(Click::Open("test:other".into()));
        assert_eq!(st.message_for(&replacement), None);
        replacement.at += 1;
        assert_eq!(st.message_for(&replacement), None);
        assert_eq!(st.message(id).unwrap().original.body, "开会前把新版截图发给我。");
    }

    #[test]
    fn muted_reminders_wait_and_snooze_completion_and_deletion_cancel_old_dates() {
        let mut st = state();
        let id = st.schedule_message(NEW, Delay::Quarter, NOW, "").unwrap();
        st.cfg.alerts.muted.push("chat".into());
        assert!(st.take_reminder(NOW + 900).is_none());
        st.cfg.alerts.muted.clear();
        assert!(st.take_reminder(NOW + 910).is_some());
        let target = Target::Existing(id);
        st.schedule_message(target, Delay::Quarter, NOW + 910, "").unwrap();
        assert!(st.take_reminder(NOW + 1809).is_none());
        assert!(st.take_reminder(NOW + 1810).is_some());
        st.schedule_message(target, Delay::Half, NOW + 1810, "").unwrap();
        st.toggle_message(id);
        assert!(st.schedule_message(target, Delay::Hour, NOW, "").is_none());
        st.toggle_message(id);
        assert!(st.take_reminder(NOW + 86400).is_none());
        st.schedule_message(target, Delay::Quarter, NOW, "").unwrap();
        st.remove_message(id);
        assert!(st.take_reminder(NOW + 86400).is_none());
    }

    #[test]
    fn tomorrow_and_custom_use_local_wall_time() {
        let tomorrow = deadline(Delay::Tomorrow, NOW, "").unwrap();
        assert_eq!(util::to_local(tomorrow), Date::of(util::to_local(NOW)).add(1).at(540));
        assert_eq!(deadline(Delay::Custom, NOW, &stamp(tomorrow)), Some(tomorrow));
        for invalid in ["2026-02-30 05:30", "25:88", "09:60", "2020-01-01 12:00", ""] {
            assert_eq!(deadline(Delay::Custom, NOW, invalid), None);
        }
    }

    #[test]
    fn a_late_windows_copy_keeps_the_balloon_task() {
        let mut st = state();
        let mut live = st.notes.pop().unwrap();
        let mut balloon = live.clone();
        balloon.click = None;
        let local = st.remember(balloon, LocalNote::Balloon).unwrap();
        let id = st.schedule_message(Target::New(local.id, NOW), Delay::Off, NOW, "").unwrap();
        live.at += 1;
        let mut incoming = vec![live.clone()];
        assert!(st.merge_notes(&mut incoming, &mut vec![4]));
        assert_eq!(st.message_for(&live), Some(id));
        assert!(live.same_notification(&restored(st.message(id).unwrap())));
    }

    #[test]
    fn sensitive_messages_never_convert() {
        let mut st = state();
        for body in ["验证码 123456", "请确认本次登录", "Your sign-in link", "动态口令已更新"] {
            st.notes[0].body = body.into();
            assert!(!eligible(&st.notes[0]));
            assert_eq!(st.schedule_message(NEW, Delay::Quarter, NOW, ""), None);
        }
    }
}
