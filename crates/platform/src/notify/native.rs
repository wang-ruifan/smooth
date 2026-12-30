//! 调用 Windows 横幅和通知中心的正文操作。
use super::Note;
use crate::{util, wins};
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetForegroundWindow, IsWindowVisible};

type Element = IUIAutomationElement;
const CENTER: &str = "ms-actioncenter:";

/// 忽略系统排版添加的换行和空白。
fn same(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

/// 核对同一应用中重复通知的位置，避免误点另一条消息。
struct Target<'a> {
    note: &'a Note,
    repeated: bool,
    rank: usize,
    count: usize,
}

impl<'a> Target<'a> {
    fn new(note: &'a Note, current: &[Note]) -> Option<Self> {
        if note.id == 0 || (note.title.trim().is_empty() && note.body.trim().is_empty()) {
            return None;
        }
        // 兼容未注册显示名称的桌面应用，要求标题和正文在系统列表中唯一。
        let unnamed = note.app.trim().is_empty();
        if unnamed && (note.title.trim().is_empty() || note.body.trim().is_empty()) {
            return None;
        }
        let mut group: Vec<_> = current.iter().filter(|n| unnamed || same(&n.app, &note.app)).collect();
        group.sort_by_key(|n| std::cmp::Reverse((n.at, n.id)));
        let rank = group.iter().position(|n| n.id == note.id && n.at == note.at && n.aumid == note.aumid && n.click == note.click && n.title == note.title && n.body == note.body)? + 1;
        let repeated = group.iter().any(|n| n.id != note.id && same(&n.title, &note.title) && same(&n.body, &note.body));
        if repeated && (unnamed || group.iter().any(|n| n.aumid != note.aumid)) {
            return None;
        }
        Some(Self { note, repeated, rank, count: group.len() })
    }

    fn matches(&self, sender: &str, title: &str, body: &str) -> bool {
        self.sender(sender) && same(title, &self.note.title) && same(body, &self.note.body)
    }

    fn sender(&self, sender: &str) -> bool {
        self.note.app.trim().is_empty() || same(sender, &self.note.app)
    }

    fn position(&self, rank: usize, count: usize) -> bool {
        // 允许系统给满组的 20 条通知附加一个折叠项。
        self.rank == rank && (self.count == count || (self.count == 20 && count == 21))
    }
}

/// 仅查询系统通知宿主，跳过已经收起的窗口。
fn hosts() -> Vec<HWND> {
    let mut out = Vec::new();
    let mut prev = None;
    while let Ok(h) = unsafe { FindWindowExW(None, prev, w!("Windows.UI.Core.CoreWindow"), None) } {
        prev = Some(h);
        if unsafe { IsWindowVisible(h).as_bool() } && !wins::cloaked(h) && util::process_path(wins::pid(h)).is_some_and(|p| util::file_stem(&p).eq_ignore_ascii_case("ShellExperienceHost")) {
            out.push(h);
        }
    }
    out
}

struct Shell(IUIAutomation2);

impl Shell {
    fn new() -> Result<Self> {
        unsafe {
            let ui: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            ui.SetConnectionTimeout(500)?;
            ui.SetTransactionTimeout(2000)?;
            Ok(Self(ui))
        }
    }

    fn find(&self, parent: &Element, id: &str, scope: TreeScope) -> Option<Element> {
        unsafe {
            let by_id = self.0.CreatePropertyCondition(UIA_AutomationIdPropertyId, &id.into()).ok()?;
            parent.FindFirst(scope, &by_id).ok()
        }
    }

    fn children(&self, parent: &Element, class: &str) -> Result<Vec<Element>> {
        unsafe {
            let by_class = self.0.CreatePropertyCondition(UIA_ClassNamePropertyId, &class.into())?;
            let all = parent.FindAll(TreeScope_Children, &by_class)?;
            (0..all.Length()?).map(|i| all.GetElement(i)).collect()
        }
    }

    fn text(&self, item: &Element, id: &str) -> String {
        self.find(item, id, TreeScope_Children).and_then(|e| unsafe { e.CurrentName().ok() }).map(|s| s.to_string()).unwrap_or_default()
    }

    fn root(&self, id: &str) -> Option<(HWND, Element)> {
        hosts().into_iter().find_map(|h| {
            let root = unsafe { self.0.ElementFromHandle(h).ok()? };
            Some((h, self.find(&root, id, TreeScope_Descendants)?))
        })
    }

    fn banner(&self, target: &Target) -> Option<Element> {
        if target.repeated {
            return None;
        }
        let (_, viewer) = self.root("ToastCenterScrollViewer")?;
        let mut items =
            self.children(&viewer, "FlexibleToastView").ok()?.into_iter().filter(|item| target.matches(&self.text(item, "SenderName"), &self.text(item, "Title"), &self.text(item, "MessageText")));
        let item = items.next()?;
        items.next().is_none().then_some(item)
    }

    /// 只展开对应应用分组，逐屏查找 Windows 延迟加载的通知。
    fn row(&self, list: &Element, target: &Target) -> Result<Option<Element>> {
        let scroll = unsafe { list.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) }.ok();
        let start = Instant::now();
        if let Some(scroll) = &scroll {
            if unsafe { scroll.CurrentVerticalScrollPercent()? } > 0.0 {
                unsafe { scroll.SetScrollPercent(-1.0, 0.0)? };
                sleep(Duration::from_millis(60));
            }
        }
        let mut expanded = false;
        let mut previous = None;
        'page: while start.elapsed() < Duration::from_millis(1500) {
            for group in self.children(list, "ListViewHeaderItem")? {
                let sender = self.text(&group, "Title");
                if !target.sender(&sender) {
                    continue;
                }
                for item in self.children(&group, "ListViewItem")? {
                    if !target.matches(&sender, &self.text(&item, "Title"), &self.text(&item, "Content")) {
                        continue;
                    }
                    let number = |id| unsafe { item.GetCurrentPropertyValue(id).ok().and_then(|v| i32::try_from(&v).ok()).unwrap_or(0).max(0) as usize };
                    if !target.repeated || target.position(number(UIA_PositionInSetPropertyId), number(UIA_SizeOfSetPropertyId)) {
                        return Ok(Some(item));
                    }
                }
                if !expanded && !target.note.app.trim().is_empty() {
                    let pattern = unsafe { group.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)? };
                    if unsafe { pattern.CurrentExpandCollapseState()? } == ExpandCollapseState_Collapsed {
                        unsafe { pattern.Expand()? };
                        expanded = true;
                        sleep(Duration::from_millis(80));
                        continue 'page;
                    }
                }
            }
            let Some(scroll) = &scroll else { break };
            let pct = unsafe { scroll.CurrentVerticalScrollPercent()? };
            if !(0.0..100.0).contains(&pct) || previous == Some(pct) {
                break;
            }
            previous = Some(pct);
            unsafe { scroll.Scroll(ScrollAmount_NoAmount, ScrollAmount_LargeIncrement)? };
            sleep(Duration::from_millis(60));
        }
        Ok(None)
    }

    fn center(&self, target: &Target) -> bool {
        let mut center = self.root("NotificationCenterGrid");
        let opened = center.is_none();
        if opened && !util::open(CENTER) {
            return false;
        }
        let start = Instant::now();
        let mut host = None;
        while start.elapsed() < Duration::from_secs(2) {
            if let Some((h, grid)) = center.take() {
                if opened && host.is_none() {
                    // 等待系统完成展开动画，避免点击被动画吞掉。
                    sleep(Duration::from_millis(300));
                }
                host = Some(h);
                if let Some(list) = self.find(&grid, "MainListView", TreeScope_Descendants) {
                    if let Ok(Some(item)) = self.row(&list, target) {
                        return invoke(&item, target);
                    }
                }
            } else if host.is_some() {
                // 停止操作已经收起的通知中心。
                return false;
            }
            // 等待刚到达的通知加入分组。
            sleep(Duration::from_millis(80));
            center = self.root("NotificationCenterGrid");
        }
        if opened && center.is_some_and(|(h, _)| Some(h) == host && unsafe { GetForegroundWindow() } == h && !wins::cloaked(h)) {
            util::open(CENTER);
        }
        false
    }
}

/// 只调用整条通知，禁止调用子按钮。
fn invoke(item: &Element, target: &Target) -> bool {
    let Ok(action) = (unsafe { item.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) }) else { return false };
    if unsafe { action.Invoke() }.is_ok() {
        return true;
    }
    // 避免系统执行点击后销毁控件，导致重复转发。
    let note = target.note;
    super::read(std::slice::from_ref(note)).is_some_and(|rows| !rows.iter().any(|n| n.id == note.id && n.aumid == note.aumid && n.at == note.at))
}

pub(super) fn activate(note: &Note, current: &[Note], direct: impl FnOnce() -> bool) -> super::Activation {
    use super::Activation::*;
    if !current.iter().any(|n| n.id == note.id && n.aumid == note.aumid && n.at == note.at && n.click == note.click) {
        return Unavailable;
    }
    let target = Target::new(note, current);
    let shell = target.as_ref().and_then(|_| Shell::new().ok());
    let lookup = shell.as_ref().zip(target.as_ref());
    if lookup.is_some_and(|(ui, t)| ui.banner(t).is_some_and(|item| invoke(&item, t))) {
        Windows
    } else if direct() {
        Delivered
    } else if lookup.is_some_and(|(ui, t)| ui.center(t)) {
        Windows
    } else {
        Unavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smooth_core::toast::{Click, CODEX};

    fn note(id: u32, app: &str, aumid: &str) -> Note {
        Note {
            id,
            app: app.into(),
            aumid: aumid.into(),
            title: "进度".into(),
            body: "处理\n完成".into(),
            at: 100,
            face: None,
            click: Some(Click::Tell(format!("type=click&tag={id}"))),
            source: None,
            tray: None,
            asks: false,
        }
    }

    #[test]
    fn codex_and_dingtalk_use_their_own_notification_body() {
        let all = [note(1, "ChatGPT", CODEX), note(2, "钉钉", "ali.dingtalk.release")];
        for n in &all {
            let target = Target::new(n, &all).unwrap();
            assert!(!target.repeated);
            assert!(target.matches(&n.app, "进度", "处理\r\n完成"));
            assert!(!target.matches("其他", "进度", "处理\n完成"));
            assert!(!target.matches(&n.app, "进度", "处理"));
            assert!(!target.matches(&n.app, "进度", "关闭"));
        }
    }

    #[test]
    fn unnamed_desktop_senders_require_a_unique_full_message() {
        let item = note(11, "", "ali.dingtalk.release");
        let target = Target::new(&item, std::slice::from_ref(&item)).unwrap();
        assert!(target.matches("钉钉", "进度", "处理\n完成"));
        assert!(Target::new(&item, &[item.clone(), note(12, "ChatGPT", CODEX)]).is_none());
    }

    #[test]
    fn codex_repeated_messages_require_the_original_position() {
        let mut all = [note(10, "ChatGPT", CODEX), note(11, "ChatGPT", CODEX)];
        let first = Target::new(&all[0], &all).unwrap();
        assert!(first.repeated);
        assert!(!first.position(0, 0));
        assert!(!first.position(1, 2));
        assert!(!first.position(2, 3));
        assert!(first.position(2, 2));
        all[1].aumid = "Other.App".into();
        assert!(Target::new(&all[0], &all).is_none());
    }

    #[test]
    fn full_groups_allow_the_extra_windows_row_but_keep_the_exact_index() {
        let all: Vec<_> = (1..=20).map(|i| note(i, "ChatGPT", CODEX)).collect();
        let target = Target::new(&all[0], &all).unwrap();
        assert!(target.position(20, 21));
        assert!(!target.position(19, 21));
        assert!(!target.position(20, 19));
    }

    #[test]
    fn reject_missing_or_replaced_notifications() {
        let n = note(1, "钉钉", "ali.dingtalk.release");
        assert_eq!(activate(&n, &[], || panic!("禁止转发过期点击")), super::super::Activation::Unavailable);
        assert!(Target::new(&n, &[]).is_none());
        for changed in [Note { at: 101, ..n.clone() }, Note { id: 2, ..n.clone() }, Note { click: Some(Click::Named("new".into())), ..n.clone() }, Note { body: "新消息".into(), ..n.clone() }] {
            assert!(Target::new(&n, &[changed]).is_none());
        }
    }

    #[test]
    #[ignore = "需要交互式 Windows 桌面、当前 Codex 对话和本机测试通知来源"]
    fn windows_invokes_live_and_saved_toasts() -> Result<()> {
        use windows::Data::Xml::Dom::XmlDocument;
        use windows::Foundation::TypedEventHandler;
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let app = std::env::var("SMOOTH_TEST_TOAST_AUMID").unwrap();
        let thread = std::env::var("CODEX_THREAD_ID").unwrap();
        assert!(thread.len() == 36 && thread.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-'));
        let source = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(&app))?;
        let ui = Shell::new()?;
        for live in [true, false] {
            let xml = XmlDocument::new()?;
            let key = format!("smooth-{}-{}", std::process::id(), u8::from(live));
            let action = if live { format!(r#"launch="{key}""#) } else { format!(r#"activationType="protocol" launch="codex://threads/{thread}""#) };
            xml.LoadXml(&HSTRING::from(format!(
                r#"<toast {action}><visual><binding template="ToastGeneric"><text>Smooth 通知测试</text><text>{key}</text></binding></visual><audio silent="true"/></toast>"#
            )))?;
            let toast = ToastNotification::CreateToastNotification(&xml)?;
            toast.SetTag(&HSTRING::from(&key))?;
            toast.SetSuppressPopup(!live)?;
            let (tx, rx) = std::sync::mpsc::channel();
            let token = toast.Activated(&TypedEventHandler::new(move |_, _| {
                let _ = tx.send(());
                Ok(())
            }))?;
            source.Show(&toast)?;
            sleep(Duration::from_millis(650));
            let all = super::super::read(&[]).unwrap_or_default();
            let target = all.iter().find(|n| n.aumid == app && n.body == key).and_then(|n| Target::new(n, &all));
            let invoked = target.as_ref().is_some_and(|t| if live { ui.banner(t).is_some_and(|item| invoke(&item, t)) } else { ui.center(t) });
            let heard = if live {
                rx.recv_timeout(Duration::from_secs(3)).is_ok()
            } else {
                (0..35).any(|_| {
                    sleep(Duration::from_millis(100));
                    let front = unsafe { GetForegroundWindow() };
                    util::process_path(wins::pid(front)).is_some_and(|p| matches!(util::file_stem(&p).as_str(), "ChatGPT" | "Codex"))
                        && super::super::read(&all).is_some_and(|rows| rows.iter().all(|n| n.body != key))
                })
            };
            if !heard {
                let saved = super::super::read(&all).is_some_and(|rows| rows.iter().any(|n| n.body == key));
                eprintln!("调用结果 {invoked}，通知仍在系统列表 {saved}，通知中心仍打开 {}", ui.root("NotificationCenterGrid").is_some());
            }
            let _ = source.Hide(&toast);
            toast.RemoveActivated(token)?;
            assert!(target.is_some(), "未找到系统通知");
            assert!(invoked, "未调用正文，横幅模式 {live}");
            assert!(heard, "未收到系统点击，横幅模式 {live}");
        }
        Ok(())
    }
}
