"""Drive the two built executables in a disposable directory, without a desktop."""
import fcntl
import json
import os
import pty
import select
import signal
import struct
import subprocess
import sys
import termios
import time
from pathlib import Path

cli, tui, plan, features = sys.argv[1:]
goal = "never-render-this"
run = subprocess.run([cli, "run", "--context", "profile", goal],
                     capture_output=True, check=True)
events = Path(run.stderr.decode().splitlines()[0].split("events=")[1])
data = events.read_bytes()
prefix = data.strip().rsplit(b"\n", 1)[0] + b"\n"
args = [tui, "journal", "test-model", "small", "rates", str(events)]


def resize(fd, rows, cols):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


def exercise(args, quit_key):
    master, slave = pty.openpty()
    resize(slave, 18, 96)
    before = termios.tcgetattr(slave)
    proc = subprocess.Popen(args, stdin=slave, stdout=slave, stderr=slave,
                            start_new_session=True)

    def expect(text, key=b""):
        if key:
            os.write(master, key)
        until = time.monotonic() + 4
        output = b""
        while text.encode() not in output:
            remaining = until - time.monotonic()
            if remaining <= 0 or not select.select([master], [], [], remaining)[0]:
                raise AssertionError((text, proc.poll(), output[-500:]))
            output += os.read(master, 8192)
        assert goal.encode() not in output
        return output

    try:
        assert b"\x1b[?1049h" in expect("项目启用" if args[1]=="plugins" else "本地实测")
        assert termios.tcgetattr(slave) != before
        if args[1] == "plugins":
            expect("CountWords", b"2")
            expect("qa  禁用", b"3")
            expect("Disable  Ok", b"4")
            expect("项目启用", b"1")
            subprocess.run([cli, "plugin", "disable", "words@1.0.0"], check=True)
            expect("项目禁用")
        elif args[1] == "team":
            expect("client <- spec  Pending", b"4")
            subprocess.run([cli, "team", "resume", "watch", "--budget"],
                           input=b'{"project_nusd":500}', capture_output=True, check=True)
            expect("client <- spec  Succeeded")
            expect("剩余 8", b"1")
        elif quit_key == b"q":
            expect("test-model", b"\t")
            expect("上下文估算", b"\x1b[C")
            expect("首文本", b"4")
            expect("本地实测", b"1")
            events.write_bytes(prefix + data[len(prefix):len(prefix) + 5])
            expect("末行未写完")
            with events.open("ab") as stream:
                stream.write(data[len(prefix) + 5:])
            expect("离线只读  completed")
            events.write_bytes(b"never-render-this\n")
            expect("旧快照")
            events.write_bytes(data)
            expect("离线只读  completed")
            Path("rates").write_text('{"project_nusd":321}')
            expect("上限 321")
            resize(slave, 6, 30)
            proc.send_signal(signal.SIGWINCH)
            expect("1/4")
            expect("条事件", b"G")
            expect("本地实测", b"g")
            expect("本地实测", b"r")
        if quit_key:
            os.write(master, quit_key)
        else:
            proc.terminate()
        assert b"\x1b[?25h" in expect("\x1b[?1049l")
        assert proc.wait(timeout=3) == 0
        assert termios.tcgetattr(slave) == before
        assert events.read_bytes() == data
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        os.close(master)
        os.close(slave)


for key in (b"q", b"\x03", None):
    exercise(args, key)

spec = json.loads(Path(plan).read_text())
rate = dict(input=10, output=20, cached=1)
spec["budget"] = dict(project_nusd=328, rates={"local/one": rate, "custom/two": rate})
spec["fixture_usage"] = {task["id"]: dict(input=10, output=5, cached=4)
                         for task in spec["plan"]["tasks"]}
paused = subprocess.run([cli, "team", "start", "watch"], capture_output=True,
                        input=json.dumps(spec).encode())
assert json.loads(paused.stdout)["budget_paused"] == "client"
exercise([tui, "team", "watch"], b"q")

if features == "plugins":
    manifest = Path(plan).parent / "plugins" / "words.json"
    subprocess.run([cli, "plugin", "enable", manifest, "--pin", "words@1.0.0"], check=True)
    subprocess.run([cli, "plugin", "disable", "words@1.0.0", "--agent", "qa"], check=True)
    exercise([tui, "plugins"], b"q")
    state = Path(".agent-plugins.json")
    original = state.read_bytes()
    screen = subprocess.check_output([tui, "--once", "plugins"]).decode()
    assert "项目禁用" in screen and "qa  禁用" in screen and "Disable  Ok" in screen
    assert state.read_bytes() == original
