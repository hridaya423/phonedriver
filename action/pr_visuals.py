#!/usr/bin/env python3
"""The action's `pr-visuals` step: `phonedriver diff-builds` on a pull request's base and head builds, and one comment
on the pull request that is updated on every push. Nothing is sent anywhere but the repository's own GitHub API.

Read from the environment: RUNS, BASE_APP, APP, VARS, KEY, OUT, STOPPED and the variables GitHub Actions sets.
Decisions D700 to D707.
"""

import base64
import glob
import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.parse
import urllib.request

BRANCHES = "phonedriver-pr-visuals"
# GitHub refuses a longer comment.
COMMENT_LIMIT = 65536
PICTURE = re.compile(r"(!\[step (\d+): old build left, new build right\])\((step-\2\.png)\)")
NEEDS = "give the job `permissions:` with `contents: write` and `pull-requests: write`"


class Refused(Exception):
    pass


def api(env, method, path, body=None):
    request = urllib.request.Request(
        env["GITHUB_API_URL"] + path,
        method=method,
        data=None if body is None else json.dumps(body).encode(),
        headers={
            "Authorization": "Bearer " + env["GITHUB_TOKEN"],
            "Accept": "application/vnd.github+json",
            "Content-Type": "application/json",
            "User-Agent": "phonedriver-action",
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=60) as reply:
            data = reply.read()
            return reply.status, json.loads(data) if data else None
    except urllib.error.HTTPError as error:
        with error:
            said = error.read().decode(errors="replace")[:300]
        if error.code == 422:
            return 422, said
        raise Refused(f"{method} {path} answered {error.code}: {said}") from None
    except urllib.error.URLError as error:
        raise Refused(f"{method} {path} failed: {error.reason}") from None


def expect(env, method, path, body=None):
    status, reply = api(env, method, path, body)
    if status == 422:
        raise Refused(f"{method} {path} answered 422: {reply}")
    return reply


def masked(env, text):
    secrets = [v for k, v in env.items() if k.startswith("PHONEDRIVER_SECRET") and v]
    for secret in sorted(secrets, key=len, reverse=True):
        text = text.replace(secret, "•••")
    return text


def block(text):
    longest = max((len(run) for run in re.findall(r"`+", text)), default=0)
    fence = "`" * max(3, longest + 1)
    return f"{fence}text\n{text}\n{fence}"


def flows(env):
    found = []
    for pattern in env["RUNS"].split("\n"):
        if pattern.strip():
            found += sorted(glob.glob(pattern.strip(), recursive=True))
    return list(dict.fromkeys(found))


def pictures_in(text, put):
    """`text` with every picture line `diff-builds` wrote replaced by `put(match)`. Its code blocks, which hold the
    app's words, are left as they are."""
    lines, fence = [], None
    for line in text.split("\n"):
        if fence:
            fence = None if line == fence else fence
        elif opened := re.fullmatch(r"(`{3,})text", line):
            fence = opened[1]
        elif picture := PICTURE.fullmatch(line):
            line = put(picture)
        lines.append(line)
    return "\n".join(lines)


def folders(found):
    """A folder name for each steps file that no other file takes, on a case-insensitive disk either, without the
    characters `actions/upload-artifact` refuses."""
    names = [re.sub(r'["*:<>?|\r\n]', "-", os.path.splitext(os.path.basename(f))[0]) for f in found]
    folded = [name.casefold() for name in names]
    taken = {name for name in folded if folded.count(name) == 1}
    unique = []
    for name in names:
        if folded.count(name.casefold()) > 1:
            n = 1
            while f"{name}-{n}".casefold() in taken:
                n += 1
            name = f"{name}-{n}"
            taken.add(name.casefold())
        unique.append(name)
    return unique


def stops(env):
    """The steps files the replay of the head build stopped in, as the action's replay step listed them in STOPPED."""
    path = env.get("STOPPED", "")
    if not path or not os.path.isfile(path):
        return []
    with open(path, encoding="utf-8", errors="replace") as f:
        return [masked(env, line.rstrip("\n").replace("\t", ": ", 1))[:500] for line in f if line.strip()]


def compare(env, flow, folder):
    """Runs `diff-builds` for one steps file and answers what the comment says of it, with its pictures."""
    args = ["phonedriver", "diff-builds", flow, "--old", env["BASE_APP"], "--new", env["APP"], "--out", folder]
    for var in env.get("VARS", "").split("\n"):
        if var.strip():
            args += ["--var", var]
    summary = os.path.join(folder, "summary.md")
    if os.path.exists(summary):
        os.remove(summary)
    ran = subprocess.run(args, env=env, capture_output=True, text=True, errors="replace")
    said = masked(env, ran.stdout + ran.stderr)
    print(said, end="")
    if ran.returncode not in (0, 1) or not os.path.exists(summary):
        why = "\n".join(said.strip().split("\n")[-8:])
        print(f"::warning::pr-visuals could not compare {flow}; the comment says why")
        return "The two builds could not be compared:\n\n" + block(why), []
    with open(summary, encoding="utf-8") as f:
        text = masked(env, f.read())
    images = []

    def kept(picture):
        if os.path.isfile(os.path.join(folder, picture[3])):
            images.append(picture[3])
            return picture[0]
        print(f"::warning::pr-visuals found no {picture[3]} for {flow}")
        return f"(the picture of step {picture[2]} is missing)"

    return pictures_in(text, kept), images


def push_pictures(env, repo, number, key, pictures):
    """One commit with no parent holding this push's pictures, on the pull request's own branch, which is moved to it."""
    tree = []
    for name, path in pictures.items():
        with open(path, "rb") as f:
            content = base64.b64encode(f.read()).decode()
        blob = expect(env, "POST", f"/repos/{repo}/git/blobs", {"content": content, "encoding": "base64"})
        tree.append({"path": name, "mode": "100644", "type": "blob", "sha": blob["sha"]})
    tree = expect(env, "POST", f"/repos/{repo}/git/trees", {"tree": tree})
    commit = expect(
        env,
        "POST",
        f"/repos/{repo}/git/commits",
        {"message": f"pictures for pull request #{number}", "tree": tree["sha"], "parents": []},
    )["sha"]
    ref = f"heads/{BRANCHES}/pr-{number}-{key}"
    status, _ = api(env, "POST", f"/repos/{repo}/git/refs", {"ref": "refs/" + ref, "sha": commit})
    if status == 422:
        expect(env, "PATCH", f"/repos/{repo}/git/refs/{ref}", {"sha": commit, "force": True})
    return commit


def comment(env, repo, number, marker, body):
    page = 1
    while True:
        here = expect(env, "GET", f"/repos/{repo}/issues/{number}/comments?per_page=100&page={page}")
        for c in here:
            if c["body"].startswith(marker) and c["user"]["type"] == "Bot":
                expect(env, "PATCH", f"/repos/{repo}/issues/comments/{c['id']}", {"body": body})
                return "updated"
        if len(here) < 100:
            expect(env, "POST", f"/repos/{repo}/issues/{number}/comments", {"body": body})
            return "posted"
        page += 1


def delete_pictures(env, repo, number):
    refs = expect(env, "GET", f"/repos/{repo}/git/matching-refs/heads/{BRANCHES}/pr-{number}-")
    for ref in refs:
        expect(env, "DELETE", f"/repos/{repo}/git/{ref['ref']}")
        print(f"deleted {ref['ref']}")
    if not refs:
        print(f"pull request #{number} has no picture branch")


def joined(head, sections, foot):
    body = head
    for i, section in enumerate(sections):
        left = len(sections) - i
        more = f"\n\n{left} more flows are in the artifact."
        if len(body) + len(section) + len(more) + len(foot) + 2 > COMMENT_LIMIT:
            return body + more + foot
        body += "\n\n" + section
    return body + foot


def event(env):
    with open(env["GITHUB_EVENT_PATH"], encoding="utf-8") as f:
        return json.load(f)


def main(env):
    pull = event(env).get("pull_request") if env.get("GITHUB_EVENT_NAME") == "pull_request" else None
    repo = env["GITHUB_REPOSITORY"]
    fork = pull is not None and (pull["head"]["repo"] or {}).get("full_name") != repo
    if pull and event(env).get("action") == "closed":
        if fork:
            print("a pull request from a fork has no picture branch")
            return 0
        try:
            delete_pictures(env, repo, pull["number"])
        except Refused as why:
            print(f"::warning::pr-visuals could not delete the picture branch: {why}; {NEEDS}")
        return 0
    for name, path in (("app", env.get("APP", "")), ("base-app", env.get("BASE_APP", ""))):
        if not path or not os.path.exists(path):
            print(f"::error::pr-visuals needs `{name}`, the {'head' if name == 'app' else 'base'} build, and there is no file at '{path}'")
            return 1
    found = flows(env)
    if not found:
        print(f"::error::no steps file matches: {env.get('RUNS', '')}")
        return 1
    key = re.sub(r"[^A-Za-z0-9_-]+", "-", env["KEY"]).strip("-") or "replay"
    marker = f"<!-- phonedriver:pr-visuals:{key} -->"
    sections, pictures = [], {}
    for flow, name in zip(found, folders(found)):
        folder = os.path.join(env["OUT"], name)
        text, images = compare(env, flow, folder)
        shown = flow.replace("`", "'")
        sections.append((name, f"`{shown}`\n\n{text.strip()}"))
        for image in images:
            pictures[f"{name}/{image}"] = os.path.join(folder, image)
    head = (
        f"{marker}\n### phonedriver: what this pull request changes on screen\n\n"
        "In each picture the base build is on the left, this pull request's on the right."
    )
    if stopped := stops(env):
        head += "\n\n**The replay of this pull request's build stopped:**\n\n" + block("\n".join(stopped))
    run = f"{env['GITHUB_SERVER_URL']}/{repo}/actions/runs/{env['GITHUB_RUN_ID']}"
    sha = (pull or {}).get("head", {}).get("sha", "")[:7]
    foot = f"\n\n<sub>{'commit ' + sha + ' · ' if sha else ''}[pictures and reports]({run}) · updated on each push</sub>"
    local = [pictures_in(text, lambda m: f"(picture: visuals/{name}/{m[3]} in the artifact)") for name, text in sections]
    if env.get("GITHUB_STEP_SUMMARY"):
        with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write(joined(head, local, foot) + "\n")
    if pull is None:
        print("not a pull request: nothing posted; the comparison is in the job summary and the artifact")
        return 0
    if fork:
        print("::notice::this pull request is from a fork, whose token cannot write: nothing posted; the comparison is in the job summary and the pictures under visuals/ in the artifact")
        return 0
    number = pull["number"]
    try:
        commit = push_pictures(env, repo, number, key, pictures) if pictures else None
        files = f"{env['GITHUB_SERVER_URL']}/{repo}/blob/{commit}"
        linked = [
            pictures_in(text, lambda m: f"{m[1]}({files}/{urllib.parse.quote(name, safe='')}/{m[3]}?raw=true)")
            for name, text in sections
        ]
        done = comment(env, repo, number, marker, joined(head, linked, foot))
        print(f"{done} the comment on pull request #{number}")
    except Refused as why:
        print(f"::warning::pr-visuals could not write to pull request #{number}: {why}; {NEEDS}")
    return 0


if __name__ == "__main__":
    sys.exit(main(dict(os.environ)))
