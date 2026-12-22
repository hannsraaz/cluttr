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
client = subprocess.Popen(["msiexec.exe", "/i", str(msi), "/qf", "/norestart", "/L*v", str(log)])
try:
    app = Application(backend="win32").connect(process=client.pid, timeout=15)
    for label in ("Install", "Set up Downloads"):
        dialog = app.window(title="Cluttr Setup")
        control = dialog.child_window(title=label, class_name="Button")
        control.wait("visible enabled", timeout=30)
        print(f"Cluttr Setup: clicking {label}", flush=True)
        control.wrapper_object().click()
        time.sleep(0.5)
    if client.wait(timeout=60) != 0:
        raise RuntimeError(f"Installer exited with {client.returncode}")
    lines = log.read_text(encoding="utf-8", errors="replace").splitlines()
    for action in ("Welcome", "SetupDownloads", "Complete"):
        if not any(action in line and "Return value 1" in line for line in lines):
            raise AssertionError(f"Missing successful MSI action: {action}")
        print(f"MSI action passed: {action}")
except Exception:
    if log.exists():
        for line in log.read_text(errors="replace").splitlines():
            if line.startswith(("Action start", "Action ended")) or "Error " in line:
                print(line[:250])
    if client.poll() is None and 'app' in locals():
        for window in app.windows():
            print(window.window_text(), [c.window_text() for c in window.children()])
    raise
