# 精简 release smoke：少量有效样本（warmup 2, repeats 5）跑 native/vm/treewalk/CPython，
# Windows 另加 Java 与 C -O2。仅验证发布候选结果与数量级，不替代 FINAL 30/90 样本统计。
# 不重跑冷启动，不改 FINAL 主表。
$ErrorActionPreference = "Stop"

$PerfRoot = $PSScriptRoot
$RepoRoot = Split-Path (Split-Path $PerfRoot -Parent) -Parent
$AlgoDir  = Join-Path $PerfRoot "algo"
$ResDir   = Join-Path $PerfRoot "results"
New-Item -ItemType Directory -Force $ResDir | Out-Null

# 工具链路径（按任务固定）
$Python = "D:\Program Files\miniconda3\python.exe"
$Java   = "D:\Program Files\java\jdk-1.8\bin\java.exe"
$Mynux  = Join-Path $RepoRoot ".work\integration-target\release\mynux.exe"
$Perf   = Join-Path $RepoRoot ".work\integration-target\release\mynux-perf.exe"
$CExe   = Join-Path $AlgoDir "prime.exe"
$Ssh    = "C:\Program Files\OpenSSH\ssh.exe"
$Scp    = "C:\Program Files\OpenSSH\scp.exe"

$Limit  = 10000
$ExpectedPi = 1229
$Warm   = 2
$Samp   = 5
$Batch  = 1

function Get-Stats([double[]]$x) {
    $s = @($x | Sort-Object)
    $n = $s.Count
    if ($n -eq 0) { return $null }
    function Q($p) {
        $idx = [math]::Ceiling($p * $n) - 1
        if ($idx -lt 0) { $idx = 0 }
        if ($idx -ge $n) { $idx = $n - 1 }
        return $s[$idx]
    }
    $avg = ($s | Measure-Object -Average).Average
    [pscustomobject]@{
        n = $n
        median = [math]::Round((Q 0.5), 6)
        p95    = [math]::Round((Q 0.95), 6)
        p99    = [math]::Round((Q 0.99), 6)
        mean   = [math]::Round($avg, 6)
        min    = [math]::Round($s[0], 6)
        max    = [math]::Round($s[-1], 6)
    }
}

function Invoke-Json([string]$Backend, [string]$Exe, [string[]]$ArgList) {
    $out = & $Exe @ArgList 2>&1
    $j = ($out -join "`n") | ConvertFrom-Json
    $runs = @($j.per_run_ms | ForEach-Object { [double]$_ })
    [pscustomobject]@{
        backend       = $Backend
        result        = "$($j.result)".Trim()
        warmup        = $Warm
        samples       = $runs.Count
        batch         = $Batch
        checksum      = $j.checksum
        expected_total = $j.expected_total
        ok            = [bool]$j.ok
        per_run_ms    = $runs
        stats         = (Get-Stats $runs)
    }
}

$winSteady = @()
$winSteady += Invoke-Json "mynux-native" $Perf @("--backend","native","--warmup",$Warm,"--repeats",$Samp,"--limit",$Limit,"--batch",$Batch)
$winSteady += Invoke-Json "mynux-vm"       $Perf @("--backend","vm","--warmup",$Warm,"--repeats",$Samp,"--limit",$Limit,"--batch",$Batch)
$winSteady += Invoke-Json "mynux-treewalk" $Perf @("--backend","treewalk","--warmup",$Warm,"--repeats",$Samp,"--limit",$Limit,"--batch",$Batch)
$winSteady += Invoke-Json "python"         $Python @((Join-Path $AlgoDir "prime.py"),$Warm,$Samp,$Limit,$Batch)
$winSteady += Invoke-Json "java"           $Java   @("-cp",$AlgoDir,"PrimeBench",$Warm,$Samp,$Limit,$Batch)
$winSteady += Invoke-Json "c-o2"           $CExe   @($Warm,$Samp,$Limit,$Batch)

$versions = [ordered]@{
    timestamp   = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss")
    algorithm   = "trial-division prime counting pi(N)"
    input_limit = $Limit
    expected_pi = $ExpectedPi
    host        = [System.Environment]::OSVersion.VersionString
    mynux_cli   = (& $Mynux --version) -join " | "
    python      = (& $Python --version 2>&1) -join " | "
    java        = (& $Java -version 2>&1) -join " | "
}

# Kali：远端采集原始 -> 回传 -> 解析（不做冷启动）
& $Ssh -o BatchMode=yes kali@kali 'cd /home/kali/Mynux-Linux && bash ./benchmarks/performance/kali_smoke.sh'
$kaliRawRemote = "/home/kali/Mynux-Linux/benchmarks/performance/results/release-smoke-kali.raw.json"
$kaliRawLocal  = Join-Path $ResDir "release-smoke-kali.raw.json"
& $Scp -o BatchMode=yes "kali@kali:$kaliRawRemote" $kaliRawLocal
$kaliRaw = Get-Content $kaliRawLocal -Raw | ConvertFrom-Json
$kaliSteady = @()
foreach ($b in $kaliRaw.steady) {
    $runs = @($b.per_run_ms | ForEach-Object { [double]$_ })
    $kaliSteady += [pscustomobject]@{
        backend       = $b.backend
        result        = "$($b.result)".Trim()
        warmup        = $Warm
        samples       = $runs.Count
        batch         = $Batch
        checksum      = $b.checksum
        expected_total = $b.expected_total
        ok            = [bool]$b.ok
        per_run_ms    = $runs
        stats         = (Get-Stats $runs)
    }
}

$report = [ordered]@{
    kind    = "release-smoke"
    note    = "只验证发布候选结果与数量级，不替代已有 FINAL 30/90 样本统计；非冷启动口径。"
    versions = $versions
    windows = [ordered]@{ steady = $winSteady }
    kali    = [ordered]@{
        host   = $kaliRaw.host
        python = $kaliRaw.python
        steady = $kaliSteady
    }
}

$report | ConvertTo-Json -Depth 8 | Out-File -Encoding utf8 (Join-Path $ResDir "release-smoke-040.json")

foreach ($s in $winSteady) { "{0,-15} result={1} ok={2} median={3}" -f $s.backend,$s.result,$s.ok,$s.stats.median }
Write-Host "--- kali ---"
foreach ($s in $kaliSteady) { "{0,-15} result={1} ok={2} median={3}" -f $s.backend,$s.result,$s.ok,$s.stats.median }
