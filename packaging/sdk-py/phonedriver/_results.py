from __future__ import annotations

import base64
import re
from dataclasses import dataclass
from typing import List, Optional, Sequence, Tuple

_ELEMENT = re.compile(r'^\s*(@e\d+)\s+(\S+)(?:\s+"((?:[^"\\]|\\.)*)")?')
_VALUE = re.compile(r'^(?:\d+\.\s+)?"(.*)" = "(.*)"(?: · .*)?$')
_SHOWN = re.compile(r'^(?:\d+\.\s+)?"(.*)" is shown(?: · .*)?$')


@dataclass(frozen=True)
class Element:
    ref: str
    role: str
    label: str
    line: str


class Reply:
    """What a tool answered: the text, and any images."""

    def __init__(self, text: str, images: Sequence[Tuple[str, str]] = ()) -> None:
        self.text = text
        self.images = list(images)

    @property
    def elements(self) -> List[Element]:
        """The element lines of the text, parsed."""
        found = []
        for line in self.text.split("\n"):
            m = _ELEMENT.match(line)
            if m:
                label = re.sub(r"\\(.)", r"\1", m.group(3) or "")
                found.append(Element(m.group(1), m.group(2), label, line.strip()))
        return found

    def __contains__(self, text: str) -> bool:
        return text in self.text

    def __str__(self) -> str:
        return self.text


@dataclass(frozen=True)
class Reading:
    """What `check` read: `"Total" = "€24.99"` has a value; `"Order placed" is shown` only says the element is there."""

    text: str
    label: str
    value: Optional[str]
    shown: bool


def reading_of(reply: Reply) -> Reading:
    for line in reply.text.split("\n"):
        v = _VALUE.match(line.strip())
        if v:
            return Reading(reply.text, v.group(1), v.group(2), True)
        s = _SHOWN.match(line.strip())
        if s:
            return Reading(reply.text, s.group(1), None, True)
    return Reading(reply.text, "", None, False)


class Screenshot(Reply):
    """The screen as a PNG, with the size line the server adds."""

    def __init__(self, text: str, images: Sequence[Tuple[str, str]]) -> None:
        super().__init__(text, images)
        self.png: Optional[bytes] = base64.b64decode(images[0][0]) if images else None

    def save(self, path: str) -> None:
        if self.png is None:
            raise ValueError("this reply holds no image")
        with open(path, "wb") as f:
            f.write(self.png)
