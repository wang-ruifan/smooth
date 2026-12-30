//! 把正文点击交还给 Windows 推送通知平台。
use super::Note;
use std::ffi::c_void;
use windows::core::*;
use windows::Foundation::Collections::PropertySet;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_LOCAL_SERVER};
use windows::Win32::System::WinRT::RoActivateInstance;

const PLATFORM: GUID = GUID::from_u128(0x0c9281f9_6da1_4006_8729_de6e6b61581c);
const STATUS_TOAST_ACTIVATED: u32 = 1;

#[interface("df8e9480-ca73-448e-b8f0-da000f581428")]
unsafe trait IWpnPlatform: IUnknown {
    fn create_app_endpoint(&self, out: *mut *mut c_void) -> HRESULT;
    fn create_presentation_endpoint(&self, out: *mut *mut c_void) -> HRESULT;
}

#[interface("0e467ac1-65f2-48d6-8bf2-375430548a87")]
unsafe trait IWpnPresentationEndpoint: IUnknown {
    fn reserved3(&self) -> HRESULT;
    fn reserved4(&self) -> HRESULT;
    fn reserved5(&self) -> HRESULT;
    fn reserved6(&self) -> HRESULT;
    fn reserved7(&self) -> HRESULT;
    fn reserved8(&self) -> HRESULT;
    fn reserved9(&self) -> HRESULT;
    fn toast_report_status(&self, app: PCWSTR, id: u32, status: u32, error: HRESULT, arguments: PCWSTR) -> HRESULT;
}

#[interface("27bdda2d-f4e6-4504-ac60-e5fa4c83f392")]
unsafe trait IWpnPresentationEndpoint3: IUnknown {
    fn toast_report_status_with_user_input(&self, app: PCWSTR, id: u32, status: u32, error: HRESULT, arguments: PCWSTR, input: *mut c_void) -> HRESULT;
}

fn endpoint() -> Result<IWpnPresentationEndpoint> {
    unsafe {
        let platform: IWpnPlatform = CoCreateInstance(&PLATFORM, None, CLSCTX_LOCAL_SERVER)?;
        let mut raw = std::ptr::null_mut();
        platform.create_presentation_endpoint(&mut raw).ok()?;
        Type::from_abi(raw)
    }
}

/// 按原通知编号触发发送方注册的 Activated 事件。
pub(super) fn report(note: &Note, words: &str) -> Result<()> {
    let endpoint = endpoint()?;
    let app = HSTRING::from(&note.aumid);
    let args = HSTRING::from(words);
    unsafe { endpoint.toast_report_status(PCWSTR(app.as_ptr()), note.id, STATUS_TOAST_ACTIVATED, HRESULT(0), PCWSTR(args.as_ptr())).ok() }
}

/// 将操作参数和输入值一起交给原通知的接收方。
pub(super) fn respond(note: &Note, words: &str, values: &[(String, String)]) -> Result<()> {
    const STATUS_TOAST_COMMAND_ACTIVATED: u32 = 8;
    let endpoint: IWpnPresentationEndpoint3 = endpoint()?.cast()?;
    let app = HSTRING::from(&note.aumid);
    let args = HSTRING::from(words);
    let input = properties(values)?;
    unsafe { endpoint.toast_report_status_with_user_input(PCWSTR(app.as_ptr()), note.id, STATUS_TOAST_COMMAND_ACTIVATED, HRESULT(0), PCWSTR(args.as_ptr()), input.as_raw()).ok() }
}

/// 按系统接口顺序声明上下文、执行和能力检查。
#[repr(C)]
struct ActivatorVtable {
    base: IInspectable_Vtbl,
    set_context: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, Ref<PropertySet>) -> HRESULT,
    activate: unsafe extern "system" fn(*mut c_void, Ref<HSTRING>, Ref<HSTRING>, Ref<HSTRING>, Ref<PropertySet>, *mut c_void) -> HRESULT,
    can_activate: unsafe extern "system" fn(*mut c_void, Ref<HSTRING>, Ref<HSTRING>, Ref<PropertySet>, *mut bool) -> HRESULT,
}

#[repr(transparent)]
#[derive(Clone)]
struct IWpnToastActivator(IInspectable);

unsafe impl Interface for IWpnToastActivator {
    type Vtable = ActivatorVtable;
    const IID: GUID = GUID::from_u128(0x6152e266_8805_4b1e_9fc9_4df263e44e8b);
}

/// 交给系统激活器处理应用声明的正文动作，保留前后台类型。
pub(super) fn dispatch(app: &str, words: &str, kind: &str) -> Result<bool> {
    dispatch_input(app, words, kind, &[])
}

fn properties(values: &[(String, String)]) -> Result<PropertySet> {
    let set = PropertySet::new()?;
    for (k, v) in values {
        set.Insert(&HSTRING::from(k), &windows::Foundation::PropertyValue::CreateString(&HSTRING::from(v))?)?;
    }
    Ok(set)
}

pub(super) fn dispatch_input(app: &str, words: &str, kind: &str, values: &[(String, String)]) -> Result<bool> {
    let (app, words, kind) = (HSTRING::from(app), HSTRING::from(words), HSTRING::from(kind));
    let context = PropertySet::new()?;
    let input = properties(values)?;
    unsafe {
        let switch: IWpnToastActivator = RoActivateInstance(h!("Windows.Internal.Notifications.ToastActivatorSwitch"))?.cast()?;
        let table = switch.vtable();
        let this = switch.as_raw();
        (table.set_context)(this, 0, std::ptr::null_mut(), (&context).into()).ok()?;
        let mut supported = false;
        (table.can_activate)(this, (&app).into(), (&kind).into(), (&context).into(), &mut supported).ok()?;
        if supported {
            (table.activate)(this, (&app).into(), (&words).into(), (&kind).into(), (&input).into(), std::ptr::null_mut()).ok()?;
        }
        Ok(supported)
    }
}
