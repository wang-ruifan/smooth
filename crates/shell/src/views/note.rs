//! A notification on a card of its own, in a corner of the screen.
use crate::state::*;
use crate::ui::*;
use smooth_compose::painter::Shared;
use smooth_compose::{Align, TextStyle};
use smooth_core::color::Color;
use smooth_core::i18n::{pair, tr};
use smooth_core::{rect, Rect};

pub(super) const W: f32 = 360.0;
/// Where the words begin, and how wide they may be.
const X: f32 = 66.0;
const WORDS: f32 = W - X - 18.0;
const TOP: f32 = 54.0;
/// Four lines.
const MOST: f32 = 68.0;

/// What it says, and where a click on it leads.
pub fn whole(t: &Toast) -> (String, Act) {
    let act = match &t.to {
        To::Sender | To::Flash | To::Timer(_) | To::Event(_) => Act::NoteOpen(t.note.id),
        To::Message(id) => Act::Message(crate::message_tasks::Command::Show(*id)),
        To::Thread(id) => Act::Agent(id.clone()),
        To::File(p) if smooth_core::downloads::starts_something(p) => Act::Reveal(p.clone()),
        To::File(p) => Act::Url(p.clone()),
        To::Update => Act::Open(What::Update),
    };
    (pair(t.note.whole_sender(), format!("{}. {}", t.note.title, t.note.body)), act)
}
/// A right click on it leads to a menu about whoever sent it, if that is not us.
pub fn about(st: &State, n: &smooth_platform::notify::Note, flash: bool) -> Option<Act> {
    (!n.aumid.is_empty()).then(|| Act::Open(What::Menu(Menu::Sender(st.sender(n), flash))))
}
/// What else can be done about it: the words on the button, what they mean, and how wide it is.
pub fn extra(sh: &Shared, t: &Toast) -> Option<(String, &'static str, Act, f32)> {
    let (label, name, act) = match &t.to {
        To::Timer(_) => (format!("+5 {}", tr("min")), tr("Five more minutes"), Act::Snooze),
        To::Event(Some(link)) => (tr("Join").into(), tr("Join"), Act::Join(link.clone())),
        _ => return None,
    };
    let w = sh.measure(&label, 13.0, 600, None).0.ceil() + 24.0;
    Some((label, name, act, w))
}
/// Who it is from, or the file or the colour it is about.
pub fn face(ui: &mut Ui, t: &Toast, r: Rect) {
    let n = &t.note;
    if matches!(t.to, To::Message(_)) {
        return ui.p.icon(g::BELL, r, 20.0, ui.c.accent);
    }
    if let To::File(p) = &t.to {
        return ui.picture(&IconRef::File(p.clone()), r.center(32.0, 32.0));
    }
    match Color::parse(&n.body) {
        _ if !n.aumid.is_empty() || n.face.is_some() => ui.sender(n, r.center(34.0, 34.0)),
        Some(picked) => ui.p.fill(r.center(30.0, 30.0), 9.0, picked),
        None if n.app == smooth_core::APP => super::welcome::mark(ui, r.center(26.0, 26.0)),
        None => ui.p.icon(g::BELL, r, 20.0, ui.c.dim),
    }
}

pub fn size(st: &State, sh: &Shared) -> (f32, f32) {
    let toast = st.reply.as_ref().or(st.toast.as_ref());
    if toast.is_some_and(|t| matches!(t.to, To::Message(_))) {
        return (W, 62.0 + ROW);
    }
    if let Some(t) = toast.filter(|t| !t.note.controls.empty()) {
        return (W, 62.0 + height(&t.note));
    }
    let body = toast.map_or("", |t| &t.note.body);
    let h = if body.is_empty() { 0.0 } else { sh.measure(body, 12.5, 400, Some(WORDS)).1.min(MOST).ceil() + 1.0 };
    (W, TOP + h + 14.0)
}
pub fn draw(ui: &mut Ui) {
    let (st, c, a) = (ui.st, ui.c, ui.p.area());
    let Some(t) = st.reply.as_ref().or(st.toast.as_ref()) else { return };
    if matches!(t.to, To::Message(_)) || !t.note.controls.empty() {
        return interactive(ui, t);
    }
    let n = &t.note;
    let (label, act) = whole(t);
    let s = ui.spot(a, &label, super::radius(st, &What::Note, (a.w, a.h)), act);
    s.take = super::bar::offered(st);
    s.alt = about(st, n, t.to == To::Flash).unwrap_or(Act::None);
    face(ui, t, rect(16.0, 16.0, 36.0, 36.0));
    ui.text(&n.app, rect(X, 13.0, WORDS - 58.0, 17.0), 11.5, 400, c.faint);
    ui.headline(if n.title.is_empty() { &n.app } else { &n.title }, n.source.as_deref(), rect(X, 31.0, WORDS, 20.0), 13.5);
    ui.p.text(&n.body, rect(X, TOP, WORDS, a.h - TOP - 14.0), TextStyle { size: 12.5, weight: 400, align: Align::Left, color: c.dim, wrap: true });
    if let Some((label, name, act, w)) = extra(ui.p.shared(), t) {
        ui.button(rect(a.w - w - 14.0, a.h - 42.0, w, 28.0), None, &label, Kind::Normal, act).label = name.into();
    }
    ui.icon_button(rect(a.w - 38.0, 8.0, 28.0, 28.0), g::CLOSE, tr("Dismiss"), Act::NoteDismiss(n.id));
    if let To::File(p) = &t.to {
        ui.icon_button(rect(a.w - 68.0, 8.0, 28.0, 28.0), g::FOLDER, tr("Show in folder"), Act::Reveal(p.clone()));
    }
}

use smooth_core::toast::Action;
use smooth_platform::notify::Note;

pub(super) const ROW: f32 = 39.0;

/// 让单个回复按钮和输入框共用一行。
fn inline(n: &Note) -> bool {
    n.controls.inputs.len() == 1 && n.controls.buttons.len() == 1 && n.controls.submit(0) == Some(0)
}

pub(super) fn height(n: &Note) -> f32 {
    if n.controls.empty() {
        return 0.0;
    }
    let rows = n.controls.inputs.len() + if inline(n) { 0 } else { n.controls.buttons.len().div_ceil(2) };
    rows as f32 * ROW + 6.0
}

pub(super) fn interactive(ui: &mut Ui, t: &Toast) {
    let (st, c, a) = (ui.st, ui.c, ui.p.area());
    let n = &t.note;
    let (label, act) = whole(t);
    ui.spot(rect(0.0, 0.0, a.w, 58.0), &label, 18.0, act).alt = about(st, n, false).unwrap_or(Act::None);
    face(ui, t, rect(14.0, 13.0, 36.0, 36.0));
    ui.headline(if n.title.is_empty() { &n.app } else { &n.title }, n.source.as_deref(), rect(60.0, 10.0, a.w - 104.0, 20.0), 13.5);
    ui.text(&n.body.replace('\n', " · "), rect(60.0, 30.0, a.w - 104.0, 20.0), 12.5, 400, c.dim);
    ui.icon_button(rect(a.w - 40.0, 15.0, 28.0, 28.0), g::CLOSE, tr("Dismiss"), Act::NoteDismiss(n.id));
    if let To::Message(id) = t.to {
        use crate::message_tasks::Command;
        let buttons = rect(14.0, 62.0, a.w - 28.0, 29.0).columns(3, 6.0);
        ui.button(buttons[0], Some(g::CHECK), "已完成", Kind::Normal, Act::Message(Command::Toggle(id)));
        ui.button(buttons[1], None, "稍后提醒", Kind::Normal, Act::Message(Command::Snooze(id))).tip = Some("15 分钟后提醒".into());
        ui.button(buttons[2], None, "查看", Kind::Normal, Act::Message(Command::Show(id)));
    } else {
        controls(ui, n, rect(14.0, 62.0, a.w - 28.0, height(n)));
    }
}

pub(super) fn controls(ui: &mut Ui, n: &Note, mut area: Rect) {
    let st = ui.st;
    let busy = st.sending.contains(&n.id);
    let inline = inline(n);
    let button = |ui: &mut Ui, i: usize, r: Rect| {
        let b = &n.controls.buttons[i];
        let zh = smooth_core::i18n::language_code().starts_with("zh");
        let text = if busy {
            "…"
        } else if !b.label.is_empty() {
            b.label.as_str()
        } else {
            match b.action {
                Action::Dismiss => tr("Dismiss"),
                Action::Snooze => {
                    if zh {
                        "稍后提醒"
                    } else {
                        "Snooze"
                    }
                }
                _ => {
                    if zh {
                        "发送"
                    } else {
                        "Send"
                    }
                }
            }
        };
        let action = if busy { Act::None } else { Act::NoteAction(n.id, i) };
        let kind = if inline && !st.draft(Field::Reply(n.id, 0)).trim().is_empty() { Kind::Primary } else { Kind::Normal };
        let failed = st.failed_note == Some(n.id);
        let clipped = ui.p.measure(text, 13.0, 600) > r.w - 16.0;
        let spot = ui.button(r, None, text, kind, action);
        if failed {
            spot.tip = Some(pair(tr("That did not work"), tr("Try again")));
            ui.p.stroke(r, 14.0, 1.5, ui.c.bad);
        } else if clipped {
            spot.tip = Some(text.to_owned());
        }
    };
    for (index, input) in n.controls.inputs.iter().enumerate() {
        let mut r = area.cut_top(ROW);
        r.h = 32.0;
        let f = Field::Reply(n.id, index);
        if input.options.is_empty() {
            if inline {
                let b = r.cut_right((r.w * 0.3).min(100.0));
                r.cut_right(7.0);
                button(ui, 0, b);
            }
            ui.field(r, f, &input.hint, None, 13.0);
        } else {
            let selected = st.drafts.get(&f).map_or(input.initial.as_str(), |d| &d.text);
            let label = input.options.iter().find(|(id, _)| id == selected).map_or(selected, |a| a.1.as_str());
            ui.button(r, Some(g::DOWN), label, Kind::Normal, Act::NoteChoice(n.id, index)).label = pair(&input.hint, label);
        }
    }
    if !inline {
        for (row, chunk) in n.controls.buttons.chunks(2).enumerate() {
            let mut r = area.cut_top(ROW);
            r.h = 32.0;
            for (i, a) in r.columns(chunk.len(), 7.0).into_iter().enumerate() {
                button(ui, row * 2 + i, a);
            }
        }
    }
}
