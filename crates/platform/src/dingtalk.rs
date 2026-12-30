//! 识别钉钉的聊天提醒窗口。
use crate::{apps, image, notify::Note, util, wins};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const AUMID: &str = "ali.dingtalk.release";

fn app_name(name: &str) -> bool {
    name == "钉钉" || name.eq_ignore_ascii_case("DingTalk")
}

fn program(path: &str, name: &str) -> bool {
    std::path::Path::new(path).file_name().and_then(|file| file.to_str()).is_some_and(|file| file.eq_ignore_ascii_case(name))
}

/// 区分钉钉主窗口和同进程的会议、日程窗口。
pub fn main_window(w: &wins::Win) -> bool {
    app_name(&w.title) && program(&w.exe, "DingTalk.exe")
}

/// 匹配开始菜单里的钉钉启动入口。
pub fn launcher(app: &apps::App) -> bool {
    app_name(&app.name) && (program(&app.target, "DingTalkLauncher.exe") || program(&app.target, "DingTalk.exe"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Popup {
    window: isize,
    pid: u32,
    generation: u64,
}

static LATEST: AtomicU64 = AtomicU64::new(0);

pub(crate) fn shown(h: HWND, class: &str) -> Option<Popup> {
    if !qt_tool(class) || !in_corner(h, frame(h)?) {
        return None;
    }
    let pid = wins::pid(h);
    let exe = util::process_path(pid)?;
    if !program(&exe, "DingTalk.exe") {
        return None;
    }
    Some(Popup { window: util::id(h), pid, generation: LATEST.fetch_add(1, Ordering::Relaxed) + 1 })
}

impl Popup {
    fn current(self) -> Option<RECT> {
        let h = util::hwnd(self.window);
        if self.generation != LATEST.load(Ordering::Relaxed) || wins::pid(h) != self.pid || !qt_tool(&wins::class(h)) {
            return None;
        }
        frame(h)
    }

    pub fn read(self) -> Option<Note> {
        let (title, body, _) = [0, 80, 150].into_iter().find_map(|ms| {
            std::thread::sleep(Duration::from_millis(ms));
            self.text(self.current()?, ms != 0)
        })?;
        self.current()?;
        Some(Note { id: 0, app: "钉钉".into(), aumid: AUMID.into(), title, body, at: util::now(), face: None, click: None, source: None, controls: Default::default(), asks: false, tray: None })
    }

    fn text(self, r: RECT, allow_ocr: bool) -> Option<(String, String, LPARAM)> {
        let h = util::hwnd(self.window);
        unsafe {
            let ui: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
            ui.SetConnectionTimeout(300).ok()?;
            ui.SetTransactionTimeout(300).ok()?;
            let root = ui.ElementFromHandle(h).ok()?;
            if !chat_view(&root.CurrentClassName().ok()?.to_string(), &root.CurrentAutomationId().ok()?.to_string()) {
                return None;
            }
            let items = root.FindAll(TreeScope_Descendants, &ui.CreateTrueCondition().ok()?).ok()?;
            let mut lines = Vec::new();
            for i in 0..items.Length().ok()?.min(64) {
                let item = items.GetElement(i).ok()?;
                if item.CurrentControlType().ok()? != UIA_TextControlTypeId {
                    continue;
                }
                let pos = item.CurrentBoundingRectangle().ok()?;
                let label = item.CurrentName().ok()?.to_string();
                lines.push((pos.left - r.left, (pos.top + pos.bottom) / 2 - r.top, label));
            }
            let (w, height) = (r.right - r.left, r.bottom - r.top);
            message(lines, w, height).or_else(|| {
                if !allow_ocr || self.current()? != r {
                    return None;
                }
                message(read_picture(h, w, height)?, w, height)
            })
        }
    }

    /// 核对同一弹窗和正文，只把点击交给原窗口。
    pub fn open(self, n: &Note) -> bool {
        let Some(r) = self.current() else { return false };
        let Some((title, body, point)) = self.text(r, true) else { return false };
        if title != n.title || body != n.body || self.current() != Some(r) {
            return false;
        }
        let h = util::hwnd(self.window);
        unsafe {
            let _ = AllowSetForegroundWindow(self.pid);
            PostMessageW(Some(h), WM_LBUTTONDOWN, WPARAM(1), point).is_ok() && PostMessageW(Some(h), WM_LBUTTONUP, WPARAM(0), point).is_ok()
        }
    }

    pub fn take_over(self) -> bool {
        let Some(r) = self.current() else { return false };
        let h = util::hwnd(self.window);
        if !in_corner(h, r) {
            return false;
        }
        if !place(h, r.left, 30000) {
            return false;
        }
        util::thread("dingtalk-restore", move || {
            let h = util::hwnd(self.window);
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(100));
                if self.current().is_none() || !wins::NO_BANNERS.load(Ordering::Relaxed) {
                    break;
                }
            }
            let mut now = RECT::default();
            if wins::pid(h) == self.pid && qt_tool(&wins::class(h)) && unsafe { GetWindowRect(h, &mut now) }.is_ok() && now.top == 30000 {
                place(h, r.left, r.top);
            }
        });
        true
    }
}

fn place(h: HWND, x: i32, y: i32) -> bool {
    let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
    unsafe { SetWindowPos(h, None, x, y, 0, 0, flags).is_ok() }
}

type Line = (i32, i32, String);

/// 排除头像、关闭图标和底部操作区，定位正文首行。
fn message(mut lines: Vec<Line>, w: i32, h: i32) -> Option<(String, String, LPARAM)> {
    lines.retain(|(x, y, text)| (w / 20..w * 4 / 5).contains(x) && (h / 12..h * 3 / 4).contains(y) && !matches!(text.trim(), "" | "关闭" | "标为已读" | "快速回复" | "回复" | "稍后处理"));
    lines.sort_by_key(|&(x, y, _)| (y, x));
    let (_, top, title) = lines.first()?;
    let &(x, y, _) = lines.iter().find(|(_, y, _)| y - top >= h / 12)?;
    if *top > h / 2 {
        return None;
    }
    let words: Vec<_> = lines.iter().filter(|(_, cy, _)| *cy >= y).map(|(_, _, s)| s.trim()).collect();
    Some((title.trim().into(), words.join("\n"), LPARAM(((y << 16) | (x + 3)) as isize)))
}

#[link(name = "user32")]
extern "system" {
    fn PrintWindow(window: HWND, dc: HDC, flags: u32) -> windows::core::BOOL;
}

/// 只读取已核对的聊天弹窗，在内存中识别文字。
fn read_picture(h: HWND, w: i32, height: i32) -> Option<Vec<Line>> {
    let mut pixels = unsafe {
        let dc = GetDC(Some(h));
        if dc.is_invalid() {
            return None;
        }
        let mem = CreateCompatibleDC(Some(dc));
        let bitmap = CreateCompatibleBitmap(dc, w, height);
        ReleaseDC(Some(h), dc);
        let mut pixels = None;
        if !mem.is_invalid() && !bitmap.is_invalid() {
            let old = SelectObject(mem, bitmap.into());
            let drawn = PrintWindow(h, mem, 2).as_bool();
            SelectObject(mem, old);
            if drawn {
                pixels = image::from_hbitmap(bitmap);
            }
        }
        let _ = DeleteDC(mem);
        let _ = DeleteObject(bitmap.into());
        pixels?
    };
    for alpha in pixels.bgra.iter_mut().skip(3).step_by(4) {
        *alpha = 255;
    }
    let found = crate::ocr::recognize(&image::png(&pixels).ok()?).ok()?;
    let mut lines = vec![];
    for line in found.Lines().ok()? {
        let rect = line.Words().ok()?.GetAt(0).ok()?.BoundingRect().ok()?;
        let text = smooth_core::stash::read_text(&[line.Text().ok()?.to_string()]);
        lines.push((rect.X as i32, (rect.Y + rect.Height / 2.0) as i32, text));
    }
    Some(lines)
}

fn qt_tool(class: &str) -> bool {
    class.strip_prefix("Qt").and_then(|s| s.strip_suffix("QWindowToolSaveBits")).is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
}

fn chat_view(class: &str, id: &str) -> bool {
    class == "desktop_msg_notification::DesktopMsgNotificationView" && id == "DesktopMsgNotificationView"
}

fn chat_size(r: RECT, dpi: u32) -> bool {
    let matches = |pixels: i32, logical: i32| (pixels * 96 - logical * dpi as i32).abs() <= 2 * 96;
    dpi > 0 && matches(r.right - r.left, 378) && matches(r.bottom - r.top, 160)
}

fn frame(h: HWND) -> Option<RECT> {
    unsafe {
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).ok()?;
        let flags = WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32);
        (flags.contains(WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW)
            && GetAncestor(h, GA_ROOT) == h
            && IsWindowVisible(h).as_bool()
            && chat_size(r, GetDpiForWindow(h))
            && wins::title(util::id(h)) == "Form")
            .then_some(r)
    }
}

fn in_corner(h: HWND, r: RECT) -> bool {
    unsafe {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let margin = GetDpiForWindow(h) as i32;
        GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONULL), &mut info).as_bool() && (info.rcWork.right - r.right).abs() < margin && (info.rcWork.bottom - r.bottom).abs() < margin
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "需要已安装钉钉且主窗口在任务栏上的 Windows 桌面"]
    fn dingtalk_desktop_has_a_main_window_and_a_start_menu_entry() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap() };
        assert!(apps::installed().iter().any(launcher));
        assert!(wins::Lister::default().list(false).iter().any(|(w, _)| main_window(w)));
    }

    #[test]
    fn dingtalk_main_window_and_launcher_exclude_meetings_and_lookalikes() {
        let mut w = wins::Win { hwnd: 1, title: "钉钉".into(), aumid: String::new(), exe: "DingTalk.exe".into(), pid: 1, minimized: true, monitor: 1 };
        assert!(main_window(&w));
        w.title = "钉钉会议".into();
        assert!(!main_window(&w));
        w.title = "DingTalk".into();
        w.exe = "Browser.exe".into();
        assert!(!main_window(&w));
        let mut app = apps::App { name: "钉钉".into(), target: r"C:\Apps\DingtalkLauncher.exe".into(), ..Default::default() };
        assert!(launcher(&app));
        app.target = "DingTalk.exe".into();
        assert!(launcher(&app));
        app.name = "钉钉日程".into();
        assert!(!launcher(&app));
        app.name = "DingTalk".into();
        app.target = "MyDingTalk.exe".into();
        assert!(!launcher(&app));
    }

    #[test]
    fn dingtalk_chat_uses_the_small_qt_tool_at_screen_dpi() {
        let size = |right, bottom| RECT { right, bottom, ..Default::default() };
        assert!(qt_tool("Qt51511QWindowToolSaveBits"));
        assert!(!qt_tool("Qt51511QWindowIcon"));
        assert!(!qt_tool("Qt51511QWindowPopupSaveBits"));
        assert!(chat_view("desktop_msg_notification::DesktopMsgNotificationView", "DesktopMsgNotificationView"));
        assert!(!chat_view("DesktopNotificationViewMultiScreen", "DesktopNotificationViewV80"));
        assert!(chat_size(size(473, 200), 120));
        assert!(chat_size(size(378, 160), 96));
        assert!(chat_size(size(567, 240), 144));
        assert!(!chat_size(size(478, 325), 120));
        assert!(!chat_size(size(473, 200), 96));
    }

    #[test]
    fn dingtalk_requires_both_sender_and_message_before_hiding() {
        let line = |y, text: &str| (80, y, text.to_owned());
        let title = line(34, "测试群");
        assert!(message(vec![title.clone(), line(60, "回复"), line(133, "更多")], 378, 160).is_none());
        assert!(message(vec![line(34, " "), line(60, "新消息")], 378, 160).is_none());
        let lines = vec![line(61, "@我"), line(86, "第二行"), title, line(145, "标为已读")];
        let (name, text, point) = message(lines, 378, 160).unwrap();
        assert_eq!(name, "测试群");
        assert_eq!(text, "@我\n第二行");
        assert_eq!(point.0 >> 16, 61);
    }
}
