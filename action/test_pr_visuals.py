#!/usr/bin/env python3
"""`python3 -m unittest discover -s action`: pr_visuals.py against a fake GitHub API and a fake phonedriver."""

import base64
import contextlib
import io
import json
import os
import re
import stat
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pr_visuals

PNG = b"\x89PNG\r\n\x1a\n not really"
ACTION = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "action.yml")

REPLAY = """#!%s
import os, sys
if sys.argv[1] == "screenshot":
    open(sys.argv[2], "w").write("a picture")
if sys.argv[1] == "replay":
    print(" ".join(sys.argv[2:]))
    if not os.path.exists(sys.argv[2]):
        print("error: no such file")
        sys.exit(1)
    if "stops" in sys.argv[2]:
        print('error: step 2 of 3 failed: no element matches "Pay"')
        sys.exit(1)
    print("replayed 3 steps")
"""


def step(name):
    """One step of action.yml: its `if:` line and its script."""
    with open(ACTION, encoding="utf-8") as f:
        text = f.read()
    here = text.split(f"    - name: {name}\n", 1)[1].split("\n    - name: ", 1)[0]
    condition = re.search(r"^      if: (.*)$", here, re.M)
    script = here.split("      run: |\n", 1)[1] if "      run: |\n" in here else ""
    return condition and condition[1], "\n".join(line[8:] for line in script.split("\n"))

FAKE = """#!%s
import os, sys
args = sys.argv[1:]
flow, out = args[1], args[args.index("--out") + 1]
open(os.environ["FAKE_CALLS"], "a").write(" ".join(args) + "\\n")
said = os.environ.get("FAKE_SAID", "button \\"Pay\\" now reads \\"Pay now\\"")
if os.environ.get("FAKE_BROKEN"):
    print("error: step 1 of 3 failed: ```@octocat <img src=x>")
    sys.exit(2)
os.makedirs(out, exist_ok=True)
open(os.path.join(out, "step-2.png"), "wb").write(%r + flow.encode())
open(os.path.join(out, "summary.md"), "w").write(
    "1 difference\\n\\n#### Step 2\\n\\n![step 2: old build left, new build right](step-2.png)\\n\\n```text\\n" + said + "\\n```\\n"
    + ("\\n#### Step 7\\n\\n![step 7: old build left, new build right](step-7.png)\\n" if os.environ.get("FAKE_MISSING") else ""))
sys.exit(1)
"""


class Hub:
    """The parts of GitHub's REST API the script uses, in memory."""

    def __init__(self):
        self.blobs, self.trees, self.commits, self.refs, self.comments = {}, {}, {}, {}, []
        self.writes = []
        self.forbidden = False
        self.next = 0

    def sha(self):
        self.next += 1
        return f"{self.next:040x}"

    def answer(self, method, path, query, body):
        if method != "GET":
            self.writes.append(f"{method} {path}")
            if self.forbidden:
                return 403, {"message": "Resource not accessible by integration"}
        if path == "/repos/o/r/git/blobs":
            sha = self.sha()
            self.blobs[sha] = base64.b64decode(body["content"])
            return 201, {"sha": sha}
        if path == "/repos/o/r/git/trees":
            sha = self.sha()
            self.trees[sha] = {e["path"]: e["sha"] for e in body["tree"]}
            return 201, {"sha": sha}
        if path == "/repos/o/r/git/commits":
            sha = self.sha()
            self.commits[sha] = body
            return 201, {"sha": sha}
        if path == "/repos/o/r/git/refs":
            if body["ref"] in self.refs:
                return 422, {"message": "Reference already exists"}
            self.refs[body["ref"]] = body["sha"]
            return 201, {}
        if path.startswith("/repos/o/r/git/matching-refs/"):
            start = "refs/" + path.split("matching-refs/", 1)[1]
            return 200, [{"ref": r} for r in self.refs if r.startswith(start)]
        if path.startswith("/repos/o/r/git/refs/"):
            ref = "refs/" + path.split("git/refs/", 1)[1]
            if ref not in self.refs:
                return 422, {"message": "Reference does not exist"}
            if method == "DELETE":
                del self.refs[ref]
                return 204, None
            assert body["force"] is True
            self.refs[ref] = body["sha"]
            return 200, {}
        m = re.fullmatch(r"/repos/o/r/issues/(\d+)/comments", path)
        if m and method == "GET":
            page = int(query.get("page", "1"))
            here = [c for c in self.comments if c["issue"] == int(m[1])]
            return 200, here[(page - 1) * 100 : page * 100]
        if m:
            c = {"id": len(self.comments) + 1, "issue": int(m[1]), "body": body["body"], "user": {"type": "Bot"}}
            self.comments.append(c)
            return 201, c
        m = re.fullmatch(r"/repos/o/r/issues/comments/(\d+)", path)
        if m:
            c = self.comments[int(m[1]) - 1]
            c["body"] = body["body"]
            return 200, c
        return 404, {"message": f"no {method} {path}"}


def serve(hub):
    class Handler(BaseHTTPRequestHandler):
        def respond(self):
            path, _, query = self.path.partition("?")
            n = int(self.headers.get("Content-Length") or 0)
            body = json.loads(self.rfile.read(n)) if n else None
            assert self.headers["Authorization"] == "Bearer t0ken"
            status, reply = hub.answer(self.command, path, dict(p.split("=") for p in query.split("&") if p), body)
            data = b"" if reply is None else json.dumps(reply).encode()
            self.send_response(status)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        do_GET = do_POST = do_PATCH = do_DELETE = respond

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


class PrVisuals(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.hub = Hub()
        server = serve(self.hub)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.api = f"http://127.0.0.1:{server.server_address[1]}"
        bin = os.path.join(self.dir.name, "bin")
        os.makedirs(bin)
        fake = os.path.join(bin, "phonedriver")
        with open(fake, "w") as f:
            f.write(FAKE % (sys.executable, PNG))
        os.chmod(fake, os.stat(fake).st_mode | stat.S_IXUSR)
        for name in ("flows/pay.steps", "old.apk", "new.apk"):
            path = self.path(name)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            open(path, "w").close()
        self.env = {
            "PATH": bin + os.pathsep + os.environ["PATH"],
            "FAKE_CALLS": self.path("calls"),
            "RUNS": self.path("flows/*.steps"),
            "BASE_APP": self.path("old.apk"),
            "APP": self.path("new.apk"),
            "VARS": "user=ada\n",
            "KEY": "phonedriver-replay",
            "OUT": self.path("out"),
            "GITHUB_TOKEN": "t0ken",
            "GITHUB_REPOSITORY": "o/r",
            "GITHUB_API_URL": self.api,
            "GITHUB_SERVER_URL": "https://github.example",
            "GITHUB_RUN_ID": "77",
            "GITHUB_EVENT_NAME": "pull_request",
            "GITHUB_EVENT_PATH": self.path("event.json"),
            "GITHUB_STEP_SUMMARY": self.path("summary"),
        }
        self.event()

    def path(self, name):
        return os.path.join(self.dir.name, name)

    def event(self, action="synchronize", head="o/r", number=12):
        with open(self.path("event.json"), "w") as f:
            json.dump(
                {
                    "action": action,
                    "pull_request": {
                        "number": number,
                        "head": {"sha": "abc1234def", "repo": head and {"full_name": head}},
                        "base": {"repo": {"full_name": "o/r"}},
                    },
                },
                f,
            )

    def run_it(self, **env):
        said = io.StringIO()
        with contextlib.redirect_stdout(said):
            code = pr_visuals.main({**self.env, **env})
        return code, said.getvalue()

    def summary(self):
        with open(self.path("summary")) as f:
            return f.read()

    def test_one_comment_with_pictures_from_the_pull_requests_own_branch(self):
        code, said = self.run_it()
        self.assertEqual(code, 0, said)
        [comment] = self.hub.comments
        self.assertTrue(comment["body"].startswith("<!-- phonedriver:pr-visuals:phonedriver-replay -->\n"), comment)
        [(ref, commit)] = self.hub.refs.items()
        self.assertEqual(ref, "refs/heads/phonedriver-pr-visuals/pr-12-phonedriver-replay")
        self.assertEqual(self.hub.commits[commit]["parents"], [])
        tree = self.hub.trees[self.hub.commits[commit]["tree"]]
        self.assertEqual(list(tree), ["pay/step-2.png"])
        self.assertEqual(self.hub.blobs[tree["pay/step-2.png"]], PNG + self.path("flows/pay.steps").encode())
        self.assertIn(f"](https://github.example/o/r/blob/{commit}/pay/step-2.png?raw=true)", comment["body"])
        self.assertIn('button "Pay" now reads "Pay now"', comment["body"])
        self.assertIn("the base build is on the left, this pull request's on the right", comment["body"])
        self.assertIn("flows/pay.steps", comment["body"])
        self.assertIn("https://github.example/o/r/actions/runs/77", comment["body"])
        with open(self.path("calls")) as f:
            call = f.read()
        self.assertIn(f"--old {self.path('old.apk')} --new {self.path('new.apk')}", call)
        self.assertIn("--var user=ada", call)

    def flow(self, name):
        path = self.path(name)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        open(path, "w").close()
        return path

    def pictured(self):
        """Each picture of the comment with the steps file whose section it is in, read as GitHub reads the link."""
        body = self.hub.comments[0]["body"]
        [commit] = self.hub.refs.values()
        tree = self.hub.trees[self.hub.commits[commit]["tree"]]
        found = []
        flow = None
        for line in body.split("\n"):
            if line.startswith("`") and line.endswith(".steps`"):
                flow = line.strip("`")
            if line.startswith("!["):
                m = re.fullmatch(r"!\[[^\]]*\]\(([^\s()]+)\)", line)
                self.assertIsNotNone(m, f"not a link GitHub reads as a picture: {line}")
                url = urllib.parse.urlsplit(m[1])
                self.assertEqual((url.query, url.fragment), ("raw=true", ""), line)
                path = urllib.parse.unquote(url.path.split(f"/blob/{commit}/", 1)[1])
                found.append((flow, path, self.hub.blobs[tree[path]]))
        return found

    def test_a_steps_file_with_a_space_or_a_mark_in_its_name_links_its_own_picture(self):
        names = ["log in", "checkout#2", "why?", "100% (new)"]
        for name in names:
            self.flow(f"flows/{name}.steps")
        code, said = self.run_it()
        self.assertEqual(code, 0, said)
        found = self.pictured()
        self.assertEqual(len(found), 5)
        for flow, path, blob in found:
            self.assertEqual(blob, PNG + flow.encode(), path)
            self.assertNotRegex(path, r'["*:<>?|]')
            self.assertTrue(os.path.isfile(os.path.join(self.env["OUT"], path)), path)

    def test_steps_files_with_the_same_name_never_share_a_folder(self):
        flows = [self.flow(f"e2e/{name}.steps") for name in ("a/pay", "b/pay", "c/Pay", "pay-1", "pay-2")]
        code, said = self.run_it(RUNS="\n".join(flows))
        self.assertEqual(code, 0, said)
        found = self.pictured()
        self.assertEqual([flow for flow, _, _ in found], flows)
        for flow, path, blob in found:
            self.assertEqual(blob, PNG + flow.encode(), path)
        self.assertEqual(len({path.casefold() for _, path, _ in found}), 5, found)
        self.assertEqual(len(os.listdir(self.env["OUT"])), 5)

    def test_the_apps_words_are_never_rewritten_or_read_as_pictures(self):
        words = 'text "see [help](step-9.png)" now reads "[x](step-2.png)"\n![step 2: old build left, new build right](step-2.png)'
        code, said = self.run_it(FAKE_SAID=words)
        self.assertEqual(code, 0, said)
        for text in (self.hub.comments[0]["body"], self.summary()):
            self.assertIn(f"```text\n{words}\n```", text)
        self.assertEqual(len(self.hub.blobs), 1)

    def test_a_picture_that_is_not_there_is_said_and_the_comment_is_still_posted(self):
        code, said = self.run_it(FAKE_MISSING="1")
        self.assertEqual(code, 0, said)
        body = self.hub.comments[0]["body"]
        self.assertIn("the picture of step 7 is missing", body)
        self.assertNotIn("(step-7.png)", body)
        self.assertIn("::warning::", said)
        self.assertEqual(len(self.hub.blobs), 1)

    def test_a_run_that_stopped_on_the_pull_requests_build_opens_the_comment(self):
        with open(self.path("stopped.tsv"), "w") as f:
            f.write('flows/pay.steps\tstopped: step 2 of 3 failed: no element matches "hunter2-hunter2" @octocat\n')
        code, said = self.run_it(STOPPED=self.path("stopped.tsv"), PHONEDRIVER_SECRET_1="hunter2-hunter2")
        self.assertEqual(code, 0, said)
        body = self.hub.comments[0]["body"]
        self.assertIn(
            '**The replay of this pull request\'s build stopped:**\n\n```text\nflows/pay.steps: stopped: step 2 of 3 failed: no element matches "•••" @octocat\n```',
            body,
        )
        self.assertLess(body.index("build stopped"), body.index("#### Step 2"))
        self.assertIn("build stopped", self.summary())

    def replay(self, runs, into="replayed", **env):
        """The replay step's own script, and the folder it keeps its outputs in."""
        bin = os.path.join(self.dir.name, "replay-bin")
        os.makedirs(bin, exist_ok=True)
        with open(os.path.join(bin, "phonedriver"), "w") as f:
            f.write(REPLAY % sys.executable)
        os.chmod(os.path.join(bin, "phonedriver"), 0o755)
        _, script = step("Replay the runs")
        env = {
            "PATH": bin + os.pathsep + os.path.dirname(sys.executable) + os.pathsep + os.environ["PATH"],
            "GITHUB_ACTION_PATH": os.path.dirname(ACTION),
            "RUNNER_TEMP": self.path(into),
            "RUNNER_OS": "test",
            "HOME": self.dir.name,
            "GITHUB_OUTPUT": self.path(f"{into}.output"),
            "GITHUB_STEP_SUMMARY": self.path(f"{into}.summary"),
            "RUNS": runs,
            "RECORD": "false",
            "SCREENS": "",
            "VARS": "",
            "COMMENTED": "false",
            "PYTHONDONTWRITEBYTECODE": "1",
            **env,
        }
        ran = subprocess.run(["/bin/bash", "-eo", "pipefail", "-c", script], env=env, capture_output=True, text=True)
        self.assertEqual(ran.returncode, 0, ran.stdout + ran.stderr)
        return ran, os.path.join(self.path(into), "phonedriver-runs")

    def replies(self, out):
        """Each steps file replayed with the name its reply is kept under and the line `phonedriver` got."""
        found = {}
        for file in sorted(os.listdir(out)):
            if file.endswith(".txt") and not file.endswith((".logs.txt", ".adb.txt")):
                with open(os.path.join(out, file)) as f:
                    line = f.readline().rstrip("\n")
                found[line.split(" --any-build")[0]] = (file[: -len(".txt")], line)
        return found

    def test_every_replayed_steps_file_keeps_outputs_of_its_own_that_an_artifact_takes(self):
        flows = [self.flow(f"r/{name}.steps") for name in ("a/pay", "b/Pay", "pay-1", "why? stops", "x stops", "x stops.logs")]
        _, out = self.replay("\n".join(flows))
        replies = self.replies(out)
        self.assertEqual(sorted(replies), sorted(flows), os.listdir(out))
        files = os.listdir(out)
        for file in files:
            self.assertNotRegex(file, r'["*:<>?|]')
        self.assertEqual(len({file.casefold() for file in files}), len(files))
        for flow in flows:
            if "stops" in flow:
                self.assertIn(replies[flow][0] + ".png", files)
                self.assertIn(replies[flow][0] + ".logs.txt", files)
        code, said = self.run_it(RUNS="\n".join(reversed(flows)))
        self.assertEqual(code, 0, said)
        pictured = {flow: path.split("/")[0] for flow, path, _ in self.pictured()}
        self.assertEqual(pictured, {flow: name for flow, (name, _) in replies.items()})

    def test_the_replay_and_the_comment_list_the_same_runs_on_a_bash_without_double_star(self):
        flows = [self.flow(f"e2e/{name}.steps") for name in ("a/b/pay", "a/pay", "pay", "z/other one")]
        self.flow("e2e/notes.txt")
        os.makedirs(self.path("e2e/dir.steps"))
        marked = [self.flow("m/why?.steps")]
        self.flow("m/whyx.steps")
        gone = self.path("m/gone.steps")
        runs = "\n".join([self.path("e2e/**/*.steps"), "", "  " + marked[0], gone, flows[2], self.path("m/no*.steps")])
        expected = flows + marked + [gone]
        _, out = self.replay(runs)
        replies = self.replies(out)
        self.assertEqual(sorted(replies), sorted(expected))
        with open(self.path("replayed.output")) as f:
            self.assertIn("passed=5\nfailed=1\n", f.read())
        code, said = self.run_it(RUNS=runs)
        self.assertEqual(code, 0, said)
        pictured = {flow: path.split("/")[0] for flow, path, _ in self.pictured()}
        self.assertEqual(pictured, {flow: name for flow, (name, _) in replies.items()})

    def test_runs_that_match_no_file_fail_the_replay_step(self):
        with self.assertRaisesRegex(AssertionError, "no steps file matches"):
            self.replay(self.path("none/**/*.steps"))

    def test_kept_screens_are_found_under_the_runs_name_or_the_files_where_no_other_has_it(self):
        flows = [self.flow(f"s/{name}.steps") for name in ("a/pay", "b/pay", "why?", "good")]
        for folder in ("screens/pay", "screens/pay-1", "screens/why?", "screens/good"):
            os.makedirs(self.path(folder))
        _, out = self.replay("\n".join(flows), SCREENS=self.path("screens"))
        used = {flow: line.split("--screens ")[1] for flow, (_, line) in self.replies(out).items()}
        self.assertEqual(
            used,
            {
                flows[0]: self.path("screens/pay-1"),
                flows[1]: os.path.join(out, "screens", "pay-2"),
                flows[2]: self.path("screens/why?"),
                flows[3]: self.path("screens/good"),
            },
        )

    def test_a_stop_is_listed_for_the_comment_and_only_warned_of_where_a_comment_is_kept(self):
        flows = [self.flow("r/good.steps"), self.flow("r/stops here.steps")]
        for commented, level in (("true", "::warning "), ("false", "::error ")):
            ran, _ = self.replay(self.path("r/*.steps"), into=commented, COMMENTED=commented)
            self.assertIn(level + f"file={flows[1]}::", ran.stdout)
            with open(os.path.join(self.path(commented), "phonedriver-runs", "stopped.tsv")) as f:
                self.assertEqual(f.read(), f'{flows[1]}\tstopped: step 2 of 3 failed: no element matches "Pay"\n')

    def test_the_action_fails_on_a_stopped_run_only_where_no_comment_says_it(self):
        condition, _ = step("Fail when a run stopped")
        self.assertIn("!(inputs.pr-visuals == 'true' && github.event_name == 'pull_request')", condition)
        with open(ACTION, encoding="utf-8") as f:
            text = f.read()
        self.assertIn("COMMENTED: ${{ inputs.pr-visuals == 'true' && github.event_name == 'pull_request' }}", text)
        self.assertIn("STOPPED: ${{ steps.replay.outputs.dir }}/stopped.tsv", text)

    def test_a_second_push_updates_the_same_comment_and_moves_the_branch(self):
        self.hub.comments.append({"id": 1, "issue": 12, "body": "<!-- phonedriver:pr-visuals:phonedriver-replay -->\nmine, a person", "user": {"type": "User"}})
        self.hub.comments += [{"id": n, "issue": 12, "body": "chat", "user": {"type": "User"}} for n in range(2, 131)]
        self.run_it()
        [first] = self.hub.refs.values()
        count = len(self.hub.comments)
        code, said = self.run_it(FAKE_SAID='text "Prices include tax": contrast under 3:1')
        self.assertEqual(code, 0, said)
        self.assertEqual(len(self.hub.comments), count)
        self.assertEqual(count, 131)
        body = self.hub.comments[-1]["body"]
        self.assertIn("contrast under 3:1", body)
        self.assertNotIn("Pay now", body)
        [second] = self.hub.refs.values()
        self.assertNotEqual(first, second)
        self.assertIn(second, body)
        self.assertIn("a person", self.hub.comments[0]["body"])

    def test_a_pull_request_from_a_fork_writes_only_the_job_summary_and_passes(self):
        for head in ("someone/r", None):
            self.event(head=head)
            code, said = self.run_it()
            self.assertEqual(code, 0, said)
            self.assertEqual(self.hub.writes, [])
            self.assertIn("from a fork", said)
            self.assertIn("now reads", self.summary())
            self.assertNotIn("](step-2.png)", self.summary())
            self.assertIn("visuals", said)

    def test_a_push_that_is_no_pull_request_posts_nothing(self):
        code, said = self.run_it(GITHUB_EVENT_NAME="push")
        self.assertEqual((code, self.hub.writes), (0, []), said)
        self.assertIn("now reads", self.summary())

    def test_a_token_without_the_permissions_warns_and_passes(self):
        self.hub.forbidden = True
        code, said = self.run_it()
        self.assertEqual(code, 0, said)
        self.assertEqual(self.hub.comments, [])
        self.assertIn("::warning::", said)
        self.assertIn("contents: write", said)
        self.assertIn("pull-requests: write", said)

    def test_a_secret_of_the_step_is_masked_in_the_comment_and_the_summary(self):
        said = 'text "hunter2-hunter2" now reads "ok"'
        code, out = self.run_it(FAKE_SAID=said, PHONEDRIVER_SECRET_1="hunter2-hunter2")
        self.assertEqual(code, 0, out)
        body = self.hub.comments[0]["body"]
        self.assertNotIn("hunter2", body + self.summary() + out)
        self.assertIn("•••", body)

    def test_a_flow_that_could_not_be_compared_is_said_in_a_block_and_does_not_fail(self):
        code, said = self.run_it(FAKE_BROKEN="1")
        self.assertEqual(code, 0, said)
        body = self.hub.comments[0]["body"]
        self.assertIn("could not be compared", body)
        self.assertIn("````text\nerror: step 1 of 3 failed: ```@octocat <img src=x>\n````", body)
        self.assertIn("::warning::", said)
        self.assertEqual(self.hub.refs, {})

    def test_a_missing_base_build_fails_the_step_and_says_which_input(self):
        for value in ("", self.path("no.apk")):
            code, said = self.run_it(BASE_APP=value)
            self.assertEqual(code, 1, said)
            self.assertIn("base-app", said)
        self.assertEqual(self.hub.writes, [])

    def test_a_closed_pull_request_deletes_its_own_branches_and_no_others(self):
        self.hub.refs = {
            "refs/heads/phonedriver-pr-visuals/pr-12-phonedriver-replay": "a",
            "refs/heads/phonedriver-pr-visuals/pr-12-ios": "b",
            "refs/heads/phonedriver-pr-visuals/pr-123-ios": "c",
            "refs/heads/main": "d",
        }
        self.event(action="closed")
        code, said = self.run_it(BASE_APP="", APP="", RUNS="")
        self.assertEqual(code, 0, said)
        self.assertEqual(sorted(self.hub.refs), ["refs/heads/main", "refs/heads/phonedriver-pr-visuals/pr-123-ios"])
        self.assertFalse(os.path.exists(self.path("calls")))
        self.assertEqual(self.hub.comments, [])

    def test_a_closed_pull_request_from_a_fork_writes_nothing(self):
        self.event(action="closed", head="someone/r")
        code, said = self.run_it()
        self.assertEqual((code, self.hub.writes), (0, []), said)

    def test_a_comment_too_long_for_github_is_cut_at_a_whole_flow(self):
        for n in range(3):
            open(self.path(f"flows/more{n}.steps"), "w").close()
        code, said = self.run_it(FAKE_SAID="x" * 30000)
        self.assertEqual(code, 0, said)
        body = self.hub.comments[0]["body"]
        self.assertLessEqual(len(body), 65536)
        self.assertEqual(body.count("```") % 2, 0)
        self.assertIn("more flows are in the artifact", body)


if __name__ == "__main__":
    unittest.main()
