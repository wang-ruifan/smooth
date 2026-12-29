use serde_json::{json, Value};
use smooth_platform::util;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;
use windows::core::w;
use windows::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

fn installed() -> Option<PathBuf> {
    let path = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Argus";
    let folder = util::reg_text(HKEY_LOCAL_MACHINE, path, "InstallLocation")?;
    let exe = PathBuf::from(folder.trim_matches('"')).join("argus.exe");
    (exe.is_absolute() && exe.is_file()).then_some(exe)
}

/// 复用只读桥接进程，关闭时只回收 Smooth 启动的子进程。
pub(super) struct Bridge {
    pub exe: String,
    child: Child,
    replies: Receiver<Value>,
    id: u64,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Bridge {
    pub(super) fn connect() -> Option<Self> {
        let exe = installed()?.to_str()?.to_owned();
        // 仅在只读接口存在时启动桥接，避免 Argus 退出后反复创建进程。
        unsafe {
            let mut file = WIN32_FIND_DATAW::default();
            let found = FindFirstFileW(w!(r"\\.\pipe\Argus.Automation.*"), &mut file).ok()?;
            let _ = FindClose(found);
        }
        let child = Command::new(&exe).arg("--mcp").creation_flags(CREATE_NO_WINDOW.0).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let (tx, replies) = channel();
        let mut bridge = Self { exe, child, replies, id: 0 };
        let out = bridge.child.stdout.take()?;
        util::thread("argus-read", move || {
            let mut reader = BufReader::new(out);
            loop {
                let mut line = String::new();
                if reader.by_ref().take(4 << 20).read_line(&mut line).is_err() || !line.ends_with('\n') {
                    break;
                }
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { break };
                if msg.get("id").is_some() && tx.send(msg).is_err() {
                    break;
                }
            }
        });
        let init = json!({"protocolVersion":"2025-06-18", "capabilities":{}, "clientInfo":{"name":"Smooth", "version":env!("CARGO_PKG_VERSION")}});
        let response = bridge.request("initialize", init)?;
        if response["serverInfo"]["name"] != "argus" {
            return None;
        }
        bridge.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
        Some(bridge)
    }

    fn send(&mut self, msg: Value) -> Option<()> {
        writeln!(self.child.stdin.as_mut()?, "{msg}").ok()
    }

    fn request(&mut self, method: &str, params: Value) -> Option<Value> {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}))?;
        let mut reply = self.replies.recv_timeout(Duration::from_secs(2)).ok()?;
        if reply["id"] != self.id || reply["jsonrpc"] != "2.0" {
            return None;
        }
        Some(reply.get_mut("result")?.take())
    }

    pub(super) fn query(&mut self, name: &str, arguments: Value) -> Option<Value> {
        let out = self.request("tools/call", json!({"name":name,"arguments":arguments}))?;
        if out["isError"] == true {
            return None;
        }
        serde_json::from_str(out["content"][0]["text"].as_str()?).ok()
    }
}
