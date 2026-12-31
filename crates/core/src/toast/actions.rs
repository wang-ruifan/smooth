//! 读取 Windows 通知正文之外的输入框和操作。
use quick_xml::{events::Event, Reader, XmlVersion};
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Controls {
    pub inputs: Vec<Input>,
    pub buttons: Vec<Button>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Input {
    pub id: String,
    pub hint: String,
    pub initial: String,
    pub options: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Button {
    pub label: String,
    pub action: Action,
    pub input: Option<String>,
    pub pending: bool,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Action {
    Foreground(String),
    Background(String),
    Protocol(String),
    Dismiss,
    Snooze,
}

impl Controls {
    pub fn empty(&self) -> bool {
        self.inputs.is_empty() && self.buttons.is_empty()
    }

    /// 只允许回车触发唯一绑定到该文本框的回复按钮。
    pub fn submit(&self, index: usize) -> Option<usize> {
        let field = self.inputs.get(index)?;
        if !field.options.is_empty() {
            return None;
        }
        let mut linked = self.buttons.iter().enumerate().filter(|(_, b)| b.input.as_ref() == Some(&field.id) && matches!(b.action, Action::Foreground(_) | Action::Background(_)));
        let (i, _) = linked.next()?;
        linked.next().is_none().then_some(i)
    }
}

pub fn controls(xml: &str, values: &[(String, String)]) -> Controls {
    if !xml.contains("<actions") {
        return Controls::default();
    }
    parse(xml, values).unwrap_or_default()
}

fn parse(xml: &str, values: &[(String, String)]) -> Option<Controls> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut path = Vec::new();
    let mut out = Controls::default();
    let mut selection = false;
    let mut presets = false;
    let mut seen = false;
    loop {
        match reader.read_event().ok()? {
            Event::Start(tag) => {
                let name = tag.name().into_inner().to_owned();
                path.push(name);
                if path.len() < 2 || path[..2] != ["toast", "actions"] {
                    continue;
                }
                let mut attrs = HashMap::new();
                for a in tag.attributes() {
                    let a = a.ok()?;
                    let v = a.normalized_value(XmlVersion::Implicit1_0).ok()?;
                    if v.contains('\0') {
                        return None;
                    }
                    attrs.insert(a.key.into_inner().to_ascii_lowercase(), v.into_owned());
                }
                let get = |k: &str| attrs.get(k).map(String::as_str).unwrap_or("");
                let label = |k: &str| super::value(get(k), values).unwrap_or(get(k)).trim().to_string();
                match path.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
                    ["toast", "actions"] => {
                        if seen {
                            return None;
                        }
                        seen = true;
                        presets = get("hint-systemcommands").eq_ignore_ascii_case("SnoozeAndDismiss");
                    }
                    ["toast", "actions", "input"] => {
                        let id = get("id");
                        if id.is_empty() || out.inputs.iter().any(|f| f.id == id) || out.inputs.len() >= 5 {
                            return None;
                        }
                        selection = match get("type") {
                            "selection" => true,
                            "text" | "" => false,
                            _ => return None,
                        };
                        let mut hint = label("placeholdercontent");
                        if hint.is_empty() {
                            hint = label("title");
                        }
                        if hint.is_empty() {
                            hint = id.into();
                        }
                        out.inputs.push(Input { id: id.into(), hint, initial: get("defaultinput").into(), options: vec![] });
                    }
                    ["toast", "actions", "input", "selection"] if selection => {
                        let input = out.inputs.last_mut()?;
                        let id = get("id");
                        if !id.is_empty() && input.options.len() < 5 {
                            input.options.push((id.into(), label("content")));
                        }
                    }
                    ["toast", "actions", "action"] if out.buttons.len() < 5 => {
                        let args = get("arguments");
                        let action = match get("activationtype").to_ascii_lowercase().as_str() {
                            "" | "foreground" => Action::Foreground(args.into()),
                            "background" => Action::Background(args.into()),
                            "protocol" if super::is_link(args) => Action::Protocol(args.into()),
                            "system" if args == "dismiss" => Action::Dismiss,
                            "system" if args == "snooze" => Action::Snooze,
                            _ => continue,
                        };
                        let mut text = label("content");
                        if text.is_empty() {
                            text = label("hint-tooltip");
                        }
                        let input = attrs.get("hint-inputid").cloned();
                        if text.is_empty() && !matches!(action, Action::Dismiss | Action::Snooze) && input.is_none() {
                            continue;
                        }
                        out.buttons.push(Button { label: text, action, input, pending: get("afteractivationbehavior").eq_ignore_ascii_case("pendingUpdate") });
                    }
                    _ => {}
                }
            }
            Event::End(_) => {
                if selection && path.as_slice() == ["toast", "actions", "input"] {
                    let f = out.inputs.last_mut()?;
                    if !f.options.iter().any(|(id, _)| id == &f.initial) {
                        f.initial = f.options.first()?.0.clone();
                    }
                    selection = false;
                }
                path.pop()?;
            }
            Event::Eof if path.is_empty() => break,
            Event::Eof | Event::DocType(_) => return None,
            _ => {}
        }
    }
    if presets && out.buttons.is_empty() {
        for action in [Action::Snooze, Action::Dismiss] {
            out.buttons.push(Button { action, label: String::new(), input: None, pending: false });
        }
    }
    if out.buttons.is_empty() || (out.buttons.len() == 1 && out.buttons[0].action == Action::Dismiss && out.inputs.is_empty()) {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_notifications_keep_native_actions() {
        let xml = r#"<toast launch="open"><visual><text><![CDATA[<actions><action arguments="wrong"/></actions>]]></text></visual>
            <actions><input id="reply" type="text" placeHolderContent="回复"/>
            <action content="发送" arguments="type=reply&amp;tag=73" hint-inputId="reply"/>
            <action content="同意" activationType="background" arguments="approve" afterActivationBehavior="pendingUpdate"/>
            <action content="打开" activationType="protocol" arguments="https://example.com"/>
            <action content="拒绝" activationType="foreground" arguments="deny"/></actions></toast>"#;
        let c = controls(xml, &[]);
        assert_eq!(c.inputs[0].hint, "回复");
        assert_eq!(c.submit(0), Some(0));
        assert_eq!(c.buttons.len(), 4);
        assert_eq!(c.buttons[0].action, Action::Foreground("type=reply&tag=73".into()));
        assert_eq!(c.buttons[1].action, Action::Background("approve".into()));
        assert!(c.buttons[1].pending);
        assert_eq!(c.buttons[2].action, Action::Protocol("https://example.com".into()));
        assert_eq!(controls(&xml.replace("hint-inputId", "unknown"), &[]).submit(0), None);
        assert_eq!(controls(&xml.replace("https://example.com", "file:///bad.exe"), &[]).buttons.len(), 3);
    }

    #[test]
    fn system_commands_and_selections_keep_the_selected_value() {
        let c = controls("<toast scenario='alarm'><actions hint-systemCommands='SnoozeAndDismiss'/></toast>", &[]);
        assert_eq!(c.buttons[0].action, Action::Snooze);
        assert_eq!(c.buttons[1].action, Action::Dismiss);
        let c = controls("<toast><actions><input id='time' type='selection' defaultInput='10'><selection id='5' content='5 min'/><selection id='10' content='10 min'/></input><action arguments='snooze' activationType='system' hint-inputid='time'/></actions></toast>", &[]);
        assert_eq!(c.inputs[0].initial, "10");
        assert_eq!(c.inputs[0].options[0].0, "5");
        assert_eq!(c.submit(0), None);
    }
}
