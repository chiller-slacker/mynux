param(
    [switch]$SkipTests,
    [switch]$SkipFormatCheck
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location -LiteralPath $root

# 构建与发布打包共享同一 target 目录；并发编译任务数默认 2。
# Cargo accepts a relative CARGO_TARGET_DIR, but MYNUX_BIN is consumed from
# different test working directories; resolve it once from the workspace root.
if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = Join-Path $root 'target'
} elseif (-not [System.IO.Path]::IsPathRooted($env:CARGO_TARGET_DIR)) {
    $env:CARGO_TARGET_DIR = Join-Path $root $env:CARGO_TARGET_DIR
}
$env:CARGO_TARGET_DIR = [System.IO.Path]::GetFullPath($env:CARGO_TARGET_DIR)
$releaseDir = Join-Path $env:CARGO_TARGET_DIR 'release'
New-Item -ItemType Directory -Force -Path $releaseDir, (Join-Path $root 'bin') | Out-Null
if (-not $env:CARGO_BUILD_JOBS) {
    $env:CARGO_BUILD_JOBS = '2'
}
# 离线构建：依赖已在本地缓存时默认 --offline；MYNUX_NO_OFFLINE=1 可关闭。
$offlineArgs = @('--offline')
if ($env:MYNUX_NO_OFFLINE -eq '1') { $offlineArgs = @() }

# Windows PowerShell 5 treats native stderr (Cargo warnings) as ErrorRecords.
# Keep diagnostics visible without converting warnings into terminating errors.
$script:cargoExitCode = 0
function Invoke-Cargo {
    param([string[]]$CargoArguments)
    $previousPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & $cargo.Source @CargoArguments
        $script:cargoExitCode = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previousPreference
    }
}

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
    Invoke-Cargo -CargoArguments (@('fmt', '--all', '--', '--check'))
    if ($script:cargoExitCode -ne 0) { throw 'cargo fmt --check 失败。' }
}
# 先从当前源码生成 debug CLI，供需要 MYNUX_BIN 的 vendor 端到端测试使用。
Invoke-Cargo -CargoArguments (@('build', '-p', 'mynuxc') + $offlineArgs)
if ($script:cargoExitCode -ne 0) { throw 'debug mynux 构建失败。' }
$debugExe = Join-Path $env:CARGO_TARGET_DIR 'debug\mynux.exe'
if (-not (Test-Path -LiteralPath $debugExe -PathType Leaf)) {
    throw "debug mynux binary is missing: $debugExe"
}
$env:MYNUX_BIN = $debugExe
Invoke-Cargo -CargoArguments (@('test', '--workspace') + $offlineArgs)
if ($script:cargoExitCode -ne 0) { throw 'cargo test --workspace 失败。' }
Invoke-Cargo -CargoArguments (@('build', '--release', '--workspace') + $offlineArgs)
if ($script:cargoExitCode -ne 0) { throw 'release 构建失败。' }

$mainExe = Join-Path $releaseDir 'mynux.exe'
if (-not (Test-Path -LiteralPath $mainExe -PathType Leaf)) {
    throw "Cargo release binary is missing: $mainExe"
}
Copy-Item -LiteralPath $mainExe -Destination (Join-Path $root 'mynux.exe') -Force
Copy-Item -LiteralPath $mainExe -Destination (Join-Path $root 'mynuxc.exe') -Force
$extraBins = @('mynux-bench', 'mynux-perf', 'mynux-rt-wave3', 'mynux-vm-wave3', 'mynux-native-run', 'mynux-aot', 'mynux-lsp', 'mynux-dbg', 'mynux-prof')
foreach ($stem in $extraBins) {
    $src = Join-Path $releaseDir "$stem.exe"
    if (-not (Test-Path -LiteralPath $src -PathType Leaf)) {
        throw "Cargo release binary is missing: $src"
    }
    Copy-Item -LiteralPath $src -Destination (Join-Path $root "bin\$stem.exe") -Force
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
