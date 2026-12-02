@echo off
rem Play VIopus with the fastest settings measured (2026-12-02): Series S profile, release build,
rem the memory pieces, batched argument clamps and joined barriers, the 32-bit heap in place (PORT_LOW=1:
rem about 10% faster; the sky can blink black for a frame while moving; set it to 0 to trade the speed for that).
rem Your game folder: set VICTORY_GAME_DIR, or put "set VICTORY_GAME_DIR=..." in local.cmd next to this file.
rem Plays YOUR OWN SAVE (%LOCALAPPDATA%\victory\data). Saves are snapshotted before and after (tools\backup-saves.ps1).
rem The log goes to logs\play-best.log.
setlocal EnableExtensions DisableDelayedExpansion
set "root=%~dp0"
if exist "%root%local.cmd" call "%root%local.cmd"
if not defined VICTORY_GAME_DIR (
  echo Set VICTORY_GAME_DIR to the folder of your own copy of the game, or create local.cmd ^(see README^).
  pause
  exit /b 1
)
set "runner=%root%target\release\victory.exe"
if not exist "%runner%" (
  echo No target\release\victory.exe. Build it first: cargo build --locked --release -p victory
  pause
  exit /b 2
)
set "VICTORY_CONSOLE=series-s"
set "VICTORY_LOOK_BEFORE=1"
set "VICTORY_PORT_LOW=1"
set "VICTORY_TAG_GUARD=1"
set "VICTORY_POOL_NOT_RECORDS=1"
set "VICTORY_LAND_TITLE_WINS=1"
set "VICTORY_LAND_AFTER_TELL=1"
set "VICTORY_CLAMP_SCAN=1"
set "VICTORY_INDIRECT_BATCH_WIDE=1"
set "VICTORY_JOIN_BARRIERS=1"
call "%root%tools\settings.cmd"
if not exist "%root%logs" mkdir "%root%logs"
powershell -NoProfile -ExecutionPolicy Bypass -File "%root%tools\backup-saves.ps1"
cd /d "%root%"
"%runner%" run "%VICTORY_GAME_DIR%\game_scarlett_master.exe" --console %VICTORY_CONSOLE% --execute 2> "%root%logs\play-best.log"
powershell -NoProfile -ExecutionPolicy Bypass -File "%root%tools\backup-saves.ps1"
