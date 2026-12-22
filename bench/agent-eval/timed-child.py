#!/usr/bin/env python3
"""Run one command under a single monotonic clock and report the whole child.

Usage: timed-child.py <timing-file> <cwd> <stdout> <stderr> -- <command> [args...]

Writes `<elapsed nanoseconds> <exit status>` to the timing file once the command has exited and been reaped.
The clock starts only after this interpreter is up and the output files are open, and stops the moment the child
is reaped, so no part of the timer is charged to the child; a caller that read a monotonic clock after the child
had already exited would charge it the whole startup of the process that reads the clock.

A SIGTERM from the harness's watchdog is forwarded to the command, which is reaped here, so a run the watchdog
kills still records the status of the process it meant to kill, in the shell's `128 + signal` convention. That
status is the signal the wrapper sent, not the child's own: an agent that catches the signal and exits 0 is still
a killed run. One that ignores the signal is killed after GRACE_S seconds and recorded as 137.
"""

import signal
import subprocess
import sys
import time

GRACE_S = 5


def main():
    argv = sys.argv[1:]
    at = argv.index("--", 4)
    timing, cwd, out, err = argv[:at]
    command = argv[at + 1 :]
    child = None
    asked = []
    killed = []

    def force(signum, frame):
        if child is None or child.poll() is not None:
            return
        try:
            child.kill()
        except OSError:
            return
        killed.append(signum)

    def forward(signum, frame):
        if asked:
            return
        asked.append(signum)
        if child is not None:
            try:
                child.send_signal(signum)
            except OSError:
                pass
            arm()

    def arm():
        signal.setitimer(signal.ITIMER_REAL, GRACE_S)

    signal.signal(signal.SIGTERM, forward)
    signal.signal(signal.SIGALRM, force)
    with open(out, "wb") as o, open(err, "wb") as e:
        start = time.monotonic_ns()
        child = subprocess.Popen(command, cwd=cwd, stdout=o, stderr=e)
        if asked:
            try:
                child.send_signal(asked[0])
            except OSError:
                pass
            arm()
        status = child.wait()
        elapsed = time.monotonic_ns() - start
    signal.setitimer(signal.ITIMER_REAL, 0)
    code = 128 - status if status < 0 else status
    if asked:
        code = 128 + int(signal.SIGKILL if killed else asked[0])
    with open(timing, "w") as f:
        f.write(f"{elapsed} {code}\n")
    return 0


sys.exit(main())
