"""Runs a command in a pseudo-terminal and answers `y` to cage's questions."""

import os
import pty
import select
import signal
import sys
import time

LIMIT = 300
# Questions of `cage profile remove`. The line is drawn again after every key,
# so each of them is answered only once.
CONFIRM = ["Удалить профиль".encode(), "Удалить и том".encode()]

pid, fd = pty.fork()
if pid == 0:
    os.execv(sys.argv[1], sys.argv[1:])

seen = b""
answered = 0
deadline = time.time() + LIMIT
while True:
    if time.time() > deadline:
        os.kill(pid, signal.SIGTERM)
        sys.exit("timed out")
    ready, _, _ = select.select([fd], [], [], 1)
    if not ready:
        continue
    try:
        data = os.read(fd, 65536)
    except OSError:
        break
    if not data:
        break
    seen += data
    sys.stdout.buffer.write(data)
    sys.stdout.flush()
    # Every question ends with the "[n] выход" option.
    questions = seen.count("выход".encode())
    if questions > answered:
        answered = questions
        time.sleep(0.3)
        os.write(fd, b"y")
    for question in [q for q in CONFIRM if q in seen]:
        CONFIRM.remove(question)
        time.sleep(0.3)
        os.write(fd, b"y\r")

_, status = os.waitpid(pid, 0)
sys.exit(os.waitstatus_to_exitcode(status))
