#!/usr/bin/env python3
"""What the action calls each steps file's outputs, in the replay step and in `pr-visuals` alike (decision D708).

`python3 run_names.py FILE...` prints one line for each file: its name, a tab, and the file's own name where no other
of the files has it.
"""

import os
import re
import sys


def own(file):
    return os.path.splitext(os.path.basename(file))[0]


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
    files = sys.argv[1:]
    owned = [own(file) for file in set(files)]
    for file, name in zip(files, names(files)):
        alone = own(file) if owned.count(own(file)) == 1 and not re.search(r"[\t\r\n]", own(file)) else ""
        print(f"{name}\t{alone}")
