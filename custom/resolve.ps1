param([switch]$Check)

function Get-CodexCli {
    $cli = (Get-Command codex.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
    if (!$cli) {
        $package = Get-AppxPackage -Name OpenAI.Codex -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($package) { $cli = Join-Path $package.InstallLocation 'app\resources\codex.exe' }
    }
    if (!$cli -or !(Test-Path -LiteralPath $cli -PathType Leaf)) { throw '请安装并登录 Codex 桌面版。' }
    return $cli
}

function Open-CodexThread([string]$Thread) {
    if ($Thread -cnotmatch '^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$') { throw 'Codex 对话编号无效。' }
    Start-Process -FilePath "codex://threads/$Thread" -ErrorAction Stop
}

# 用桌面版可继续的本地会话执行第一轮只读比对。
function Invoke-CodexReview {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = Get-CodexCli
    $start.WorkingDirectory = $work
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.StandardOutputEncoding = [Text.Encoding]::UTF8
    $start.Arguments = 'exec --json --sandbox read-only "只读比对 Smooth 官方新版与我的定制。请先阅读 ../codex.md，按首轮比对要求回复。遇到同功能更新，直接在 Codex 对话里展示保留定制、使用官方、两者融合的效果，逐项问我，等我选择。"'
    $process = [Diagnostics.Process]::Start($start)
    try {
        $process.StandardInput.Close()
        $output = $process.StandardOutput.ReadToEndAsync()
        $errors = $process.StandardError.ReadToEndAsync()
        if (!$process.WaitForExit(900000)) {
            $process.Kill()
            throw 'Codex 比对超时，请重试。'
        }
        if ($process.ExitCode -ne 0) {
            Add-Content -LiteralPath $log -Encoding UTF8 -Value $errors.Result
            throw 'Codex 比对失败，请检查登录和 out\sync\update.log 后重试。'
        }
        return Read-CodexResult $output.Result
    } finally { $process.Dispose() }
}

function Read-CodexResult([string]$Output) {
    $thread = $message = $done = $null
    foreach ($line in ($Output -split '\r?\n')) {
        if (!$line.Trim()) { continue }
        $event = $line | ConvertFrom-Json
        switch ($event.type) {
            'thread.started' { $thread = $event.thread_id }
            'item.completed' { if ($event.item.type -eq 'agent_message') { $message = $event.item.text } }
            'turn.completed' { $done = $true }
            'turn.failed' { throw 'Codex 比对失败，请重试。' }
        }
    }
    if (!$done -or !$message -or !$thread) { throw 'Codex 比对结果不完整，请重试。' }
    return @{ thread = $thread; message = $message.Trim() }
}

if ($MyInvocation.InvocationName -eq '.') { return }

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
if ($Check) { Write-Output (Get-CodexCli); exit 0 }
$sync = Join-Path (Split-Path -Parent $PSScriptRoot) 'out\sync'
$work = Join-Path $sync 'work'
if (!(Test-Path -LiteralPath "$work\.git" -PathType Leaf) -or !(Test-Path -LiteralPath "$sync\review.json")) {
    throw '当前没有待处理的官方更新。'
}
$review = Get-Content -LiteralPath "$sync\review.json" -Raw -Encoding UTF8 | ConvertFrom-Json
if ($review.base -cne (git -C $work rev-parse HEAD) -or $review.target -cne (git -C $work rev-parse --verify MERGE_HEAD)) {
    throw '合并目标已变化，请重新同步。'
}
Open-CodexThread $review.thread
