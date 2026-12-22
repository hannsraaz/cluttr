"""Full MSI dialog test for a disposable GitHub-hosted Windows runner only."""
import os
import subprocess
import time
from pathlib import Path

if (os.environ.get("GITHUB_ACTIONS"), os.environ.get("RUNNER_ENVIRONMENT"),
        os.environ.get("RUNNER_OS")) != ("true", "github-hosted", "Windows"):
    raise SystemExit("Requires a disposable GitHub-hosted Windows runner")

from pywinauto import Application

msi, = (Path(__file__).resolve().parents[1] / "dist").glob("*.msi")
if (Path(os.environ["LOCALAPPDATA"]) / "Cluttr").exists():
    raise SystemExit("Expected a new profile")
log = Path(os.environ["RUNNER_TEMP"]) / "cluttr-ui.log"
def read_log():
    data = log.read_bytes()
    encoding = "utf-16" if data.startswith(b"\xff\xfe") else "utf-16le" if b"\x00" in data[:60] else "mbcs"
    return data.decode(encoding, errors="replace").splitlines()


client = subprocess.Popen(["msiexec.exe", "/i", str(msi), "/qf", "/norestart", "/L*v", str(log)])
try:
    app = Application(backend="win32").connect(process=client.pid, timeout=15)
    for label in ("Install", "Set up Downloads"):
        dialog = app.window(title="Cluttr Setup")
        control = dialog.child_window(title=label, class_name="Button")
        control.wait("visible enabled", timeout=30)
        # MSI briefly shows its controls before the dialog can process clicks.
        time.sleep(1.5)
        print(f"Cluttr Setup: clicking {label}", flush=True)
        control.wrapper_object().click()
        time.sleep(0.5)
    if client.wait(timeout=20) != 0:
        raise RuntimeError(f"Installer exited with {client.returncode}")
    lines = read_log()
    for line in lines:
        if "SetupDownloads" in line or "Cluttr.exe" in line or "CustomAction" in line:
            print(line[:300])
    import psutil
    for proc in psutil.process_iter(["name", "cmdline"]):
        if proc.info["name"].lower() == "cluttr.exe":
            print(proc.info)
            for window in Application(backend="win32").connect(process=proc.pid).windows():
                print(window.window_text())
    for action in ("Welcome", "SetupDownloads", "Complete"):
        if not any(f": {action}. Return value 1" in line for line in lines):
            raise AssertionError(f"Missing successful MSI action: {action}")
        print(f"MSI action passed: {action}")
except Exception:
    if log.exists():
        print(read_log()[-3:])
        for line in read_log():
            if line.startswith(("Action start", "Action ended")) or "SetupDownloads" in line:
                print(line[:250])
    if client.poll() is None and 'app' in locals():
        for window in app.windows():
            print(window.window_text(), [c.window_text() for c in window.children()])
    raise
