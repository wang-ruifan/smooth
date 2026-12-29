# Smooth 定制版

日常修改在 `custom` 分支完成。每完成一项功能，提交相关文件，并在这里登记验证方法。源码从 `8575e63` 起步，保留了当时已经合入的开发功能。后续只跟随 [官方正式版](https://github.com/fursonek/smooth/releases/latest)。

## 日常更新

- 在定制版的「设置 → 关于」检查更新。出现新版后，查看更新内容，点击「同步定制版」。成功后程序自动重启，启动失败会恢复原程序。源码和程序分开管理。
- 也可双击仓库根目录的 `Update.cmd`。命令行入口生成 `out\custom\smooth.exe`，保留上一次的程序副本。已安装的版本用应用内更新。移动源码仓库后，在新位置运行 `powershell -NoProfile -ExecutionPolicy Bypass -File .\custom\update.ps1 -Rebuild` 并使用新程序。
- 仅检查版本可运行 `powershell -NoProfile -ExecutionPolicy Bypass -File .\custom\update.ps1 -Check`。需要 Git、Rust MSVC、Visual Studio C++ 构建工具和 Windows SDK。脚本支持项目内的 `target\toolchain`。
- 同步前先提交需要保留的代码。脚本遇到未提交文件、其他 Git 操作或并发更新会暂停。主目录里正在编辑的内容不会自动提交。

## 合并与恢复

脚本核对官方版本和标签，建立 `backup/before-版本-提交` 本地备份，在 `out\sync\work` 单独合并。通过功能检查、工作区测试、正式构建和程序版本检查后，才让 `custom` 快进到验证过的提交。

出现冲突时，在更新窗口点击「Codex」或双击 `Resolve.cmd` 启动本机 Codex CLI。也可在 Codex 桌面端打开隔离目录，指定 `out\sync\codex.md` 这份任务。AI 仅在你主动启动后参与。检查改动，逐个暂存已解决的文件，保留合并状态，重新点击同步。失败日志在 `out\sync\update.log`。

需要找回旧代码时用 `git branch --list 'backup/*'` 查找备份，再用 `git switch -c recovery <备份分支名>` 打开旧版本。若隔离目录对应另一轮更新，先保留所需改动，再在隔离目录里结束旧合并。可用 `git worktree remove out/sync/work` 移除干净的临时工作树。

## 已登记功能

| 功能 | 检查方法 |
| --- | --- |
| Codex 状态和用量 | 在「AI 额度」开启 Codex 和「Codex 状态和 Token」。查看任务栏的状态、今日 Token、可用的 5h 和 7d 额度及重置时间。开启动画并关闭省电模式，确认工作时绿灯呼吸，等待输入或批准时黄灯双闪。点击任务栏确认 ChatGPT 图标，在「用量」和「最近」间切换，分别查看今日用量最高和最近活跃的五个对话。中文详情按万、百万、千万、亿保留三位小数，悬停可看精确值。 |
| Argus 性能监测 | 在 Argus「设置 → AI 访问」开启只读访问并保留历史记录。悬停 CPU、内存或 GPU 查看占用最高的程序。展开后点近 10 分钟的曲线或峰值查看当时的进程，点「实时」返回。完全退出 Argus 后检查原面板恢复，再启动 Argus 检查自动重连。 |
| 最大化时的毛玻璃背景 | 在「设置 → 任务栏 → 任务栏后面的背景」选择「窗口最大化时」。最大化窗口后，只有所在屏幕的任务栏底部壁纸模糊并压暗，分块位置、圆角、阴影和间距保持原样。还原或最小化该屏所有最大化窗口、显示桌面后，底层恢复透明。 |
| 开始菜单固定项 | 默认按 Windows 开始菜单顺序显示。调整任务栏后确认开始菜单保持不变，在 Smooth 开始菜单内调整顺序后重启确认保留。 |
| Windows 通知横幅 | 使用默认配置打开「设置 → 通知」，确认「隐藏 Windows 的通知横幅」已开启。关闭该选项后重启，确认仍为关闭状态。 |
| 定制版更新 | 在「关于」看到 custom。更新按钮显示「同步定制版」，编译结果的 `--custom-root` 返回主仓库路径。 |
| 更新保护 | 验证未提交修改时暂停、发生冲突时保留两边、测试或构建失败时主分支保持原样。 |

新增功能时，在 `custom/checks.json` 登记必须保留的文件和代码片段，并补充对应的 Rust 行为测试。脚本读取合并前的清单检查候选代码。界面或系统交互仍需按清单手动核对。

## 远端备份

`upstream` 指向 `https://github.com/fursonek/smooth.git`。本机已用 `git config --local smooth.autoPush true` 启用自动推送，目标为公开仓库 `wang-ruifan/smooth` 的 `custom` 分支。只推送已提交的历史，请勿提交私密内容。其他克隆默认关闭。运行 `git config --local smooth.autoPush false` 可关闭自动推送。网络或远端分支冲突时保留本地提交，处理后重试，脚本不会强推。
