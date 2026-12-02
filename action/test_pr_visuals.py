#!/usr/bin/env python3
"""`python3 -m unittest discover -s action`: pr_visuals.py against a fake GitHub API and a fake phonedriver."""

import base64
import contextlib
import io
import json
import os
import re
import stat
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pr_visuals

PNG = b"\x89PNG\r\n\x1a\n not really"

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
open(os.path.join(out, "step-2.png"), "wb").write(%r)
open(os.path.join(out, "summary.md"), "w").write(
    "1 difference\\n\\n#### Step 2\\n\\n![step 2: old build left, new build right](step-2.png)\\n\\n```text\\n" + said + "\\n```\\n")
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
        self.assertEqual(self.hub.blobs[tree["pay/step-2.png"]], PNG)
        self.assertIn(f"](https://github.example/o/r/blob/{commit}/pay/step-2.png?raw=true)", comment["body"])
        self.assertIn('button "Pay" now reads "Pay now"', comment["body"])
        self.assertIn("the base build is on the left, this pull request's on the right", comment["body"])
        self.assertIn("flows/pay.steps", comment["body"])
        self.assertIn("https://github.example/o/r/actions/runs/77", comment["body"])
        with open(self.path("calls")) as f:
            call = f.read()
        self.assertIn(f"--old {self.path('old.apk')} --new {self.path('new.apk')}", call)
        self.assertIn("--var user=ada", call)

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
