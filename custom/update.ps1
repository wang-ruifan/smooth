[CmdletBinding()]
param(
    [switch]$Check,
    [ValidatePattern('^v[0-9]+\.[0-9]+\.[0-9]+$')][string]$ExpectedTag,
    [switch]$Custom,
    [ValidatePattern('^[0-9a-f]{40}$')][string]$ExpectedCommit,
    [ValidatePattern('^[0-9a-f]{40}$')][string]$RunningCommit,
    [switch]$Rebuild,
    [switch]$PrepareReview,
    [ValidatePattern('^[0-9a-f]{32}$')][string]$ResumeRequest,
    [int]$OwnerPid
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$root = Split-Path -Parent $PSScriptRoot
$sync = Join-Path $root 'out\sync'
$work = if ($Custom) { Join-Path $sync 'custom-work' } else { Join-Path $sync 'work' }
$log = Join-Path $sync 'update.log'
$official = 'https://github.com/fursonek/smooth'
$personal = @('https://github.com/wang-ruifan/smooth.git','git@github.com:wang-ruifan/smooth.git')
$tagPattern = '^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'
$env:GIT_TERMINAL_PROMPT = '0'
$env:GCM_INTERACTIVE = 'never'
. "$PSScriptRoot\review.ps1"

# 只接受 GitHub 标记为最新正式版的跳转地址。
function Get-ReleaseTag {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $request = [Net.HttpWebRequest]::Create("$official/releases/latest")
    $request.AllowAutoRedirect = $false
    $request.Timeout = 20000
    $request.UserAgent = 'Smooth-custom'
    $response = $request.GetResponse()
    try {
        $url = [string]$response.Headers['Location']
        $prefix = "$official/releases/tag/"
        if ([int]$response.StatusCode -notin 301,302,303,307,308 -or !$url.StartsWith($prefix)) {
            throw '无法确认官方最新正式版。'
        }
        $value = $url.Substring($prefix.Length)
        if ($value -cnotmatch $tagPattern) { throw '官方版本标签格式异常。' }
        return $value
    } finally { $response.Dispose() }
}

function Show-Step([int]$Percent, [string]$Message) {
    Write-Host "PROGRESS $Percent"
    Write-Host $Message
    Add-Content -LiteralPath $log -Encoding UTF8 -Value $Message
}

# 收集 Git 和 Cargo 日志，只把协议消息发回应用。
function Invoke-Tool {
    $program = $args[0]
    $arguments = @($args | Select-Object -Skip 1)
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = @(& $program @arguments 2>&1 | ForEach-Object { "$_" })
        $code = $LASTEXITCODE
    } finally { $ErrorActionPreference = $previous }
    Add-Content -LiteralPath $log -Encoding UTF8 -Value (@("> $args") + $output)
    if ($code -ne 0) { throw "$program 执行失败（$code），请查看 out\sync\update.log" }
    return $output
}

function Read-Git { Invoke-Tool git -C $root @args }
function Read-Work { Invoke-Tool git -C $work @args }

function Assert-Checkout([string]$Commit, [switch]$AllowChanges) {
    if ((Read-Git branch --show-current) -cne 'custom' -or (Read-Git rev-parse HEAD) -ne $Commit) {
        throw '请切回 custom 分支，确认提交后重试。'
    }
    $gitDir = Read-Git rev-parse --absolute-git-dir
    foreach ($state in 'MERGE_HEAD','CHERRY_PICK_HEAD','REVERT_HEAD','rebase-apply','rebase-merge','sequencer') {
        if (Test-Path -LiteralPath (Join-Path $gitDir $state)) { throw '请先完成正在进行的 Git 操作。' }
    }
    $changed = [bool](Read-Git --no-optional-locks status --porcelain --untracked-files=normal)
    if ($AllowChanges) { return $changed }
    if ($changed) { throw '有未提交的修改，请先在 custom 提交需要保留的文件。' }
}

function Assert-Origin([switch]$Push) {
    $urls = @(if ($Push) { Read-Git remote get-url --push --all origin } else { Read-Git remote get-url --all origin })
    if ($urls.Count -ne 1 -or $urls[0] -cnotin $personal) {
        throw 'origin 需要指向 wang-ruifan/smooth 个人仓库。'
    }
}

# 等待分支最新提交的预发布标签，避免构建中途触发安装。
function Get-PublishedCommit([string[]]$Refs) {
    $head = @($Refs -cmatch '^[0-9a-f]{40}\s+refs/heads/custom$')
    if ($head.Count -ne 1) { throw '无法检查远端 custom。' }
    $id = $head[0].Substring(0, 40)
    if ($Refs -cmatch "^$id\s+refs/tags/custom-$id$") { return $id }
}

# 只允许个人分支从本地源码和运行中的版本向前更新。
function Get-CustomTarget([string]$Base) {
    Assert-Origin
    Read-Git fetch --no-write-fetch-head --no-tags --no-recurse-submodules origin 'refs/heads/custom:refs/remotes/origin/custom' | Out-Null
    $tip = Read-Git rev-parse --verify 'refs/remotes/origin/custom^{commit}'
    if ($ExpectedCommit -and $tip -cne $ExpectedCommit) { throw '远端 custom 已变化，请重新检查更新。' }
    if ((Read-Git merge-base $Base $tip) -cne $Base) { throw '本地 custom 有独立提交，请先同步分支。' }
    if ($RunningCommit -and ($RunningCommit -ceq $tip -or (Read-Git merge-base $RunningCommit $tip) -cne $RunningCommit)) {
        throw '远端 custom 没有可从当前程序快进的新提交。'
    }
    return $tip
}

function Get-SourceVersion([string]$Commit) {
    $manifest = (Read-Git show "$($Commit):Cargo.toml") -join [Environment]::NewLine
    if ($manifest -cnotmatch '(?m)^version = "([0-9]+\.[0-9]+\.[0-9]+)"') { throw '无法确认源码版本。' }
    return $Matches[1]
}

function Publish-Custom([string]$Commit) {
    if ((& git -C $root config --local --bool smooth.autoPush) -ne 'true') { return }
    Assert-Origin -Push
    Show-Step 94 '备份已验证的 custom 提交到个人仓库'
    try {
        Read-Git push --no-follow-tags origin "$($Commit):refs/heads/custom" | Out-Null
    } catch { throw '代码已保存在本机，远端备份失败。请检查网络或远端分支后重试。' }
}

function Enable-Toolchain {
    $local = Join-Path $root 'target\toolchain'
    if (Test-Path -LiteralPath "$local\cargo\bin\cargo.exe") {
        $env:CARGO_HOME = "$local\cargo"
        $env:RUSTUP_HOME = "$local\rustup"
        if (Test-Path -LiteralPath "$root\target\custom-rust\settings.toml") { $env:RUSTUP_HOME = "$root\target\custom-rust" }
        $env:Path = "$env:CARGO_HOME\bin;$env:Path"
    }
    if (!(Get-Command cargo -ErrorAction SilentlyContinue)) { throw '请安装 Rust 和 Visual Studio C++ 构建工具。' }
    $env:SMOOTH_CUSTOM_ROOT = $root
    $env:CARGO_TARGET_DIR = Join-Path $root 'target\custom-sync'
}

function Test-Features([string[]]$Approved) {
    $next = Get-Content -LiteralPath "$work\custom\checks.json" -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($Custom) {
        # 校验两个提交中的保护规则，跳过主目录正在编辑的清单。
        $rules = @($next)
        if ($base -ne $source) {
            $previous = (Read-Git show "${base}:custom/checks.json") -join "`n" | ConvertFrom-Json
            if ($previous) { $rules += $previous }
        }
    } else {
        $rules = Get-Content -LiteralPath "$root\custom\checks.json" -Raw -Encoding UTF8 | ConvertFrom-Json
        foreach ($name in $Approved) {
            $old = @($rules | Where-Object { $_.feature -ceq $name })
            $new = @($next | Where-Object { $_.feature -ceq $name } | Select-Object -Unique -Property file,contains)
            if (!$old.Count -or $new.Count -lt $old.Count) { throw "「$name」缺少替代保护规则。" }
        }
        foreach ($rule in $rules) {
            if ($rule.feature -cnotin $Approved -and !($next | Where-Object {
                $_.feature -ceq $rule.feature -and $_.file -ceq $rule.file -and $_.contains -ceq $rule.contains
            })) { throw "请保留「$($rule.feature)」的原保护规则。" }
        }
        $rules = $next
    }
    foreach ($rule in $rules) {
        $file = [IO.Path]::GetFullPath((Join-Path $work $rule.file))
        if (!$file.StartsWith("$work\", [StringComparison]::OrdinalIgnoreCase) -or [string]::IsNullOrWhiteSpace($rule.contains) -or
            !(Test-Path -LiteralPath $file -PathType Leaf) -or ![IO.File]::ReadAllText($file).Contains($rule.contains)) {
            throw "定制功能检查失败，请核对 $($rule.file)。"
        }
    }
}

# 等待其他工作树释放构建资源。
function Invoke-WithCargoLock([scriptblock]$Task) {
    $mutex = [Threading.Mutex]::new($false, 'Local\Smooth-Cargo')
    $held = $false
    try {
        try { $held = $mutex.WaitOne() }
        catch [Threading.AbandonedMutexException] { $held = $true }
        while (Get-Process -Name cargo,rustc,cargo-clippy -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$root\*" }) {
            Start-Sleep -Seconds 2
        }
        & $Task
    } finally {
        if ($held) { $mutex.ReleaseMutex() }
        $mutex.Dispose()
    }
}

# 直接计算文件的 SHA-256，兼容应用启动的 Windows PowerShell。
function Get-CandidateHash([string]$Path = "$sync\candidate.exe") {
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $stream = [IO.File]::OpenRead($Path)
        try { return [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '').ToLowerInvariant() }
        finally { $stream.Dispose() }
    } finally { $sha.Dispose() }
}

function Save-ReleaseAsset([string]$Url, [string]$Path) {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $client = [Net.WebClient]::new()
    try {
        $client.Headers['User-Agent'] = 'Smooth-custom'
        $client.DownloadFile($Url, $Path)
    } finally { $client.Dispose() }
}

# 先核对下载文件的摘要，再允许运行候选程序。
function Receive-CustomCandidate([string]$Commit) {
    $url = "https://github.com/wang-ruifan/smooth/releases/download/custom-$Commit"
    $next = "$sync\download.exe"
    $manifest = "$next.sha256"
    Show-Step 35 '下载 GitHub Actions 编译的定制版'
    try {
        Save-ReleaseAsset "$url/smooth.exe.sha256" $manifest
        $line = [IO.File]::ReadAllText($manifest).TrimEnd()
        if ($line -cnotmatch '^([a-f0-9]{64})  smooth\.exe$') { throw '定制版校验文件格式错误。' }
        $digest = $Matches[1]
        Save-ReleaseAsset "$url/smooth.exe" $next
        Show-Step 75 '校验定制版'
        if ((Get-CandidateHash $next) -cne $digest) { throw '定制版 SHA-256 校验失败。' }
        Move-Item -LiteralPath $next -Destination "$sync\candidate.exe" -Force
    } finally {
        Remove-Item -LiteralPath $next,$manifest -Force -ErrorAction SilentlyContinue
    }
}

function Save-CustomRoot {
    $homeDir = if ($env:SMOOTH_HOME) { $env:SMOOTH_HOME } else { Join-Path $env:LOCALAPPDATA 'Smooth' }
    [IO.Directory]::CreateDirectory($homeDir) | Out-Null
    [IO.File]::WriteAllText((Join-Path $homeDir 'custom-root.txt'), $root, [Text.UTF8Encoding]::new($false))
}

function Test-CandidateIdentity([string]$Version, [string]$Commit) {
    $exe = "$sync\candidate.exe"
    return (Invoke-Tool $exe --version) -ceq "Smooth $Version" -and
        (Invoke-Tool $exe --custom-root) -eq $root -and (Invoke-Tool $exe --custom-commit) -ceq $Commit
}

# 只复用通过验证且仍与本轮源码一致的程序。
function Get-VerifiedCandidate([string]$Version, [string]$Tree, [string]$Source, [string]$MergeTarget) {
    $path = "$sync\candidate.json"
    if ($Rebuild -or !(Test-Path -LiteralPath $path -PathType Leaf) -or
        !(Test-Path -LiteralPath "$sync\candidate.exe" -PathType Leaf)) { return }
    try {
        $record = Get-Content -LiteralPath $path -Encoding UTF8 -Raw | ConvertFrom-Json
        if ($record.commit -isnot [string] -or $record.commit -cnotmatch '^[0-9a-f]{40}$' -or
            $Version -cne $record.version -or $Tree -cne $record.tree -or $root -ne $record.root) { return }
        if ($MergeTarget) {
            # 核对合并树和两个父提交，沿用上次生成的合并提交号。
            if ((Read-Work show -s '--format=%T %P' $record.commit) -cne "$Tree $Source $MergeTarget") { return }
        } elseif ($Source -cne $record.commit) { return }
        if ((Get-CandidateHash) -cne $record.sha256 -or !(Test-CandidateIdentity $Version $record.commit)) { return }
        return $record
    } catch {
        Add-Content -LiteralPath $log -Encoding UTF8 -Value "无法复用上次构建，重新验证。$($_.Exception.Message)"
    }
}

function Build-Candidate([string]$Commit) {
    Enable-Toolchain
    $env:SMOOTH_CUSTOM_COMMIT = $Commit
    Push-Location -LiteralPath $work
    try {
        Show-Step 35 '验证定制功能并运行工作区测试'
        $jobs = if ($env:CARGO_BUILD_JOBS -eq '1') { 1 } else { 2 }
        $threads = if ($env:RUST_TEST_THREADS -eq '1') { 1 } else { 2 }
        Invoke-Tool cargo test -j $jobs --workspace --locked '--' "--test-threads=$threads" | Out-Null
        Show-Step 65 '编译定制版'
        Invoke-Tool cargo build -j $jobs --release --locked --package smooth-shell | Out-Null
        $built = Join-Path $env:CARGO_TARGET_DIR 'release\smooth.exe'
        Copy-Item -LiteralPath $built -Destination "$sync\candidate.exe" -Force
    } finally { Pop-Location }
}

function Invoke-Sync([string]$Resume) {
    $base = Read-Git rev-parse HEAD
    $installOnly = Assert-Checkout $base -AllowChanges:$Custom
    $localVersion = Get-SourceVersion $base
    $source = $base
    $inApp = $ExpectedTag -or $ExpectedCommit
    if ($Custom) {
        if (Test-Path -LiteralPath "$sync\work") { throw '请先完成隔离目录中的正式版更新。' }
        Show-Step 5 '获取个人仓库 custom 分支'
        $source = Get-CustomTarget $base
        $tag = "custom-$($source.Substring(0,12))"
        $version = Get-SourceVersion $source
        $merge = $false
    } else {
        if ((Read-Git remote get-url upstream) -cne "$official.git") { throw 'upstream 需要指向 fursonek/smooth 官方仓库。' }
        Show-Step 5 '检查 GitHub 最新正式版'
        $tag = Get-ReleaseTag
        if ($ExpectedTag -and $ExpectedTag -cne $tag) { throw '官方版本已变化，请重新检查更新。' }
        Show-Step 12 "获取官方标签 $tag"
        Read-Git fetch --no-tags --no-recurse-submodules upstream "refs/tags/$($tag):refs/tags/$tag" | Out-Null
        $target = Read-Git rev-parse --verify "refs/tags/$($tag)^{commit}"
        $merge = (Read-Git merge-base $base $target) -ne $target
        $version = $tag.Substring(1)
        if (!$merge) {
            if ($ExpectedTag -and $localVersion -ne $version) { throw "当前源码已包含 $tag，请重新检查版本。" }
            $version = $localVersion
        }
    }
    if ([version]$version -lt [version]$localVersion) { throw "本地 $localVersion 比 $tag 新，已停止降级。" }
    if ($Resume) {
        if (!$merge -or !(Test-Path -LiteralPath "$work\.git")) { throw '本轮合并已结束，请重新检查更新。' }
        $pending = Read-DesktopReview
        if ($pending.request -cne $Resume -or !$pending.tree -or $pending.failed) { throw '本轮合并尚未完成或任务已变化。' }
    }
    if ($PrepareReview -and !$merge) {
        Show-Step 100 "已包含 $tag，无需合并。"
        return
    }
    if (!$merge -and $source -eq $base -and !$inApp -and !$Rebuild -and (Test-Path "$root\out\custom\smooth.exe") -and
        (Test-Path "$sync\built.txt") -and (Get-Content "$sync\built.txt" -Raw).Trim() -eq $base) {
        if (!$Custom) { Publish-Custom $base }
        Show-Step 100 "已包含 $tag，当前定制版无需更新。"
        return
    }
    $backup = "backup/before-$tag-$($base.Substring(0,12))"
    if (!(Read-Git branch --list $backup)) { Read-Git branch $backup $base | Out-Null }
    Show-Step 20 "已备份到 $backup"
    $fresh = !(Test-Path -LiteralPath $work)
    if ($fresh) {
        Read-Git worktree add --detach $work $source | Out-Null
        if ($merge) {
            try {
                Read-Work -c rerere.enabled=false merge --no-ff --no-commit $target | Out-Null
            } catch {
                if (!(Read-Work ls-files -u)) { throw }
            }
        }
    }
    if (!(Test-Path -LiteralPath "$work\.git") -or (Read-Work rev-parse --show-toplevel) -ne $work.Replace('\','/') -or
        (Read-Work rev-parse HEAD) -ne $source -or (Read-Work branch --show-current)) {
        throw "隔离目录有其他任务，请先检查 $work。"
    }
    try {
        if ($merge -and (Read-Work rev-parse --verify MERGE_HEAD) -ne $target) { throw '待解决的合并目标已变化，请检查隔离目录。' }
        if ($merge) {
            $review = Get-MergeReview $fresh
            if ($PrepareReview) {
                if ($review.tree -and !$review.failed) { Write-Host "RESUME $($review.request)" }
                elseif ($review.thread) { Write-Host "THREAD $($review.thread)" }
                else { Write-Host "PROMPT $(Get-ReviewPrompt $review)" }
                return
            }
            if ($Resume -and $review.request -cne $Resume) { throw '本轮任务已变化。' }
            if ($review.failed) { throw 'Codex 比对中断，请运行 Resolve.cmd 返回对话继续处理。' }
            if (!$review.tree) { return $review }
        }
        if (Read-Work ls-files -u) { throw '请在 Codex 桌面对话中处理冲突后重试。点击 Codex 或运行 Resolve.cmd 返回对话。' }
        if ((Read-Work diff --name-only) -or (Read-Work ls-files --others --exclude-standard)) {
            throw '隔离目录中有未暂存的改动，请检查后逐项暂存。'
        }
        $tree = Read-Work write-tree
        $approved = @(if ($merge) { Get-ApprovedFeatures $review $tree })
        if (!$merge -and $tree -ne (Read-Git rev-parse "$($source)^{tree}")) { throw '隔离目录有额外修改，请先检查。' }
        Read-Work diff --cached --check | Out-Null
        Test-Features $approved
        $mergeTarget = if ($merge) { $target }
        $cached = Get-VerifiedCandidate $version $tree $source $mergeTarget
        if ($cached) {
            $result = $cached.commit
            $sum = $cached.sha256
            Show-Step 85 '复用已验证的定制版'
        } else {
            # 预先生成候选提交号，验证通过前保留隔离目录的合并状态。
            $result = if ($merge) { Read-Work commit-tree $tree -p $base -p $target -m "同步官方正式版 $tag" } else { $source }
            if ($Custom -and !$Rebuild) {
                Receive-CustomCandidate $result
                Save-CustomRoot
            } else {
                Build-Candidate $result
            }
            $sum = Get-CandidateHash
            if (!(Test-CandidateIdentity $version $result)) { throw '构建的版本号、提交或定制仓库路径不匹配。' }
        }
        if ((Read-Work rev-parse HEAD) -ne $source -or (Read-Work branch --show-current) -or
            (Read-Work write-tree) -ne $tree -or (Read-Work diff --name-only) -or (Read-Work ls-files --others --exclude-standard)) {
            throw '构建期间隔离目录已变化，请检查后重试。'
        }
        # 保留更新开始前和验证期间的本地编辑。
        $changed = Assert-Checkout $base -AllowChanges:$Custom
        $installOnly = $installOnly -or $changed
        if ($merge -and ((Read-Work rev-parse --verify MERGE_HEAD) -ne $target -or (Read-Work rev-parse "$($result)^{tree}") -ne $tree -or
            (Read-Work rev-parse "$($result)^1") -ne $base -or (Read-Work rev-parse "$($result)^2") -ne $target)) {
            throw '合并提交与验证结果不一致。'
        }
        if (!$cached) {
            @{ version = $version; commit = $result; tree = $tree; root = $root; sha256 = $sum } |
                ConvertTo-Json | Set-Content -LiteralPath "$sync\candidate.json" -Encoding UTF8
        }
        if ($merge) {
            Show-Step 88 '验证完成，合并到 custom'
            Read-Work checkout --detach $result | Out-Null
        }
        if ($installOnly) {
            Show-Step 90 '已在隔离目录验证定制版，保留主工作区和暂存区'
        } elseif ($result -ne $base) {
            Assert-Checkout $base
            Read-Git merge --ff-only $result | Out-Null
        }
    } finally {
        if ($Custom -and (Read-Work rev-parse HEAD) -eq $source -and !(Read-Work branch --show-current) -and
            !(Read-Work status --porcelain --untracked-files=normal)) {
            Read-Git worktree remove $work | Out-Null
        }
    }
    if (!$Custom) { Read-Git worktree remove $work | Out-Null }
    if (!$installOnly) { Assert-Checkout $result }
    if (!$Custom) { Publish-Custom $result }
    if (!$inApp) {
        $folder = "$root\out\custom"
        [IO.Directory]::CreateDirectory($folder) | Out-Null
        $exe = "$folder\smooth.exe"
        Copy-Item -LiteralPath "$sync\candidate.exe" -Destination "$folder\smooth.next.exe" -Force
        if (Test-Path -LiteralPath $exe) {
            $old = "$folder\smooth-$(Get-Date -Format yyyyMMdd-HHmmss-fff).exe"
            [IO.File]::Replace("$folder\smooth.next.exe", $exe, $old)
        } else { [IO.File]::Move("$folder\smooth.next.exe", $exe) }
        Set-Content -LiteralPath "$sync\built.txt" -Value $result -Encoding ascii
        Show-Step 100 "定制版已生成 $exe"
    } else {
        Write-Host "CANDIDATE $version $result"
        Write-Host "READY $sum"
    }
}

# 在编译锁外等待，重新核对正式版、两个提交和暂存树后再构建。
function Invoke-Update {
    $pending = Invoke-WithCargoLock { Invoke-Sync -Resume $ResumeRequest }
    if ($pending) {
        Wait-DesktopReview $pending
        Invoke-WithCargoLock { Invoke-Sync -Resume $pending.request }
    }
}

if ($MyInvocation.InvocationName -eq '.') { return }

$lock = $null
try {
    if ($PrepareReview -and ($Custom -or $Check -or $Rebuild)) { throw '准备比对仅适用于官方更新。' }
    if ($ResumeRequest -and ($PrepareReview -or $Custom -or $Check -or $Rebuild)) { throw '恢复任务仅适用于官方更新。' }
    if (($Custom -and $ExpectedTag) -or (!$Custom -and ($ExpectedCommit -or $RunningCommit)) -or ([bool]$ExpectedCommit -ne [bool]$RunningCommit)) {
        throw '请分别指定正式版标签或定制版提交。'
    }
    if ($Check) {
        if ($Custom) {
            $refs = & git -C $root -c http.lowSpeedLimit=1 -c http.lowSpeedTime=20 ls-remote --exit-code --refs $personal[0] refs/heads/custom 'refs/tags/custom-*'
            if ($LASTEXITCODE -ne 0) { throw '无法检查远端 custom。' }
            Get-PublishedCommit $refs
        } else { Write-Output (Get-ReleaseTag) }
        exit 0
    }
    [IO.Directory]::CreateDirectory($sync) | Out-Null
    try { $lock = [IO.File]::Open("$sync\update.lock", 'OpenOrCreate', 'ReadWrite', 'None') }
    catch { throw '无法锁定更新目录，请确认没有其他更新任务。' }
    Set-Content -LiteralPath $log -Value (Get-Date -Format s) -Encoding UTF8
    Invoke-Update
} catch {
    $message = $_.Exception.Message
    if ($lock) { Add-Content -LiteralPath $log -Value "$message $($_.ScriptStackTrace)" -Encoding UTF8 }
    Write-Host "ERROR $message"
    exit 1
} finally {
    if ($lock) { $lock.Dispose() }
}
exit 0
