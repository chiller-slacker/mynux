@echo off
rem Mynux 0.6 setup launcher. Runs installer/setup.py with the system Python.
setlocal
set "HERE=%~dp0"
where py >nul 2>&1
if %errorlevel%==0 (
  py -3 "%HERE%installer\setup.py" %*
  exit /b %errorlevel%
)
python "%HERE%installer\setup.py" %*
exit /b %errorlevel%
