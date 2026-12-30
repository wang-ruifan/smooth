[CmdletBinding(DefaultParameterSetName='Open')]
param(
    [Parameter(ParameterSetName='Open')][switch]$Check,
    [Parameter(Mandatory,ParameterSetName='Record')][ValidatePattern('^[0-9a-f]{32}$')][string]$Request,
    [Parameter(ParameterSetName='Record')][ValidateNotNullOrEmpty()][string]$Report,
    [Parameter(ParameterSetName='Record')][ValidateNotNullOrEmpty()][string]$Ask,
    [Parameter(ParameterSetName='Record')][switch]$Finish,
    [Parameter(ParameterSetName='Record')][ValidateNotNullOrEmpty()][string]$Choices,
    [Parameter(ParameterSetName='Record')][switch]$Failed
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$root = Split-Path -Parent $PSScriptRoot
$sync = Join-Path $root 'out\sync'
$work = Join-Path $sync 'work'
. "$PSScriptRoot\review.ps1"

if (!(Test-Path -LiteralPath "$work\.git" -PathType Leaf) -or !(Test-Path -LiteralPath "$sync\codex.md" -PathType Leaf)) {
    throw '当前没有待处理的官方更新。'
}
$base = git -C $work rev-parse --verify HEAD
$target = git -C $work rev-parse --verify MERGE_HEAD
if (!$base -or !$target -or (git -C $root rev-parse HEAD) -cne $base) { throw '合并目标已变化，请重新同步。' }
if ($Request) {
    $completed = Set-DesktopReview $Request $env:CODEX_THREAD_ID $Report $Ask -Finish:$Finish -Choices $Choices -Failed:$Failed
    if ($completed.desktop) {
        & "$PSScriptRoot\update.ps1" -ResumeRequest $Request
        if ($LASTEXITCODE) { exit $LASTEXITCODE }
    } elseif ($Finish) {
        Write-Host '已通知正在等待的更新程序继续验证。'
    }
} else {
    $url = Get-ReviewLink (Read-DesktopReview)
    if ($Check) { Write-Output $url }
    else { Open-ReviewLink $url }
}
