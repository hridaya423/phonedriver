"""The iOS board's final signal, checked offline against the production fixture: no Simulator, no device, no GUI.

Compiles `Testbed/DeparturesPlan.swift` and `DeparturesCheck.swift` with `swiftc` and runs the check, which reads every
board through the production `fareText`, `seatsText`, `settled`, `candidate` and `ranked` and rebuilds the answer a
person ranks off the drawn strings. It fails when the gate publishes a ranking the drawn board contradicts, when a
rival whose repaint has not run stops holding the answer back, when the ordinary board stops publishing, when the
winner-only test `qualified` publishes on is not shown to be too weak, or when a fresh board stops opening on the
plan's own clock.
"""
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
SOURCES = os.path.join(HERE, "..", "Testbed")


def run(cmd):
    done = subprocess.run(cmd, capture_output=True, text=True)
    if done.returncode != 0 and cmd[0] == "swiftc":
        sys.exit("failed: %s\n%s%s" % (" ".join(cmd), done.stdout, done.stderr))
    sys.stdout.write(done.stdout)
    sys.stderr.write(done.stderr)
    return done.returncode


def main():
    with tempfile.TemporaryDirectory(prefix="hostcheck-") as out:
        binary = os.path.join(out, "departures-check")
        code = run(["swiftc", "-O", "-swift-version", "5", "-o", binary,
                    os.path.join(SOURCES, "DeparturesPlan.swift"),
                    os.path.join(HERE, "DeparturesCheck.swift")])
        if code != 0:
            return code
        return run([binary])


if __name__ == "__main__":
    sys.exit(main())
