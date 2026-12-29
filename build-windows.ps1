param(
    [switch]$SkipTests,
    [switch]$SkipFormatCheck
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location -LiteralPath $root

# 隔离 target 目录（并行轨道互不踩链接锁）；并发编译任务数默认 2。
if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = Join-Path $root '.work\orchestration-wave4\targets\rel'
}
if (-not $env:CARGO_BUILD_JOBS) {
    $env:CARGO_BUILD_JOBS = '2'
}
# 离线构建：依赖已在本地缓存时默认 --offline；MYNUX_NO_OFFLINE=1 可关闭。
$offlineArgs = @('--offline')
if ($env:MYNUX_NO_OFFLINE -eq '1') { $offlineArgs = @() }

$rustc = Get-Command rustc -ErrorAction Stop
$cargo = Get-Command cargo -ErrorAction Stop
$rustcBin = Split-Path -Parent $rustc.Source
$sysroot = (& $rustc.Source --print sysroot).Trim()
if ($LASTEXITCODE -ne 0 -or -not $sysroot) {
    throw 'rustc --print sysroot 失败；请提供完整的 Rust 工具链。'
}
$version = & $rustc.Source -vV
$hostLine = $version | Where-Object { $_ -like 'host: *' } | Select-Object -First 1
if (-not $hostLine) {
    throw '无法从 rustc -vV 确定 host target。'
}
$hostTarget = $hostLine.Substring(6).Trim()
$targetBin = Join-Path $sysroot "lib\rustlib\$hostTarget\bin"
$selfContained = Join-Path $targetBin 'self-contained'
$env:PATH = "$rustcBin;$targetBin;$selfContained;$root\bin\posix;$root;$env:PATH"
# Cranelift/windows-sys 在 GNU target 下需要完整的 dlltool/as。
$mingwBin = 'D:\Program Files\Dev-Cpp\MinGW64\bin'
if (Test-Path "$mingwBin\as.exe") {
    $env:PATH = "$mingwBin;$env:PATH"
}

Write-Host "rustc: $(& $rustc.Source --version)"
Write-Host "cargo: $(& $cargo.Source --version)"
Write-Host "workspace: $root"

if (-not $SkipFormatCheck) {
    & $cargo.Source fmt --all -- --check
    if ($LASTEXITCODE -ne 0) { throw 'cargo fmt --check 失败。' }
}
& $cargo.Source test --workspace @offlineArgs
if ($LASTEXITCODE -ne 0) { throw 'cargo test --workspace 失败。' }
& $cargo.Source build --release --workspace @offlineArgs
if ($LASTEXITCODE -ne 0) { throw 'release 构建失败。' }

Copy-Item -LiteralPath "$root\target\release\mynux.exe" -Destination "$root\mynux.exe" -Force
Copy-Item -LiteralPath "$root\target\release\mynux.exe" -Destination "$root\mynuxc.exe" -Force
$extraBins = @('mynux-bench', 'mynux-perf', 'mynux-rt-wave3', 'mynux-vm-wave3', 'mynux-native-run', 'mynux-aot', 'mynux-lsp', 'mynux-dbg', 'mynux-prof')
foreach ($stem in $extraBins) {
    $src = "$root\target\release\$stem.exe"
    if (Test-Path -LiteralPath $src) {
        Copy-Item -LiteralPath $src -Destination "$root\bin\$stem.exe" -Force
    }
}

if (-not $SkipTests) {
    & "$root\mynux.cmd" test
    if ($LASTEXITCODE -ne 0) { throw 'Mynux 集成测试失败。' }
    & "$root\mynux.cmd" run "$root\examples\appendix_b.mynux" *> $null
    if ($LASTEXITCODE -ne 0) { throw 'appendix_b 集成示例失败。' }
    & "$root\mynux.cmd" vm "$root\examples\vm_fib.mynux"
    if ($LASTEXITCODE -ne 0) { throw 'VM fib 示例失败。' }
}
Write-Host 'Mynux Windows 构建与验收完成。'
