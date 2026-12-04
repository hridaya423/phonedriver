from __future__ import annotations

from typing import Any, Dict, Iterator

import pytest

from .phone import Phone


def pytest_addoption(parser: pytest.Parser) -> None:
    group = parser.getgroup("phonedriver")
    group.addoption("--phonedriver-device", default=None, help="the device id, as `phonedriver devices` names it")
    group.addoption("--phonedriver-bin", default=None, help="the phonedriver binary (default: PHONEDRIVER_BIN, then PATH)")


@pytest.fixture
def phonedriver_options(request: pytest.FixtureRequest) -> Dict[str, Any]:
    """The options `phone` connects with. Override this fixture to change them."""
    options: Dict[str, Any] = {}
    if request.config.getoption("--phonedriver-bin"):
        options["bin"] = request.config.getoption("--phonedriver-bin")
    return options


@pytest.fixture
def phone(request: pytest.FixtureRequest, phonedriver_options: Dict[str, Any]) -> Iterator[Phone]:
    """A connected phone for one test. The device is released when the test ends, passed or failed."""
    device = request.config.getoption("--phonedriver-device")
    session = Phone.connect(device, **phonedriver_options)
    try:
        yield session
    finally:
        session.close()
