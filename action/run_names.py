#!/usr/bin/env python3
"""Which steps files the action runs and what it calls each one's outputs, in the replay step and in `pr-visuals`
alike (decision D708).

`python3 run_names.py` reads RUNS and writes three NUL-ended fields for each steps file: its path, its name, and the
file's own name where no other of the files has it.
"""

import glob
import os
import re
import sys


def own(file):
    return os.path.splitext(os.path.basename(file))[0]


def flows(runs):
    """The steps files `runs` lists, one path or glob a line. `**` crosses folders whatever the runner's shell, a file
    listed twice is run once, a line that is a file is that file even with a `?` in it, and a line with no wildcard
    stays listed where there is no such file, so that its run says so."""
    found = []
    for line in runs.split("\n"):
        pattern = line.strip()
        if not pattern:
            continue
        if os.path.isfile(pattern) or not re.search(r"[*?[]", pattern):
            found.append(pattern)
        else:
            found += sorted(f for f in glob.glob(pattern, recursive=True) if os.path.isfile(f))
    return list(dict.fromkeys(found))


def names(files):
    """A name for each of `files` that no other of them takes, on a case-insensitive disk either: without the
    characters `actions/upload-artifact` refuses, not ending as the replay's other outputs do, and numbered where two
    files share one. It depends on which files there are and not on their order."""
    paths = sorted(set(files))
    wanted = [re.sub(r"\.(logs|adb)$", r"-\1", re.sub(r'["*:<>?|\t\r\n]', "-", own(path))) for path in paths]
    folded = [name.casefold() for name in wanted]
    taken = {name for name in folded if folded.count(name) == 1}
    given = {}
    for path, name in zip(paths, wanted):
        if folded.count(name.casefold()) > 1:
            n = 1
            while f"{name}-{n}".casefold() in taken:
                n += 1
            name = f"{name}-{n}"
            taken.add(name.casefold())
        given[path] = name
    return [given[file] for file in files]


if __name__ == "__main__":
    files = flows(os.environ["RUNS"])
    owned = [own(file) for file in files]
    for file, name in zip(files, names(files)):
        alone = own(file) if owned.count(own(file)) == 1 else ""
        sys.stdout.buffer.write(b"".join(os.fsencode(field) + b"\0" for field in (file, name, alone)))
