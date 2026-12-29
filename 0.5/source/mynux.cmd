@echo off
setlocal
set "PATH=%~dp0bin\posix;%~dp0;%PATH%"
"%~dp0mynux.exe" %*
exit /b %ERRORLEVEL%