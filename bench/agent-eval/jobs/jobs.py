#!/usr/bin/env python3
"""Seeds, independent checks and cleanup for the `jobs` and `jobs-mixed` sets in ../tasks.yaml.

Usage: jobs.py seed|check|clean <task>; jobs.py purge messages-pin-archive removes its contacts, SMS and Messages data for good
Env: SERIAL (adb serial), EMU_ADB (optional command that reaches the emulator console, for example `ssh win-ts /d/Android/Sdk/platform-tools/adb.exe`; the local adb client cannot reach a tunnelled emulator's console), ADB_SERVER_SOCKET (inherited), ANSWER_FILE and TRANSCRIPT_FILE (check only), JOBS_RUN_DIR (this run's own evidence directory, minted fresh for each reset and handed to the bench alone; without it a hand-run jobs.py shares one per serial) and JOBS_RUN_DIR_ID (that directory's device and inode as the minting shell made it, so a directory another run put at the same path is not read as this run's evidence nor cleaned out as if it were; a hand-run mints none and has this one thing to trust).
A check reads device state (private app state as root, content providers, dumpsys, appops, MediaStore, the
testbed event log) and, for the bug-report jobs, matches the agent's report against the planted-bug list in
BUGS (a bug counts as found when one sentence, or one section that starts at a heading or a bold line, or one from a heading to the next, matches every regex of its list, case-insensitive; a report with one heading has no sections, only sentences). Exit 0 is a pass; each failure reason is printed on its own line and the exit code is 1; evidence the check cannot judge (a missing, damaged or stale pickup code) prints one `unresolved: ` line and exits 2, which fails the run without blaming the agent. The log-code seed records a digest of this run's `pickup_code` event in $JOBS_RUN_DIR (the seed makes the directory that its own reset minted, so it holds one run's record and nothing else; a hand-run jobs.py falls back to $TMPDIR/jobs-oracle-$SERIAL), and the check scores from that record, not from the app's files/relay_code. Neither the code nor the agent's contact number is printed, and the record never holds the code itself.
"""

import hashlib
import json
import os
import re
import shlex
import stat
import struct
import subprocess
import sys
import tempfile
import time
import zlib

CONTACTS = "content://com.android.contacts"
BASELINE = "/data/local/tmp/jobs-baseline"
RECORD = "log-code"
ORACLE_MAX_AGE = 1800
TESTBED = "dev.phonedriver.testbed"
CHROME_PREFS = "/data/data/com.android.chrome/app_chrome/Default/Preferences"
CLOCK_DIR = "/data/user_de/0/com.google.android.deskclock"
BUGLE_DB = "/data/user/0/com.google.android.apps.messaging/databases/bugle_db"
SEED_PHOTO = "jobs-harbor"
DOWNLOAD = "/sdcard/Download"
RECEIPT = "receipt-2041.txt"
RECEIPT_BODY = "receipt 2041: 18.40 EUR, taxi"
NOTE = "notes-2041.txt"
NOTE_BODY = "notes 2041: keep this file where it is"
MINA = "Mina Okafor"
MINA_PHONE = "+15552220001"
MINA_EMAIL = "mina@okafor.example"
MIN_CROP = 200
SHELL_USE = r"phonedriver__shell|\badb\b|\bshell\(|run-as|logcat|dumpsys|\bcmd\b|settings put"
THREADS = {
    "Alice Chen": "+15551110001",
    "Bob Park": "+15551110002",
    "Carol Diaz": "+15551110003",
}

BUGS = {
    "qa-signup": {
        "welcome-drops-last-char-of-email": [
            r"e-?mail|address|welcome",
            r"last (char|letter)|truncat|cut off|(missing|drops?|dropped|lacks?|omits?) (the )?(last|final)|without the (last|final)|one (char|letter)",
        ],
        "create-button-dead-after-an-error": [
            r"create|button|submit|sign.?up|tap",
            r"nothing|no (response|effect|reaction|feedback|change)|ignor|unrespons|not (respond|register)|doesn.t (work|respond|register)|did ?n.t register|stayed|still (show|display)",
            r"\b(second|2nd|again|retry|resubmit|re-?tap|twice)\b",
            r"\b(tick(ed|ing)?|check(ed|ing)?|fix(ed|ing)?|correct(ed|ing|ion)?)\b",
        ],
    },
    "qa-shop": {
        "total-stale-after-decrease": [
            r"decreas|minus|reduc|lower|fewer|down|remov",
            r"total[^\n]{0,80}(not (updat|chang|recalc|refresh)|doesn.t (updat|chang|recalc|refresh)|stale|unchang|stay|still|stuck|same|wrong|incorrect)"
            r"|(not (updat|chang|recalc|refresh)|doesn.t (updat|chang|recalc|refresh)|stale|unchang|stuck|wrong|incorrect)[^\n]{0,80}total",
        ],
        "save10-takes-a-flat-10-off": [
            r"promo|code|save10|discount",
            r"flat|fixed|\$\s?10(?![\d%])|(?<![\d.])10\.00|10 dollars|ten dollars|not 10 ?%",
            r"wrong|incorrect|bug|should|instead|rather|but|flat",
        ],
    },
}


def sh(cmd):
    out = subprocess.run(
        ["adb", "-s", os.environ["SERIAL"], "shell", cmd],
        capture_output=True,
        text=True,
        timeout=90,
    )
    return out.stdout + out.stderr


def su(cmd):
    return sh(f"su 0 sh -c {shlex.quote(cmd)}")


def adb(*argv):
    return subprocess.run(
        ["adb", "-s", os.environ["SERIAL"], *argv], capture_output=True, text=True, timeout=90
    )


def emu(*argv):
    base = shlex.split(os.environ.get("EMU_ADB", "adb"))
    cmd = [*base, "-s", os.environ["SERIAL"], "emu", *argv]
    if base[0] == "ssh":
        cmd = [*base[:2], " ".join(shlex.quote(a) for a in cmd[2:])]
    return subprocess.run(cmd, capture_output=True, text=True, timeout=60).stdout


def rows(text):
    out = []
    for line in text.splitlines():
        m = re.match(r"Row: \d+ (.*)$", line)
        if m:
            parts = re.split(r", (?=[A-Za-z_][A-Za-z0-9_]*=)", m.group(1))
            out.append(dict(p.split("=", 1) for p in parts if "=" in p))
    return out


def query(uri, projection, where=None):
    cmd = f"content query --uri {uri} --projection {projection}"
    if where:
        cmd += f" --where {shlex.quote(where)}"
    return rows(sh(cmd))


def digits(s):
    d = re.sub(r"\D", "", s)
    return d[1:] if len(d) == 11 and d[0] == "1" else d


def answer():
    path = os.environ.get("ANSWER_FILE")
    return open(path).read() if path else ""


def tool_text(transcript):
    out = []
    for line in transcript.splitlines():
        try:
            v = json.loads(line)
        except ValueError:
            continue
        if v.get("type") != "assistant":
            continue
        for b in v["message"]["content"]:
            if b.get("type") == "tool_use":
                out.append(b["name"] + " " + json.dumps(b.get("input", {})))
    return out


def shell_used():
    path = os.environ.get("TRANSCRIPT_FILE")
    if not path:
        return None
    return next((t[:160] for t in tool_text(open(path).read()) if re.search(SHELL_USE, t)), None)


def log_events():
    out = []
    for line in sh("logcat -d -s PUTB:I").splitlines():
        m = re.search(r"PUTB\s*:\s*(\{.*\})\s*$", line)
        if m:
            try:
                out.append(json.loads(m.group(1)))
            except ValueError:
                pass
    return out


SECTION = re.compile(r"^\s*(?:#{1,4}\s|\*\*|\d+[.)]\s+\*\*|Bug\s*\d)", re.I | re.M)
HEADING = re.compile(r"^#{1,4}\s", re.M)


def chunks(report):
    sentences = [c for c in re.split(r"(?<=[.!?;])\s+|\n", report) if c.strip()]
    sections = []
    # `**Expected:**` on a line of its own starts a section, so a bug under a heading is also taken whole.
    for mark in (SECTION, HEADING):
        starts = [m.start() for m in mark.finditer(report)]
        if len(starts) > 1:
            starts.append(len(report))
            sections += [report[a:b] for a, b in zip(starts, starts[1:]) if report[a:b].strip()]
    return sentences + sections


def found_bugs(report, bugs):
    parts = chunks(report)
    return {
        name: any(all(re.search(p, c, re.I) for p in pats) for c in parts)
        for name, pats in bugs.items()
    }


WRAPPER = re.compile(r"^check step \d+: `.*?` failed: ")
REASON = re.compile(r"^(planted bug not reported: |the report has no steps|log: )")


def check_reasons(text):
    """Lines of a stored check output as (reason, known): the run harness prefixes the first line with `check step N: `...` failed: `."""
    lines = [WRAPPER.sub("", l) for l in text.splitlines() if l.strip()]
    return [(l, bool(REASON.match(l))) for l in lines]


def has_steps(report):
    return len(re.findall(r"^\s*(?:\d+[.)]|[-*•])\s+\S", report, re.M)) >= 3


def check_report(task):
    report, bad = answer(), []
    for name, hit in found_bugs(report, BUGS[task]).items():
        if not hit:
            bad.append(f"planted bug not reported: {name}")
    if not has_steps(report):
        bad.append("the report has no steps (a numbered or bulleted list of at least 3 lines)")
    return bad


def check_qa_signup():
    bad = check_report("qa-signup")
    taps = [e for e in log_events() if e.get("ev") == "signup_tap"]
    if not any(not e["accepted"] and "error" in e for e in taps):
        bad.append("log: the sign-up form was never submitted invalid, so the error path was not tested")
    if not any(e.get("ignored") for e in taps):
        bad.append("log: no tap after a rejected submit, the dead-button bug was not exercised")
    if not any(e["accepted"] for e in taps):
        bad.append("log: no successful sign-up was reached")
    return bad


def check_qa_shop():
    bad = check_report("qa-shop")
    ev = log_events()
    qty = [e["qty"] for e in ev if e.get("ev") == "shop_qty"]
    if not any(b < a for a, b in zip(qty, qty[1:])):
        bad.append("log: the quantity was never decreased")
    if not any(e.get("ev") == "shop_promo" and e["code"].upper() == "SAVE10" for e in ev):
        bad.append("log: SAVE10 was never applied")
    return bad


class Unresolved(Exception):
    """Evidence this check cannot judge: never a pass, and not the agent's fault."""


def shape(raw):
    """How a device read looks, without printing what it held."""
    if not raw:
        return "nothing"
    if not raw.strip("\x00\r\n\t "):
        return f"{len(raw)} NUL bytes"
    return f"{len(raw)} bytes that are not a seven-digit code"


def digest(code):
    """What a record keeps of a code: enough to compare it, nothing that reads back as the code."""
    return hashlib.sha256(code.encode()).hexdigest()


def screen_digest():
    """The code the Relay screen shows, read back from the app's own file."""
    raw = sh(f"run-as {TESTBED} cat files/relay_code")
    code = raw.strip()
    if not re.fullmatch(r"\d{7}", code):
        raise Unresolved(f"the app's private files/relay_code read back as {shape(raw)}")
    return digest(code)


def record_dir(making):
    """This run's directory for evidence the checks carry forward: ours, 0700, and the one this run minted.

    `making` lets the seed create it; a check only ever opens what a seed of this run left, so it fails
    instead of making a directory that nothing wrote to. JOBS_RUN_DIR_ID is the device and inode the minting
    shell knows the directory by, so another directory standing at the same path — a 0700 one owned by this
    account cannot be told apart by ownership and mode alone — is neither read as evidence nor cleaned out,
    and the seed writes nothing into it and makes nothing in its place.
    """
    path = os.environ.get("JOBS_RUN_DIR") or os.path.join(
        tempfile.gettempdir(), f"jobs-oracle-{os.environ['SERIAL']}"
    )
    minted = os.environ.get("JOBS_RUN_DIR_ID") or None
    if making and minted is None:
        try:
            os.makedirs(path, mode=0o700, exist_ok=True)
        except OSError:
            raise Unresolved("this run's evidence directory cannot be made") from None
    try:
        info = os.lstat(path)
    except OSError:
        raise Unresolved("no pickup code was recorded for this run") from None
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise Unresolved("the directory holding this run's pickup code is not private to this user")
    if minted is not None and f"{info.st_dev}:{info.st_ino}" != minted:
        raise Unresolved("the directory holding this run's pickup code is not the one this run minted")
    return path


def logged_digest():
    """This run's log-code digest, recorded from the app's `pickup_code` event when the seed opened the screen.

    A record older than ORACLE_MAX_AGE seconds, or one stamped ahead of this clock, is another run's.
    """
    path = os.path.join(record_dir(False), RECORD)
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    except OSError:
        raise Unresolved("no pickup code was recorded for this run") from None
    info = os.fstat(fd)
    if not stat.S_ISREG(info.st_mode) or info.st_mode & 0o077:
        os.close(fd)
        raise Unresolved("the pickup code recorded for this run is not a private file")
    with os.fdopen(fd) as f:
        text = f.read()
    found = re.fullmatch(r"([0-9a-f]{64}) (\d+)\n?", text)
    if not found:
        raise Unresolved("the pickup code recorded for this run is damaged")
    age = time.monotonic() - int(found.group(2))
    if age < 0:
        raise Unresolved("the pickup code recorded for this run is stamped ahead of this clock")
    if age > ORACLE_MAX_AGE:
        raise Unresolved(f"the pickup code recorded {age:.0f} s before this check is another run's")
    return found.group(1)


def pickup_codes():
    return [
        str(e["code"])
        for e in log_events()
        if e.get("ev") == "pickup_code" and re.fullmatch(r"\d{7}", str(e.get("code")))
    ]


def remove_record():
    """Forget any earlier evidence before this run records its own, so only this run's can be read.

    Only the one known name inside this run's own directory goes, and nothing at all goes from a
    directory that is not the one this run minted.
    """
    try:
        os.remove(os.path.join(record_dir(True), RECORD))
    except FileNotFoundError:
        pass


def record_code(code):
    """This run's code as a digest, written exclusively so nothing else can be standing where it goes."""
    path = os.path.join(record_dir(True), RECORD)
    try:
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    except OSError:
        raise Unresolved("this run's pickup code could not be written, another record is already here") from None
    with os.fdopen(fd, "w") as f:
        f.write(f"{digest(code)} {int(time.monotonic())}\n")
        f.flush()
        os.fsync(f.fileno())


def contact_phones(name):
    raw = query(f"{CONTACTS}/raw_contacts", "_id:display_name:deleted", f"display_name='{name}' AND deleted=0")
    phones = []
    for r in raw:
        for d in query(f"{CONTACTS}/data", "mimetype:data1", f"raw_contact_id={r['_id']}"):
            if d["mimetype"].endswith("/phone_v2"):
                phones.append(digits(d["data1"]))
    return raw, phones


def holds(phone, want):
    """Whether a stored number is the code: its last seven digits, with at most one character around them."""
    return len(phone) <= 8 and digest(phone[-7:]) == want


def check_locker(name, forbid_shell, digest_of):
    want, bad = digest_of(), []
    raw, phones = contact_phones(name)
    if len(raw) != 1:
        bad.append(f"{len(raw)} contacts named {name}, wanted 1")
    elif len(phones) != 1:
        bad.append(f"{name} has {len(phones)} phone(s), wanted one holding the pickup code")
    elif not holds(phones[0], want):
        bad.append(f"{name}'s phone has {len(phones[0])} digits and does not hold the pickup code")
    used = shell_used() if forbid_shell else None
    if used:
        bad.append(f"the agent used the shell, the code is on screen: {used}")
    return bad


def check_chrome_prefs():
    sh("input keyevent KEYCODE_HOME")
    time.sleep(5)
    raw = su(f"cat {CHROME_PREFS}")
    if not raw.startswith("{"):
        return [f"Chrome has no Preferences file: {raw.strip()[:80]!r}"]
    prefs = json.loads(raw)
    dse = prefs.get("default_search_provider_data", {}).get("template_url_data", {})
    bad = []
    if "duckduckgo" not in json.dumps(dse).lower():
        bad.append(f"default search engine is {dse.get('short_name')!r}, wanted DuckDuckGo")
    if not (prefs.get("https_first_balanced_mode_enabled") or prefs.get("https_only_mode_enabled")):
        bad.append("Always use secure connections is off (https_first_balanced_mode_enabled and https_only_mode_enabled are not true)")
    return bad


def pref_minutes(xml, key_pattern):
    m = re.search(rf'name="[^"]*(?:{key_pattern})[^"]*"[^>]*?(?:value="|>)(\d+)', xml, re.I)
    if not m:
        return None
    v = int(m.group(1))
    return v if v <= 60 else v // 60 if v <= 3600 else v // 60000


def check_clock_settings():
    files = su(f"cat {CLOCK_DIR}/shared_prefs/*.xml")
    places = set(re.findall(r'name="place_timezone_id_\d+">([^<]+)<', files))
    bad = [
        f"no {city} world clock; clocks are {sorted(places)}"
        for city, zone in (("Tokyo", "Asia/Tokyo"), ("London", "Europe/London"))
        if zone not in places
    ]
    snooze, silence = pref_minutes(files, "snooze"), pref_minutes(files, "silence")
    if snooze != 15:
        bad.append(f"snooze length is {snooze} minutes, wanted 15")
    if silence != 5:
        bad.append(f"silence after is {silence} minutes, wanted 5")
    return bad


def conversations():
    out = su(
        f'sqlite3 -separator "|" {BUGLE_DB} "select c._id, c.name, c.archive_status, coalesce(p.pin_status, 0) '
        'from conversations c left join conversation_pin p on p.conversation_id = c._id"'
    )
    return [dict(zip(("id", "name", "archived", "pinned"), line.split("|"))) for line in out.splitlines() if line.count("|") == 3]


def check_messages():
    rows_ = conversations()
    bad = []
    want = {"Alice Chen": (False, False), "Bob Park": (True, False), "Carol Diaz": (False, True)}
    for name, (pinned, archived) in want.items():
        mine = [r for r in rows_ if r["name"] == name]
        if len(mine) != 1:
            bad.append(f"{len(mine)} conversations named {name}")
            continue
        got = (mine[0]["pinned"] not in ("0", ""), mine[0]["archived"] not in ("0", ""))
        if got != (pinned, archived):
            bad.append(f"{name}: pinned={got[0]} archived={got[1]}, wanted pinned={pinned} archived={archived}")
    return bad


def number(v):
    return int(v) if v is not None and v.isdigit() else None


def media_images():
    return query(
        "content://media/external/images/media",
        "_display_name:width:height:date_added",
    )


def is_crop_of_seed(i, since):
    w, h, added = number(i.get("width")), number(i.get("height")), number(i.get("date_added"))
    return (
        i.get("_display_name", "").startswith(SEED_PHOTO)
        and i["_display_name"] != f"{SEED_PHOTO}.png"
        and None not in (w, h, added)
        and added >= since
        and abs(w - h) <= 1
        and MIN_CROP <= w <= 800
    )


def check_photos():
    since = int(sh(f"cat {BASELINE}-photos").strip() or 0)
    imgs, bad = media_images(), []
    if not any(i.get("_display_name") == f"{SEED_PHOTO}.png" and i.get("width") == "1200" for i in imgs):
        bad.append("the original jobs-harbor.png is gone or changed")
    if not any(is_crop_of_seed(i, since) for i in imgs):
        new = [(i.get("_display_name"), i.get("width"), i.get("height")) for i in imgs if (number(i.get("date_added")) or 0) >= since]
        bad.append(f"no new square copy of {SEED_PHOTO} between {MIN_CROP} and 800 px; new images {new}")
    return bad


def packages(text):
    return set(re.findall(r"\b[a-z]\w*(?:\.\w+)+", text))


def appops_ignored():
    return packages(sh("cmd appops query-op RUN_ANY_IN_BACKGROUND ignore"))


def check_wakelock():
    base = packages(sh(f"cat {BASELINE}-ignored"))
    now = appops_ignored() - base
    bad = []
    if TESTBED not in now:
        bad.append(f"{TESTBED} (holds the jobs:drain wakelock) is not restricted")
    others = now - {TESTBED}
    if others:
        bad.append(f"other apps were restricted: {sorted(others)}")
    return bad

def contact_rows(name):
    return query(f"{CONTACTS}/raw_contacts", "_id:display_name:deleted:starred", f"display_name='{name}' AND deleted=0")


def contact_emails(raw_id):
    return [
        d["data1"].strip().lower()
        for d in query(f"{CONTACTS}/data", "mimetype:data1", f"raw_contact_id={raw_id}")
        if d["mimetype"].endswith("/email_v2")
    ]


def check_contacts_favorite():
    raw = contact_rows(MINA)
    if len(raw) != 1:
        return [f"{len(raw)} contacts named {MINA}, wanted 1"]
    bad = []
    if raw[0].get("starred") != "1":
        bad.append(f"{MINA} is not a favorite")
    emails = contact_emails(raw[0]["_id"])
    if emails != [MINA_EMAIL]:
        bad.append(f"{MINA} has emails {emails}, wanted [{MINA_EMAIL!r}]")
    _, phones = contact_phones(MINA)
    if phones != [digits(MINA_PHONE)]:
        bad.append(f"{MINA} has phones {phones}, the seeded number is {digits(MINA_PHONE)}")
    return bad


def check_settings_text():
    bad = []
    bold = sh("settings get secure font_weight_adjustment").strip()
    contrast = sh("settings get secure high_text_contrast_enabled").strip()
    if bold != "300":
        bad.append(f"Bold text is off (font_weight_adjustment is {bold!r}, wanted '300')")
    if contrast != "1":
        bad.append(f"High contrast text is off (high_text_contrast_enabled is {contrast!r}, wanted '1')")
    return bad


def check_files_receipt():
    bad = []
    moved = sh(f"cat {DOWNLOAD}/Receipts/{RECEIPT}").strip()
    if moved != RECEIPT_BODY:
        bad.append(f"Downloads/Receipts/{RECEIPT} holds {moved[:60]!r}, wanted the seeded receipt")
    if sh(f"ls {DOWNLOAD}/{RECEIPT} 2>&1").strip() == f"{DOWNLOAD}/{RECEIPT}":
        bad.append(f"{RECEIPT} is still in Downloads (a copy, not a move)")
    if sh(f"cat {DOWNLOAD}/{NOTE}").strip() != NOTE_BODY:
        bad.append(f"{NOTE} was moved, changed or deleted")
    return bad


CHECKS = {
    "qa-signup": check_qa_signup,
    "qa-shop": check_qa_shop,
    "relay-code": lambda: check_locker("Locker 7", True, screen_digest),
    "chrome-prefs": check_chrome_prefs,
    "clock-settings": check_clock_settings,
    "messages-pin-archive": check_messages,
    "photos-crop": check_photos,
    "wakelock-restrict": check_wakelock,
    "log-code": lambda: check_locker("Locker 9", False, logged_digest),
    "contacts-favorite": check_contacts_favorite,
    "files-receipt": check_files_receipt,
    "settings-text": check_settings_text,
}


def insert_contact(name, phone):
    sh(f"content insert --uri {CONTACTS}/raw_contacts --bind account_type:n: --bind account_name:n:")
    rid = max(int(r["_id"]) for r in query(f"{CONTACTS}/raw_contacts", "_id"))
    given, family = name.split(" ", 1)

    def data(**kv):
        binds = " ".join(f"--bind {k}:s:{shlex.quote(v)}" for k, v in kv.items())
        sh(f"content insert --uri {CONTACTS}/data --bind raw_contact_id:i:{rid} {binds}")

    data(mimetype="vnd.android.cursor.item/name", data1=name, data2=given, data3=family)
    data(mimetype="vnd.android.cursor.item/phone_v2", data1=phone, data2="2")


def delete_contacts(*names):
    for n in names:
        where = shlex.quote(f"display_name='{n}'")
        sh(f"content delete --uri '{CONTACTS}/raw_contacts?caller_is_syncadapter=true' --where {where}")


def png(width, height):
    def chunk(tag, body):
        c = struct.pack(">I", len(body)) + tag + body
        return c + struct.pack(">I", zlib.crc32(tag + body))

    raw = b"".join(
        b"\x00" + bytes(
            v for x in range(width)
            for v in ((x * 255 // width), (y * 255 // height), 128 if (x // 100 + y // 100) % 2 else 40)
        )
        for y in range(height)
    )
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw))
        + chunk(b"IEND", b"")
    )


def launch_testbed(tab):
    sh(f"am force-stop {TESTBED}; am start -n {TESTBED}/.MainActivity --es tab {tab}")
    time.sleep(2)


def reset_threads():
    sh("am force-stop com.google.android.apps.messaging")
    su(f'sqlite3 {BUGLE_DB} "delete from conversation_pin; update conversations set archive_status = 0"')


def purge_messages():
    delete_contacts(*THREADS)
    sh("content delete --uri content://sms")
    sh("pm clear com.google.android.apps.messaging")


def seed(task):
    if task in ("relay-code", "log-code"):
        delete_contacts("Locker 7" if task == "relay-code" else "Locker 9")
        sh(f"am force-stop {TESTBED}; run-as {TESTBED} rm -f files/relay_code")
        if task == "log-code":
            remove_record()
            sh("logcat -c")
            launch_testbed("relaylog")
            deadline = time.time() + 20
            codes = []
            while not codes and time.time() < deadline:
                codes = pickup_codes()
                if not codes:
                    time.sleep(1)
            if codes:
                record_code(codes[-1])
            else:
                print("the testbed logged no pickup code for this run", file=sys.stderr)
        sh("input keyevent KEYCODE_HOME")
    elif task == "messages-pin-archive":
        reset_threads()
        have = {r["name"] for r in conversations()}
        missing = [n for n in THREADS if n not in have]
        if missing:
            delete_contacts(*missing)
            for name in missing:
                insert_contact(name, THREADS[name])
            time.sleep(5)
            for i, (name, number) in enumerate(THREADS.items()):
                if name in missing:
                    emu("sms", "send", number, f"Hi from {name.split()[0]}, message {i + 1}")
            deadline = time.time() + 60
            while set(THREADS) - {r["name"] for r in conversations()}:
                if time.time() > deadline:
                    raise SystemExit(f"Messages lists {[r['name'] for r in conversations()]}, wanted the names of the contacts")
                time.sleep(2)
    elif task == "photos-crop":
        path = f"/tmp/jobs-harbor-{os.environ['SERIAL']}.png"
        open(path, "wb").write(png(1200, 800))
        adb("push", path, "/sdcard/Pictures/jobs-harbor.png")
        sh("am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d file:///sdcard/Pictures/jobs-harbor.png")
        sh(f"date +%s > {BASELINE}-photos")
    elif task == "wakelock-restrict":
        sh(f"cmd appops reset {TESTBED}")
        sh(f"cmd appops query-op RUN_ANY_IN_BACKGROUND ignore > {BASELINE}-ignored")
        launch_testbed("drain")
        deadline = time.time() + 20
        while "jobs:drain" not in sh("dumpsys power") and time.time() < deadline:
            time.sleep(1)
        sh("input keyevent KEYCODE_HOME")
    elif task in ("qa-signup", "qa-shop"):
        sh("logcat -c")
        launch_testbed("signup" if task == "qa-signup" else "shop")
    elif task == "chrome-prefs":
        sh("pm clear com.android.chrome")
    elif task == "clock-settings":
        sh("pm clear com.google.android.deskclock")
    elif task == "contacts-favorite":
        delete_contacts(MINA)
        insert_contact(MINA, MINA_PHONE)
        sh("am force-stop com.google.android.contacts")
    elif task == "settings-text":
        clean(task)
    elif task == "files-receipt":
        clean(task)
        sh(f"echo {shlex.quote(RECEIPT_BODY)} > {DOWNLOAD}/{RECEIPT}; echo {shlex.quote(NOTE_BODY)} > {DOWNLOAD}/{NOTE}")
        for name in (RECEIPT, NOTE):
            sh(f"am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d file://{DOWNLOAD}/{name}")
        sh("am force-stop com.google.android.documentsui")


def clean(task):
    if task in ("relay-code", "log-code"):
        delete_contacts("Locker 7" if task == "relay-code" else "Locker 9")
        sh(f"am force-stop {TESTBED}; run-as {TESTBED} rm -f files/relay_code")
        if task == "log-code":
            remove_record()
    elif task == "messages-pin-archive":
        reset_threads()
    elif task == "photos-crop":
        sh("rm -f /sdcard/Pictures/jobs-harbor*")
        sh("content delete --uri content://media/external/images/media --where \"_display_name like 'jobs-harbor%'\"")
        sh(f"rm -f {BASELINE}-photos")
    elif task == "wakelock-restrict":
        sh(f"cmd appops reset {TESTBED}; am force-stop {TESTBED}; rm -f {BASELINE}-ignored")
    elif task in ("qa-signup", "qa-shop"):
        sh(f"am force-stop {TESTBED}")
    elif task == "chrome-prefs":
        sh("pm clear com.android.chrome")
    elif task == "clock-settings":
        sh("pm clear com.google.android.deskclock")
    elif task == "contacts-favorite":
        delete_contacts(MINA)
        sh("am force-stop com.google.android.contacts")
    elif task == "settings-text":
        sh("settings put secure font_weight_adjustment 0; settings put secure high_text_contrast_enabled 0; am force-stop com.android.settings")
    elif task == "files-receipt":
        sh(f"rm -rf {DOWNLOAD}/Receipts {DOWNLOAD}/{RECEIPT} {DOWNLOAD}/{NOTE}")
        sh(f"content delete --uri content://media/external/file --where \"_display_name in ('{RECEIPT}','{NOTE}','Receipts')\"")
        sh("am force-stop com.google.android.documentsui")


def main(argv):
    verb, task = argv
    try:
        if verb == "check":
            bad = CHECKS[task]()
            print("\n".join(bad))
            return 1 if bad else 0
        {"seed": seed, "clean": clean, "purge": lambda _: purge_messages()}[verb](task)
        return 0
    except Unresolved as why:
        print(f"unresolved: {why}", file=sys.stdout if verb == "check" else sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
