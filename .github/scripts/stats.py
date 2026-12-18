"""Daily public project numbers (stars, npm downloads, release downloads, repo traffic) as PostHog events (D1309)."""
import json
import os
import urllib.request
from datetime import datetime, timezone

REPO = "hridaya423/phonedriver"
NPM = "phonedriver"


def get(url, token=None):
    req = urllib.request.Request(url, headers={"Accept": "application/vnd.github+json", "User-Agent": "phonedriver-stats"})
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.load(r)


def main():
    token = os.environ.get("GH_TOKEN")
    key = os.environ["POSTHOG_PROJECT_KEY"]
    now = datetime.now(timezone.utc).isoformat()
    events = []

    def add(event, props):
        events.append({"event": event, "distinct_id": "phonedriver-stats", "timestamp": now, "properties": {**props, "$process_person_profile": False}})

    repo = get(f"https://api.github.com/repos/{REPO}", token)
    add("github_stats", {"stars": repo["stargazers_count"], "forks": repo["forks_count"], "open_issues": repo["open_issues_count"], "watchers": repo["subscribers_count"]})

    downloads = {p: get(f"https://api.npmjs.org/downloads/point/{p}/{NPM}")["downloads"] for p in ("last-day", "last-week", "last-month")}
    add("npm_downloads", {"day": downloads["last-day"], "week": downloads["last-week"], "month": downloads["last-month"]})

    releases = get(f"https://api.github.com/repos/{REPO}/releases?per_page=100", token)
    total = 0
    for rel in releases:
        n = sum(a["download_count"] for a in rel["assets"])
        total += n
        add("release_downloads", {"version": rel["tag_name"], "downloads": n})
    add("release_downloads_total", {"downloads": total, "releases": len(releases)})

    try:
        views = get(f"https://api.github.com/repos/{REPO}/traffic/views", token)
        clones = get(f"https://api.github.com/repos/{REPO}/traffic/clones", token)
        refs = get(f"https://api.github.com/repos/{REPO}/traffic/popular/referrers", token)
        add("github_traffic", {"views_14d": views["count"], "unique_views_14d": views["uniques"], "clones_14d": clones["count"], "unique_clones_14d": clones["uniques"]})
        for r in refs:
            add("github_referrer", {"referrer": r["referrer"], "views_14d": r["count"], "unique_14d": r["uniques"]})
    except urllib.error.HTTPError as e:
        print(f"traffic skipped: {e.code} (needs a token with push access in STATS_TOKEN)")

    body = json.dumps({"api_key": key, "batch": events}).encode()
    req = urllib.request.Request("https://us.i.posthog.com/batch/", data=body, headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=30) as r:
        print(r.status, len(events), "events")


if __name__ == "__main__":
    main()
