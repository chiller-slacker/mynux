# 由 final-kali.raw.json（Kali 侧原始采集）复算统计量，生成 final-kali.json / .csv。
# 统计口径与 Windows harness 一致：median / p95 / p99 / mean / min / max，
# 百分位 Q(p)=ceil(p*n)-1。原始每轮数组原样保留在 JSON。
$ErrorActionPreference = "Stop"
$ResDir = Join-Path $PSScriptRoot "results"
$Raw = Get-Content (Join-Path $ResDir "final-kali.raw.json") -Raw | ConvertFrom-Json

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

$steady = @()
foreach ($b in $Raw.steady) {
    $runs = @($b.per_run_ms | ForEach-Object { [double]$_ })
    $steady += [pscustomobject]@{
        backend       = $b.backend
        result        = "$($b.result)".Trim()
        warmup        = 5
        samples       = $b.samples
        batch         = $b.batch
        checksum      = $b.checksum
        expected_total = $b.expected_total
        ok            = [bool]$b.ok
        per_run_ms    = $runs
        stats         = (Get-Stats $runs)
    }
}

$report = [ordered]@{
    versions = [ordered]@{
        timestamp   = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss")
        algorithm   = "trial-division prime counting pi(N)"
        input_limit = $Raw.input_limit
        expected_pi = 1229
        host        = $Raw.host
        python      = $Raw.python
        note        = "Kali 侧仅 native/vm/treewalk + Python 对照；未采 Java/C。"
    }
    steady    = $steady
    coldstart = @()
}

$report | ConvertTo-Json -Depth 8 | Out-File -Encoding utf8 (Join-Path $ResDir "final-kali.json")

$rows = @()
foreach ($s in $steady) {
    $rows += [pscustomobject]@{
        phase="steady"; backend=$s.backend; result=$s.result; warmup=$s.warmup; samples=$s.samples; batch=$s.batch; ok=$s.ok
        median_ms=$s.stats.median; p95_ms=$s.stats.p95; p99_ms=$s.stats.p99; mean_ms=$s.stats.mean; min_ms=$s.stats.min; max_ms=$s.stats.max
    }
}
$rows | Export-Csv -NoTypeInformation -Encoding utf8 (Join-Path $ResDir "final-kali.csv")

$rows | Format-Table phase, backend, result, ok, median_ms, p95_ms, p99_ms
