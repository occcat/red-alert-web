@echo off
setlocal
cd /d "%~dp0"
if not exist "dist\index.html" (
  echo Missing dist\index.html. Follow the build steps in README.md first.
  exit /b 1
)
start "" "http://127.0.0.1:18770/"
python -X utf8 "tools\server.py" 18770
