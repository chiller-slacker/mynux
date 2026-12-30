<#
.SYNOPSIS
  从 Mynux Windows 发布压缩包编译 Inno Setup 安装向导。

.DESCRIPTION
  安装器的源材料是 package-release.py 生成的 Windows 发布 .zip（压缩发布文件），
  本脚本先解包到临时 staging，再调用 ISCC 编译 mynux.iss。不手工拼装发布目录。

  若本机未安装 Inno Setup（ISCC.exe），编译跳过并在 .work\continuation-installer
  留下 BUILD-SKIPPED 说明；本脚本不会把旧二进制冒充最终稳定版，也不会伪称已出安装包。

.PARAMETER ReleaseZip
  Windows 发布压缩包路径；缺省取桌面 Mynux-<Version>-Windows.zip。

.PARAMETER Version
  版本号，默认 0.6.0。

.PARAMETER StageDir
  解包 staging 目录，缺省 .work\continuation-installer\win-stage。

.PARAMETER OutDir
  安装器输出目录，缺省 .work\continuation-installer\output。

.PARAMETER IsccPath
  ISCC.exe 路径；缺省在 PATH 与常见安装目录查找。

.EXAMPLE
  .\build_installer.ps1 -ReleaseZip ..\Mynux-0.6.0-Windows.zip -Version 0.6.0
#>
[CmdletBinding()]
param(
  [string]$ReleaseZip,
  [string]$Version = '0.6.0',
  [string]$StageDir,
  [string]$OutDir,
  [string]$IsccPath,
  [switch]$Replace,
  [switch]$DownloadInno
)

$ErrorActionPreference = 'Stop'
$installerDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = (Resolve-Path (Join-Path $installerDir '..\..')).Path
$work = Join-Path $root '.work\continuation-installer'
if (-not $StageDir) { $StageDir = Join-Path $work 'win-stage' }
if (-not $OutDir) { $OutDir = Join-Path $work 'output' }

if (-not $ReleaseZip) {
  $ReleaseZip = Join-Path $root "..\Mynux-$Version-Windows.zip"
}
$ReleaseZip = (Resolve-Path $ReleaseZip -ErrorAction SilentlyContinue).Path
if (-not $ReleaseZip -or -not (Test-Path $ReleaseZip)) {
  throw "找不到 Windows 发布压缩包：$ReleaseZip（先用 package-release.py 生成）"
}

New-Item -ItemType Directory -Force -Path $StageDir, $OutDir, $work | Out-Null

# 确认归档根目录与参数版本一致，避免把旧包重标为新版本。
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::OpenRead($ReleaseZip)
try {
  $prefixes = @($archive.Entries | ForEach-Object { $_.FullName.Split('/')[0] } | Sort-Object -Unique)
  $expectedRoot = "Mynux-$Version-Windows"
  if ($prefixes.Count -ne 1 -or $prefixes[0] -ne $expectedRoot) {
    throw "发布 ZIP 根目录与版本不匹配；期望 $expectedRoot，实际 $($prefixes -join ', ')"
  }
} finally {
  $archive.Dispose()
}

# 1) 解包发布压缩包到 staging。
if ((Test-Path $StageDir) -and -not $Replace) {
  $existingStage = Get-ChildItem -LiteralPath $StageDir -Force | Select-Object -First 1
  if ($existingStage) { throw "staging 已存在，未覆盖：$StageDir（显式传 -Replace 才重建）" }
}
if ($Replace -and (Test-Path $StageDir)) { Remove-Item -LiteralPath $StageDir -Recurse -Force }
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null
Write-Host "解包发布压缩包：$ReleaseZip"
Expand-Archive -LiteralPath $ReleaseZip -DestinationPath $StageDir -Force

# 压缩包顶层带 Mynux-<Version>-Windows\ 目录；若存在则下探一层。
$top = Get-ChildItem -LiteralPath $StageDir -Directory | Select-Object -First 1
if ($top -and -not (Test-Path (Join-Path $StageDir 'mynux.exe'))) {
  $nested = $top.FullName
  Get-ChildItem -LiteralPath $nested -Force | Move-Item -Destination $StageDir
  Remove-Item -LiteralPath $nested -Force
}

# 2) staging 关键条目自检（与 package-release.py 的门禁口径一致）
$required = @('mynux.exe', 'mynuxc.exe', 'mynux.cmd', 'mynux.ps1', 'mynux.toml',
              'app\main.mynux', 'app\utils.mynux',
              # CLI 转发兄弟二进制：缺一则 mynux lsp/debug/prof 无法定位。
              'bin\mynux-lsp.exe', 'bin\mynux-dbg.exe', 'bin\mynux-prof.exe')
$missing = @()
foreach ($rel in $required) {
  if (-not (Test-Path (Join-Path $StageDir $rel))) { $missing += $rel }
}
if (-not (Test-Path (Join-Path $StageDir 'bin\posix'))) { $missing += 'bin\posix' }
if ($missing.Count -gt 0) {
  throw "staging 缺少关键条目：$($missing -join ', ')；发布包未通过 I18 自检，不能出安装器"
}
Write-Host 'staging 关键条目自检通过。'
$stagedVersion = & (Join-Path $StageDir 'mynux.cmd') --version
if ($LASTEXITCODE -ne 0 -or ($stagedVersion -join "`n") -notmatch "(?m)^mynux\s+$([regex]::Escape($Version))\b") {
  throw "staging 二进制版本与 $Version 不一致：$($stagedVersion -join ' ')"
}
$expectedInstaller = Join-Path $OutDir "Mynux-Setup-$Version.exe"
if ((Test-Path -LiteralPath $expectedInstaller -PathType Leaf) -and -not $Replace) {
  throw "安装器已存在，未覆盖：$expectedInstaller（显式传 -Replace 才覆盖）"
}

# 3) 定位 ISCC
function Find-Iscc {
  param([string]$Provided)
  if ($Provided -and (Test-Path $Provided)) { return $Provided }
  $cmd = Get-Command iscc -ErrorAction SilentlyContinue
  if ($cmd) { return $cmd.Source }
  $candidates = @(
    "$env:ProgramFiles\Inno Setup 7\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 7\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 5\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 5\ISCC.exe",
    (Join-Path $work 'tools\inno7-user\ISCC.exe'),
    (Join-Path $work 'tools\inno6-extract\{app}\ISCC.exe'),
    (Join-Path $work 'tools\inno\ISCC.exe')
  )
  foreach ($c in $candidates) { if (Test-Path $c) { return $c } }
  return $null
}

$iscc = Find-Iscc -Provided $IsccPath

if (-not $iscc) {
  $skipNote = Join-Path $work 'BUILD-SKIPPED.md'
  @"
# Inno Setup 编译跳过

- 时间：$(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')
- 原因：本机未找到 ISCC.exe（Inno Setup 编译器）。
- 发布包：$ReleaseZip
- staging：$StageDir
- 待办：安装 Inno Setup 6（https://jrsoftware.org/isdl.php）后重跑
  build_installer.ps1；或用 -IsccPath 指定 ISCC.exe 路径。
- 说明：本步骤未产出最终安装器；现有旧二进制不代表最终稳定版。
"@ | Set-Content -LiteralPath $skipNote -Encoding UTF8
  Write-Warning "未找到 ISCC.exe，编译已跳过；说明写入 $skipNote"
  return
}

Write-Host "使用编译器：$iscc"
$iss = Join-Path $installerDir 'mynux.iss'
& $iscc /Q "/DAppVersion=$Version" "/DReleaseStage=$StageDir" "/O$OutDir" $iss
if ($LASTEXITCODE -ne 0) {
  throw "ISCC 编译失败，退出码 $LASTEXITCODE"
}
$expectedInstaller = Join-Path $OutDir "Mynux-Setup-$Version.exe"
if (-not (Test-Path -LiteralPath $expectedInstaller -PathType Leaf)) {
  throw "ISCC 未生成预期安装器：$expectedInstaller"
}
$stagedVersion = & (Join-Path $StageDir 'mynux.cmd') --version
if ($LASTEXITCODE -ne 0 -or ($stagedVersion -join "`n") -notmatch "(?m)^mynux\s+$([regex]::Escape($Version))\b") {
  throw "staging 二进制版本与 $Version 不一致：$($stagedVersion -join ' ')"
}
Write-Host "安装器已输出到：$expectedInstaller"
Get-Item -LiteralPath $expectedInstaller | Select-Object Name, Length
