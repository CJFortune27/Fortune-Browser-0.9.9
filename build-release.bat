@echo off
setlocal EnableExtensions
cd /d "%~dp0"
where node >nul 2>nul || (echo Falta Node.js 22.& pause & exit /b 1)
where npm >nul 2>nul || (echo Falta npm.& pause & exit /b 1)
where cargo >nul 2>nul || (echo Falta Rust/Cargo. Instala https://rustup.rs/& pause & exit /b 1)
where git >nul 2>nul || (echo Falta Git.& pause & exit /b 1)

echo [1/7] Instalando dependencias JavaScript reproducibles...
pushd "%~dp0codigo\web"
npm ci || goto js_error

echo [2/7] Generando bundle WhatsApp desde su fuente...
npm run build || goto js_error

echo [3/7] Ejecutando pruebas JavaScript sobre el bundle generado...
npm test || goto js_error
popd

echo [4/7] Preparando la extension oficial Proton VPN...
if not exist "%~dp0proton-vpn-source\.git" git clone https://github.com/ProtonVPN/proton-vpn-browser-extension.git "%~dp0proton-vpn-source" || goto proton_error
git -C "%~dp0proton-vpn-source" fetch origin f0399240263d523b9829b153332a92422b6869c8 || goto proton_error
git -C "%~dp0proton-vpn-source" checkout --detach f0399240263d523b9829b153332a92422b6869c8 || goto proton_error
pushd "%~dp0proton-vpn-source"
corepack enable || goto proton_error
corepack prepare pnpm@12.29.0 --activate || goto proton_error
pnpm install --frozen-lockfile || goto proton_error
pnpm build || goto proton_error
popd

echo [5/7] Formateando y probando los modulos Rust independientes...
pushd "%~dp0codigo\host-tests"
cargo fmt --all || goto host_rust_error
cargo test --locked || goto host_rust_error
popd

echo [6/7] Formateando y compilando Fortune Browser...
pushd "%~dp0codigo"
cargo fmt --all || goto rust_error
cargo clippy --all-targets --locked -- -D warnings || goto rust_error
cargo test --locked || goto rust_error
cargo build --release --locked || goto rust_error
copy /Y "target\release\fortune-browser.exe" "%~dp0FortuneBrowser.exe" >nul || goto rust_error
popd

echo [7/7] Armando el paquete portable...
if exist "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64" rmdir /S /Q "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64"
mkdir "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64" || goto package_error
copy /Y "%~dp0FortuneBrowser.exe" "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\FortuneBrowser.exe" >nul || goto package_error
copy /Y "%~dp0WebView2Loader.dll" "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\WebView2Loader.dll" >nul || goto package_error
if not exist "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\extensions\proton" mkdir "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\extensions\proton"
xcopy "%~dp0proton-vpn-source\distribution" "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\extensions\proton\\" /E /I /Y >nul || goto package_error
if not exist "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\extensions\proton\manifest.json" goto package_error
xcopy "%~dp0wa" "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\wa\\" /E /I /Y >nul || goto package_error
xcopy "%~dp0lists" "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\lists\\" /E /I /Y >nul || goto package_error
copy /Y "%~dp0LEEME.txt" "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\LEEME.txt" >nul || goto package_error
copy /Y "%~dp0LICENSE" "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\LICENSE" >nul || goto package_error
copy /Y "%~dp0CHANGELOG.md" "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\CHANGELOG.md" >nul || goto package_error
copy /Y "%~dp0THIRD-PARTY-NOTICES.txt" "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\THIRD-PARTY-NOTICES.txt" >nul || goto package_error
xcopy "%~dp0LICENSES" "%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\LICENSES\\" /E /I /Y >nul || goto package_error
powershell -NoProfile -ExecutionPolicy Bypass -Command "Compress-Archive -Path '%~dp0dist\FortuneBrowser-1.0.0-Preview-win64\*' -DestinationPath '%~dp0dist\FortuneBrowser-1.0.0-Preview-Windows-x64.zip' -Force" || goto package_error

set "ISCC=%ProgramFiles(x86)%\Inno Setup 6\ISCC.exe"
if exist "%ISCC%" (
  set "FORTUNE_PACKAGE_DIR=%~dp0dist\FortuneBrowser-1.0.0-Preview-win64"
  set "FORTUNE_OUTPUT_DIR=%~dp0dist"
  "%ISCC%" "%~dp0installer.iss" || goto package_error
) else (
  echo Inno Setup 6 no esta instalado; se omitio el instalador. El ZIP portable si esta disponible.
)

echo.
echo Fortune Browser 1.0.0 Preview se compilo y empaqueto correctamente.
echo Ejecutable: %~dp0FortuneBrowser.exe
echo ZIP portable: %~dp0dist\FortuneBrowser-1.0.0-Preview-Windows-x64.zip
if exist "%~dp0dist\FortuneBrowser-1.0.0-Preview-Windows-x64-Setup.exe" echo Instalador: %~dp0dist\FortuneBrowser-1.0.0-Preview-Windows-x64-Setup.exe
echo Conserva la carpeta completa junto al ejecutable.
pause
exit /b 0

:js_error
popd
echo Fallo el pipeline JavaScript. No se sustituyo el ejecutable.
pause
exit /b 1
:proton_error
popd
echo No se pudo preparar o compilar la extension oficial Proton VPN.
pause
exit /b 1
:host_rust_error
popd
echo Fallaron el formato o las pruebas Rust independientes.
pause
exit /b 1
:rust_error
popd
echo Fallo Rust. No se sustituyo el ejecutable.
pause
exit /b 1
:package_error
echo No se pudo crear el paquete portable.
pause
exit /b 1
