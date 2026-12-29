$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$env:PATH = "$here\bin\posix;$here;$env:PATH"
& "$here\mynux.exe" @args
exit $LASTEXITCODE