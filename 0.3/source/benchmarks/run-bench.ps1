# Mynux 性能基准启动脚本（Windows PowerShell）
# 用法：./benchmarks/run-bench.ps1 [-Samples 15] [-Warmup 3] [-OutDir DIR] [-Exe PATH] [-NoCleanup]
[CmdletBinding()]
param(
    [int]$Samples = 15,
    [int]$Warmup = 3,
    [string]$OutDir,
    [string]$Exe,
    [switch]$NoCleanup
)

$ErrorActionPreference = "Stop"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $here
Set-Location $root

$benchArgs = @("--samples", $Samples, "--warmup", $Warmup)
if ($OutDir)  { $benchArgs += @("--out-dir", $OutDir) }
if ($Exe)     { $benchArgs += @("--exe", $Exe) }
if ($NoCleanup) { $benchArgs += "--no-cleanup" }

$bench = Join-Path $root "bin\mynux-bench.exe"
if (Test-Path -LiteralPath $bench) {
    & $bench @benchArgs
} else {
    & cargo run -p mynux-bench -- @benchArgs
}
exit $LASTEXITCODE
