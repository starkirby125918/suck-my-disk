"""Exercise a built Linux desktop binary on separate X11 and Wayland displays.

Run as a regular user, e.g. from port/ on Debian 12:
    python3 -B fixtures/linux_gui.py /usr/bin/smd-gui --output /tmp/smd-shots

In addition to the app runtime, install xvfb xauth xdotool weston dbus-daemon
at-spi2-core python3-gi gir1.2-atspi-2.0 imagemagick fonts-noto-cjk
tesseract-ocr tesseract-ocr-eng tesseract-ocr-chi-sim. Use Debian's Python.
The optional output directory must be new. It receives synthetic screenshots.
Use --updates with a public-key-enabled Beta build to exercise both update
channels in Settings. Only --online requests a live GitHub check.
Weston 10 needs --debug for screenshots. Only enable that on our disposable
compositor in a private XDG_RUNTIME_DIR. No desktop or session bus is inherited.
"""
import argparse
import json
from contextlib import ExitStack
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time


def run(*args, **options):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE,
                          timeout=10, **options).stdout


def stop(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()


def wait(child, check, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if child.poll() is not None:
            raise RuntimeError(f"{child.args[0]} exited with {child.returncode}")
        if result := check():
            return result
        time.sleep(0.1)
    raise TimeoutError(f"{child.args[0]} did not reach {check.__name__}")


def screenshot(backend, pid, language):
    # The accessibility tree can be populated even when the surface is black.
    # Check the compositor's actual pixels and identify the application by PID.
    # The AT-SPI notification can precede the first frame on a cold WebView.
    deadline = time.monotonic() + 10
    while True:
        image, hits, text = capture_frame(backend, pid, language)
        if len(hits) >= 2:
            print(f"{image} OCR: {', '.join(hits)}", flush=True)
            return
        if time.monotonic() >= deadline:
            raise RuntimeError(f"{image} missing visible labels: {text[:400]}")
        time.sleep(0.25)


def capture_frame(backend, pid, language):
    image = Path(f"{backend}-{language}.png")
    if backend == "x11":
        window, = run("xdotool", "search", "--all", "--onlyvisible",
                      "--pid", str(pid), "--name", "^SuckMyDisk$").splitlines()
        run("import", "-window", window, image)
    else:
        scene = run("weston-debug", "scene-graph").decode()
        if not any(f"role xdg_toplevel, PID {pid}," in line and "'SuckMyDisk'" in line
                   for line in scene.splitlines()):
            raise RuntimeError("Missing native Wayland SuckMyDisk surface")
        run("weston-screenshooter")
        capture, = Path.cwd().glob("wayland-screenshot-*.png")
        capture.rename(image)
    pixels = run("convert", image, "-resize", "150%", "png:-")
    zh = language == "zh"
    text = run("tesseract", "stdin", "stdout", "-l", "chi_sim" if zh else "eng",
               "--psm", "11", input=pixels).decode()
    labels = (["卷可用空间", "逻辑大小", "文件名数", "独立文件", "子文件夹"] if zh else
              ["Free on volume", "Logical size", "File names", "Unique files", "Subfolders"])
    compact = "".join(text.lower().split())
    hits = [label for label in labels if label.lower().replace(" ", "") in compact]
    if language == "updates":
        hits = [label for label in ("Software updates", "Update channel", "Stable", "Beta",
                                    "Check automatically", "Check for updates")
                if label.lower().replace(" ", "") in compact]
    return image, hits, text


def exercise(backend, app, desktop, root, mode):
    from gi.repository import Atspi, GLib

    def walk(node):
        if not node:
            return
        label = node.get_name()
        if not label and "Text" in node.get_interfaces():
            label = Atspi.Text.get_text(node, 0, -1)
        if label:
            yield label, node
        for i in range(node.get_child_count()):
            yield from walk(node.get_child_at_index(i))

    def view(*expected):
        last = []

        def ready():
            context = GLib.MainContext.default()
            while context.pending():
                context.iteration(False)
            try:
                for i in range(desktop.get_child_count()):
                    window = desktop.get_child_at_index(i)
                    if window and window.get_process_id() == app.pid:
                        nodes = list(walk(window))
                        last[:] = [name for name, _ in nodes]
                        if all(label in last for label in expected):
                            return nodes
            except GLib.Error:
                # A WebKit render can replace nodes while reading the tree.
                return None

        try:
            return wait(app, ready)
        except TimeoutError as error:
            raise TimeoutError(f"Expected {expected}, observed {last[:70]}") from error

    def press(label):
        for name, node in view(label):
            # WebKit exposes buttons with aria-pressed as toggle buttons.
            if name == label and node.get_role() in (Atspi.Role.PUSH_BUTTON, Atspi.Role.TOGGLE_BUTTON):
                if Atspi.Action.do_action(node, 0):
                    return
        raise RuntimeError(f"Could not activate {label}")

    def summary(zh, values):
        labels = (["逻辑大小", "文件名数", "独立文件", "子文件夹"] if zh else
                  ["Logical size", "File names", "Unique files", "Subfolders"])
        text = [name for name, _ in view(str(root), *labels, values[0])]
        actual = [text[text.index(label) + 1] for label in labels]
        if actual != values:
            raise AssertionError(f"{labels}: expected {values}, got {actual}")
        print(backend, dict(zip(labels, actual)), flush=True)

    summary(False, ["4.2 MB", "3", "2", "0"])
    screenshot(backend, app.pid, "en")
    press("中文")
    summary(True, ["4.2 MB", "3", "2", "0"])
    subdir = root / "测量"
    subdir.mkdir()
    (subdir / "added.bin").write_bytes(b"x" * (1 << 20))
    press("重新扫描 (F5)")
    summary(True, ["5.2 MB", "4", "3", "1"])
    screenshot(backend, app.pid, "zh")
    press("查看空间地图")
    rows = view("空间地图", "清空选择")
    # The accessible name includes allocation, which varies by filesystem.
    press(next(name for name, _ in rows if name.startswith("测量 ")))
    rows = view("测量")
    if not any(name.startswith("added.bin ") for name, _ in rows):
        raise AssertionError("Missing rescanned file in the disk map")
    press("概览")
    press("English")
    summary(False, ["5.2 MB", "4", "3", "1"])
    if mode in ("settings", "online"):
        press("Settings")
        # WebKit exposes channel buttons to AT-SPI but can flatten the
        # unlabelled text span beside them. Verify each actual control.
        view("Software updates", "Check for updates", "Check automatically", "Stable", "Beta")
        config = Path(os.environ["SMD_HOME"]) / "update-preferences.json"

        def saved(channel):
            if not config.exists():
                return False
            fields = json.loads(config.read_text())
            if "onExit" in fields or "exitGrant" in fields:
                raise AssertionError("Install grant persisted")
            return fields["channel"] == channel

        for label in ("Stable", "Beta"):
            press(label)
            wait(app, lambda: saved(label.lower()))
            view("Software updates", "Stable", "Beta")
            time.sleep(0.3)
        if mode == "online":
            press("Check for updates")
            # Both success and failure schedule another check. A rate limit
            # must be reported as a failed live probe, never as a timeout
            # or a successful check just because the preferences changed.
            wait(app, lambda: json.loads(config.read_text())["nextCheck"] > 0, timeout=35)
            state = json.loads(config.read_text())
            if state["lastCheck"] == 0:
                screenshot(backend, app.pid, "updates")
                labels = [name for name, _ in view("Check for updates")]
                raise RuntimeError(f"Live check failed. Retry at {state['nextCheck']}. "
                                   f"Settings: {labels[labels.index('Check for updates'):][:4]}")
            if state["nextCheck"] - state["lastCheck"] != 86400:
                raise AssertionError("A successful check did not schedule the next daily check")
            view("Software updates", "Stable", "Beta")
        screenshot(backend, app.pid, "updates")
        print(backend, "PASS update preferences and consent isolation", mode, flush=True)


def session(binary, backend, mode):
    if (os.getuid() == 0 or os.environ.get("HOME") != str(Path.cwd() / "home")
            or os.environ.get("XDG_RUNTIME_DIR") != str(Path.cwd() / "run")):
        raise RuntimeError("Expected an isolated, unprivileged fixture session")
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    root = Path.cwd() / "sample"
    root.mkdir()
    (root / "small").write_bytes(b"abc")
    os.link(root / "small", root / "alias")
    with (root / "sparse").open("xb") as file:
        file.truncate(4 << 20)
    with ExitStack() as stack:
        if backend == "wayland":
            weston = subprocess.Popen([
                "weston", "--backend=headless-backend.so", "--use-pixman",
                "--width=1280", "--height=900", "--no-config", "--idle-time=0",
                "--socket=smd-wayland", "--debug", "--log=weston.log",
            ])
            stack.callback(stop, weston)
            wait(weston, (Path(os.environ["XDG_RUNTIME_DIR"]) / "smd-wayland").is_socket)
            os.environ["WAYLAND_DISPLAY"] = "smd-wayland"
        desktop = Atspi.get_desktop(0)
        log = stack.enter_context(open("app.log", "wb"))
        app = subprocess.Popen([binary, root], stderr=log, stdout=log)
        stack.callback(stop, app)
        exercise(backend, app, desktop, root, mode)


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--backend", choices=["both", "x11", "wayland"], default="both")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--updates", action="store_true")
    parser.add_argument("--online", action="store_true")
    args = parser.parse_args()
    if os.getuid() == 0:
        parser.error("Run this fixture as an unprivileged user")
    binary = args.binary.resolve(strict=True)
    if args.output:
        args.output.mkdir(mode=0o700)
    for backend in (["x11", "wayland"] if args.backend == "both" else [args.backend]):
        with tempfile.TemporaryDirectory(prefix=f"smd-{backend}-") as temp:
            base = Path(temp).resolve()
            for name in ["home", "run"]:
                (base / name).mkdir(mode=0o700)
            env = dict(PATH="/usr/bin:/bin", HOME=str(base / "home"), TMPDIR=temp,
                       SMD_HOME=str(base / "state"), XDG_RUNTIME_DIR=str(base / "run"),
                       GDK_BACKEND=backend, GSETTINGS_BACKEND="memory", NO_AT_BRIDGE="0",
                       LANG="C.UTF-8", LANGUAGE="en", OMP_THREAD_LIMIT="1")
            cmd = ["dbus-run-session", "--"]
            if backend == "x11":
                cmd += ["xvfb-run", "-a", "-s", "-screen 0 1280x900x24 -nolisten tcp"]
            cmd += [sys.executable, "-B", str(Path(__file__).resolve()), "--session",
                    str(binary), backend, "online" if args.online else "settings" if args.updates else "scan"]
            try:
                subprocess.run(cmd, cwd=base, env=env, check=True, timeout=120)
            finally:
                for image in base.glob(f"{backend}-*.png"):
                    if args.output:
                        shutil.copyfile(image, args.output / image.name)
                if (base / "app.log").exists():
                    messages = (base / "app.log").read_text(errors="replace").strip()
                    if messages:
                        print(messages[-1200:], file=sys.stderr)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--session"]:
        session(*sys.argv[2:])
    else:
        main()
