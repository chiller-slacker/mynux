# 生成左结合加法链对抗用例：echo (1 + 2 + ... + N); return 0
# 用法：pwsh gen_chain.ps1 -N 1000,5000,20000,40000,80000
# 这些用例不被 `mynux test` 默认 harness 收集；用于评审 P0-02 规模矩阵复测。
param(
    [string]$N = "1000,5000,20000,40000,80000"
)
$dir = $PSScriptRoot
foreach ($raw in ($N -split ',')) {
    $n = [int]$raw.Trim()
    $terms = 1..$n -join ' + '
    $body = "function main {`n    echo ($terms)`n    return 0`n}`n"
    $path = Join-Path $dir ("native-chain-{0}.mynux" -f $n)
    Set-Content -LiteralPath $path -Value $body -Encoding UTF8
    Write-Host "wrote $path"
}
