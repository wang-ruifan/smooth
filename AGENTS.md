# Smooth 项目规则

## 定制功能维护与提交

每次新增、修改或修复功能时，主动完成以下步骤，无需用户再次提醒。用户在当前任务中另有要求时，按用户要求执行。

1. 在 `custom` 分支开发。开始前查看 `git status -sb`、已暂存和未暂存的差异，阅读 `CUSTOM.md` 和 `custom/checks.json`，区分本次任务与已有改动。
2. 维护 `CUSTOM.md` 的「已登记功能」表。新增功能时添加一行，修改功能时更新原行，写清操作步骤和预期结果。补齐本次涉及但尚未登记的功能。
3. 维护 `custom/checks.json`。每项定制功能至少有一条保护规则。`file` 使用仓库相对路径，`contains` 选用能识别该功能的稳定代码片段或行为测试名。重命名、移动或重构时同步调整规则。已有规则仍准确时保留，避免重复。
4. 为可自动验证的行为补充或更新测试。提交前按 `custom/update.ps1` 的 `Test-Features` 逻辑检查待提交版本，确认 JSON 可解析、文件存在、代码片段大小写完全匹配。检查失败时修复原因，禁止为通过检查而删减保护规则。
5. 完成功能并验证后，自动将相关代码、测试、清单和保护规则一起提交，使用简短的中文提交信息。只提交本次任务的文件或差异片段，尤其注意多人同时修改的清单。保留其他改动及其暂存状态，禁止全量暂存。提交后核对提交内容和工作区状态，向用户报告提交号与验证结果。
6. 本仓库启用 `smooth.autoPush` 时，确认 `origin` 指向个人公开仓库 `wang-ruifan/smooth`，检查待推送内容不含私密信息，再自动推送到 `origin/custom`。推送失败时保留本地提交并说明原因，禁止强推。

## 同步官方正式版

- 从「设置 → 关于」或 `Update.cmd` 调用 `custom/update.ps1`，只同步 `upstream`（`fursonek/smooth`）的正式 Release。保留原有备份、隔离合并、功能检查、测试、编译和启动回退流程。
- 用户在 Codex 中说「同步 Smooth」时，按用户要求在已有的 smooth 项目自动新建比对对话并发送提示词。先执行 `powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\custom\update.ps1 -PrepareReview`。已包含目标或准备失败时直接报告结果。仅检查版本时使用 `-Check`。
- 收到 `PROMPT` 时，通过 `mcp__codex_app__list_projects` 按主仓库绝对路径匹配已有本地项目，调用 `mcp__codex_app__create_thread`，target 使用该项目的 projectId 和 local 环境，prompt 使用 PROMPT 后的全文。收到 `THREAD` 时复用该对话。禁止启动 Codex CLI 或把隔离目录添加为桌面项目。
- 发起对话后，核对项目目录、任务号和 `out/sync/review.json`，跟踪比对结果。仅在 `ask` 有待选项时用 `mcp__codex_app__navigate_to_codex_page` 打开该对话。验证由比对对话执行 `-Finish` 后自动接续，不要重复启动。上轮验证中断后收到 `RESUME 任务号` 时，执行同一更新脚本的 `-ResumeRequest 任务号`。
- 比对对话先读 `out/sync/codex.md` 并登记。只读检查官方增量和已登记功能，包含 Git 自动合并成功的改动。用 `-Report` 登记全部重叠，用 `-Ask` 单列新取舍。纯代码冲突自动解决，兼容的修复、优化和新增功能自动融合。按 `CUSTOM.md`、行为测试和现有代码沿用已确认的操作和默认值。
- 只有必须牺牲功能或改变使用习惯、现有偏好又无法决定时才询问。仅为这些新取舍使用 `visualize:visualize` 在对话内嵌入预览，用 `viz-carousel` 左右切换保留定制、使用官方、两者融合及不同场景，模拟实际控件和行为。等用户明确选择，禁止仅给文字表格或选择题。无新取舍时直接在本轮继续。
- 只在隔离工作树处理并逐文件暂存，保留合并状态。将新确认的操作和预期结果写回功能表并补充行为测试。处理完成后按任务说明执行 `custom/resolve.ps1 -Request 任务号 -Finish`，有新取舍才附加 `-Choices`。比对或处理失败用 `-Failed` 通知更新程序并保留现场。此场景不执行日常自动提交和推送，由更新脚本完成验证、合并和推送。

## 编译与测试

- 整个项目同时只允许运行一个编译或测试任务。所有会话、子代理、工作树、构建配置和输出目录共用此限制。
- 启动前检查本项目正在运行的任务。已有任务时等待结束，能复用结果就直接复用。禁止另开终端或更换 `CARGO_TARGET_DIR` 并行执行。
- 在 Windows 上，启动任务前获取同一个命名互斥锁 `Local\Smooth-Cargo`，持有到任务退出后再释放。通过脚本触发编译或测试时，在最外层获取锁。
- 本机将 Cargo 编译并发数限制为 2。执行 `cargo build`、`cargo check`、`cargo clippy` 和 `cargo test` 时使用 `-j 2`。
- 本机将测试线程数也限制为 2。运行测试时使用 `cargo test -j 2 -- --test-threads=2`，已有更低限制时保留。
- GitHub Actions 的 `custom` 工作流按运行器可用的逻辑处理器数量设置编译并发数和测试线程数。
