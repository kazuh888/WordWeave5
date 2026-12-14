@echo off
setlocal EnableExtensions DisableDelayedExpansion
set "build_pause=1"
if /i "%~1"=="--no-pause" set "build_pause="

pushd "%~dp0" || goto directory_error
where.exe cargo >nul 2>&1
if errorlevel 1 goto missing_cargo

> "build.log" echo === WordWeave5 build ===
if errorlevel 1 goto log_error

rem Disable incremental compilation to avoid the observed rustc 1.98.1 ICE.
set "CARGO_INCREMENTAL=0"
>> "build.log" echo CARGO_INCREMENTAL=0

echo Running Rust tests...
>> "build.log" echo ^> cargo test --all-targets --locked --no-fail-fast --target-dir target
call cargo test --all-targets --locked --no-fail-fast --target-dir target >> "build.log" 2>&1
set "build_status=%errorlevel%"
if not "%build_status%"=="0" goto failed

echo Building the release executable...
>> "build.log" echo ^> cargo build --release --locked --bin wordweave5 --target-dir target
call cargo build --release --locked --bin wordweave5 --target-dir target >> "build.log" 2>&1
set "build_status=%errorlevel%"
if not "%build_status%"=="0" goto failed

if not exist "target\release\wordweave5.exe" goto missing_exe
echo Build succeeded: "%CD%\target\release\wordweave5.exe"
echo Start the application with run.cmd.
goto finish

:failed
type "build.log"
echo.
echo Tests or build failed with exit code %build_status%. See "%CD%\build.log".
goto finish

:missing_exe
echo Release executable was not found. See "%CD%\build.log". 1>&2
set "build_status=1"
goto finish

:missing_cargo
echo Cargo was not found. See README.md for Rust and MSVC setup. 1>&2
set "build_status=1"
goto finish

:log_error
echo Cannot write "%CD%\build.log". 1>&2
set "build_status=1"
goto finish

:directory_error
echo Cannot open the WordWeave5 project directory. 1>&2
set "build_status=1"
goto done

:finish
popd
:done
if defined build_pause pause
exit /b %build_status%
