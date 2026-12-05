@echo off
setlocal
echo ============================================
echo  Rust + MSVC build tools installer
echo ============================================
echo.

where winget >nul 2>&1
if errorlevel 1 (
    echo [!] winget not found. Update "App Installer" from the Microsoft Store first.
    pause
    exit /b 1
)

echo [1/3] Installing Visual Studio 2022 with C++ x64/x86 build tools...
echo      (this is large and can take 20-60 minutes)
winget install --id Microsoft.VisualStudio.2022.Community --source winget --force --override "--add Microsoft.VisualStudio.Component.VC.Tools.x86.x64 --addProductLang En-us" --accept-package-agreements --accept-source-agreements
if errorlevel 1 (
    echo [!] Visual Studio install failed. See the output above.
    pause
    exit /b 1
)

echo.
echo [2/3] Installing rustup...
winget install --id Rustlang.Rustup --source winget --accept-package-agreements --accept-source-agreements
if errorlevel 1 (
    echo [!] rustup install failed. See the output above.
    pause
    exit /b 1
)

echo.
echo [3/3] Setting up the default toolchain...
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
rustup toolchain install stable --profile minimal
rustup default stable

echo.
echo ============================================
echo  Done. Open a NEW terminal so PATH updates apply.
echo   rustc --version
echo   cargo --version
echo ============================================
pause
