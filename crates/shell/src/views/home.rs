//! The pill's main panel: music, timer, things kept, the day.
use super::bar::{greeting, music_color};
use crate::message_tasks::{self, Command, Target};
use crate::state::*;
use crate::ui::*;
use smooth_compose::Align;
use smooth_core::date::{countdown, minutes, part, Part};
use smooth_core::i18n::{capital, pair, tr, weekday_short};
use smooth_core::stash::StashKind;
use smooth_core::{rect, Rect};

const W: f32 = 456.0;
const PAD: f32 = 18.0;
/// The list under the tabs, with three notifications in it, and with six.
const LIST: f32 = 186.0;
const LIST_MOST: f32 = 406.0;
/// Shorter than this a list is of no use.
const SHORT: f32 = 120.0;
/// A row in the list of the day, and how many of them show at once.
const EVENT: f32 = 40.0;
const EVENTS: usize = 4;

fn tabs(st: &State) -> Vec<Tab> {
    let h = &st.cfg.home;
    [(h.stash, Tab::Stash), (h.todo || !st.messages.items.is_empty(), Tab::Todo), (h.notifications, Tab::Notes)].into_iter().filter(|t| t.0).map(|t| t.1).collect()
}
fn has_lyrics(st: &State) -> bool {
    st.cfg.pill.lyrics && st.music().is_some()
}
/// The tab on show; the chosen one may have been switched off.
fn tab(st: &State) -> Option<Tab> {
    // The words have their button where the song is.
    if st.tab == Tab::Lyrics && has_lyrics(st) {
        return Some(Tab::Lyrics);
    }
    let t = tabs(st);
    t.iter().copied().find(|x| *x == st.tab).or(t.first().copied())
}
fn weeks(st: &State) -> usize {
    if !st.month {
        return 1;
    }
    let (first, len) = st.month_of(st.day);
    let start = first.week_start(st.first_day());
    ((first.days() - start.days() + len) as usize).div_ceil(7)
}

/// What there is room for.
struct Parts {
    media: bool,
    timer: bool,
    /// How tall the list under the tabs is.
    list: Option<f32>,
    events: usize,
}
impl Parts {
    fn height(&self, st: &State, weeks: usize) -> f32 {
        let mut y = PAD + 50.0 + 12.0;
        if self.media {
            y += 116.0 + 10.0;
        }
        if self.timer {
            y += 52.0 + 10.0;
        }
        if let Some(list) = self.list {
            // A single list needs no switch above it.
            y += if tabs(st).len() > 1 { 36.0 + 10.0 } else { 0.0 } + list + 10.0;
        }
        if st.cfg.home.calendar {
            y += 34.0 + 22.0 + weeks as f32 * 40.0 + 8.0 + self.events as f32 * EVENT + 8.0 + 40.0 + PAD - 4.0;
        }
        y
    }
}
/// The field for a new event is at the very end. To keep it in reach on a low screen the day shows fewer events and the
/// list gets shorter. What is above the calendar leaves only for the whole month, and is back when that is closed.
fn parts(st: &State, ctx: Ctx) -> Parts {
    let (h, room) = (&st.cfg.home, crate::layout::room(st, ctx));
    let mut p = Parts { media: h.media && st.track.is_some(), timer: h.timer, list: tab(st).map(|_| SHORT), events: 1 };
    if h.calendar && st.month {
        // As for the longest month, so that nothing comes and goes from one to the next.
        let leaving: [fn(&mut Parts); 3] = [|p| p.list = None, |p| p.timer = false, |p| p.media = false];
        for leave in leaving {
            if p.height(st, 6) > room {
                leave(&mut p);
            }
        }
    }
    let weeks = weeks(st);
    let more = ((room - p.height(st, weeks)) / EVENT).max(0.0) as usize;
    p.events = st.agenda(st.day).len().min(EVENTS).min(1 + more).max(1);
    let most = SHORT + room - p.height(st, weeks);
    // A longer list leaves the bar free, and a little air above the panel.
    let roomy = needs(st).min(LIST_MOST).min(most - crate::layout::strip(st) - 16.0);
    p.list = p.list.map(|_| most.min(LIST).max(roomy).max(SHORT));
    p
}
/// How tall the list has to be for all that waits there. The same for every tab, so that they stay where they are when
/// another one is chosen. What was copied is always a lot, and has a window of its own.
fn needs(st: &State) -> f32 {
    tabs(st).into_iter().map(|t| if t == Tab::Stash { 0.0 } else { list_height(st, t) + if t == Tab::Todo { 42.0 } else { 34.0 } }).fold(0.0, f32::max)
}
/// Whether the whole month leaves no room for the lists.
pub fn crowded_out(st: &State, ctx: Ctx) -> bool {
    tab(st).is_some() && parts(st, ctx).list.is_none()
}

pub fn size(st: &State, ctx: Ctx) -> (f32, f32) {
    (W, parts(st, ctx).height(st, weeks(st)).min(ctx.h - 24.0))
}

pub fn player_size(st: &State) -> (f32, f32) {
    (W, PAD * 2.0 + 116.0 + if tab(st) == Some(Tab::Lyrics) { 10.0 + 5.0 * row_height(Tab::Lyrics) } else { 0.0 })
}
pub fn draw_player(ui: &mut Ui) {
    player_gradient(ui, music_color(ui.st));
    player_chrome(ui, false);
}

pub fn player_gradient(ui: &Ui, tint: smooth_core::color::Color) {
    let panel = ui.p.area();
    if ui.c.edge.is_none() {
        let radius = super::radius(ui.st, &What::Player, ui.p.size);
        let depth = if ui.c.dark { 0.36 } else { 0.20 };
        ui.p.fill_gradient(panel, radius, &[(0., tint.alpha(depth)), (0.62, tint.alpha(depth * 0.42)), (1., tint.alpha(0.05))], false);
        ui.p.fill_gradient(panel, radius, &[(0., tint.alpha(0.12)), (0.8, tint.alpha(0.))], true);
    }
}

pub fn player_chrome(ui: &mut Ui, layered: bool) -> Option<(Rect, Rect)> {
    let mut a = ui.p.area().inset(PAD, PAD);
    let parts = media(ui, a.cut_top(116.0), true, layered);
    a.cut_top(10.0);
    if tab(ui.st) == Some(Tab::Lyrics) {
        match rows(ui.st, Tab::Lyrics) {
            0 => no_words(ui, a),
            n => ui.out.body = Some((a, n as f32 * row_height(Tab::Lyrics))),
        }
    }
    parts
}
fn no_words(ui: &mut Ui, list: Rect) {
    let st = ui.st;
    // Until there is an answer it only says whose words they are going to be.
    let title = if st.lyrics.is_some() { tr("No lyrics for this song") } else { st.track.as_ref().map_or("", |t| &t.title) };
    let source = if st.track.as_ref().is_some_and(|t| t.netease.is_some()) { "" } else { tr("They come from lrclib.net") };
    ui.empty(list, g::TEXT, title, source);
}

fn update_button(ui: &mut Ui, b: Rect) {
    let (st, c) = (ui.st, ui.c);
    let u = &st.update;
    let (label, act) = if let Some(r) = u.newer() {
        ui.chosen(b, 15.0, 0.18);
        ui.p.icon(g::DOWNLOAD, b, 14.0, c.accent);
        (tr("Update to {}").replace("{}", &r.version.to_string()), Act::Open(What::Update))
    } else if u.checking() || u.busy() {
        if st.moves() && !st.saving() {
            ui.out.sprites.push(Sprite { key: "home-update".into(), r: b, draw: Drawn::Refresh(c.accent), badge: None, magnify: false });
        } else {
            ui.p.icon(g::REFRESH, b, 14.0, c.accent);
        }
        let text = if u.busy() { tr("Fetching the new version") } else { tr("Looking for a new version…") };
        (text.into(), Act::None)
    } else if u.check == CheckFeedback::Current {
        ui.p.icon(g::CHECK, b, 14.0, c.good);
        (tr("This is the newest version").into(), Act::None)
    } else {
        ui.p.icon(g::REFRESH, b, 14.0, c.dim);
        let text = match &u.stage {
            Stage::Failed(e) => format!("{e} · {}", tr("Look again")),
            _ => tr("Look for a new one").into(),
        };
        (text, Act::LookForUpdate)
    };
    let spot = ui.spot(b, &label, 15.0, act);
    spot.tip = Some(label);
    if matches!(spot.act, Act::None) {
        spot.glow = None;
    }
}

pub fn draw(ui: &mut Ui) {
    let (st, c) = (ui.st, ui.c);
    let parts = parts(st, ui.ctx);
    let mut a = ui.p.area().inset(PAD, PAD);
    let mut head = a.cut_top(50.0);
    a.cut_top(12.0);
    let set = head.cut_right(36.0);
    ui.icon_button(set.center(34.0, 34.0), g::SETTINGS, tr("Settings"), Act::Open(What::Settings(Page::General)));
    update_button(ui, head.cut_right(36.0).center(30.0, 30.0));
    head.cut_right(8.0);
    let time = st.clock(minutes(st.now));
    let w = ui.p.measure(&time, 30.0, 600) + 6.0;
    ui.right(&time, head.cut_right(w), 30.0, 600, c.text);
    head.cut_right(10.0);
    ui.text(&greeting(st), rect(head.x, head.y + 2.0, head.w, 26.0), 19.0, 600, c.text);
    let mut date = capital(&st.long_date(st.today()));
    if let Some(d) = st.second(st.today()) {
        date += &format!(" · {}", d.full);
    }
    ui.text(&date, rect(head.x, head.y + 28.0, head.w, 18.0), 12.5, 400, c.dim);

    if parts.media {
        media(ui, a.cut_top(116.0), false, false);
        a.cut_top(10.0);
    }
    if parts.timer {
        timer(ui, a.cut_top(52.0));
        a.cut_top(10.0);
    }
    if let (Some(on), Some(height)) = (tab(st), parts.list) {
        if tabs(st).len() > 1 {
            let items: Vec<_> = tabs(st)
                .into_iter()
                .map(|t| {
                    let (name, n) = match t {
                        Tab::Stash => (tr("Stash"), 0),
                        Tab::Todo => (tr("To do"), st.todos.iter().filter(|t| !t.done).count() + st.messages.items.iter().filter(|t| !t.done).count()),
                        Tab::Notes => (tr("Notifications"), st.unread()),
                        Tab::Lyrics => (tr("Lyrics"), 0),
                    };
                    (if n > 0 { format!("{name}  {n}") } else { name.to_string() }, t == on, Act::Tab(t))
                })
                .collect();
            ui.segments(a.cut_top(36.0), &items);
            a.cut_top(10.0);
        }
        let mut list = a.cut_top(height);
        a.cut_top(10.0);
        let editing = st.field.filter(|f| matches!((on, f),
            (Tab::Todo, Field::MessageText(_) | Field::MessageTime(Target::Existing(_))) | (Tab::Notes, Field::MessageTime(Target::New(..)))));
        if let Some(f) = editing {
            let mut row = list.cut_bottom(36.0);
            ui.icon_button(row.cut_right(34.0), g::CLOSE, "取消", Act::Message(Command::Cancel));
            ui.icon_button(row.cut_right(34.0), g::CHECK, "保存", Act::Message(Command::Save(f)));
            let label = if matches!(f, Field::MessageText(_)) { "编辑待办" } else { "YYYY-MM-DD HH:MM" };
            ui.field(row, f, label, None, 13.0);
            list.cut_bottom(6.0);
        } else if on == Tab::Todo {
            ui.field(list.cut_bottom(36.0), Field::Todo, tr("Add a to-do"), Some(g::ADD), 13.0);
            list.cut_bottom(6.0);
        }
        let rows = rows(st, on);
        if on == Tab::Notes && rows > 0 && editing.is_none() {
            ui.button(list.cut_bottom(28.0).center(170.0, 28.0), None, tr("Clear everything"), Kind::Quiet, Act::NotesClear);
            list.cut_bottom(6.0);
        }
        if rows == 0 {
            match on {
                Tab::Stash => ui.empty(list, g::STASH, tr("Nothing here yet"), tr("What you copy waits here for you")),
                Tab::Todo => ui.empty(list, g::TODO, tr("All done"), tr("Write down what you must not forget")),
                Tab::Notes if st.notes_denied => {
                    ui.empty(rect(list.x, list.y, list.w, list.h - 40.0), g::BELL, tr("Windows is not sharing notifications"), tr("Allow access in Windows settings"));
                    let b = rect(list.cx() - 80.0, list.bottom() - 44.0, 160.0, 32.0);
                    ui.button(b, None, tr("Open settings"), Kind::Normal, Act::Url("ms-settings:privacy-notifications".into()));
                }
                Tab::Notes => ui.empty(list, g::BELL, tr("No notifications"), tr("Enjoy the quiet")),
                Tab::Lyrics => no_words(ui, list),
            }
        } else {
            let extra = if on == Tab::Stash { 34.0 } else { 0.0 };
            ui.out.body = Some((list, list_height(st, on) + extra));
        }
    }
    if st.cfg.home.calendar {
        calendar(ui, a, parts.events, None);
    }
}

/// How many weeks the calendar of the clock shows: always as many as the longest month has, so that it stays as it is while
/// one turns its leaves.
const WEEKS: usize = 6;
fn month_events(st: &State, ctx: Ctx) -> (usize, f32) {
    let rest = PAD + 34.0 + 22.0 + WEEKS as f32 * 40.0 + 8.0 + 8.0 + 40.0 + PAD - 4.0;
    let most = ((crate::layout::room(st, ctx) - rest) / EVENT).max(1.0) as usize;
    let n = st.agenda(st.day).len().clamp(1, EVENTS).min(most);
    (n, rest + n as f32 * EVENT)
}
pub fn month_size(st: &State, ctx: Ctx) -> (f32, f32) {
    (384.0, month_events(st, ctx).1)
}
/// The month on its own, for the clock.
pub fn month(ui: &mut Ui) {
    let a = ui.p.area().inset(PAD, PAD);
    calendar(ui, a, month_events(ui.st, ui.ctx).0, Some(WEEKS));
}

fn player_target(st: &State, source: &str) -> Option<Act> {
    if source.is_empty() {
        return None;
    }
    let windows = st.wins.iter().filter_map(|w| Some((st.owner.get(&w.hwnd)?.as_str(), w.aumid.as_str(), w.exe.as_str())));
    if let Some(id) = smooth_core::tasks::media_owner(source, windows) {
        return Some(Act::App(id.to_owned()));
    }
    let apps: Vec<(&str, &str)> = st.apps.iter().map(|a| (a.id.as_str(), a.target.as_str())).collect();
    let idx = smooth_core::tasks::media_app(source, &apps)?;
    Some(Act::Launch(st.apps[idx].id.clone()))
}

/// The name of a program that plays. Some go by a file, others by a number.
pub fn player_name(st: &State, source: &str) -> String {
    match player_target(st, source) {
        Some(Act::App(id) | Act::Launch(id)) => st.app_name(&id),
        _ => st.app_name(source),
    }
}

pub fn player_cover(ui: &Ui, cover: Rect) {
    let st = ui.st;
    if let Some(k) = &st.cover {
        ui.p.image(&k.1, cover, 13.0, 1.0);
    } else if let Some(t) = &st.track {
        ui.plate(cover, 13.0, ui.c.track);
        ui.picture(&IconRef::App(t.app.clone()), cover.center(44.0, 44.0));
    }
}

fn caption_style(artist: &str, standalone: bool) -> (&str, f32, f32, f32) {
    let artist = if artist.is_empty() { tr("Unknown artist") } else { artist };
    if standalone { (artist, 16.5, 13.5, 23.) } else { (artist, 14.5, 12.5, 20.) }
}

pub fn player_caption(ui: &Ui, top: Rect, standalone: bool) {
    let Some(t) = &ui.st.track else { return };
    let (artist, title_size, artist_size, offset) = caption_style(&t.artist, standalone);
    ui.text(&t.title, rect(top.x, top.y, top.w, offset + 1.), title_size, 600, ui.c.text);
    ui.text(artist, rect(top.x, top.y + offset, top.w, 18.0), artist_size, 400, ui.c.dim);
}

fn media(ui: &mut Ui, r: Rect, standalone: bool, layered: bool) -> Option<(Rect, Rect)> {
    let (st, c) = (ui.st, ui.c);
    let t = st.track.as_ref()?;
    let tint = music_color(st);
    let open = player_target(st, &t.app).map(|act| match act {
        Act::App(id) => Act::Playing(id),
        other => other,
    });
    if !standalone {
        ui.wash(r, 18.0, tint, 0.07);
    }
    let mut a = if standalone { r.inset(6.0, 6.0) } else { r.inset(12.0, 12.0) };
    let cover = a.cut_left(a.h);
    let separate = ui.separate_album && st.cover.is_some();
    if separate {
        ui.out.album = Some(crate::ui::Album { area: cover, radius: 13., expanded: true });
    }
    if standalone && c.edge.is_none() && (layered || !separate) {
        for d in [5., 3., 1.] {
            ui.p.fill(rect(cover.x - d, cover.y + 3. - d, cover.w + 2. * d, cover.h + 2. * d), 13. + d, smooth_core::color::Color::BLACK.alpha(0.07));
        }
    }
    if !layered && !separate {
        player_cover(ui, cover);
    }
    if let Some(act) = &open {
        let s = ui.spot(cover, tr("Open"), 13.0, act.clone());
        s.detail = t.title.clone();
    }
    a.cut_left(14.0);
    let mut top = a.cut_top(if standalone { 44.0 } else { 40.0 });
    if t.sources > 1 {
        use smooth_platform::media::Cmd;
        // With a dot for each, one goes straight to the right one. A long row of them says nothing.
        let dots = if t.sources <= 5 { t.sources } else { 0 };
        let b = top.cut_right((dots as f32 * 13.0).max(30.0));
        ui.icon_button(rect(b.cx() - 14.0, b.y - 3.0, 28.0, 28.0), g::CAST, tr("Another player"), Act::Media(Cmd::Source(t.source.map_or(0, |i| (i + 1) % t.sources))));
        for i in 0..dots {
            let r = rect(b.cx() + (i as f32 - dots as f32 / 2.0) * 13.0, b.y + 25.0, 13.0, 15.0);
            let on = t.source == Some(i);
            ui.p.circle(r.cx(), r.cy(), if on { 3.0 } else { 2.5 }, if on { c.text } else { c.faint });
            let who = st.players.get(i).filter(|_| st.players.len() == t.sources).map(|p| player_name(st, &p.app));
            let s = ui.spot(r, who.as_deref().unwrap_or(tr("Another player")), 6.5, Act::Media(Cmd::Source(i)));
            s.role = Role::Toggle(on);
            s.tip = who;
        }
        top.cut_right(6.0);
    }
    if has_lyrics(st) {
        let on = tab(st) == Some(Tab::Lyrics);
        let b = top.cut_right(34.0);
        let b = rect(b.x, b.y - 3.0, 28.0, 28.0);
        if on {
            ui.p.fill(b, 14.0, if standalone { c.text.alpha(0.16) } else { tint.alpha(0.3) });
        }
        let back = tabs(st).first().copied().unwrap_or_default();
        ui.icon_button(b, g::TEXT, tr("Lyrics"), Act::Tab(if on { back } else { Tab::Lyrics })).role = Role::Toggle(on);
    }
    if !layered {
        player_caption(ui, top, standalone);
    }
    if let Some(act) = open {
        let (artist, title_size, artist_size, _) = caption_style(&t.artist, standalone);
        let tw = ui.p.measure(&t.title, title_size, 600).max(ui.p.measure(artist, artist_size, 400));
        let hit = rect(top.x - 4.0, top.y, (tw + 8.0).min(top.w + 4.0), top.h);
        let s = ui.spot(hit, tr("Open"), 8.0, act);
        s.detail = t.title.clone();
    }
    let mut keys = a.cut_bottom(32.0);
    let now = st.playback(t).position();
    if t.duration > 0.0 {
        // A song runs from left to right in every language.
        let mut ends = [now, t.duration].map(|s| countdown(s as i64));
        let w = ui.p.measure(&ends[1], 11.5, 400) + 10.0;
        if st.rtl {
            ends.reverse();
        }
        let mut row = a.center(a.w, if standalone { 20. } else { 14. });
        ui.text(&ends[0], row.cut_left(w), 11.5, 400, c.dim);
        ui.right(&ends[1], row.cut_right(w), 11.5, 400, c.dim);
        let line = row;
        let bar = rect(line.x, line.cy() - 2.0, line.w, 4.0);
        let v = (now / t.duration) as f32;
        let ink = if standalone { c.text } else { tint };
        ui.p.fill(bar, 2.0, if standalone { c.text.alpha(0.22) } else { c.track });
        ui.p.fill(ui.fixed(rect(bar.x, bar.y, (bar.w * v).max(4.0), 4.0), bar), 2.0, ink);
        if t.can_seek {
            ui.p.circle(ui.fixed(rect(bar.x + bar.w * v, bar.y, 0.0, 4.0), bar).x, bar.cy(), if standalone { 3. } else { 5. }, ink.mix(c.text, 0.3));
            let s = ui.spot(line, tr("Position"), 0.0, Act::Slide(Slide::Seek));
            s.role = Role::Slider;
            s.glow = None;
            s.value = v;
        }
    }
    use smooth_platform::media::Cmd;
    if standalone {
        let buttons = keys.cut_left(128.);
        let actions = [
            (g::PREV, tr("Previous"), t.can_prev.then_some(Cmd::Prev)),
            (if t.playing { g::PAUSE } else { g::PLAY }, if t.playing { tr("Pause") } else { tr("Play") }, Some(Cmd::Toggle)),
            (g::NEXT, tr("Next"), t.can_next.then_some(Cmd::Next)),
        ];
        for (i, (glyph, label, cmd)) in actions.into_iter().enumerate() {
            let Some(cmd) = cmd else { continue };
            let b = ui.fixed(rect(buttons.x + i as f32 * 48., buttons.y, 32., 32.), buttons);
            ui.p.icon(glyph, b, if i == 1 { 22. } else { 18. }, c.text);
            ui.spot(b, label, 16., Act::Media(cmd)).tip = Some(label.into());
        }
    } else {
        transport_keys(ui, keys.cut_left(128.0), t.playing, t.can_prev.then_some(Cmd::Prev), Some(Cmd::Toggle), t.can_next.then_some(Cmd::Next));
    }
    keys.cut_left(18.0);
    loudness(ui, keys, &t.app);
    Some((cover, top))
}

/// The volume of the program that plays, not of the computer.
fn loudness(ui: &mut Ui, mut r: Rect, source: &str) {
    let (st, c) = (ui.st, ui.c);
    let mixer = &st.sound.sessions;
    let found = st.media_exe(source, mixer.iter().map(|s| s.exe.as_str()));
    let Some(s) = found.and_then(|exe| mixer.iter().find(|s| s.exe == exe)) else { return };
    let (name, v) = (player_name(st, source), if s.muted { 0.0 } else { s.volume.clamp(0.0, 1.0) });
    let icon = ui.icon_button(
        r.cut_left(28.0).center(28.0, 28.0),
        if s.muted { g::MUTE } else { super::bar::loud(v) },
        &format!("{} {name}", if s.muted { tr("Unmute") } else { tr("Mute") }),
        Act::MuteApp(s.exe.clone(), !s.muted),
    );
    icon.role = Role::Toggle(s.muted);
    let line = rect(r.x + 4.0, r.y, r.w - 10.0, r.h);
    let bar = rect(line.x, line.cy() - 2.0, line.w, 4.0);
    ui.p.fill(bar, 2.0, c.track);
    ui.p.fill(rect(bar.x, bar.y, (bar.w * v).max(4.0), 4.0), 2.0, c.dim);
    ui.p.circle(bar.x + bar.w * v, bar.cy(), 5.0, c.text);
    let spot = ui.spot(line, &pair(tr("Volume"), &name), 0.0, Act::Slide(Slide::App(s.exe.clone())));
    (spot.role, spot.glow, spot.value) = (Role::Slider, None, v);
    spot.tip = Some(format!("{name}{}{}", smooth_core::i18n::comma(), super::bar::percent(v)));
}

pub(super) fn transport_keys(
    ui: &mut Ui,
    keys: Rect,
    playing: bool,
    prev: Option<smooth_platform::media::Cmd>,
    toggle: Option<smooth_platform::media::Cmd>,
    next: Option<smooth_platform::media::Cmd>,
) {
    let c = ui.c;
    let m = keys.center(128.0, 32.0);
    // They point along the song, so they stay in their order.
    let [p, k, n] = [0.0, 48.0, 96.0].map(|x| ui.fixed(rect(m.x + x, m.y, 32.0, 32.0), m));
    if let Some(cmd) = prev {
        ui.icon_button(p, g::PREV, tr("Previous"), Act::Media(cmd));
    }
    if let Some(cmd) = toggle {
        ui.p.circle(k.cx(), k.cy(), 16.0, c.text);
        let ink = match c.edge {
            Some(_) => c.solid,
            None if c.dark => smooth_core::color::rgb(0x111114),
            None => smooth_core::color::Color::WHITE,
        };
        ui.p.icon(if playing { g::PAUSE } else { g::PLAY }, k, 14.0, ink);
        ui.spot(k, if playing { tr("Pause") } else { tr("Play") }, 16.0, Act::Media(cmd));
    }
    if let Some(cmd) = next {
        ui.icon_button(n, g::NEXT, tr("Next"), Act::Media(cmd));
    }
}

fn timer(ui: &mut Ui, r: Rect) {
    let (st, c) = (ui.st, ui.c);
    ui.card(r);
    let mut a = r.inset(10.0, 9.0);
    if let Some(t) = &st.timer {
        let (time, full) = t.shown();
        let ring = a.cut_left(34.0);
        ui.p.ring(ring.cx(), ring.cy(), 13.0, 3.2, full, c.accent, c.track);
        a.cut_left(10.0);
        ui.text(&time, a.cut_left(86.0), 20.0, 600, c.text);
        ui.icon_button(a.cut_right(34.0), g::CLOSE, tr("End"), Act::TimerStop);
        a.cut_right(4.0);
        let (gl, l) = if t.paused.is_some() { (g::PLAY, tr("Resume")) } else { (g::PAUSE, tr("Pause")) };
        ui.icon_button(a.cut_right(34.0), gl, l, Act::TimerPause);
        let what = match t {
            t if t.focus => tr("Focus: alerts are quiet"),
            t if t.counts_up() => tr("Stopwatch"),
            _ => tr("Timer"),
        };
        ui.text(what, a, 12.5, 400, c.dim);
        return;
    }
    let label = format!("{} {}", tr("Focus"), st.cfg.home.focus_minutes);
    let focus = a.cut_right((ui.p.measure(&label, 13.0, 600) + 40.0).max(118.0));
    ui.button(focus, Some(g::FOCUS), &label, Kind::Primary, Act::Focus);
    a.cut_right(8.0);
    // A time that was typed can be started without Enter too, and has more room.
    if st.drafts.get(&Field::Timer).is_some_and(|t| !t.composing() && smooth_core::quickadd::duration(&t.text).is_some()) {
        ui.icon_button(a.cut_right(34.0), g::PLAY, tr("Set a timer"), Act::Submit(Field::Timer));
    } else {
        for n in st.cfg.home.timers.into_iter().rev() {
            let label = format!("{n} {}", tr("min"));
            let w = (ui.p.measure(&label, 13.0, 600) + 24.0).max(55.0);
            ui.button(a.cut_right(w), None, &label, Kind::Normal, Act::Timer(n * 60)).label = format!("{} {label}", tr("Timer"));
            a.cut_right(6.0);
        }
    }
    ui.spot(a, tr("Set a timer"), 10.0, Act::Field(Field::Timer)).role = Role::Field;
    ui.icon_button(a.cut_left(24.0).center(28.0, 28.0), g::TIMER, tr("Stopwatch"), Act::Stopwatch).tip = Some(tr("Stopwatch").into());
    a.cut_left(4.0);
    ui.edit(a, Field::Timer, tr("Timer: 1h 30…"), 13.0);
}

fn rows(st: &State, t: Tab) -> usize {
    match t {
        Tab::Stash => st.stash.items.len(),
        Tab::Todo => st.todos.len() + st.messages.items.len(),
        Tab::Lyrics => st.lyrics.as_ref().map_or(0, |l| l.len()),
        Tab::Notes => st.note_rows().len(),
    }
}
fn list_height(st: &State, t: Tab) -> f32 {
    if t == Tab::Notes {
        return st.note_rows().iter().map(|r| row_height(t) + super::note::height(&st.notes[r.i])).sum();
    }
    if t == Tab::Todo {
        return st.todos.len() as f32 * row_height(t) + st.messages.items.len() as f32 * MESSAGE_HEIGHT;
    }
    rows(st, t) as f32 * row_height(t)
}
fn row_height(t: Tab) -> f32 {
    match t {
        Tab::Stash => 46.0,
        Tab::Todo => 36.0,
        Tab::Notes => 62.0,
        Tab::Lyrics => 40.0,
    }
}
pub fn ago(st: &State, utc: i64) -> String {
    let s = (super::bar::utc(st) - utc).max(0);
    match s {
        0..=59 => tr("now").into(),
        60..=3599 => format!("{} {}", s / 60, tr("min")),
        3600..=86399 => format!("{} {}", s / 3600, tr("h")),
        _ => smooth_core::i18n::plural((s / 86400) as u64, "day", "days"),
    }
}

const MESSAGE_HEIGHT: f32 = 66.0;

fn message_row(ui: &mut Ui, mut area: Rect, t: &smooth_core::store::MessageTask) {
    let (st, c, id) = (ui.st, ui.c, t.id);
    let mut top = area.cut_top(32.0);
    let check = top.cut_left(36.0);
    ui.spot(check, &t.text, 10.0, Act::Message(Command::Toggle(id))).role = Role::Toggle(t.done);
    if t.done {
        ui.p.fill(check.center(18.0, 18.0), 9.0, c.accent);
        ui.p.icon(g::CHECK, check, 11.0, c.on_accent);
    } else {
        ui.p.stroke(check.center(18.0, 18.0), 9.0, 1.5, c.faint);
    }
    ui.icon_button(top.cut_right(30.0), g::CLOSE, "删除待办", Act::Open(What::Menu(Menu::RemoveMessage(id))));
    if st.undo_message == Some(id) {
        ui.icon_button(top.cut_right(30.0), g::BACK, "撤销转换并取消提醒", Act::Message(Command::Undo(id)));
    }
    ui.icon_button(top.cut_right(30.0), g::EDIT, "编辑待办", Act::Message(Command::Edit(id)));
    ui.text(&t.text.replace('\n', " "), top, 13.0, 600, if t.done { c.faint } else { c.text });
    ui.spot(top, &t.text, 8.0, Act::Message(Command::Edit(id))).tip = Some(t.text.clone());
    area.cut_left(36.0);
    if !t.done {
        let time = t.due.map(|d| {
            let local = smooth_platform::util::to_local(d);
            let date = smooth_core::date::Date::of(local);
            let clock = st.clock(minutes(local));
            if date == st.today() { format!("{clock} 提醒") } else { format!("{}/{} {clock}", date.m, date.d) }
        }).unwrap_or_else(|| "修改时间".into());
        let button = area.cut_right(138.0).center(138.0, 28.0);
        ui.button(button, Some(g::CLOCK), &time, Kind::Quiet, Act::Open(What::Menu(Menu::Message(Target::Existing(id))))).tip = Some("修改时间".into());
    }
    ui.button(area.cut_right(104.0).center(102.0, 28.0), None, "查看原消息", Kind::Quiet, Act::Message(Command::Original(id))).tip = Some(t.original.body.clone());
    ui.text(&message_tasks::sender(t), area, 11.5, 400, c.dim);
}

pub fn body(ui: &mut Ui) {
    let (st, c) = (ui.st, ui.c);
    let Some(t) = tab(st) else { return };
    let mut a = ui.p.area();
    let h = row_height(t);
    match t {
        Tab::Stash => {
            for i in &st.stash.items {
                let mut r = a.cut_top(h);
                let hit = rect(r.x, r.y + 1.0, r.w, h - 2.0);
                let title = super::clips::title(i);
                let sub = if matches!(i.kind, StashKind::Code { .. }) { super::clips::about(i) } else { String::new() };
                let s = ui.spot(hit, &pair(tr("Copy"), &title), 12.0, Act::StashCopy(i.id));
                s.alt = Act::Open(What::Menu(Menu::Stash(i.id)));
                s.take = Some(i.id);
                r.cut_left(6.0);
                super::clips::tile(ui, i, r.cut_left(34.0).center(34.0, 34.0), 9.0);
                r.cut_left(10.0);
                ui.icon_button(r.cut_right(30.0).center(28.0, 28.0), g::CLOSE, tr("Delete"), Act::StashDelete(i.id));
                if i.pinned {
                    ui.p.icon(g::PIN, r.cut_right(20.0), 12.0, c.accent);
                }
                ui.right(&ago(st, i.at), r.cut_right(58.0), 11.5, 400, c.faint);
                r.cut_right(8.0);
                if sub.is_empty() {
                    ui.p.verbatim(|| ui.text(&title, r, 13.0, 400, c.text));
                } else {
                    ui.p.verbatim(|| ui.text(&title, rect(r.x, r.y + 5.0, r.w, 20.0), 14.0, 600, c.text));
                    ui.text(&sub, rect(r.x, r.y + 24.0, r.w, 16.0), 11.5, 400, c.dim);
                }
            }
            let [more, clear] = a.center(a.w.min(340.0), 28.0).columns(2, 8.0)[..] else { return };
            ui.button(more, None, tr("Show everything"), Kind::Quiet, Act::Open(What::Clips));
            ui.button(clear, None, tr("Clear everything"), Kind::Quiet, Act::StashClear);
        }
        Tab::Todo => {
            for t in &st.messages.items {
                message_row(ui, a.cut_top(MESSAGE_HEIGHT), t);
            }
            for (i, t) in st.todos.iter().enumerate() {
                let mut r = a.cut_top(h);
                let hit = rect(r.x, r.y + 1.0, r.w, h - 2.0);
                let s = ui.spot(hit, &t.text, 10.0, Act::TodoDone(i));
                s.role = Role::Toggle(t.done);
                r.cut_left(8.0);
                let b = r.cut_left(20.0).center(18.0, 18.0);
                if t.done {
                    ui.p.fill(b, 6.0, c.accent);
                    ui.p.icon(g::CHECK, b, 11.0, c.on_accent);
                } else {
                    ui.p.stroke(b, 6.0, 1.6, c.faint);
                }
                r.cut_left(10.0);
                ui.icon_button(r.cut_right(30.0).center(26.0, 26.0), g::CLOSE, tr("Delete"), Act::TodoDelete(i));
                ui.text(&t.text, r, 13.0, 400, if t.done { c.faint } else { c.text });
            }
        }
        Tab::Lyrics => {
            let Some(lyric) = st.lyric() else { return };
            let seek = st.track.as_ref().is_some_and(|t| t.can_seek);
            for (i, l) in st.lyrics.iter().flat_map(|l| l.iter()).enumerate() {
                let r = a.cut_top(h);
                let words = l.display();
                if i == lyric.index.unwrap_or(0) {
                    ui.out.centre = Some(r);
                }
                if seek {
                    ui.spot(r.inset(0.0, 1.0), words, 10.0, Act::Seek(l.at));
                }
                let area = r.inset(6.0, 0.0);
                let distance = i.abs_diff(lyric.index.unwrap_or(0));
                let size = if lyric.index == Some(i) { 21. } else { 18. };
                let width = if ui.p.sees(area) || distance == 0 { ui.p.measure(words, size, 600) } else { 0. };
                let size = if width > area.w { (size * area.w / width).max(14.) } else { size };
                if lyric.index == Some(i) {
                    let mut style = ui.verse_style(size, Align::Left, &lyric);
                    if c.edge.is_none() {
                        style.highlight = style.highlight.mix(c.text, 0.86);
                        style.text.color = c.text.alpha(if lyric.sung == 0 { 1. } else { 0.52 });
                    }
                    ui.out.verse = Some((area, words.into(), style));
                } else {
                    let color = if c.edge.is_some() { c.dim } else { c.text.alpha(if distance <= 1 { 0.49 } else { 0.32 }) };
                    ui.text(words, area, size, 600, color);
                }
            }
        }
        Tab::Notes => {
            let rows = st.note_rows();
            let height = |r: &NoteRow| h + super::note::height(&st.notes[r.i]);
            if let Some(first) = rows.iter().position(|r| r.open) {
                let before: f32 = rows[..first].iter().map(height).sum();
                let group: f32 = rows.iter().filter(|r| r.open).map(height).sum();
                ui.plate(rect(a.x, a.y + before + 1.0, a.w, group - 2.0), 12.0, c.card);
            }
            for row in rows {
                let n = &st.notes[row.i];
                let mut r = a.cut_top(h);
                if !n.controls.empty() {
                    super::note::controls(ui, n, a.cut_top(super::note::height(n)).inset(10.0, 0.0));
                }
                let hit = rect(r.x, r.y + 1.0, r.w, h - 2.0);
                let linked = st.message_for(n);
                let action = linked.map(|id| Act::Message(Command::Show(id))).or_else(|| {
                    message_tasks::eligible(n).then_some(Act::Open(What::Menu(Menu::Message(Target::New(n.id, n.at)))))
                });
                let s = ui.spot(hit, &pair(n.whole_sender(), format!("{}. {}", n.title, n.body)), 12.0, Act::NoteOpen(n.id));
                s.alt = action.clone().or_else(|| super::note::about(st, n, false)).unwrap_or(Act::None);
                r.cut_left(8.0);
                ui.sender(n, r.cut_left(34.0).center(32.0, 32.0));
                r.cut_left(10.0);
                let close = r.cut_right(30.0).center(28.0, 28.0);
                if row.open || row.behind.is_empty() {
                    ui.icon_button(close, g::CLOSE, tr("Dismiss"), Act::NoteDismiss(n.id));
                } else {
                    ui.icon_button(close, g::CLOSE, tr("Dismiss all"), Act::NotesDismiss(std::iter::once(n.id).chain(row.behind.iter().copied()).collect()));
                }
                let mut time = rect(r.right() - 82.0, r.y + 2.0, 82.0, 28.0);
                if let Some(act) = action {
                    let label = if linked.is_some() { "查看待办" } else { "转为待办" };
                    let glyph = if linked.is_some() { g::TODO } else { g::DOWN };
                    ui.p.icon(glyph, time.cut_right(22.0), 11.0, if linked.is_some() { c.accent } else { c.faint });
                    let button = ui.spot(rect(time.x, time.y, 82.0, time.h), label, 12.0, act.clone());
                    button.alt = act;
                    button.tip = Some(label.into());
                }
                ui.right(&ago(st, n.at), time, 11.5, 400, c.faint);
                ui.headline(&n.title, n.source.as_deref(), rect(r.x, r.y + 6.0, r.w - 86.0, 20.0), 13.0);
                let body = if n.body.is_empty() { n.app.clone() } else { n.body.replace('\n', " ") };
                let mut words = rect(r.x, r.y + 25.0, r.w, 32.0);
                if let Some(from) = row.group {
                    let b = words.cut_right(60.0);
                    let b = rect(b.x + 4.0, b.y + 3.0, 54.0, 24.0);
                    let label = if row.open { tr("Only the newest") } else { tr("Show all of them") };
                    ui.plate(b, 12.0, c.card);
                    ui.p.icon(if row.open { g::UP } else { g::DOWN }, rect(b.right() - 24.0, b.y, 20.0, b.h), 10.0, c.dim);
                    ui.right(&format!("+{}", row.behind.len()), rect(b.x, b.y, b.w - 26.0, b.h), 11.5, 600, c.dim);
                    ui.spot(b, label, 12.0, Act::Unfold(from)).detail = n.app.clone();
                }
                ui.p.text(&body, words, smooth_compose::TextStyle { size: 12.0, weight: 400, align: Align::Left, color: c.dim, wrap: true });
            }
        }
    }
}

/// `fixed`: so many weeks of the whole month, whatever is chosen for the panel of the pill.
fn calendar(ui: &mut Ui, mut a: Rect, events: usize, fixed: Option<usize>) {
    let (st, c) = (ui.st, ui.c);
    let (whole, weeks) = (fixed.is_some() || st.month, fixed.unwrap_or_else(|| weeks(st)));
    let today = st.today();
    ui.out.leaves = Some(rect(a.x, a.y, a.w, 34.0 + 22.0 + weeks as f32 * 40.0));
    let mut head = a.cut_top(34.0);
    let step = |n: i64| Act::Day(st.leaf(n, whole));
    ui.icon_button(head.cut_right(30.0).center(28.0, 28.0), g::RIGHT, tr("Later"), step(1));
    ui.icon_button(head.cut_right(30.0).center(28.0, 28.0), g::LEFT, tr("Earlier"), step(-1));
    if st.day != today {
        ui.button(head.cut_right(68.0).inset(2.0, 3.0), None, tr("Today"), Kind::Normal, Act::Day(today));
    }
    let title = st.month_year(st.day);
    let w = ui.p.measure(&title, 14.0, 600) + 34.0;
    let mut t = head.cut_left(w);
    if fixed.is_none() {
        ui.spot(t.inset(-4.0, 3.0), tr("Whole month"), 9.0, Act::Month).role = Role::Toggle(st.month);
        ui.p.icon(if st.month { g::UP } else { g::DOWN }, t.cut_right(20.0), 10.0, c.dim);
        head.cut_left(8.0);
    }
    ui.text(&title, t, 14.0, 600, c.text);
    // What the chosen day is called in the second calendar, if that fits.
    if let Some(d) = st.second(st.day).filter(|d| ui.p.measure(&d.full, 12.0, 400) <= head.w) {
        ui.text(&d.full, head, 12.0, 400, c.faint);
    }

    let (from, len) = st.month_of(st.day);
    let first = if whole { from } else { st.day }.week_start(st.first_day());
    let names = a.cut_top(22.0).columns(7, 4.0);
    for (i, r) in names.into_iter().enumerate() {
        ui.center(weekday_short(first.add(i as i64).weekday()).trim_end_matches('.'), r, 11.5, 400, c.faint);
    }
    for week in 0..weeks {
        for (i, r) in a.cut_top(40.0).inset(0.0, 1.0).columns(7, 4.0).into_iter().enumerate() {
            let d = first.add((week * 7 + i) as i64);
            let on = d == st.day;
            let q = r.center(36.0, 36.0);
            if on {
                ui.p.fill(q, 12.0, c.accent);
            } else if d == today {
                ui.p.stroke(q, 12.0, 1.5, c.accent);
            }
            let col = if on {
                c.on_accent
            } else if whole && !(0..len).contains(&(d.days() - from.days())) {
                c.faint
            } else {
                c.text
            };
            let mut number = rect(q.x, q.y - 1.0, q.w, q.h - 4.0);
            let mut dots = q.bottom() - 6.5;
            let mut detail = String::new();
            // The day of the second calendar goes between the two, so that the month needs no more room.
            if let Some(o) = st.second(d) {
                number.y -= 4.5;
                dots += 2.5;
                let color = if on || col == c.faint {
                    col
                } else if o.marked(st.cfg.general.second_calendar) {
                    c.accent
                } else {
                    c.dim
                };
                // The first of a month says which one it is.
                let short = if o.first() && ui.p.measure(&o.title, 9.0, 400) <= r.w { &o.title } else { &o.number };
                ui.center(short, rect(r.x, q.y + 18.0, r.w, 12.0), 9.0, 400, color);
                detail = o.full.clone();
            }
            ui.center(&st.day_number(d), number, 13.5, 600, col);
            let n = st.count(d, 3);
            for k in 0..n {
                ui.p.circle(q.cx() + (k as f32 - (n as f32 - 1.0) / 2.0) * 5.0, dots, 1.7, if on { c.on_accent } else { c.accent });
            }
            let spot = ui.spot(q, &st.long_date(d), 12.0, Act::Day(d));
            spot.role = Role::Radio(on);
            spot.detail = detail;
        }
    }
    a.cut_top(8.0);
    let list = a.cut_top(events as f32 * EVENT);
    match st.agenda(st.day).len() {
        0 => ui.text(tr("Nothing planned"), list.inset(4.0, 0.0), 13.0, 400, c.dim),
        n => ui.out.day = Some((list, n as f32 * EVENT)),
    }
    a.cut_top(8.0);
    let hint = if st.day == today { tr("Add to today: lunch 13:00") } else { tr("Add to this day: lunch 13:00") };
    ui.field(a.cut_top(40.0), Field::Agenda, hint, Some(g::ADD), 13.0);
}

/// Where a row of the list of the day is.
pub fn day_row(w: f32, i: usize) -> Rect {
    rect(0.0, i as f32 * EVENT, w, EVENT)
}
/// The list of the day, which scrolls when it is long.
pub fn day(ui: &mut Ui) {
    let (st, c, w) = (ui.st, ui.c, ui.p.area().w);
    let list = st.agenda(st.day);
    let times: Vec<(bool, String)> = list
        .iter()
        .map(|(start, end, _, _, own, _)| match part(*start, *end, st.day) {
            Part::Whole => (true, tr("All day").into()),
            // One of your own without a time is kept at midnight.
            Part::From(0) if own.is_some() => (true, tr("All day").into()),
            Part::From(m) => (false, st.clock(m)),
            Part::Until(m) => (false, format!("– {}", st.clock(m))),
        })
        .collect();
    // The titles stay in line, also behind a long time.
    let wide = times.iter().map(|t| ui.p.measure(&t.1, 12.5, 600) + 8.0).fold(62.0, f32::max);
    for (i, ((_, end, title, place, own, link), (all_day, when))) in list.iter().zip(&times).enumerate() {
        let mut r = day_row(w, i).inset(0.0, 2.0);
        ui.plate(r, 11.0, c.card);
        let past = st.day < st.today() || !all_day && *end < st.now;
        ui.p.fill(rect(r.x + 7.0, r.y + 8.0, 3.0, r.h - 16.0), 1.5, if past { c.faint } else { c.accent });
        r.cut_left(18.0);
        ui.text(when, r.cut_left(wide), 12.5, 600, c.dim);
        if let Some(k) = own {
            ui.icon_button(r.cut_right(32.0).center(26.0, 26.0), g::CLOSE, tr("Delete"), Act::EventDelete(*k));
        }
        if let Some(link) = link.as_ref().filter(|_| !past) {
            let w = ui.p.measure(tr("Join"), 12.5, 600) + 22.0;
            ui.button(r.cut_right(w + 5.0).center(w, 26.0), None, tr("Join"), Kind::Normal, Act::Join(link.clone())).detail = title.clone();
            r.cut_right(6.0);
        }
        let w = ui.p.measure(title, 13.0, 400).min(r.w);
        ui.text(title, r, 13.0, 400, if past { c.dim } else { c.text });
        if !place.is_empty() && r.w - w > 60.0 {
            ui.text(place, rect(r.x + w + 10.0, r.y, r.w - w - 18.0, r.h), 12.0, 400, c.faint);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::{screen, state, Easel};
    use smooth_core::config::Edge;
    use smooth_platform::notify::Note;

    #[test]
    fn player_emphasizes_the_current_line_and_fits_long_lyrics() {
        let easel = Easel::new();
        let mut st = state();
        st.cfg.pill.lyrics = true;
        st.tab = Tab::Lyrics;
        let mut track = crate::state::tests::track("cloudmusic.exe", false);
        track.position = 3.;
        st.track = Some(track);
        let mut sizes = vec![];
        for words in ["甲乙", "这是一行需要缩小字号才能在播放器中完整显示的长歌词"] {
            st.lyrics = Some(smooth_core::lyrics::parse(&format!("[00:00]前奏\n[00:02]{words}\n[00:08]尾声")).into());
            let panel = easel.draw(&st, screen(1080.), player_size(&st), draw_player);
            let list = panel.body.unwrap().0;
            assert_eq!(list.h, 5. * row_height(Tab::Lyrics));
            let out = easel.draw(&st, screen(1080.), (list.w, list.h), body);
            let (area, text, style) = out.verse.unwrap();
            assert_eq!(text, words);
            assert_eq!(area.cy(), out.centre.unwrap().cy());
            assert_eq!(style.text.weight, 600);
            assert!(style.highlight.a > style.text.color.a);
            sizes.push(style.text.size);
        }
        assert_eq!(sizes[0], 21.);
        assert!((14.0..sizes[0]).contains(&sizes[1]));
    }

    #[test]
    fn lyric_list_keeps_the_pause_and_seeks_to_the_line_start() {
        let easel = Easel::new();
        let mut st = state();
        st.cfg.pill.lyrics = true;
        st.tab = Tab::Lyrics;
        let mut t = crate::state::tests::track("cloudmusic.exe", false);
        t.position = 3.;
        st.track = Some(t);
        st.lyrics = Some(smooth_core::lyrics::parse("[00:00]♪\n[00:02]甲乙\n[00:06]").into());
        let out = easel.draw(&st, screen(1080.), (420., 200.), body);
        let rows = out
            .spots
            .iter()
            .filter_map(|s| match s.act {
                Act::Seek(t) => Some((s.label.as_str(), t)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(rows, [("...", 0.), ("甲乙", 2.), ("...", 6.)]);
        assert_eq!(out.centre.unwrap().y, row_height(Tab::Lyrics));
        assert_eq!(st.lyric().unwrap().sung, 3);
    }

    #[test]
    fn homepod_player_shifts_progress_and_lyrics_but_keeps_seek_times() {
        use smooth_core::lyrics::Line;
        use smooth_platform::homepod::{Phase, Scene};
        let easel = Easel::new();
        let mut st = state();
        st.cfg.pill.lyrics = true;
        st.tab = Tab::Lyrics;
        st.homepod.cfg.selected.push("speaker".into());
        st.homepod.cfg.scene = Scene::Music;
        st.homepod.phase = Phase::Playing;
        st.lyrics = Some([10., 20.].map(|at| Line::new(at, &at.to_string())).into());
        let mut t = crate::state::tests::track("player.exe", true);
        t.position = 20.1;
        st.track = Some(t);
        assert_eq!(st.lyric().unwrap().index, Some(0));
        let ctx = screen(1080.);
        let slider = |st: &State, delay: f64| {
            let t = st.track.as_ref().unwrap();
            let low = ((t.now() - delay) / t.duration) as f32;
            let out = easel.draw(st, ctx, player_size(st), draw_player);
            let value = out.spots.iter().find(|s| matches!(s.act, Act::Slide(Slide::Seek))).unwrap().value;
            assert!((low..=((t.now() - delay) / t.duration) as f32).contains(&value));
        };
        slider(&st, 0.532);
        let out = easel.draw(&st, ctx, (420., 200.), body);
        assert!(out.spots.iter().any(|s| matches!(s.act, Act::Seek(20.0))));
        st.homepod.phase = Phase::Computer;
        assert_eq!(st.lyric().unwrap().index, Some(1));
        slider(&st, 0.);
    }

    #[test]
    fn home_update_keeps_one_slot_for_checking_current_and_download() {
        use smooth_core::config::{Animations, Saving};
        use smooth_core::release::{Release, Version};

        let easel = Easel::new();
        let mut st = state();
        st.cfg.look.animations = Animations::On;
        st.cfg.look.saving = Saving::Never;
        let ctx = screen(1080.0);
        let paint = |st: &State| easel.draw(st, ctx, size(st, ctx), draw);
        let idle = paint(&st);
        let slot = idle.spots.iter().find(|s| matches!(s.act, Act::LookForUpdate)).unwrap();
        let settings = idle.spots.iter().find(|s| matches!(s.act, Act::Open(What::Settings(Page::General)))).unwrap();
        assert!(slot.r.right() <= settings.r.x);
        assert_eq!(slot.tip.as_deref(), Some(tr("Look for a new one")));
        let button = |out: &Out| {
            assert!(out.spots.iter().any(|s| s.r == settings.r && matches!(s.act, Act::Open(What::Settings(Page::General)))));
            out.spots.iter().find(|s| s.r == slot.r).unwrap().clone()
        };

        assert!(st.update.begin_check());
        assert!(!st.update.begin_check());
        let looking = paint(&st);
        assert!(matches!(button(&looking).act, Act::None));
        assert!(looking.sprites.iter().any(|s| s.r == slot.r && matches!(s.draw, Drawn::Refresh(_))));
        st.cfg.look.saving = Saving::Always;
        assert!(paint(&st).sprites.is_empty());
        st.cfg.look.saving = Saving::Never;
        st.cfg.look.animations = Animations::Off;
        assert!(paint(&st).sprites.is_empty());

        st.update.stage = Stage::Rest;
        st.update.finish_check(true, true);
        assert_eq!(button(&paint(&st)).label, tr("Looking for a new version…"));
        st.update.finish_check(true, false);
        assert_eq!(button(&paint(&st)).label, tr("This is the newest version"));
        st.update.clear_check();
        assert!(matches!(button(&paint(&st)).act, Act::LookForUpdate));

        let version = Version(Version::own().0 + 1, 0, 0);
        st.update.release = Some(Release { version, notes: vec![], url: String::new(), size: 1, sum: String::new(), page: String::new() });
        let download = button(&paint(&st));
        assert!(matches!(download.act, Act::Open(What::Update)));
        assert!(download.tip.unwrap().contains(&version.to_string()));
    }

    #[test]
    fn home_update_requires_success_from_each_requested_source() {
        let mut u = Update::default();
        u.finish_check(true, false);
        assert_eq!(u.check, CheckFeedback::Idle);
        for custom_ok in [true, false] {
            assert!(u.begin_check());
            u.clear_check();
            assert_eq!(u.check, CheckFeedback::Waiting);
            u.finish_check(custom_ok, false);
            assert!(u.checking());
            u.stage = Stage::Rest;
            u.finish_check(true, false);
            assert_eq!(u.check, if custom_ok { CheckFeedback::Current } else { CheckFeedback::Idle });
        }
        assert!(u.begin_check());
        u.stage = Stage::Failed("offline".into());
        u.finish_check(true, false);
        assert_eq!(u.check, CheckFeedback::Idle);
        assert!(u.begin_check());
        u.stage = Stage::Fetching(0.5);
        u.finish_check(false, false);
        assert!(!u.begin_check());
        assert_eq!(u.check, CheckFeedback::Idle);
    }

    fn notes(n: u32) -> Vec<Note> {
        (1..=n)
            .map(|id| Note {
                id,
                app: "Mail".into(),
                aumid: String::new(),
                title: "Hi".into(),
                body: String::new(),
                at: 0,
                face: None,
                click: None,
                source: None,
                tray: None,
                controls: Default::default(),
                asks: false,
            })
            .collect()
    }

    #[test]
    fn message_task_menu_skips_codes_and_reminder_buttons_fit() {
        let easel = Easel::new();
        let mut st = state();
        st.tab = Tab::Notes;
        st.notes = notes(2);
        st.notes[1].body = "验证码 123456".into();
        let ctx = screen(1080.);
        let list = easel.draw(&st, ctx, (404., list_height(&st, Tab::Notes)), body);
        assert_eq!(list.spots.iter().filter(|s| matches!(s.act, Act::Open(What::Menu(Menu::Message(_))))).count(), 1);
        assert!(list.spots.iter().any(|s| matches!(s.alt, Act::Open(What::Menu(Menu::Message(Target::New(1, _)))))));
        st.toast = Some(Toast { note: st.notes[0].clone(), to: To::Message(7), until: std::time::Instant::now() + std::time::Duration::from_secs(30) });
        let size = (super::super::note::W, super::super::bar::pill_height(&st, 1));
        for out in [easel.draw(&st, ctx, size, super::super::note::draw), easel.draw(&st, ctx, size, |ui| super::super::bar::draw(ui, smooth_core::config::Island::Pill))] {
            for label in ["已完成", "稍后提醒", "查看"] {
                assert!(out.spots.iter().any(|s| s.label == label && s.r.right() <= size.0 && s.r.bottom() <= size.1), "{label}");
            }
        }
    }

    #[test]
    fn replies_and_buttons_are_part_of_the_smooth_notification() {
        let easel = Easel::new();
        let ctx = screen(1080.0);
        let mut st = state();
        st.tab = Tab::Notes;
        st.notes = notes(2);
        st.notes[0].controls = smooth_core::toast::controls(
            r#"<toast><actions><input id="reply" type="text" placeHolderContent="回复"/><action content="发送" arguments="reply" hint-inputId="reply"/></actions></toast>"#,
            &[],
        );
        st.notes[1].controls = smooth_core::toast::controls(r#"<toast><actions><action content="接受" arguments="accept"/><action content="拒绝" arguments="reject"/></actions></toast>"#, &[]);
        let h = list_height(&st, Tab::Notes);
        assert!(h > 2.0 * row_height(Tab::Notes));
        let list = easel.draw(&st, ctx, (404.0, h), body);
        let send = list.spots.iter().find(|x| matches!(x.act, Act::NoteAction(1, 0))).unwrap();
        let reply = list.spots.iter().find(|x| matches!(x.act, Act::Field(Field::Reply(1, 0)))).unwrap();
        let next = list.spots.iter().find(|x| matches!(x.act, Act::NoteOpen(2))).unwrap();
        assert!(reply.r.right() <= send.r.x && send.r.bottom() <= next.r.y);
        assert_eq!(list.spots.iter().filter(|x| matches!(x.act, Act::NoteAction(2, _))).count(), 2);
        st.toast = Some(Toast { note: st.notes[0].clone(), to: To::Sender, until: std::time::Instant::now() + std::time::Duration::from_secs(30) });
        let size = (super::super::note::W, 62.0 + super::super::note::height(&st.notes[0]));
        let card = easel.draw(&st, ctx, size, super::super::note::draw);
        let pill = easel.draw(&st, ctx, size, |ui| super::super::bar::draw(ui, smooth_core::config::Island::Pill));
        for out in [card, pill] {
            assert!(out.spots.iter().any(|x| matches!(x.act, Act::Field(Field::Reply(1, 0)))));
            assert!(out.spots.iter().any(|x| matches!(x.act, Act::NoteAction(1, 0)) && x.r.right() <= size.0 && x.r.bottom() <= size.1));
        }
        st.reply = st.toast.take();
        st.toast = Some(Toast { note: st.notes[1].clone(), to: To::Sender, until: std::time::Instant::now() + std::time::Duration::from_secs(30) });
        let pinned = easel.draw(&st, ctx, size, super::super::note::draw);
        assert!(pinned.spots.iter().any(|x| matches!(x.act, Act::Field(Field::Reply(1, 0)))));
        assert!(!pinned.spots.iter().any(|x| matches!(x.act, Act::NoteAction(2, _))));
        assert!(st.pill(1) != Pill::Toast && st.card(1).is_none());
    }
    #[test]
    fn many_notifications_do_not_push_the_button_to_clear_them_out_of_sight() {
        let easel = Easel::new();
        let mut st = state();
        st.tab = Tab::Notes;
        let clear = |out: &Out| out.spots.iter().find(|s| matches!(s.act, Act::NotesClear)).map(|s| s.r);
        let ctx = screen(1080.0);
        assert!(clear(&easel.draw(&st, ctx, size(&st, ctx), draw)).is_none(), "nothing to clear");
        st.notes = notes(5);
        let out = easel.draw(&st, ctx, size(&st, ctx), draw);
        let (list, total) = out.body.unwrap();
        assert!(clear(&out).unwrap().y >= list.bottom());
        assert!(clear(&easel.draw(&st, ctx, (list.w, total), body)).is_none(), "one is enough");
    }
    #[test]
    fn older_ones_of_a_sender_wait_behind_the_newest() {
        let easel = Easel::new();
        let (ctx, mut st) = (screen(1080.0), state());
        st.tab = Tab::Notes;
        st.notes = notes(5);
        assert_eq!(st.note_rows().len(), 5, "one sender needs no group");
        st.notes[1].app = "Clock".into();
        let shown = |st: &State| easel.draw(st, ctx, (420.0, 400.0), body).spots.iter().filter_map(|s| if let Act::NoteOpen(id) = s.act { Some(id) } else { None }).collect::<Vec<_>>();
        assert_eq!(shown(&st), [1, 2]);
        let all = easel.draw(&st, ctx, (420.0, 400.0), body).spots.into_iter().find_map(|s| if let Act::NotesDismiss(ids) = s.act { Some(ids) } else { None });
        assert_eq!(all, Some(vec![1, 3, 4, 5]), "what cannot be seen goes as well");
        st.unfolded = st.note_rows()[0].group.clone();
        assert_eq!(shown(&st), [1, 3, 4, 5, 2]);
    }
    #[test]
    fn a_typed_time_has_one_button_to_start_it() {
        let easel = Easel::new();
        let (ctx, mut st) = (screen(1080.0), state());
        st.drafts.insert(Field::Timer, smooth_core::edit::TextBox::new("1h 30"));
        let out = easel.draw(&st, ctx, size(&st, ctx), draw);
        let buttons: Vec<_> = out.spots.iter().filter(|s| s.label == tr("Set a timer") && s.role != Role::Field).map(|s| &s.act).collect();
        assert!(matches!(buttons[..], [Act::Submit(Field::Timer)]), "{} buttons", buttons.len());
    }
    #[test]
    fn the_list_grows_with_what_waits_in_it() {
        let mut st = state();
        let list = |st: &State, h: f32| parts(st, screen(h)).list.unwrap();
        let few = size(&st, screen(1080.0)).1;
        assert_eq!(list(&st, 1080.0), LIST);
        st.notes = notes(5);
        let five = 5.0 * row_height(Tab::Notes) + 34.0;
        assert_eq!((list(&st, 1080.0), size(&st, screen(1080.0)).1), (five, few + five - LIST));
        st.tab = Tab::Notes;
        assert_eq!(list(&st, 1080.0), five, "the tabs stay where they are, whichever is chosen");
        st.notes = notes(40);
        assert_eq!(list(&st, 1080.0), LIST_MOST);
        assert_eq!(list(&st, 680.0), LIST, "a low screen keeps it as it was");
    }
    #[test]
    fn every_event_of_a_full_day_can_be_reached() {
        let easel = Easel::new();
        let mut st = state();
        st.own = (8..15).map(|h| smooth_core::store::OwnEvent { title: "Lunch".into(), start: st.day.at(h * 60) }).collect();
        let ctx = screen(1080.0);
        let (list, total) = easel.draw(&st, ctx, size(&st, ctx), draw).day.unwrap();
        assert_eq!((list.h, total), (4.0 * EVENT, 7.0 * EVENT));
        let rows = easel.draw(&st, ctx, (list.w, total), day).spots;
        assert_eq!(rows.iter().filter(|s| matches!(s.act, Act::EventDelete(_))).count(), 7);
    }
    #[test]
    fn the_month_of_the_clock_keeps_its_height() {
        let easel = Easel::new();
        let mut st = state();
        for h in [1080.0, 617.0, 540.0] {
            let ctx = screen(h);
            // Four, five and six weeks.
            let tall: Vec<f32> = [(2027, 2), (2026, 9), (2026, 8)]
                .map(|(y, m)| {
                    st.day = smooth_core::date::Date::new(y, m, 1);
                    month_size(&st, ctx).1
                })
                .into();
            assert!(tall.iter().all(|t| *t == tall[0] && *t <= crate::layout::room(&st, ctx)), "{tall:?} on {h}");
            let out = easel.draw(&st, ctx, month_size(&st, ctx), month);
            assert_eq!(out.spots.iter().filter(|s| matches!(s.role, Role::Radio(_))).count(), 42);
            assert!(out.spots.iter().any(|s| matches!(s.act, Act::Field(Field::Agenda)) && s.r.bottom() <= tall[0]));
        }
    }
    #[test]
    fn a_new_event_can_be_typed_on_a_low_screen() {
        let easel = Easel::new();
        let mut st = state();
        // Six weeks, and more on that day than is ever shown.
        st.day = smooth_core::date::Date::new(2026, 8, 14);
        st.own = (8..14).map(|h| smooth_core::store::OwnEvent { title: "Lunch".into(), start: st.day.at(h * 60) }).collect();
        st.track = Some(smooth_platform::media::Track {
            netease: None,
            app: String::new(),
            title: "Song".into(),
            artist: String::new(),
            cover: None,
            playing: false,
            position: 0.0,
            duration: 60.0,
            at: std::time::Instant::now(),
            can_next: false,
            can_prev: false,
            can_seek: false,
            source: Some(0),
            sources: 1,
        });
        // 1080 lines at 100, 125, 150, 175 and 200 %, and a small laptop.
        for h in [1080.0, 864.0, 768.0, 720.0, 617.0, 540.0] {
            for (month, floating, edge) in [false, true].into_iter().flat_map(|m| [(m, false, Edge::Bottom), (m, true, Edge::Bottom), (m, false, Edge::Left)]) {
                (st.month, st.cfg.bar.floating_panels, st.cfg.bar.edge) = (month, floating, edge);
                let ctx = screen(h);
                assert!(month || !crowded_out(&st, ctx), "only the month takes the place of the list");
                if !month && h < 730.0 {
                    continue;
                }
                let (w, tall) = size(&st, ctx);
                let field = easel.draw(&st, ctx, (w, tall), draw).spots.into_iter().find(|s| matches!(s.act, Act::Field(Field::Agenda))).unwrap().r;
                let room = crate::layout::room(&st, ctx);
                // Beside a floating bar the lowest screen cuts a little of its edge.
                assert!(field.h >= 36.0 && field.bottom() <= tall && field.bottom() - 8.0 <= room, "{field:?} in {tall} of {room} on {h}, month: {month}");
            }
        }
    }
}
