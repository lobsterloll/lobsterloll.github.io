@echo off
cd /d "%~dp0"

where pythonw.exe >nul 2>&1
if errorlevel 1 (
    echo Python 3.10+ was not found on your PATH.
    echo Please install Python from https://www.python.org/downloads/ and check "Add Python to PATH".
    pause
    exit /b 1
)

python.exe -c "import customtkinter, edge_tts, mss, pyautogui, sounddevice, speech_recognition, uiautomation, psutil" >nul 2>&1
if errorlevel 1 (
    echo First-time setup: installing required Python packages...
    python.exe -m pip install -r "%~dp0requirements.txt"
    if errorlevel 1 (
        echo Package installation failed. Make sure you have internet access and try again.
        pause
        exit /b 1
    )
)

start "" pythonw.exe "%~dp0app.py"
