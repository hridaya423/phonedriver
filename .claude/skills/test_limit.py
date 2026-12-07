import os, sys, tempfile, time, unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import limit

HANG = "import subprocess, sys, time\nchild = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\nprint('child', child.pid)\n{said}\nsys.stdout.flush()\ntime.sleep(60)\n"


def alive(pid):
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    return True


class TheLimit(unittest.TestCase):
    def run_hanging(self, said):
        with tempfile.TemporaryDirectory() as folder:
            started = time.monotonic()
            code, out = limit.run([sys.executable, "-c", HANG.format(said=said)], os.path.join(folder, "out.txt"), 2)
            self.assertLess(time.monotonic() - started, 30)
        child = int(out.split("child ")[1].split()[0])
        for _ in range(100):
            if not alive(child):
                break
            time.sleep(0.05)
        if os.name != "nt":
            self.assertFalse(alive(child), "the hung command's child still runs")
        return code, out

    def test_a_hang_after_a_printed_failure_is_caught(self):
        code, out = self.run_hanging("print('test guard_property::x ... FAILED')")
        self.assertIsNone(code)
        self.assertEqual(limit.report("B", code, out, 2), 0)

    def test_a_hang_with_no_failure_fails_the_run(self):
        code, out = self.run_hanging("print('test guard_property::x ... ok')")
        self.assertIsNone(code)
        self.assertEqual(limit.report("B", code, out, 2), 1)

    def test_a_command_that_ends_in_time_keeps_its_exit_code(self):
        with tempfile.TemporaryDirectory() as folder:
            code, out = limit.run([sys.executable, "-c", "print('hi'); raise SystemExit(7)"], os.path.join(folder, "o"), 30)
        self.assertEqual((code, out.strip()), (7, "hi"))
        self.assertEqual(limit.report("B", code, out, 30), 0)


if __name__ == "__main__":
    unittest.main()
