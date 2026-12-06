import os
import platform
import re
import shutil
import sys
from pathlib import Path
from typing import Mapping, Optional, Tuple

_TARGETS = {
    "darwin-arm64": "aarch64-apple-darwin",
    "darwin-x64": "x86_64-apple-darwin",
    "linux-arm64": "aarch64-unknown-linux-gnu",
    "linux-x64": "x86_64-unknown-linux-gnu",
    "windows-x64": "x86_64-pc-windows-msvc",
}
_ARCH = {"arm64": "arm64", "aarch64": "arm64", "x86_64": "x64", "amd64": "x64"}


def platform_key() -> str:
    return f"{platform.system().lower()}-{_ARCH.get(platform.machine().lower(), platform.machine().lower())}"


def _root(env: Mapping[str, str], system: str) -> Path:
    if env.get("PHONEDRIVER_NPM_CACHE"):
        return Path(env["PHONEDRIVER_NPM_CACHE"])
    home = Path.home()
    if system == "windows":
        return Path(env.get("LOCALAPPDATA") or home / "AppData" / "Local") / "phonedriver" / "npm"
    if system == "darwin":
        return home / "Library" / "Caches" / "phonedriver" / "npm"
    return Path(env.get("XDG_CACHE_HOME") or home / ".cache") / "phonedriver" / "npm"


def _version(name: str) -> Optional[Tuple[int, ...]]:
    """A version folder's name as numbers, a release ranking above its own prereleases (`0.2.1` over `0.2.1-rc.1`)."""
    found = re.match(r"^(\d+)\.(\d+)\.(\d+)(-)?", name)
    return (*(int(n) for n in found.groups()[:3]), 0 if found.group(4) else 1) if found else None


def cached_binary(env: Mapping[str, str], system: str, machine: str) -> Optional[str]:
    """The newest binary the `phonedriver` npm launcher has downloaded for this system, which it keeps under its cache."""
    target = _TARGETS.get(f"{system}-{_ARCH.get(machine.lower(), machine.lower())}")
    root = _root(env, system)
    if target is None or not root.is_dir():
        return None
    exe = "phonedriver.exe" if system == "windows" else "phonedriver"
    versions = [(v, d) for d in root.iterdir() if (v := _version(d.name)) and (d / target / exe).is_file()]
    return str(max(versions)[1] / target / exe) if versions else None


def default_binary(env: Mapping[str, str]) -> str:
    """`phonedriver` when the path has it, else the launcher's cached binary (`npx -y phonedriver --version` puts it there)."""
    if shutil.which("phonedriver", path=env.get("PATH")):
        return "phonedriver"
    key = platform_key()
    system, _, machine = key.partition("-")
    return cached_binary(env, system, machine) or "phonedriver"
