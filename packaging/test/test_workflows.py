from pathlib import Path

import yaml


def workflow(name):
    path = Path(__file__).resolve().parents[2] / ".github/workflows" / f"{name}.yml"
    return yaml.load(path.read_text(), Loader=yaml.BaseLoader)


def test_one_agent_jar_serves_ci_and_release():
    ci = workflow("ci")["jobs"]
    release = workflow("release")["jobs"]
    builds = [
        name
        for jobs in (ci, release)
        for name, job in jobs.items()
        for step in job.get("steps", [])
        if "bash android-agent/build.sh" in step.get("run", "")
    ]
    assert builds == ["agent-jar"]
    upload = ci["agent-jar"]["steps"][-1]
    assert upload["uses"].startswith("actions/upload-artifact@")
    assert upload["with"]["path"] == "android-agent/build/phonedriver-agent.jar"
    consumers = [ci[name] for name in ("lint", "test", "sdk", "size")]
    assert all(job["needs"] == "agent-jar" for job in consumers)
    for job in [*consumers, release["build-local-artifacts"]]:
        download, = [s for s in job["steps"] if s.get("with", {}).get("name") == upload["with"]["name"]]
        assert download["uses"].startswith("actions/download-artifact@")
        assert any("PHONEDRIVER_AGENT_JAR=" in s.get("run", "") for s in job["steps"])


def test_release_waits_for_ci_at_the_tag():
    ci = workflow("ci")
    assert "workflow_call" in ci["on"]
    assert ci["permissions"] == {"contents": "read"}
    jobs = workflow("release")["jobs"]
    assert jobs["ci"]["uses"] == "./.github/workflows/ci.yml"
    assert "secrets" not in jobs["ci"]
    assert jobs["plan"]["needs"] == "ci"
    assert "needs.ci.result == 'success'" in jobs["plan"]["if"]
    assert "ci" in jobs["host"]["needs"]
    assert "always()" not in jobs["host"]["if"]


def test_release_rechecks_the_tag_before_publishing():
    jobs = workflow("release")["jobs"]
    publish = next(s for s in jobs["host"]["steps"] if s.get("name") == "Create GitHub Release")
    script = publish["run"]
    assert publish["env"]["RELEASE_COMMIT"] == "${{ github.sha }}"
    assert script.index('origin "refs/tags/$TAG"') < script.index("FETCH_HEAD^{commit}") < script.index("gh release create")
    assert '--verify-tag' in script
    for job in jobs.values():
        for step in job.get("steps", []):
            script = step.get("run", "")
            assert "github.ref_name" not in script
            assert "needs.plan.outputs.tag-flag" not in script
