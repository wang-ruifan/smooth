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
function Get-ReleaseTag { return $releaseTag }
function Build-Candidate([string]$Version, [string]$Commit, [string[]]$Approved) {
    if ($failBuild) { throw '模拟构建失败' }
    if ($Approved.Count) { Test-Features $Approved }
    if ((Read-Work write-tree) -ne (Read-Work rev-parse "$($Commit)^{tree}") -or (Get-SourceVersion $Commit) -ne $Version) {
        throw '候选提交与构建内容不一致。'
    }
    Set-Content -LiteralPath "$sync\candidate.exe" -Value $Commit -Encoding ascii
}

function Invoke-CodexReview {
    $calls.reviews++
    if (!$report) { throw '模拟比对失败' }
    $line = @{type='item.completed'; item=@{type='agent_message'; text=$report}} | ConvertTo-Json -Compress
    Read-CodexResult (@(
        '{"type":"thread.started","thread_id":"0199a213-81c0-7800-8aa1-bbab2a035a53"}'
        '{"type":"item.completed","item":{"type":"agent_message","text":"比对中"}}'
        $line
        '{"type":"turn.completed"}'
    ) -join [Environment]::NewLine)
}

function Open-CodexThread([string]$Thread) {
    if ($Thread -cne '0199a213-81c0-7800-8aa1-bbab2a035a53') { throw '打开了错误的对话。' }
    $calls.opens++
}

function Test-CustomUpdate {
    $calls = @{ reviews = 0; opens = 0 }
    $releaseTag = 'v1.1.0'
    $report = '未发现功能重叠。'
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

    if ($calls.reviews -or $calls.opens) { throw '个人更新不应调用 Codex。' }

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
    if ($calls.reviews -ne 1 -or $calls.opens) { throw '无冲突的重试应复用只读结果，不打开桌面。' }
    Test-OfficialReview
    Write-Host '定制版和正式版同步测试通过。'
}

function Test-OfficialReview {
    Assert-Stopped { Read-CodexResult '{"type":"thread.started","thread_id":"id"}' } '不完整'
    Assert-Stopped { Read-CodexResult '{"type":"turn.failed"}' } '比对失败'
    [IO.Directory]::CreateDirectory("$root\custom") | Out-Null
    $rules = @(
        @{ feature = '任务栏网速'; file = 'local.txt'; contains = 'local' }
        @{ feature = '通知'; file = 'feature.txt'; contains = 'custom' }
    )
    $rules | ConvertTo-Json | Set-Content "$root\custom\checks.json" -Encoding UTF8
    Read-Git add custom/checks.json | Out-Null
    Read-Git commit -m checks | Out-Null
    $base = Read-Git rev-parse HEAD
    $ExpectedTag = $releaseTag = 'v1.2.0'
    Set-Content "$remote\Cargo.toml" 'version = "1.2.0"' -Encoding ascii
    Set-Content "$remote\new.txt" 'official' -Encoding ascii
    Invoke-RemoteGit add Cargo.toml new.txt | Out-Null
    Invoke-RemoteGit commit -m official | Out-Null
    Invoke-RemoteGit tag $releaseTag | Out-Null
    $target = Invoke-RemoteGit rev-parse HEAD

    # 验证跨文件功能重叠也会阻止快进。
    $report = ''
    Assert-Stopped { Invoke-Sync } '模拟比对失败'
    Assert-Stopped { Get-ReviewFeatures '无法比对' $false } '未完成比对'
    Assert-Stopped { Get-ReviewFeatures '待选择：未知功能' $false } '未登记'
    $report = '待选择：任务栏网速、通知'
    Assert-Stopped { Invoke-Sync } '选择每项功能'
    Assert-Stopped { Invoke-Sync } '选择每项功能'
    $task = Get-Content "$sync\codex.md" -Raw -Encoding UTF8
    if ($calls.opens -ne 1 -or $calls.reviews -ne 3 -or (Read-Git rev-parse HEAD) -ne $base -or (Read-Work ls-files -u) -or
        !$task.Contains('Codex 对话内用原生预览') -or !$task.Contains('A 保留定制、B 使用官方、C 两者融合')) {
        throw '功能比对、对话复用或预览提示词有误。'
    }
    [IO.Directory]::CreateDirectory("$work\out") | Out-Null
    $answer = @{ base = $base; target = $target; tree = (Read-Work write-tree); choices = @(
        @{ feature = '任务栏网速'; choice = 'B' }
        @{ feature = '通知'; choice = 'A' }
    ) }
    function Save-Answer { $answer | ConvertTo-Json -Depth 4 | Set-Content "$work\out\choices.json" -Encoding UTF8 }
    $review = Get-Content "$sync\review.json" -Encoding UTF8 -Raw | ConvertFrom-Json
    $answer.choices[0].choice = 'C'
    Save-Answer
    if ((Get-ApprovedFeatures $review $answer.tree) -cne '任务栏网速') { throw '融合选择未生效。' }
    $answer.choices[0].choice = 'B'
    $answer.choices[1].choice = 'D'
    Save-Answer
    Assert-Stopped { Invoke-Sync } '确认「通知」'
    $answer.choices[1].choice = 'A'
    Save-Answer
    $rules[0].file = 'new.txt'
    $rules[0].contains = 'official'
    $rules | ConvertTo-Json | Set-Content "$work\custom\checks.json" -Encoding UTF8
    Read-Work add custom/checks.json | Out-Null
    Assert-Stopped { Invoke-Sync } '选择与本次合并不符'
    Assert-Stopped { Test-Features @('通知') } '原保护规则'
    $answer.tree = Read-Work write-tree
    Save-Answer
    Invoke-Sync
    if ((Read-Git rev-parse 'HEAD^2') -ne $target -or $calls.opens -ne 1) { throw '选用官方方案后未完成合并。' }

    # 验证解决 Git 冲突后仍需确认同功能的方案。
    $ExpectedTag = $releaseTag = 'v1.3.0'
    Set-Content "$remote\Cargo.toml" 'version = "1.3.0"' -Encoding ascii
    Set-Content "$remote\local.txt" 'conflict' -Encoding ascii
    Invoke-RemoteGit add Cargo.toml local.txt | Out-Null
    Invoke-RemoteGit commit -m conflict | Out-Null
    Invoke-RemoteGit tag $releaseTag | Out-Null
    $report = "**待选择：通知**$([Environment]::NewLine)请选择通知的处理方式。"
    Assert-Stopped { Invoke-Sync } 'Resolve.cmd'
    Assert-Stopped { Invoke-Sync } 'Resolve.cmd'
    if ($calls.opens -ne 2 -or $calls.reviews -ne 4 -or !(Read-Work ls-files -u) -or
        !(Get-Content "$sync\codex.md" -Encoding UTF8 -Raw).Contains('local.txt')) { throw '未保留冲突或重复创建对话。' }
    Set-Content "$work\local.txt" 'resolved' -Encoding ascii
    Read-Work add local.txt | Out-Null
    Assert-Stopped { Invoke-Sync } '选择每项功能'
    [IO.Directory]::CreateDirectory("$work\out") | Out-Null
    $answer = @{ base = (Read-Work rev-parse HEAD); target = (Read-Work rev-parse MERGE_HEAD); tree = (Read-Work write-tree)
        choices = @(@{ feature = '通知'; choice = 'A' }) }
    Save-Answer
    Invoke-Sync
    if ((Get-Content "$root\local.txt") -ne 'resolved' -or (Test-Path $work)) { throw '解决冲突后未恢复更新。' }

    # 验证只有代码冲突时无需填写功能选择。
    $ExpectedTag = $releaseTag = 'v1.4.0'
    Set-Content "$remote\Cargo.toml" 'version = "1.4.0"' -Encoding ascii
    Set-Content "$remote\local.txt" 'next' -Encoding ascii
    Invoke-RemoteGit commit -am next | Out-Null
    Invoke-RemoteGit tag $releaseTag | Out-Null
    $report = '仅有代码冲突。'
    Assert-Stopped { Invoke-Sync } 'Resolve.cmd'
    Set-Content "$work\local.txt" 'resolved again' -Encoding ascii
    Read-Work add local.txt | Out-Null
    Invoke-Sync
    if ($calls.opens -ne 3 -or $calls.reviews -ne 5 -or (Test-Path $work)) { throw '代码冲突处理失败。' }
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
