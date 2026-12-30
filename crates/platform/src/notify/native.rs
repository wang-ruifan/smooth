//! 核对 Windows 原通知，按编号和正文参数转发点击。
use super::{codex, wpn, Activation, Note};
use smooth_core::toast::{Click, CODEX};

/// 核对原始记录，防止同文通知、替换和编号复用导致误跳。
fn current(note: &Note, all: &[Note]) -> bool {
    note.id != 0
        && !note.aumid.is_empty()
        && !note.aumid.contains('\0')
        && match &note.click {
            Some(Click::Open(s) | Click::Tell(s) | Click::Named(s) | Click::Background(s)) => !s.contains('\0'),
            Some(Click::Codex { args, .. }) => note.aumid.eq_ignore_ascii_case(CODEX) && !args.contains('\0'),
            Some(Click::Native) => true,
            None => false,
        }
        && all.iter().any(|n| note.same_notification(n))
}

#[derive(Debug, PartialEq)]
enum Body<'a> {
    Link(&'a str),
    Foreground(&'a str),
    Background(&'a str),
    Feedback(&'a str),
}

fn body(click: &Click) -> Body<'_> {
    match click {
        Click::Open(url) => Body::Link(url),
        Click::Background(args) => Body::Background(args),
        // 保留 Electron 交给原通知实例处理的点击标签。
        Click::Codex { args, .. } => Body::Feedback(args),
        Click::Tell(args) if args.starts_with("type=click&tag=") => Body::Feedback(args),
        Click::Tell(args) => Body::Foreground(args),
        Click::Native | Click::Named(_) => Body::Feedback(""),
    }
}

pub(super) fn activate(note: &Note, all: &[Note], open: impl FnOnce(&str) -> bool) -> Activation {
    use Activation::*;
    let Some(click) = note.click.as_ref().filter(|_| current(note, all)) else { return Unavailable };
    let app = &note.aumid;
    let args = match body(click) {
        Body::Link(url) if app.eq_ignore_ascii_case(CODEX) && url.starts_with("codex://threads/") => return if codex::open_thread(None, url, open) { Delivered } else { Unavailable },
        Body::Link(url) => return if open(url) { Delivered } else { Unavailable },
        Body::Background(args) => return if wpn::dispatch(app, args, "background").unwrap_or(false) { Delivered } else { Unavailable },
        Body::Foreground(args) if app.contains('!') && wpn::dispatch(app, args, "foreground").unwrap_or(false) => return Delivered,
        Body::Foreground(args) | Body::Feedback(args) => args,
    };

    // 优先使用已注册的接收方，系统回传接口只确认请求已入队。
    let send = || super::clicked(app, click) || wpn::report(note, args).is_ok();
    if let Click::Codex { arrival_ms, .. } = click {
        // 再次核对等待期间可能被替换或撤回的通知。
        return codex::activate(*arrival_ms, send, || super::read(all).is_some_and(|now| current(note, &now)), open);
    }
    if send() {
        Delivered
    } else {
        Unavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: u32, app: &str, aumid: &str) -> Note {
        Note {
            id,
            app: app.into(),
            aumid: aumid.into(),
            title: "进度".into(),
            body: "处理\n完成".into(),
            at: 100,
            face: None,
            click: super::super::destination(aumid, &format!("<toast launch='type=click&amp;tag={id}'/>"), "Notifications", &id.to_string(), 100_123),
            source: None,
            tray: None,
            controls: Default::default(),
            asks: false,
        }
    }

    #[test]
    fn codex_and_dingtalk_use_their_own_notification_body() {
        let codex = note(1, "ChatGPT", CODEX);
        let ding = Note { click: Some(Click::Tell("open=chat&message=2".into())), ..note(2, "钉钉", "ali.dingtalk.release") };
        let all = [codex.clone(), ding.clone()];
        assert!(current(&codex, &all));
        assert!(current(&ding, &all));
        assert!(!current(&Note { aumid: ding.aumid.clone(), ..codex.clone() }, &all));
        assert_eq!(body(codex.click.as_ref().unwrap()), Body::Feedback("type=click&tag=1"));
        assert_eq!(body(ding.click.as_ref().unwrap()), Body::Foreground("open=chat&message=2"));
        assert_eq!(body(&Click::Native), Body::Feedback(""));
        assert_eq!(body(&Click::Named("tag-only".into())), Body::Feedback(""));
    }

    #[test]
    fn codex_repeated_messages_require_the_original_id_and_arguments() {
        let first = note(10, "ChatGPT", CODEX);
        let second = note(11, "ChatGPT", CODEX);
        let all = [second.clone(), first.clone()];
        assert!(current(&first, &all));
        assert!(current(&second, &all));
        assert!(!current(&first, std::slice::from_ref(&second)));
        let mut replaced = first.clone();
        let Some(Click::Codex { arrival_ms, .. }) = &mut replaced.click else { panic!() };
        *arrival_ms += 1;
        assert!(!current(&replaced, &all));
        assert!(!current(&Note { click: second.click.clone(), ..first }, &all));
    }

    #[test]
    fn codex_thread_links_reject_extra_arguments_before_contacting_the_window() {
        let mut n = note(15, "ChatGPT", CODEX);
        n.click = Some(Click::Open("codex://threads/12345678-0000-4000-8000-000000000001?prompt=extra".into()));
        assert_eq!(activate(&n, std::slice::from_ref(&n), |_| panic!("禁止打开带附加参数的对话链接")), Activation::Unavailable);
    }

    #[test]
    fn reject_missing_or_replaced_notifications() {
        let n = note(1, "钉钉", "ali.dingtalk.release");
        let changed = [
            Note { at: 101, ..n.clone() },
            Note { id: 2, ..n.clone() },
            Note { click: Some(Click::Named("new".into())), ..n.clone() },
            Note { title: "已更新".into(), ..n.clone() },
            Note { body: "新消息".into(), ..n.clone() },
        ];
        for all in [&[][..], &changed[..]] {
            assert_eq!(activate(&n, all, |_| panic!("禁止转发过期点击")), Activation::Unavailable);
        }
        let blocked = Note { click: None, ..n.clone() };
        assert_eq!(activate(&blocked, std::slice::from_ref(&blocked), |_| panic!("禁止打开来源窗口")), Activation::Unavailable);
        assert!(!current(&note(0, "ChatGPT", CODEX), &[note(0, "ChatGPT", CODEX)]));
    }

    #[test]
    fn only_explicit_links_can_launch_a_url_and_background_stays_in_background() {
        assert_eq!(body(&Click::Tell("example://open".into())), Body::Foreground("example://open"));
        assert_eq!(body(&Click::Background("sync".into())), Body::Background("sync"));
        let n = Note { click: Some(Click::Open("https://example.com".into())), ..note(9, "Chat", "Chat.App") };
        assert_eq!(activate(&n, &[], |_| panic!("链接已过期")), Activation::Unavailable);
        assert_eq!(activate(&n, std::slice::from_ref(&n), |url| url == "https://example.com"), Activation::Delivered);
        assert_eq!(activate(&n, std::slice::from_ref(&n), |_| false), Activation::Unavailable);
    }

    #[test]
    #[ignore = "需要交互式 Windows 桌面和本机测试通知来源"]
    fn windows_invokes_live_and_saved_toasts() -> windows::core::Result<()> {
        use crate::{util, wins};
        use std::cell::Cell;
        use std::thread::sleep;
        use std::time::Duration;
        use windows::core::*;
        use windows::Data::Xml::Dom::XmlDocument;
        use windows::Foundation::TypedEventHandler;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        use windows::Win32::UI::Accessibility::*;
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::UI::Notifications::{Management::UserNotificationListener, ToastActivatedEventArgs, ToastNotification, ToastNotificationManager};

        thread_local! {
            static SHELL_SHOWN: Cell<bool> = const { Cell::new(false) };
            static FOCUS_CHANGED: Cell<bool> = const { Cell::new(false) };
        }
        unsafe extern "system" fn watch(_: HWINEVENTHOOK, event: u32, h: HWND, obj: i32, child: i32, _: u32, _: u32) {
            if event == EVENT_SYSTEM_FOREGROUND {
                FOCUS_CHANGED.set(true);
            } else if obj == OBJID_WINDOW.0
                && child == 0
                && wins::class(h) == "Windows.UI.Core.CoreWindow"
                && util::process_path(wins::pid(h)).is_some_and(|p| util::file_stem(&p).eq_ignore_ascii_case("ShellExperienceHost"))
            {
                SHELL_SHOWN.set(true);
            }
        }

        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let app = std::env::var("SMOOTH_TEST_TOAST_AUMID").unwrap();
        let source = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(&app))?;
        let listener = UserNotificationListener::Current()?;
        for (index, delay) in [700, 700, 12500].into_iter().enumerate() {
            let xml = XmlDocument::new()?;
            let key = format!("wpn-{}-{index}", std::process::id());
            let args = if index == 0 { format!("open=chat&message={key}") } else { format!("type=click&tag={key}") };
            let escaped = args.replace('&', "&amp;");
            xml.LoadXml(&HSTRING::from(format!(
                r#"<toast launch="{escaped}"><visual><binding template="ToastGeneric"><text>Smooth 通知测试</text><text>{key}</text></binding></visual><audio silent="true"/></toast>"#
            )))?;
            let toast = ToastNotification::CreateToastNotification(&xml)?;
            toast.SetTag(&HSTRING::from(&key))?;
            toast.SetSuppressPopup(index == 1)?;
            let (tx, rx) = std::sync::mpsc::channel();
            let token = toast.Activated(&TypedEventHandler::new(move |_, event: Ref<IInspectable>| {
                let parsed = event.ok()?.cast::<ToastActivatedEventArgs>()?.Arguments()?.to_string();
                let _ = tx.send(parsed);
                Ok(())
            }))?;
            source.Show(&toast)?;
            sleep(Duration::from_millis(delay));
            let all = super::super::read(&[]).unwrap_or_default();
            let Some(note) = all.iter().find(|n| n.aumid == app && n.body == key) else {
                let _ = source.Hide(&toast);
                panic!("未找到测试通知");
            };
            let hooks = [EVENT_SYSTEM_FOREGROUND, EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED].map(|e| unsafe { SetWinEventHook(e, e, None, Some(watch), 0, 0, WINEVENT_OUTOFCONTEXT) });
            let before = wins::foreground();
            let result = super::super::activate(note, &all, |_| false);
            if result == Activation::Delivered {
                let _ = listener.RemoveNotification(note.id);
            }
            let heard = rx.recv_timeout(Duration::from_secs(3));
            sleep(Duration::from_millis(400));
            unsafe {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
                for hook in hooks {
                    assert!(UnhookWinEvent(hook).as_bool());
                }
            }
            let _ = source.Hide(&toast);
            toast.RemoveActivated(token)?;
            assert_eq!(result, Activation::Delivered);
            assert_eq!(heard.as_deref(), Ok(args.as_str()), "第 {index} 条的点击参数");
            assert!(rx.try_recv().is_err(), "重复回调");
            assert!(!SHELL_SHOWN.get(), "通知中心闪出");
            assert!(!FOCUS_CHANGED.get(), "前台发生切换");
            assert_eq!(wins::foreground(), before);
        }
        Ok(())
    }

    #[test]
    #[ignore = "需要交互式 Windows 桌面和自建通知来源"]
    fn windows_delivers_reply_to_original_notification_without_opening_sender() -> windows::core::Result<()> {
        use std::time::Duration;
        use windows::core::*;
        use windows::Data::Xml::Dom::XmlDocument;
        use windows::Foundation::{IPropertyValue, TypedEventHandler};
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        use windows::UI::Notifications::{ToastActivatedEventArgs, ToastNotification, ToastNotificationManager};
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let app = std::env::var("SMOOTH_TEST_TOAST_AUMID").unwrap();
        let source = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(&app))?;
        let key = format!("reply-{}", std::process::id());
        let xml = XmlDocument::new()?;
        xml.LoadXml(&HSTRING::from(format!(
            r#"<toast launch="open"><visual><binding template="ToastGeneric"><text>Smooth 通知测试</text><text>{key}</text></binding></visual>
            <actions><input id="reply" type="text" placeHolderContent="输入回复"/><action activationType="foreground" content="发送" hint-inputId="reply" arguments="type=reply&amp;tag=123"/></actions><audio silent="true"/></toast>"#
        )))?;
        let toast = ToastNotification::CreateToastNotification(&xml)?;
        toast.SetTag(&HSTRING::from(&key))?;
        toast.SetSuppressPopup(true)?;
        let (tx, rx) = std::sync::mpsc::channel();
        let token = toast.Activated(&TypedEventHandler::new(move |_, event: Ref<IInspectable>| {
            let e = event.ok()?.cast::<ToastActivatedEventArgs>()?;
            let value = e.UserInput()?.Lookup(h!("reply"))?.cast::<IPropertyValue>()?.GetString()?;
            let _ = tx.send((e.Arguments()?.to_string(), value.to_string()));
            Ok(())
        }))?;
        source.Show(&toast)?;
        std::thread::sleep(Duration::from_millis(650));
        let all = super::super::read(&[]).unwrap_or_default();
        let target = all.iter().find(|n| n.aumid == app && n.body == key);
        let text = "测试回复 & <ok> 🙂";
        let input = [("reply".into(), text.into())];
        let front = crate::wins::foreground();
        let sent = target.is_some_and(|n| super::super::perform(n, 0, &input));
        let heard = rx.recv_timeout(Duration::from_secs(3));
        let _ = source.Hide(&toast);
        toast.RemoveActivated(token)?;
        assert!(target.is_some());
        assert!(sent);
        assert_eq!(heard.unwrap(), ("type=reply&tag=123".into(), text.into()));
        assert_eq!(crate::wins::foreground(), front);
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn changed_buttons_invalidate_the_whole_click() {
        let mut n = note(1, "ChatGPT", CODEX);
        let form = |args: &str| smooth_core::toast::controls(&format!("<toast><actions><action content='确认' arguments='{args}'/></actions></toast>"), &[]);
        n.controls = form("open");
        let other = Note { controls: form("approve"), ..n.clone() };
        assert!(!n.same_notification(&other));
        assert!(!current(&n, &[other]));
    }
}
