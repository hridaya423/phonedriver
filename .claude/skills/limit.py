"""The time limit of a verification skill's `breaks.py`: a broken product can fail a test and then hang another."""

import os, re, signal, subprocess

SECONDS = int(os.environ.get("BREAK_LIMIT_S", "1800"))
FAILED = re.compile(r"^test .* \.\.\. FAILED\r?$|^Test failed", re.M)


def run(command, out_path, seconds=SECONDS):
    """Runs `command` with its output in `out_path`. The exit code is None when it was stopped at the limit."""
    group = (
        {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if os.name == "nt" else {"start_new_session": True}
    )
    with open(out_path, "wb") as out:
        process = subprocess.Popen(command, stdout=out, stderr=subprocess.STDOUT, **group)
        try:
            code = process.wait(timeout=seconds)
        except subprocess.TimeoutExpired:
            code = None
        finally:
            if process.poll() is None:
                if os.name == "nt":
                    subprocess.run(["taskkill", "/F", "/T", "/PID", str(process.pid)], capture_output=True)
                else:
                    os.killpg(process.pid, signal.SIGKILL)
                process.wait()
    with open(out_path, encoding="utf-8", errors="replace") as out:
        return code, out.read()


def report(name, code, out, seconds=SECONDS):
    """Prints how the break ended and returns the status `breaks.py` exits with."""
    if code is not None:
        print(name, "EXIT", code)
        return 0
    if FAILED.search(out):
        print(name, f"STOPPED after {seconds} s: caught, a failure was printed before it hung")
        return 0
    print(name, f"HUNG: stopped after {seconds} s with no failure printed")
    return 1
