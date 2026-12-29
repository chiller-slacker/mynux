# ISS-P0-02 前端长左结合链规模矩阵用例生成器。
# 生成 `echo (1 + 2 + ... + N)` 左结合加法链，以及一个超过 512 层括号深度
# 守卫的嵌套用例。这些用例不被 `mynux test` 默认 harness 收集；供评审在
# fresh release 产物上复跑 check/run/vm/native 规模矩阵。
#
# 用法：pwsh gen_frontend_long_chain.ps1
param(
    [int[]]$Lengths = @(20000, 80000, 200000)
)
$dir = $PSScriptRoot

foreach ($n in $Lengths) {
    $terms = (1..$n) -join ' + '
    $body = "function main {`n    echo ($terms)`n    return 0`n}`n"
    $path = Join-Path $dir ("frontend-long-chain-{0}.mynux" -f $n)
    Set-Content -LiteralPath $path -Value $body -Encoding UTF8
    Write-Host "wrote $path ($n terms)"
}

# 超限用例：超过 MAX_PARSE_DEPTH(512) 的嵌套括号，应被解析深度守卫以固定
# 文案报错，而不是栈溢出（与 g45 同一契约，这里作为 P0-02 前端对抗副本）。
$depth = 600
$paren = '(' * $depth
$close = ')' * $depth
$body = "echo $paren`"1`"$close`n"
$depthPath = Join-Path $dir "frontend-long-chain-depth-overflow.mynux"
Set-Content -LiteralPath $depthPath -Value $body -Encoding UTF8
Write-Host "wrote $depthPath ($depth nested parens)"
