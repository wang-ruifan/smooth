[CmdletBinding(DefaultParameterSetName='Open')]
param(
    [Parameter(ParameterSetName='Open')][switch]$Check,
    [Parameter(Mandatory,ParameterSetName='Record')][ValidatePattern('^[0-9a-f]{32}$')][string]$Request,
    [Parameter(ParameterSetName='Record')][ValidateNotNullOrEmpty()][string]$Report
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
    Set-DesktopReview $Request $env:CODEX_THREAD_ID $Report
} else {
    $url = Get-ReviewLink (Read-DesktopReview)
    if ($Check) { Write-Output $url }
    else { Open-ReviewLink $url }
}
