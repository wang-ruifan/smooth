$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\update.ps1" -Custom

function Assert-Stopped([scriptblock]$Action, [string]$Reason) {
    try { & $Action } catch {
        if (!$_.Exception.Message.Contains($Reason)) { throw }
        return
    }
    throw "未按预期停止更新，预期原因是 $Reason。"
}

# 用本地仓库验证同步过程，替换联网查询和耗时的编译。
function Get-ReleaseTag { return 'v1.1.0' }
function Build-Candidate([string]$Version, [string]$Commit) {
    if ($failBuild) { throw '模拟构建失败' }
    if ((Read-Work write-tree) -ne (Read-Work rev-parse "$($Commit)^{tree}") -or (Get-SourceVersion $Commit) -ne $Version) {
        throw '候选提交与构建内容不一致。'
    }
    Set-Content -LiteralPath "$sync\candidate.exe" -Value $Commit -Encoding ascii
}

function Test-CustomUpdate {
    $root = Join-Path $fixture 'local'
    $sync = Join-Path $root 'out\sync'
    $work = Join-Path $sync 'custom-work'
    $log = Join-Path $sync 'update.log'
    $official = Join-Path $fixture 'remote'
    $remote = "$official.git"
    [IO.Directory]::CreateDirectory($sync) | Out-Null
    Invoke-Tool git init -b custom $remote | Out-Null
    function Invoke-RemoteGit { Invoke-Tool git -C $remote @args }
    Invoke-RemoteGit config user.name Smooth | Out-Null
    Invoke-RemoteGit config user.email smooth@example.invalid | Out-Null
    Set-Content "$remote\.gitignore" '/out/' -Encoding ascii
    Set-Content "$remote\Cargo.toml" @('[workspace.package]', 'version = "1.0.0"') -Encoding ascii
    Invoke-RemoteGit add .gitignore Cargo.toml | Out-Null
    Invoke-RemoteGit commit -m base | Out-Null
    $RunningCommit = Invoke-RemoteGit rev-parse HEAD
    Read-Git init -b custom | Out-Null
    Read-Git config user.name Smooth | Out-Null
    Read-Git config user.email smooth@example.invalid | Out-Null
    Read-Git remote add origin $remote | Out-Null
    Read-Git fetch origin custom | Out-Null
    Read-Git checkout -B custom FETCH_HEAD | Out-Null
    Assert-Stopped { Invoke-Sync } 'wang-ruifan/smooth'
    $personal = @(Read-Git remote get-url origin)
    Set-Content "$remote\feature.txt" 'custom' -Encoding ascii
    Invoke-RemoteGit add feature.txt | Out-Null
    Invoke-RemoteGit commit -m feature | Out-Null
    $ExpectedCommit = $RunningCommit
    Assert-Stopped { Invoke-Sync } '远端 custom 已变化'
    $ExpectedCommit = Invoke-RemoteGit rev-parse HEAD
    $failBuild = $true
    Assert-Stopped { Invoke-Sync } '模拟构建失败'
    if ((Read-Git rev-parse HEAD) -ne $RunningCommit -or (Test-Path $work)) { throw '构建失败后没有保留原分支或清理隔离目录。' }
    $failBuild = $false
    Invoke-Sync
    if ((Read-Git rev-parse HEAD) -ne $ExpectedCommit -or !(Test-Path "$root\feature.txt")) { throw '同版本提交未同步。' }
    Set-Content "$sync\candidate.exe" 'old' -Encoding ascii
    Invoke-Sync
    if ((Get-Content "$sync\candidate.exe") -ne $ExpectedCommit) { throw '源码已同步时未更新旧程序。' }
    $RunningCommit = $ExpectedCommit
    Assert-Stopped { Invoke-Sync } '没有可从当前程序快进'
    Set-Content "$root\local.txt" 'local' -Encoding ascii
    Assert-Stopped { Invoke-Sync } '未提交'
    Read-Git add local.txt | Out-Null
    Read-Git commit -m local | Out-Null
    $localHead = Read-Git rev-parse HEAD
    Set-Content "$remote\Cargo.toml" @('[workspace.package]', 'version = "1.1.0"') -Encoding ascii
    Invoke-RemoteGit commit -am upstream | Out-Null
    $ExpectedCommit = Invoke-RemoteGit rev-parse HEAD
    Assert-Stopped { Invoke-Sync } '独立提交'
    if ((Read-Git rev-parse HEAD) -ne $localHead) { throw '本地独立提交被覆盖。' }

    # 验证正式版构建失败后仍能继续合并。
    Invoke-RemoteGit tag v1.1.0 | Out-Null
    Read-Git remote add upstream $remote | Out-Null
    $Custom = $false
    $ExpectedTag = 'v1.1.0'
    $ExpectedCommit = $null
    $work = Join-Path $sync 'work'
    $failBuild = $true
    Assert-Stopped { Invoke-Sync } '模拟构建失败'
    if ((Read-Git rev-parse HEAD) -ne $localHead -or (Read-Work rev-parse MERGE_HEAD) -ne (Invoke-RemoteGit rev-parse HEAD)) { throw '未保留正式版合并状态。' }
    Assert-Stopped { $Custom = $true; Invoke-Sync } '请先完成隔离目录中的正式版更新'
    $failBuild = $false
    Invoke-Sync
    if ((Read-Git rev-parse HEAD) -ne (Get-Content "$sync\candidate.exe") -or (Read-Git rev-parse 'HEAD^1') -ne $localHead -or
        (Read-Git rev-parse 'HEAD^2') -ne (Invoke-RemoteGit rev-parse HEAD) -or (Test-Path $work)) { throw '正式版合并提交不匹配。' }
    Write-Host '定制版和正式版同步测试通过。'
}

Invoke-WithCargoLock {
    $parent = [IO.Directory]::CreateDirectory("$root\out").FullName
    $fixture = Join-Path $parent "update-test-$([guid]::NewGuid().ToString('N'))"
    try { Test-CustomUpdate }
    catch {
        $trace = Join-Path $fixture 'local\out\sync\update.log'
        if (Test-Path -LiteralPath $trace) { Get-Content -LiteralPath $trace -Encoding UTF8 -Tail 12 | Write-Host }
        Write-Host $_.ScriptStackTrace
        throw
    }
    finally {
        if (Test-Path -LiteralPath $fixture) {
            $resolved = (Resolve-Path -LiteralPath $fixture).Path
            if ($resolved -ne $fixture -or (Split-Path -Parent $resolved) -ne $parent) { throw '测试目录路径异常。' }
            Remove-Item -LiteralPath $resolved -Recurse -Force
        }
    }
}
