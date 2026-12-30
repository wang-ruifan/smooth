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
function Get-FileHash { throw '当前环境没有 Get-FileHash。' }
function Build-Candidate([string]$Commit) {
    if ($Custom -and !$Rebuild) { throw '定制版自动更新启动了本机编译。' }
    if ($failBuild) { throw '模拟构建失败' }
    if ((Read-Work write-tree) -ne (Read-Work rev-parse "$($Commit)^{tree}")) {
        throw '候选提交与构建内容不一致。'
    }
    Set-Content -LiteralPath "$sync\candidate.exe" -Value $Commit -Encoding ascii
}

function Save-ReleaseAsset([string]$Url, [string]$Path) {
    $asset = "https://github.com/wang-ruifan/smooth/releases/download/custom-$source/smooth.exe"
    if ($failDownload) { throw '模拟下载失败' }
    if ($Url -ceq "$asset.sha256") {
        [IO.File]::WriteAllText($Path, $source)
        $digest = Get-CandidateHash $Path
        [IO.File]::WriteAllText($Path, "$digest  smooth.exe`n")
    } elseif ($Url -ceq $asset) {
        if ($duringDownload) { & $duringDownload }
        [IO.File]::WriteAllText($Path, $source)
        if ($corrupt) { [IO.File]::AppendAllText($Path, 'bad') }
    } else { throw "下载地址错误 $Url" }
}

function Test-CandidateIdentity([string]$Version, [string]$Commit) {
    return (Get-Content -LiteralPath "$sync\candidate.exe") -ceq $Commit -and (Get-SourceVersion $Commit) -ceq $Version
}

function Test-CloudUpdate {
    $head = "$ExpectedCommit`trefs/heads/custom"
    $tag = "refs/tags/custom-$ExpectedCommit"
    if ((Get-PublishedCommit @($head)) -or (Get-PublishedCommit @($head, "$RunningCommit`t$tag")) -or
        (Get-PublishedCommit @($head, "$RunningCommit`trefs/tags/custom-$RunningCommit"))) { throw '发布前就触发了安装。' }
    if ((Get-PublishedCommit @("$ExpectedCommit`t$tag", $head)) -cne $ExpectedCommit) { throw '没有识别已发布的提交。' }
    Assert-Stopped { Get-PublishedCommit @("bad`trefs/heads/custom") } '无法检查'
    $failDownload = $true
    Assert-Stopped { Invoke-Sync } '模拟下载失败'
    $failDownload = $false
    $corrupt = $true
    Assert-Stopped { Invoke-Sync } 'SHA-256 校验失败'
    if ((Read-Git rev-parse HEAD) -ne $RunningCommit -or (Test-Path $work) -or
        (Test-Path "$sync\candidate.exe") -or (Test-Path "$sync\download.exe*")) { throw '无效下载改变了本机版本或残留临时文件。' }
}

function Test-CandidateReuse {
    $failBuild = $true
    $record = Get-Content -LiteralPath "$sync\candidate.json" -Raw -Encoding UTF8 | ConvertFrom-Json
    $reply = @(Invoke-Sync 6>&1 | ForEach-Object { "$_" })
    if ($reply -cnotcontains "CANDIDATE 1.0.0 $ExpectedCommit" -or $reply -cnotcontains "READY $($record.sha256)" -or
        $reply -cnotcontains '复用已验证的定制版') { throw '重试未返回已验证的程序和校验值。' }
    if ((Get-VerifiedCandidate '1.0.0' $record.tree $RunningCommit) -or
        (Get-VerifiedCandidate '1.0.1' $record.tree $ExpectedCommit) -or
        (Get-VerifiedCandidate '1.0.0' ('0' * 40) $ExpectedCommit)) { throw '提交、版本或源码不匹配时复用了程序。' }
    Assert-Stopped { $Rebuild = $true; Invoke-Sync } '模拟构建失败'
    $failDownload = $true
    Set-Content -LiteralPath "$sync\candidate.json" -Value '{' -Encoding ascii
    Assert-Stopped { Invoke-Sync } '模拟下载失败'
    $record | ConvertTo-Json | Set-Content -LiteralPath "$sync\candidate.json" -Encoding UTF8
    [IO.File]::WriteAllText("$sync\candidate.exe", 'abc', [Text.Encoding]::ASCII)
    if ((Get-CandidateHash) -cne 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad') { throw '文件校验值错误。' }
    Assert-Stopped { Invoke-Sync } '模拟下载失败'
}

# 模拟验证通过后合并中断，重试时必须沿用原提交号。
function Test-MergeRetry {
    $blockCheckout = $true
    function Read-Work {
        if ($blockCheckout -and $args[0] -ceq 'checkout') { throw '模拟合并中断' }
        Invoke-Tool git -C $work @args
    }
    Assert-Stopped { Invoke-Sync } '模拟合并中断'
    $record = Get-Content -LiteralPath "$sync\candidate.json" -Raw -Encoding UTF8 | ConvertFrom-Json
    if (Get-VerifiedCandidate $record.version $record.tree $localHead $RunningCommit) { throw '合并目标变化后复用了程序。' }
    $blockCheckout = $false
    $failBuild = $true
    Invoke-Sync
    if ((Read-Git rev-parse HEAD) -cne $record.commit) { throw '合并重试改变了候选提交号。' }
    Invoke-Sync
}

function Open-ReviewLink([string]$Url) {
    $calls.opens++
    $calls.link = $Url
}

function Send-TestReview([string]$Report, [string]$Ask) {
    $base = Read-Work rev-parse HEAD
    $target = Read-Work rev-parse MERGE_HEAD
    $id = (Read-DesktopReview).request
    $thread = '0199a213-81c0-7800-8aa1-bbab2a035a53'
    Set-DesktopReview $id $thread
    if ((Get-ReviewLink (Read-DesktopReview)) -cne "codex://threads/$thread") { throw '未回到原对话。' }
    Assert-Stopped { Set-DesktopReview ('0' * 32) $thread $Report } '本轮更新'
    Assert-Stopped { Set-DesktopReview $id ([guid]::NewGuid().ToString()) $Report } '本轮更新'
    Assert-Stopped { Set-DesktopReview $id $thread '未知功能' } '未登记'
    if ($null -ne (Read-DesktopReview).features) { throw '未完成比对就放行了更新。' }
    Assert-Stopped { Set-DesktopReview $id $thread -Finish } '请先登记'
    Set-DesktopReview $id $thread $Report $Ask
}

# 调用真实的对话入口，核对桌面任务和应用内任务的接续方式。
function Complete-TestReview([string]$Choices) {
    $base = Read-Work rev-parse HEAD
    $target = Read-Work rev-parse MERGE_HEAD
    $review = Read-DesktopReview
    $saved = $env:CODEX_THREAD_ID
    try {
        $env:CODEX_THREAD_ID = $review.thread
        $params = @{ Request = $review.request; Finish = $true }
        if ($Choices) { $params.Choices = $Choices }
        $reply = & "$root\custom\resolve.ps1" @params
        if ($review.desktop) {
            if ($reply -cne "RESUMED $($review.request)") { throw '桌面对话未恢复对应任务。' }
        } elseif ($reply) { throw '应用等待期间重复启动了更新。' }
    } finally { $env:CODEX_THREAD_ID = $saved }
}

# 验证下载中开始编辑、暂存后继续编辑和同名新文件都不影响安装。
function Test-IsolatedCustomUpdate {
    $original = $root
    $initial = $RunningCommit
    $target = $ExpectedCommit
    $root = Join-Path $fixture 'editing'
    $sync = Join-Path $root 'out\sync'
    $work = Join-Path $sync 'custom-work'
    Invoke-Tool git clone --branch custom $original $root | Out-Null
    [IO.Directory]::CreateDirectory($sync) | Out-Null
    $log = Join-Path $sync 'update.log'
    Read-Git remote set-url origin $remote | Out-Null
    $duringDownload = { Set-Content "$root\feature.txt" 'local' -Encoding ascii }
    Invoke-Sync
    if ((Read-Git rev-parse HEAD) -ne $RunningCommit -or (Get-Content "$root\feature.txt") -cne 'local' -or
        (Get-Content "$sync\candidate.exe") -ne $ExpectedCommit) { throw '下载中开始编辑时未隔离安装。' }

    $duringDownload = $null
    Set-Content "$root\Cargo.toml" 'staged' -Encoding ascii
    Read-Git add Cargo.toml | Out-Null
    Set-Content "$root\Cargo.toml" 'editing' -Encoding ascii
    Set-Content "$root\custom\checks.json" '{' -Encoding ascii
    $index = [Convert]::ToBase64String([IO.File]::ReadAllBytes("$root\.git\index"))
    Assert-Stopped { $Custom = $false; Invoke-Sync } '未提交'
    $Rebuild = $true
    $failBuild = $true
    Assert-Stopped { Invoke-Sync } '模拟构建失败'
    $failBuild = $false
    $reply = @(Invoke-Sync 6>&1 | ForEach-Object { "$_" })
    if ($reply -cnotcontains "CANDIDATE 1.0.0 $ExpectedCommit" -or $reply -cnotcontains "READY $(Get-CandidateHash)" -or
        (Get-Content "$sync\candidate.exe") -ne $ExpectedCommit -or (Test-Path $work)) { throw '未返回隔离构建的安装包。' }
    $ExpectedCommit = $RunningCommit = $null
    $Rebuild = $false
    Invoke-Sync
    if ((Get-Content "$root\out\custom\smooth.exe") -ne $target) { throw '命令行未安装远端提交。' }
    if ((Read-Git branch --show-current) -cne 'custom' -or (Read-Git rev-parse HEAD) -ne $initial -or
        [Convert]::ToBase64String([IO.File]::ReadAllBytes("$root\.git\index")) -cne $index -or
        (Get-Content "$root\Cargo.toml") -cne 'editing' -or (Get-Content "$root\feature.txt") -cne 'local' -or
        (Get-Content "$root\custom\checks.json") -cne '{') { throw '隔离安装改动了主分支、暂存区或工作文件。' }
}

function Test-CustomUpdate {
    $calls = @{ opens = 0 }
    $releaseTag = 'v1.1.0'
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
    [IO.Directory]::CreateDirectory("$remote\custom") | Out-Null
    Set-Content "$remote\custom\checks.json" '[]' -Encoding ascii
    Copy-Item -LiteralPath "$PSScriptRoot\resolve.ps1","$PSScriptRoot\review.ps1" -Destination "$remote\custom"
    Set-Content "$remote\custom\update.ps1" 'param($ResumeRequest) Write-Output "RESUMED $ResumeRequest"' -Encoding ascii
    Invoke-RemoteGit add .gitignore Cargo.toml custom/checks.json custom/resolve.ps1 custom/review.ps1 custom/update.ps1 | Out-Null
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
    Test-IsolatedCustomUpdate
    Test-CloudUpdate
    Invoke-Sync
    if ([IO.File]::ReadAllText("$env:SMOOTH_HOME\custom-root.txt") -cne $root) { throw '未登记本机仓库路径。' }
    if ((Read-Git rev-parse HEAD) -ne $ExpectedCommit -or !(Test-Path "$root\feature.txt")) { throw '同版本提交未同步。' }
    Test-CandidateReuse
    Invoke-Sync
    if ((Get-Content "$sync\candidate.exe") -ne $ExpectedCommit) { throw '源码已同步时未更新旧程序。' }
    $RunningCommit = $ExpectedCommit
    Assert-Stopped { Invoke-Sync } '没有可从当前程序快进'
    Set-Content "$root\local.txt" 'local' -Encoding ascii
    Assert-Stopped { Invoke-Sync } '没有可从当前程序快进'
    Read-Git add local.txt | Out-Null
    Read-Git commit -m local | Out-Null
    $localHead = Read-Git rev-parse HEAD
    Set-Content "$remote\Cargo.toml" @('[workspace.package]', 'version = "1.1.0"') -Encoding ascii
    Invoke-RemoteGit commit -am upstream | Out-Null
    $ExpectedCommit = Invoke-RemoteGit rev-parse HEAD
    Assert-Stopped { Invoke-Sync } '独立提交'
    if ((Read-Git rev-parse HEAD) -ne $localHead) { throw '本地独立提交被覆盖。' }

    if ($calls.opens -or (Test-Path "$sync\review.json")) { throw '个人更新不应调用 Codex。' }

    # 验证正式版构建失败后仍能继续合并。
    Invoke-RemoteGit tag v1.1.0 | Out-Null
    Read-Git remote add upstream $remote | Out-Null
    $Custom = $false
    $ExpectedTag = 'v1.1.0'
    $ExpectedCommit = $null
    $work = Join-Path $sync 'work'
    $failBuild = $true
    $PrepareReview = $true
    Invoke-Sync
    if ($calls.opens -or !(Test-Path "$sync\codex.md")) { throw '从 Codex 同步时应直接返回任务。' }
    Send-TestReview '无重叠'
    Invoke-Sync
    Complete-TestReview
    $PrepareReview = $false
    Assert-Stopped { Invoke-Sync -Resume ('0' * 32) } '任务已变化'
    Assert-Stopped { Invoke-Sync } '模拟构建失败'
    if ((Read-Git rev-parse HEAD) -ne $localHead -or (Read-Work rev-parse MERGE_HEAD) -ne (Invoke-RemoteGit rev-parse HEAD)) { throw '未保留正式版合并状态。' }
    Assert-Stopped { $Custom = $true; Invoke-Sync } '请先完成隔离目录中的正式版更新'
    $failBuild = $false
    Test-MergeRetry
    if ((Read-Git rev-parse HEAD) -ne (Get-Content "$sync\candidate.exe") -or (Read-Git rev-parse 'HEAD^1') -ne $localHead -or
        (Read-Git rev-parse 'HEAD^2') -ne (Invoke-RemoteGit rev-parse HEAD) -or (Test-Path $work)) { throw '正式版合并提交不匹配。' }
    if ($calls.opens) { throw '无冲突的重试应复用只读结果，不打开桌面。' }
    Test-OfficialReview
    Write-Host '定制版和正式版同步测试通过。'
}

function Test-OfficialReview {
    Assert-Stopped { Get-ReviewLink @{ thread = 'bad?id' } } '编号无效'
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

    # 验证跨文件重叠只询问新取舍。
    $pending = Invoke-Sync
    if (!$pending.request -or $pending.desktop) { throw '应用同步未进入等待状态。' }
    $link = [Uri]::UnescapeDataString($calls.link)
    if (!$link.StartsWith("codex://new?path=$root&prompt=") -or !$link.Contains('out/sync/codex.md') -or !$link.Contains('visualize:visualize') -or
        !$link.Contains((Read-DesktopReview).request)) { throw '未使用主项目路径和本轮提示词。' }
    Assert-Stopped { Set-DesktopReview $pending.request ([guid]::NewGuid().ToString()) '通知' '任务栏网速' } '未登记'
    Send-TestReview '任务栏网速、通知' '任务栏网速'
    $record = Read-DesktopReview
    Set-DesktopReview $record.request $record.thread -Failed
    Assert-Stopped { Wait-DesktopReview $pending } 'Codex 处理失败'
    $PrepareReview = $true
    $retry = Get-MergeReview $false
    if (!$retry.desktop -or $retry.failed -or $retry.thread -cne $record.thread) { throw '比对中断后未复用原对话。' }
    $PrepareReview = $false
    if ((Get-MergeReview $false).desktop) { throw '切回应用后仍会启动桌面更新脚本。' }
    Assert-Stopped { Set-DesktopReview $record.request $record.thread '无重叠' } '不同的比对结果'
    Assert-Stopped { Set-DesktopReview $record.request $record.thread '任务栏网速、通知' '无取舍' } '不同的比对结果'
    Assert-Stopped { Complete-TestReview } '选择与本次合并不符'
    Assert-Stopped { Complete-TestReview '通知=B' } '确认「任务栏网速」'
    Assert-Stopped { Complete-TestReview '任务栏网速=D' } '确认「任务栏网速」'
    Assert-Stopped { Complete-TestReview '任务栏网速=B、通知=C' } '选择与本次合并不符'
    if ((Invoke-Sync).request -cne $pending.request -or (Read-DesktopReview).tree) { throw '未选齐就结束了等待。' }
    $task = Get-Content "$sync\codex.md" -Raw -Encoding UTF8
    if ($calls.opens -ne 1 -or (Read-Git rev-parse HEAD) -ne $base -or (Read-Work ls-files -u) -or
        !$task.Contains('viz-carousel') -or !$task.Contains('场景按钮') -or !$task.Contains('最终回复中嵌入交互预览') -or
        !$task.Contains('Codex 对话内用原生预览') -or !$task.Contains('A 保留定制、B 使用官方、C 两者融合') -or
        !$task.Contains('只为 -Ask 中的功能') -or !$task.Contains('沿用已确认的具体行为') -or !$task.Contains('-Finish')) {
        throw '功能比对、对话复用或预览提示词有误。'
    }
    Complete-TestReview '任务栏网速=C'
    $review = Read-DesktopReview
    if ((Get-ApprovedFeatures $review $review.tree) -cne '任务栏网速') { throw '融合选择未生效。' }
    $rules[0].file = 'new.txt'
    $rules[0].contains = 'official'
    $rules | ConvertTo-Json | Set-Content "$work\custom\checks.json" -Encoding UTF8
    Read-Work add custom/checks.json | Out-Null
    Assert-Stopped { Invoke-Sync } '选择与本次合并不符'
    Assert-Stopped { Test-Features @('通知') } '原保护规则'
    Assert-Stopped { Test-Features @() } '原保护规则'
    Complete-TestReview '任务栏网速=B'
    Invoke-Sync -Resume $pending.request
    if ((Read-Git rev-parse 'HEAD^2') -ne $target -or $calls.opens -ne 1) { throw '选用官方方案后未完成合并。' }

    # 验证解决 Git 冲突后仍需确认同功能的方案。
    $ExpectedTag = $releaseTag = 'v1.3.0'
    Set-Content "$remote\Cargo.toml" 'version = "1.3.0"' -Encoding ascii
    Set-Content "$remote\local.txt" 'conflict' -Encoding ascii
    Invoke-RemoteGit add Cargo.toml local.txt | Out-Null
    Invoke-RemoteGit commit -m conflict | Out-Null
    Invoke-RemoteGit tag $releaseTag | Out-Null
    $pending = Invoke-Sync
    Send-TestReview '通知' '通知'
    if ($calls.opens -ne 2 -or !(Read-Work ls-files -u) -or
        !(Get-Content "$sync\codex.md" -Encoding UTF8 -Raw).Contains('local.txt')) { throw '未保留冲突或重复创建对话。' }
    Set-Content "$work\local.txt" 'resolved' -Encoding ascii
    Read-Work add local.txt | Out-Null
    Assert-Stopped { Complete-TestReview } '选择与本次合并不符'
    Complete-TestReview '通知=A'
    Invoke-Sync
    if ((Get-Content "$root\local.txt") -ne 'resolved' -or (Test-Path $work)) { throw '解决冲突后未恢复更新。' }

    # 验证只有代码冲突时无需填写功能选择。
    $ExpectedTag = $releaseTag = 'v1.4.0'
    Set-Content "$remote\Cargo.toml" 'version = "1.4.0"' -Encoding ascii
    Set-Content "$remote\local.txt" 'next' -Encoding ascii
    Invoke-RemoteGit commit -am next | Out-Null
    Invoke-RemoteGit tag $releaseTag | Out-Null
    Test-AutomaticReview '无重叠'
    if ($calls.opens -ne 3 -or (Test-Path $work)) { throw '代码冲突处理失败。' }

    $ExpectedTag = $releaseTag = 'v1.5.0'
    Set-Content "$remote\Cargo.toml" 'version = "1.5.0"' -Encoding ascii
    Invoke-RemoteGit commit -am compatible | Out-Null
    Invoke-RemoteGit tag $releaseTag | Out-Null
    Test-AutomaticReview '任务栏网速、通知'
    if ($calls.opens -ne 4 -or (Read-Git rev-parse 'HEAD^2') -ne (Invoke-RemoteGit rev-parse HEAD)) { throw '兼容更新没有自动合并。' }
}

# 模拟用户发送预填消息，验证一次启动就能等到合并完成。
function Test-AutomaticReview([string]$Report) {
    $calls.polls = 0
    function Start-Sleep {
        $calls.polls++
        switch ($calls.polls) {
            1 {
                Set-DesktopReview $Pending.request ([guid]::NewGuid().ToString())
            }
            2 {
                $thread = (Read-DesktopReview).thread
                Set-DesktopReview $Pending.request $thread $Report '无取舍'
                if (Read-Work ls-files -u) {
                    Set-Content "$work\local.txt" 'resolved again' -Encoding ascii
                    Read-Work add local.txt | Out-Null
                }
            }
            3 {
                Assert-Stopped { Complete-TestReview '通知=C' } '选择与本次合并不符'
                Complete-TestReview
            }
            default { throw '完成后仍在等待。' }
        }
    }
    $output = @(Invoke-Update 6>&1 | ForEach-Object { "$_" })
    if ($calls.polls -ne 3 -or $output -cnotcontains 'REVIEW 请在 Codex 发送预填消息' -or
        $output -cnotcontains 'REVIEW Codex 正在比对更新' -or $output -cnotcontains 'REVIEW Codex 正在合并更新' -or
        !($output -cmatch '^READY ')) { throw '自动合并的进度或结果不符。' }
}

Invoke-WithCargoLock {
    $parent = [IO.Directory]::CreateDirectory("$root\out").FullName
    $fixture = Join-Path $parent "update-test-$([guid]::NewGuid().ToString('N'))"
    $savedHome = $env:SMOOTH_HOME
    $env:SMOOTH_HOME = Join-Path $fixture 'Smooth'
    try { Test-CustomUpdate }
    catch {
        $trace = Join-Path $fixture 'local\out\sync\update.log'
        if (Test-Path -LiteralPath $trace) { Get-Content -LiteralPath $trace -Encoding UTF8 -Tail 12 | Write-Host }
        Write-Host $_.ScriptStackTrace
        throw
    }
    finally {
        $env:SMOOTH_HOME = $savedHome
        if (Test-Path -LiteralPath $fixture) {
            $resolved = (Resolve-Path -LiteralPath $fixture).Path
            if ($resolved -ne $fixture -or (Split-Path -Parent $resolved) -ne $parent) { throw '测试目录路径异常。' }
            Remove-Item -LiteralPath $resolved -Recurse -Force
        }
    }
}
