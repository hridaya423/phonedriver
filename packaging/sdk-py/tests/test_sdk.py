import asyncio
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any, Callable, Dict, Iterator, List, Optional, Tuple

import pytest

from phonedriver import ERROR_CLASSES, AsyncPhone, InvalidParams, Phone, PhonedriverError, ServerError, VersionMismatch, connect

HERE = Path(__file__).parent
SHARED = HERE / ".." / ".." / "sdk"
NODE = shutil.which("node") or "node"
BIN = [NODE, str((SHARED / "fake-phonedriver.mjs").resolve())]
ERRORS: List[Dict[str, Any]] = json.loads((SHARED / "errors.json").read_text(encoding="utf-8"))["errors"]
WIRE: Dict[str, Any] = json.loads((SHARED / "wire.json").read_text(encoding="utf-8"))
COMMANDS: Dict[str, Any] = json.loads((SHARED / "cli.json").read_text(encoding="utf-8"))
VECTORS: List[Dict[str, Any]] = json.loads((SHARED / "test" / "socket-vectors.json").read_text(encoding="utf-8"))["cases"]
RESERVED = {"in", "as", "from", "type", "async", "await", "is", "not", "or", "and", "global"}
CLEAN = ["PHONEDRIVER_DEVICE", "PHONEDRIVER_GUARD", "PHONEDRIVER_ASK", "PHONEDRIVER_FILES", "PHONEDRIVER_APP_SCOPE", "PHONEDRIVER_BIN"]


@pytest.fixture(autouse=True)
def clean(monkeypatch: pytest.MonkeyPatch) -> None:
    for name in CLEAN:
        monkeypatch.delenv(name, raising=False)


def read_lines(path: str) -> List[Any]:
    if not os.path.exists(path):
        return []
    return [json.loads(l) for l in Path(path).read_text(encoding="utf-8").splitlines() if l]


class Fake:
    def __init__(self, extra: Optional[Dict[str, str]] = None) -> None:
        self.dir = tempfile.mkdtemp(prefix="pdsdk-")
        socket = rf"\\.\pipe\{os.path.basename(self.dir)}" if sys.platform == "win32" else os.path.join(self.dir, "d.sock")
        self.env = {
            "PHONEDRIVER_SOCKET": socket,
            "FAKE_LOG": os.path.join(self.dir, "log"),
            "FAKE_ARGV": os.path.join(self.dir, "argv"),
            "FAKE_PID": os.path.join(self.dir, "pid"),
            **(extra or {}),
        }
        self.child: Optional["subprocess.Popen[bytes]"] = None

    def serve(self) -> "Fake":
        self.child = subprocess.Popen([*BIN, "serve"], env={**os.environ, **self.env})
        deadline = time.monotonic() + 10
        while not os.path.exists(self.env["FAKE_PID"]) or not self.listening():
            assert time.monotonic() < deadline, "the fake daemon did not start"
            time.sleep(0.01)
        return self

    def kill(self) -> None:
        os.kill(int(Path(self.env["FAKE_PID"]).read_text()), 9)
        if self.child:
            self.child.wait()
            self.child = None
        time.sleep(0.2)

    def listening(self) -> bool:
        path = self.env["PHONEDRIVER_SOCKET"]
        if sys.platform == "win32":
            return os.path.basename(path) in os.listdir("\\\\.\\pipe\\")
        return os.path.exists(path)

    def lines(self) -> List[Dict[str, Any]]:
        return read_lines(self.env["FAKE_LOG"])

    def sent(self) -> List[List[Any]]:
        return [
            [m["method"], {k: v for k, v in m["params"].items() if k != "session"}]
            for m in self.lines()
            if m.get("method") not in (None, "hello", "shutdown")
        ]

    def argv(self) -> List[List[str]]:
        return read_lines(self.env["FAKE_ARGV"])

    def stop(self) -> None:
        if self.child:
            self.child.kill()
            self.child.wait()
        elif os.path.exists(self.env["FAKE_PID"]):
            try:
                os.kill(int(Path(self.env["FAKE_PID"]).read_text()), 9)
            except OSError:
                pass
        shutil.rmtree(self.dir, ignore_errors=True)


@pytest.fixture
def fakes() -> Iterator[Any]:
    made: List[Tuple[Fake, List[Phone]]] = []

    def phone(extra: Optional[Dict[str, str]] = None, **options: Any) -> Tuple[Phone, Fake]:
        at = Fake(extra).serve()
        made.append((at, []))
        p = Phone.connect("fake:1", bin=BIN, env=at.env, **options)
        made[-1][1].append(p)
        return p, at

    yield phone
    for at, phones in made:
        for p in phones:
            p.close()
        at.stop()


@pytest.fixture(scope="module")
def wired() -> Iterator[Tuple[Phone, Fake]]:
    saved = {k: os.environ.pop(k) for k in CLEAN if k in os.environ}
    at = Fake().serve()
    p = Phone(WIRE["device"], bin=BIN, env=at.env)
    yield p, at
    p.close()
    at.stop()
    os.environ.update(saved)


def py(name: str) -> str:
    return f"{name}_" if name in RESERVED and name != "type" else name


@pytest.mark.parametrize("case", WIRE["cases"], ids=[f"{i}-{c['verb']}" for i, c in enumerate(WIRE["cases"])])
def test_each_verb_sends_the_daemon_what_the_table_says(wired: Tuple[Phone, Fake], case: Dict[str, Any]) -> None:
    phone, at = wired
    mark = len(at.sent())
    getattr(phone, case["verb"])(*case["args"], **{py(k): v for k, v in case["options"].items()})
    sent = at.sent()[mark:]
    for _, params in sent:
        if params.get("folder") == os.getcwd():
            params["folder"] = "$CWD"
    assert sent == case["sends"]


@pytest.fixture(scope="module")
def refusing() -> Iterator[Phone]:
    at = Fake().serve()
    p = Phone(bin=BIN, env=at.env)
    yield p
    p.close()
    at.stop()


@pytest.mark.parametrize("kind", [e for e in ERRORS if e["code"] is not None], ids=[e["name"] for e in ERRORS if e["code"] is not None])
def test_every_refusal_kind_is_its_own_class_with_code_hint_and_screen(refusing: Phone, kind: Dict[str, Any]) -> None:
    with pytest.raises(PhonedriverError) as caught:
        refusing.tap(f"refuse:{kind['name']}")
    err = caught.value
    assert isinstance(err, ERROR_CLASSES[kind["name"]])
    assert (err.kind, err.code, err.reason) == (kind["name"], kind["code"], f"{kind['name']} message")
    assert err.hint is not None and err.hint.startswith(f"{kind['name']} hint")
    assert ("pass `device` to connect()" in err.hint) == (kind["name"] in ("ambiguous_device", "no_device"))
    assert err.screen == f"screen of {kind['name']}"
    assert f"hint: {kind['name']} hint" in str(err)


def test_a_typed_secret_is_in_no_reply_and_no_error(fakes: Any) -> None:
    phone, _ = fakes()
    secret = "hunter2-hunter2"
    seen: List[str] = []
    seen.append(repr(vars(phone.type(secret, into="Password", secret=True))))
    seen.append(repr(vars(phone.set([{"field": "Password", "value": secret, "secret": True}]))))
    seen.append(repr(vars(phone.shell(f"echo {secret}", secret=True))))
    refused: List[Callable[[], object]] = [
        lambda: phone.type(secret, into="refuse:secret_field", secret=True),
        lambda: phone.batch([{"tool": "type", "text": secret, "secret": True, "device": "x"}]),
    ]
    for bad in refused:
        with pytest.raises(PhonedriverError) as e:
            bad()
        seen += [str(e.value), repr(e.value), repr(vars(e.value))]
    assert len(seen) == 9
    assert all(secret not in s for s in seen), seen


def test_a_call_that_times_out_is_dropped_and_its_late_answer_is_not_the_next_calls(fakes: Any) -> None:
    phone, _ = fakes(call_timeout=0.2)
    with pytest.raises(ServerError, match="slow got no answer in 0.2 s"):
        phone.call("slow", {"ms": 300})
    assert phone.tap("A").text.startswith("ok tap")
    time.sleep(0.2)
    assert '"B"' in phone.tap("B").text
    with pytest.raises(ServerError, match="no answer"):
        phone.call("hang")


def test_calls_from_several_threads_run_one_at_a_time(fakes: Any) -> None:
    phone, at = fakes()
    threads = [threading.Thread(target=phone.tap, args=(name,)) for name in "ABCDEF"]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    assert sorted(p["action"]["target"]["text"] for _, p in at.sent()) == list("ABCDEF")


@pytest.mark.parametrize(
    "extra", [{"FAKE_OTHERS": "1"}, {"FAKE_OTHERS": "none"}, {"FAKE_LIVE_LEASE": "1"}], ids=["another client", "who else is not said", "a live lease"]
)
def test_a_daemon_of_another_version_is_left_running_when_it_may_be_in_use(extra: Dict[str, str]) -> None:
    at = Fake({"FAKE_VERSION": "0.2.0", **extra}).serve()
    try:
        with pytest.raises(PhonedriverError) as e:
            connect(bin=BIN, env={**at.env, "FAKE_VERSION": "0.2.7"})
        assert e.value.kind == "version_mismatch"
        assert "phonedriver daemon stop" in (e.value.hint or "")
        assert [l for l in at.lines() if l.get("method") == "shutdown"] == []
    finally:
        at.stop()


CHECK_SAME_STEPS = [
    {"tool": "check", "target": "Total", "as": "before"},
    {"tool": "tap", "target": "Remove"},
    {"tool": "check_same", "target": "Total", "from": "before"},
]


def test_a_value_a_check_bound_is_held_to_in_the_one_batch_that_read_it(fakes: Any) -> None:
    phone, at = fakes()
    reply = phone.batch(CHECK_SAME_STEPS)
    assert at.sent() == [
        [
            "batch",
            {
                "steps": [
                    {"kind": "check", "target": {"text": "Total"}, "as": "before"},
                    {"kind": "tap", "target": {"text": "Remove"}},
                    {"kind": "check_same", "target": {"text": "Total"}, "from": "before"},
                ],
                "device": "fake:1",
            },
        ]
    ]
    assert reply.data["ok"] is True
    assert [step["summary"] for step in reply.steps] == ["check done", "tap done", "check_same done"]


def test_a_daemon_that_keeps_no_check_same_is_sent_nothing(fakes: Any) -> None:
    phone, at = fakes({"FAKE_NO_CHECK_SAME": "1"})
    with pytest.raises(VersionMismatch) as e:
        phone.batch(CHECK_SAME_STEPS)
    assert at.sent() == []
    assert e.value.code == -32010 and "step 3:" in e.value.reason and "no step ran" in e.value.reason
    assert "daemon stop" in (e.value.hint or "")


def test_the_async_phone_is_refused_where_the_phone_is(fakes: Any) -> None:
    _, at = fakes({"FAKE_NO_CHECK_SAME": "1"})
    also = AsyncPhone("fake:1", bin=BIN, env=at.env)
    with pytest.raises(VersionMismatch):
        asyncio.run(also.batch(CHECK_SAME_STEPS))
    assert at.sent() == []
    asyncio.run(also.close())


def test_a_new_connection_is_greeted_for_its_own_check_same(fakes: Any) -> None:
    phone, at = fakes({"FAKE_NO_CHECK_SAME": "1"})
    with pytest.raises(VersionMismatch):
        phone.batch(CHECK_SAME_STEPS)
    assert at.sent() == []
    at.kill()
    if sys.platform != "win32":
        os.unlink(at.env["PHONEDRIVER_SOCKET"])
    del at.env["FAKE_NO_CHECK_SAME"]
    at.serve()
    assert phone.batch(CHECK_SAME_STEPS).data["ok"] is True
    assert [method for method, _ in at.sent() if method == "batch"] == ["batch"]


def test_a_step_held_to_a_name_this_batch_never_bound_is_refused_whole(fakes: Any) -> None:
    phone, at = fakes()
    with pytest.raises(InvalidParams) as e:
        phone.batch([CHECK_SAME_STEPS[0], CHECK_SAME_STEPS[1], {**CHECK_SAME_STEPS[2], "from": "total"}])
    assert at.sent() == []
    assert e.value.code == -32602 and "step 3:" in e.value.reason


def dead(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


def test_a_command_past_its_time_is_stopped_with_every_process_it_started(fakes: Any) -> None:
    phone, at = fakes()
    with pytest.raises(ServerError, match="replay did not end in 0.8 s"):
        phone.replay("orphan.steps", call_timeout=0.8)
    grandchild = int(Path(at.dir, "grandchild").read_text())
    assert dead(grandchild), f"process {grandchild} that the command started still runs"
    assert phone.tap("A").text.startswith("ok tap")


