@echo off
rem Open the ReVIctory launcher page in Microsoft Edge.
rem Usage:  open-launcher.bat [URL]
rem   URL defaults to http://127.0.0.1:8791/ and may also be supplied
rem   through the URL environment variable.

if "%~1" neq "" set "URL=%~1"
if "%URL%"=="" set "URL=http://127.0.0.1:8791/"

rem Prefer Edge (64-bit install first, then 32-bit); fall back to the
rem default browser so this never fails outright.
set "EDGE=%ProgramFiles(x86)%\Microsoft\Edge\Application\msedge.exe"
if not exist "%EDGE%" set "EDGE=%ProgramFiles%\Microsoft\Edge\Application\msedge.exe"

if exist "%EDGE%" (
    start "" "%EDGE%" "%URL%"
) else (
    start "" "%URL%"
)

exit /b 0
