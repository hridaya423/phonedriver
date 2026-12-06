import os
import stat
from pathlib import Path

from phonedriver import Phone
from phonedriver._launcher import cached_binary

TARGET = "aarch64-apple-darwin"


def cache_with(root: Path, *versions: str, target: str = TARGET, exe: str = "phonedriver") -> None:
    for version in versions:
        binary = root / version / target / exe
        binary.parent.mkdir(parents=True)
        binary.write_text("#!/bin/sh\n")
        binary.chmod(binary.stat().st_mode | stat.S_IXUSR)


def env_for(tmp: Path, **extra: str) -> dict:
    (tmp / "empty").mkdir(exist_ok=True)
    return {"PATH": str(tmp / "empty"), "PHONEDRIVER_NPM_CACHE": str(tmp / "cache"), **extra}


def test_the_newest_cached_binary_is_found_when_none_is_on_the_path(tmp_path):
    cache_with(tmp_path / "cache", "0.2.0", "0.10.1", "0.9.0")
    found = cached_binary(env_for(tmp_path), "darwin", "arm64")
    assert found == str(tmp_path / "cache" / "0.10.1" / TARGET / "phonedriver")


def test_a_release_is_taken_over_its_own_prerelease(tmp_path):
    cache_with(tmp_path / "cache", "0.2.1", "0.2.1-rc.1", "0.2.0")
    found = cached_binary(env_for(tmp_path), "darwin", "arm64")
    assert found == str(tmp_path / "cache" / "0.2.1" / TARGET / "phonedriver")


def test_a_download_in_progress_or_another_systems_binary_is_not_taken(tmp_path):
    cache_with(tmp_path / "cache", ".dl-123-abc", "0.2.0", target="x86_64-unknown-linux-gnu")
    assert cached_binary(env_for(tmp_path), "darwin", "arm64") is None


def test_windows_looks_for_the_exe_under_local_app_data(tmp_path):
    root = tmp_path / "local" / "phonedriver" / "npm"
    cache_with(root, "0.2.0", target="x86_64-pc-windows-msvc", exe="phonedriver.exe")
    env = {"LOCALAPPDATA": str(tmp_path / "local")}
    assert cached_binary(env, "windows", "AMD64") == str(root / "0.2.0" / "x86_64-pc-windows-msvc" / "phonedriver.exe")


def test_a_phone_with_no_binary_on_the_path_uses_the_launchers_cache(tmp_path, monkeypatch):
    monkeypatch.setattr("phonedriver._launcher.platform_key", lambda: "darwin-arm64")
    cache_with(tmp_path / "cache", "0.2.0")
    phone = Phone(env=env_for(tmp_path))
    assert phone._binary.command == [str(tmp_path / "cache" / "0.2.0" / TARGET / "phonedriver")]


def test_a_binary_on_the_path_wins_over_the_cache(tmp_path, monkeypatch):
    monkeypatch.setattr("phonedriver._launcher.platform_key", lambda: "darwin-arm64")
    cache_with(tmp_path / "cache", "0.2.0")
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    named = bin_dir / ("phonedriver.exe" if os.name == "nt" else "phonedriver")
    named.write_text("#!/bin/sh\n")
    named.chmod(0o755)
    phone = Phone(env={**env_for(tmp_path), "PATH": str(bin_dir)})
    assert phone._binary.command == ["phonedriver"]


def test_bin_and_phonedriver_bin_are_never_overridden(tmp_path, monkeypatch):
    monkeypatch.setattr("phonedriver._launcher.platform_key", lambda: "darwin-arm64")
    cache_with(tmp_path / "cache", "0.2.0")
    assert Phone(bin="mine", env=env_for(tmp_path))._binary.command == ["mine"]
    assert Phone(env=env_for(tmp_path, PHONEDRIVER_BIN="theirs"))._binary.command == ["theirs"]


def test_with_nothing_found_the_name_stays_so_the_error_names_it(tmp_path, monkeypatch):
    monkeypatch.setattr("phonedriver._launcher.platform_key", lambda: "darwin-arm64")
    assert Phone(env=env_for(tmp_path))._binary.command == ["phonedriver"]
