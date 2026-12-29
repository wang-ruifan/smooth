//! 定位网易云自己的播放控件。
use super::{timeline, Cmd};
use crate::media::Button;
use crate::wins;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub(super) struct Controls {
    automation: IUIAutomation,
    play: Option<IUIAutomationElement>,
}

impl Controls {
    pub fn new() -> Option<Self> {
        Some(Self { automation: unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()? }, play: None })
    }

    fn locate(&self, h: HWND) -> Result<IUIAutomationElement> {
        unsafe {
            let condition = self.automation.CreatePropertyCondition(UIA_AutomationIdPropertyId, &"btn_pc_minibar_play".into())?;
            self.automation.ElementFromHandle(h)?.FindFirst(TreeScope_Descendants, &condition)
        }
    }

    pub fn playing(&mut self, h: HWND) -> Option<bool> {
        let state = |e: &IUIAutomationElement| match unsafe { e.CurrentName().ok()? }.to_string().as_str() {
            "pause" => Some(true),
            "play" => Some(false),
            _ => None,
        };
        if let Some(v) = self.play.as_ref().and_then(state) {
            return Some(v);
        }
        self.play = self.locate(h).ok();
        self.play.as_ref().and_then(state)
    }

    /// 唤出歌词页自动收起的控制栏，保持系统鼠标位置不变。
    pub fn reveal(&mut self, h: HWND) -> Option<bool> {
        let render = renderer(h)?;
        let mut rect = RECT::default();
        unsafe {
            GetClientRect(render, &mut rect).ok()?;
            if rect.right < 400 || rect.bottom < 300 {
                return None;
            }
            let point = LPARAM(((rect.right / 3) | ((rect.bottom - 32) << 16)) as isize);
            PostMessageW(Some(render), WM_MOUSEMOVE, WPARAM(0), point).ok()?;
        }
        std::thread::sleep(std::time::Duration::from_millis(270));
        self.playing(h)
    }

    pub fn press(&self, cmd: Cmd) -> Option<()> {
        unsafe {
            let play = self.play.as_ref()?;
            let other = |next: bool| {
                let walker = self.automation.ControlViewWalker().ok()?;
                let button = if next { walker.GetNextSiblingElement(play) } else { walker.GetPreviousSiblingElement(play) }.ok()?;
                let name = if next { "next" } else { "pre" };
                (button.CurrentName().ok()? == name && button.CurrentControlType().ok()? == UIA_ButtonControlTypeId).then_some(button)
            };
            let target = match cmd {
                Cmd::Prev | Cmd::Preview(_, Button::Previous) => other(false)?,
                Cmd::Next | Cmd::Preview(_, Button::Next) => other(true)?,
                Cmd::Toggle => play.clone(),
                Cmd::Preview(_, Button::Play) if play.CurrentName().ok()? == "play" => play.clone(),
                Cmd::Preview(_, Button::Pause) if play.CurrentName().ok()? == "pause" => play.clone(),
                _ => return None,
            };
            target.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).ok()?.Invoke().ok()
        }
    }

    /// 按播放按钮和窗口底边的距离定位进度条，避开迷你模式。
    pub fn bar(&self, h: HWND) -> Option<(i32, i32, i32)> {
        unsafe {
            let b = self.play.as_ref()?.CurrentBoundingRectangle().ok()?;
            let (mut r, mut client) = (RECT::default(), RECT::default());
            GetWindowRect(h, &mut r).ok()?;
            GetClientRect(h, &mut client).ok()?;
            let (w, height) = (client.right, client.bottom);
            let size = b.bottom - b.top;
            let bottom = r.bottom - (b.top + b.bottom) / 2;
            if !(26..=160).contains(&size) || (size - bottom).abs() > size / 8 || ((b.left + b.right) / 2 - r.left - w / 2).abs() > size / 2
                || w < 14 * size || height < 7 * size || IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() {
                return None;
            }
            Some((w, height, height - 2 * bottom))
        }
    }

    pub fn fraction(&self, h: HWND) -> Option<f64> {
        let (w, height, y) = self.bar(h)?;
        timeline::read(h, w, height, y)
    }

    pub fn seek(&self, h: HWND, fraction: f64) -> Option<()> {
        let (w, height, y) = self.bar(h)?;
        let render = renderer(h)?;
        let mut rect = RECT::default();
        unsafe {
            GetClientRect(render, &mut rect).ok()?;
            if (rect.right - w).abs() > 2 || (rect.bottom - height).abs() > 2 || !fraction.is_finite() {
                return None;
            }
            let x = ((rect.right as f64 * fraction) as i32).clamp(2, rect.right - 2);
            let point = LPARAM((x | (y << 16)) as isize);
            for msg in [WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP] {
                PostMessageW(Some(render), msg, WPARAM(usize::from(msg == WM_LBUTTONDOWN)), point).ok()?;
            }
            Some(())
        }
    }
}

pub(super) fn hidden(h: HWND) -> bool {
    unsafe { IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() }
}

/// 仅在用户操作时临时展开被销毁的播放控件，完成后恢复原窗口状态。
pub(super) fn with_controls(h: HWND, action: impl FnOnce()) {
    unsafe {
        if !hidden(h) {
            action();
            return;
        }
        let restore = if IsWindowVisible(h).as_bool() { SW_SHOWMINNOACTIVE } else { SW_HIDE };
        let pid = wins::pid(h);
        let cursor = crate::util::cursor();
        let _ = ShowWindowAsync(h, SW_SHOWNOACTIVATE);
        std::thread::sleep(std::time::Duration::from_millis(320));
        action();
        std::thread::sleep(std::time::Duration::from_millis(220));
        if wins::pid(h) == pid && (GetForegroundWindow() != h || cursor == crate::util::cursor()) && !hidden(h) {
            let _ = ShowWindowAsync(h, restore);
        }
    }
}

fn renderer(h: HWND) -> Option<HWND> {
    let mut child = h;
    for class in [w!("CefBrowserWindow"), w!("Chrome_WidgetWin_0"), w!("Chrome_RenderWidgetHostHWND")] {
        child = unsafe { FindWindowExW(Some(child), None, class, None).ok()? };
    }
    (wins::pid(child) == wins::pid(h)).then_some(child)
}
