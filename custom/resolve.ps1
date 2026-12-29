param([switch]$Check)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$sync = Join-Path (Split-Path -Parent $PSScriptRoot) 'out\sync'
$work = Join-Path $sync 'work'
$cli = (Get-Command codex.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
if (!$cli) {
    $package = Get-AppxPackage -Name OpenAI.Codex -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($package) { $cli = Join-Path $package.InstallLocation 'app\resources\codex.exe' }
}
if (!$cli -or !(Test-Path -LiteralPath $cli -PathType Leaf)) {
    throw '请在 Codex 桌面端打开 out\sync\work，并让它阅读上级目录的 codex.md。'
}
if ($Check) { Write-Output $cli; exit 0 }
if (!(Test-Path -LiteralPath "$work\.git" -PathType Leaf) -or !(Test-Path -LiteralPath "$sync\codex.md")) {
    throw '当前没有待处理的定制更新。'
}
& $cli -C $work --sandbox workspace-write '请阅读上级目录的 codex.md 与当前目录的 CUSTOM.md。只在当前隔离工作树处理冲突并暂存已解决的文件。不要提交、推送或修改主工作区。'
exit $LASTEXITCODE
