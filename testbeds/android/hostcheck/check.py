"""The Android board's final signal, checked offline against the production fixture: no device, no emulator, no GUI.

Compiles `Departures.java`, `Events.java` and `DeparturesCheck.java` against the Android jar and runs the check, which
reads every board through the production `fareFor`, `seatsFor`, `settled`, `candidate` and `ranked` and rebuilds the
answer a person ranks off the drawn strings. It fails when the gate publishes a ranking the drawn board contradicts,
when a rival whose repaint has not run stops holding the answer back, when the ordinary board stops publishing, when
the winner-only test `qualified` publishes on is not shown to be too weak, or when a fresh board stops opening on the
plan's own clock at this machine's uptime.
"""
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
SOURCES = os.path.join(HERE, "..", "app", "src", "main", "java", "dev", "phonedriver", "testbed")
ANDROID_JAR = os.environ.get(
    "ANDROID_JAR", "/opt/homebrew/share/android-commandlinetools/platforms/android-37.0/android.jar")


def run(cmd):
    done = subprocess.run(cmd, capture_output=True, text=True)
    if done.returncode != 0 and cmd[0] == "javac":
        sys.exit("failed: %s\n%s%s" % (" ".join(cmd), done.stdout, done.stderr))
    sys.stdout.write(done.stdout)
    sys.stderr.write(done.stderr)
    return done.returncode


def main():
    with tempfile.TemporaryDirectory(prefix="hostcheck-") as out:
        code = run(["javac", "-nowarn", "-encoding", "UTF-8", "-d", out, "-cp", ANDROID_JAR,
                    os.path.join(SOURCES, "Departures.java"), os.path.join(SOURCES, "Events.java"),
                    os.path.join(HERE, "DeparturesCheck.java")])
        if code != 0:
            return code
        return run(["java", "-cp", out + os.pathsep + ANDROID_JAR, "dev.phonedriver.testbed.DeparturesCheck"])


if __name__ == "__main__":
    sys.exit(main())
