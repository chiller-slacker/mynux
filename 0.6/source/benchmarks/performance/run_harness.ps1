# 跨语言同机最终性能 harness：试除法素数计数 pi(N)。
# - 稳态（进程内重复，warmup 丢弃）与冷启动（spawn 到退出墙钟）严格分开。
# - 每个计时迭代都消费并校验结果（checksum），防止 JIT/编译器死代码消除。
# - 稳态 >=30 个有效样本；原始每轮耗时写入 results/ 下 JSON + CSV。
# - 纳入 native（Cranelift JIT）后端；使用 integration-target release 驱动。
# 旧口径 results-0.3.0-baseline.* 与上一版审计 results-audit-v1.* 不会被覆盖。

$ErrorActionPreference = "Stop"

$PerfRoot = $PSScriptRoot
$RepoRoot = Split-Path (Split-Path $PerfRoot -Parent) -Parent
$AlgoDir  = Join-Path $PerfRoot "algo"
$ResDir   = Join-Path $PerfRoot "results"
New-Item -ItemType Directory -Force $ResDir | Out-Null

# 工具链路径（按任务固定）
$Python = "D:\Program Files\miniconda3\python.exe"
$Java   = "D:\Program Files\java\jdk-1.8\bin\java.exe"
$Javac  = "D:\Program Files\java\jdk-1.8\bin\javac.exe"
$Gcc    = "D:\Program Files\Dev-Cpp\MinGW64\bin\gcc.exe"
$Mynux  = Join-Path $RepoRoot ".work\integration-target\release\mynux.exe"
$Perf   = Join-Path $RepoRoot ".work\integration-target\release\mynux-perf.exe"

# 口径参数
$Limit      = 10000
$ExpectedPi = 1229          # pi(10000)，由各后端结果交叉核对
$N_WARM     = 5
$N_WARM_JVM = 200          # Java 充分 JIT 预热
$N_SAMP     = 30           # 稳态有效样本 >=30
$N_COLD     = 10
$Batch      = 1
$BatchC     = 1000   # 原生 C 最快，放大 batch 以摊薄计时开销，再折算每调用

# 输出前缀（可被环境变量覆盖，便于 Windows / Kali 分别落盘）
$OutPrefix  = if ($env:HARNESS_OUT) { $env:HARNESS_OUT } else { "final-windows" }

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
        n      = $n
        median = [math]::Round((Q 0.5), 6)
        p95    = [math]::Round((Q 0.95), 6)
        p99    = [math]::Round((Q 0.99), 6)
        mean   = [math]::Round($avg, 6)
        min    = [math]::Round($s[0], 6)
        max    = [math]::Round($s[-1], 6)
    }
}

# 编译 Java 与 C（-O2 机器码参照 + -O0 原生参照，便于对比编译器强度削减）
Write-Host "[build] compiling Java ..."
& $Javac -cp $AlgoDir (Join-Path $AlgoDir "PrimeBench.java")
if ($LASTEXITCODE -ne 0) { throw "javac failed" }
Write-Host "[build] compiling C -O2 ..."
& $Gcc -O2 -std=gnu99 -static -o (Join-Path $AlgoDir "prime.exe") (Join-Path $AlgoDir "prime.c")
if ($LASTEXITCODE -ne 0) { throw "gcc -O2 failed" }
Write-Host "[build] compiling C -O0 ..."
& $Gcc -O0 -std=gnu99 -static -o (Join-Path $AlgoDir "prime_o0.exe") (Join-Path $AlgoDir "prime.c")
if ($LASTEXITCODE -ne 0) { throw "gcc -O0 failed" }

function Invoke-Steady([string]$Backend, [string]$Exe, [string[]]$ArgList, [int]$Warm, [int]$Samp, [int]$BatchN) {
    $out = & $Exe @ArgList 2>&1
    try {
        $j = ($out -join "`n") | ConvertFrom-Json
    } catch {
        throw "Backend $Backend returned non-JSON output: $($out | Out-String)"
    }
    $runs = @($j.per_run_ms | ForEach-Object { [double]$_ })
    $ok = if ($null -ne $j.checksum) { [bool]$j.ok } else { "$($j.result)".Trim() -match [string]$ExpectedPi }
    [pscustomobject]@{
        backend    = $Backend
        result     = "$($j.result)".Trim()
        warmup     = $Warm
        samples    = $Samp
        batch      = $BatchN
        checksum   = $j.checksum
        expected_total = $j.expected_total
        ok         = $ok
        per_run_ms = $runs
        stats      = (Get-Stats $runs)
    }
}

function Invoke-Cold([string]$Backend, [string]$Exe, [string[]]$ArgList, [int]$Repeat) {
    $runs = @()
    $result = $null
    for ($i = 0; $i -lt $Repeat; $i++) {
        $psi = [System.Diagnostics.ProcessStartInfo]::new()
        $psi.FileName = $Exe
        $psi.Arguments = ($ArgList -join " ")
        $psi.UseShellExecute = $false
        $psi.RedirectStandardOutput = $true
        $psi.WorkingDirectory = $AlgoDir
        $p = [System.Diagnostics.Process]::new()
        $p.StartInfo = $psi
        $t0 = Get-Date
        $null = $p.Start()
        $stdout = $p.StandardOutput.ReadToEnd()
        $p.WaitForExit()
        $wall = ((Get-Date) - $t0).TotalMilliseconds
        $runs += [math]::Round($wall, 6)
        if ($stdout -match "primes:\s*(\d+)" -and $null -eq $result) { $result = [int]$Matches[1] }
        elseif ($stdout -match '"result":\s*(\d+)') { $result = [int]$Matches[1] }
    }
    [pscustomobject]@{
        backend      = $Backend
        result       = $result
        cold_samples = $Repeat
        per_run_ms   = $runs
        stats        = (Get-Stats $runs)
    }
}

$ErrorActionPreference = "Continue"
$versions = [ordered]@{
    timestamp   = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss")
    algorithm   = "trial-division prime counting pi(N)"
    input_limit = $Limit
    expected_pi = $ExpectedPi
    host        = [System.Environment]::OSVersion.VersionString
    integer_width = "Mynux Int i64 wrapping; Python bigint; Java long i64; C int64_t i64; native i64"
    mynux_cli  = (& $Mynux --version) -join " | "
    python     = (& $Python --version 2>&1) -join " | "
    java       = (& $Java -version 2>&1) -join " | "
    gcc        = (& $Gcc --version 2>&1 | Select-Object -First 1)
}
$ErrorActionPreference = "Stop"

$steady = @()
$steady += Invoke-Steady "mynux-native" $Perf @("--backend","native","--warmup",$N_WARM,"--repeats",$N_SAMP,"--limit",$Limit,"--batch",$Batch) -Warm $N_WARM -Samp $N_SAMP -BatchN $Batch
$steady += Invoke-Steady "mynux-vm"       $Perf @("--backend","vm","--warmup",$N_WARM,"--repeats",$N_SAMP,"--limit",$Limit,"--batch",$Batch) -Warm $N_WARM -Samp $N_SAMP -BatchN $Batch
$steady += Invoke-Steady "mynux-treewalk"  $Perf @("--backend","treewalk","--warmup",$N_WARM,"--repeats",$N_SAMP,"--limit",$Limit,"--batch",$Batch) -Warm $N_WARM -Samp $N_SAMP -BatchN $Batch
$steady += Invoke-Steady "python"         $Python @((Join-Path $AlgoDir "prime.py"),$N_WARM,$N_SAMP,$Limit,$Batch) -Warm $N_WARM -Samp $N_SAMP -BatchN $Batch
$steady += Invoke-Steady "java"           $Java   @("-cp",$AlgoDir,"PrimeBench",$N_WARM_JVM,$N_SAMP,$Limit,$Batch) -Warm $N_WARM_JVM -Samp $N_SAMP -BatchN $Batch
$steady += Invoke-Steady "c"              (Join-Path $AlgoDir "prime.exe")    @($N_WARM,$N_SAMP,$Limit,$BatchC) -Warm $N_WARM -Samp $N_SAMP -BatchN $BatchC
$steady += Invoke-Steady "c-o0"           (Join-Path $AlgoDir "prime_o0.exe") @($N_WARM,$N_SAMP,$Limit,$Batch) -Warm $N_WARM -Samp $N_SAMP -BatchN $Batch

$cold = @()
$cold += Invoke-Cold "mynux-native"  $Mynux @("native",(Join-Path $AlgoDir "prime.mynux")) -Repeat $N_COLD
$cold += Invoke-Cold "mynux-vm"      $Mynux @("vm",(Join-Path $AlgoDir "prime.mynux")) -Repeat $N_COLD
$cold += Invoke-Cold "mynux-treewalk" $Mynux @("run",(Join-Path $AlgoDir "prime.mynux")) -Repeat $N_COLD
$cold += Invoke-Cold "python"        $Python @("prime.py",0,1) -Repeat $N_COLD
$cold += Invoke-Cold "java"          $Java   @("PrimeBench",0,1) -Repeat $N_COLD
$cold += Invoke-Cold "c"             (Join-Path $AlgoDir "prime.exe") @(0,1) -Repeat $N_COLD

# 结果交叉核对：所有稳态后端必须得到同一个 pi(N)。
$mismatch = @()
foreach ($s in $steady) {
    if ($s.result -notmatch [string]$ExpectedPi) { $mismatch += "$($s.backend): $($s.result)" }
}
if ($mismatch.Count -gt 0) {
    Write-Host "[warn] result mismatch: $($mismatch -join '; ')"
}

$report = [ordered]@{
    versions  = $versions
    steady    = $steady
    coldstart = $cold
}

$jsonPath = Join-Path $ResDir "$OutPrefix.json"
$report | ConvertTo-Json -Depth 8 | Out-File -Encoding utf8 $jsonPath

$rows = @()
foreach ($s in $steady) {
    $rows += [pscustomobject]@{
        phase="steady"; backend=$s.backend; result=$s.result; warmup=$s.warmup; samples=$s.samples; batch=$s.batch; ok=$s.ok
        median_ms=$s.stats.median; p95_ms=$s.stats.p95; p99_ms=$s.stats.p99; mean_ms=$s.stats.mean; min_ms=$s.stats.min; max_ms=$s.stats.max
    }
}
foreach ($c in $cold) {
    $rows += [pscustomobject]@{
        phase="coldstart"; backend=$c.backend; result=$c.result; warmup=0; samples=$c.cold_samples; batch=1; ok=""
        median_ms=$c.stats.median; p95_ms=$c.stats.p95; p99_ms=$c.stats.p99; mean_ms=$c.stats.mean; min_ms=$c.stats.min; max_ms=$c.stats.max
    }
}
$outCsv = Join-Path $ResDir "$OutPrefix.csv"
$rows | Export-Csv -NoTypeInformation -Encoding utf8 -Path $outCsv

Write-Host "JSON: $jsonPath"
Write-Host "CSV : $outCsv"
$rows | Format-Table phase, backend, result, ok, median_ms, p95_ms, p99_ms
