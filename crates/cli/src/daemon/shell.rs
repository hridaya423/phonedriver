//! What `shell` does around the device's own shell: trimming output for an agent's context, recognising commands that
//! only read, and refusing the few that would hurt a person's physical device (decision D21).

pub const DEFAULT_HEAD: usize = 40;
const LINE_CHARS: usize = 300;

pub struct Tidy {
    pub text: String,
    /// The lines of standard output that `text` holds.
    pub stdout: String,
    /// The lines of standard error that `text` holds.
    pub stderr: String,
    pub omitted: usize,
    /// How many lines `grep` was given and kept none of.
    pub missed: Option<usize>,
}

fn clean(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for n in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&n) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(n) = chars.next() {
                    if n == '\u{7}' {
                        break;
                    }
                    if n == '\u{1b}' {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn lines_of(raw: &str) -> Vec<String> {
    let cleaned = clean(raw);
    let mut lines: Vec<String> = cleaned
        .split('\n')
        .map(|l| {
            let l = l.trim_end_matches('\r');
            let l = l.rsplit('\r').next().unwrap_or(l);
            let l = l.trim_end();
            if l.chars().count() > LINE_CHARS {
                let cut: String = l.chars().take(LINE_CHARS).collect();
                format!("{cut}…")
            } else {
                l.to_string()
            }
        })
        .collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

pub fn matcher(grep: &str) -> impl Fn(&str) -> bool {
    let alternatives: Vec<String> = grep
        .split('|')
        .filter(|a| !a.is_empty())
        .map(str::to_lowercase)
        .collect();
    move |line: &str| {
        let line = line.to_lowercase();
        alternatives.iter().any(|a| line.contains(a.as_str()))
    }
}

/// Standard output, then standard error under a `stderr:` line, with ANSI codes and carriage returns removed, only
/// the lines containing one of the `|`-separated words of `grep` (ignoring case), and at most `head` lines
/// (0 keeps all). `omitted` counts the lines that did not fit.
pub fn tidy(stdout: &str, stderr: &str, grep: Option<&str>, head: usize) -> Tidy {
    let mut out = lines_of(stdout);
    let mut err = lines_of(stderr);
    let mut note = None;
    let mut missed = None;
    if let Some(g) = grep.filter(|g| !g.is_empty()) {
        let keep = matcher(g);
        let total = out.len() + err.len();
        out.retain(|l| keep(l));
        err.retain(|l| keep(l));
        if out.is_empty() && err.is_empty() && total > 0 {
            note = Some(format!("no line of {total} matches \"{g}\""));
            missed = Some(total);
        }
    }
    let room = if head > 0 { head } else { usize::MAX };
    let stdout = out[..out.len().min(room)].join("\n");
    let stderr = err[..err.len().min(room.saturating_sub(out.len() + 1))].join("\n");
    let mut all = out;
    if !err.is_empty() {
        all.push("stderr:".into());
        all.extend(err);
    }
    let mut omitted = 0;
    if head > 0 && all.len() > head {
        omitted = all.len() - head;
        all.truncate(head);
    }
    let mut text = all.join("\n");
    if omitted > 0 {
        text.push_str(&format!(
            "\n… {omitted} more lines (narrow it with grep, or set head to 0 for all)"
        ));
    }
    if let Some(n) = note {
        text = n;
    }
    Tidy {
        text,
        stdout,
        stderr,
        omitted,
        missed,
    }
}

/// The tags of the Android framework whose lines fill an app's log without saying anything about the app.
const FRAMEWORK_TAGS: &[&str] = &[
    "HWUI",
    "Surface",
    "InsetsController",
    "ImeTracker",
    "WindowOnBackDispatcher",
    "CompatChangeReporter",
    "ProfileInstaller",
    "libc",
    "GFXSTREAM",
    "GraphicsEnvironment",
    "nativeloader",
    "DisplayManager",
    "Zygote",
];

fn brief_tag(line: &str) -> Option<(char, &str)> {
    let (priority, rest) = line.split_once('/')?;
    let mut chars = priority.chars();
    let priority = chars.next().filter(|_| chars.next().is_none())?;
    let (tag, after) = rest.split_once('(')?;
    let (pid, _) = after.split_once("): ")?;
    pid.trim()
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then_some((priority, tag.trim_end()))
}

/// An Android `brief` log without the lines the framework wrote below a warning (`I/HWUI`, `D/InsetsController`, the
/// runtime's own tag, ...), and how many they were. Lines of any other shape are kept.
pub fn without_framework(text: &str, package: &str) -> (String, usize) {
    let process = package
        .char_indices()
        .rev()
        .nth(14)
        .map_or(package, |(i, _)| &package[i..]);
    let mut left_out = 0;
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| {
            let framework = brief_tag(line).is_some_and(|(priority, tag)| {
                matches!(priority, 'V' | 'D' | 'I')
                    && (FRAMEWORK_TAGS.contains(&tag) || tag.starts_with("VRI[") || tag == process)
            });
            left_out += usize::from(framework);
            !framework
        })
        .collect();
    (kept.join("\n"), left_out)
}

fn words(segment: &str) -> Vec<String> {
    segment
        .split_whitespace()
        .map(|w| w.trim_matches(['\'', '"', '(', ')', '`']).to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

fn file_name(word: &str) -> &str {
    word.rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(word)
}

fn segments(command: &str) -> Vec<Vec<String>> {
    let spaced = command
        .replace("$(", "\n")
        .replace(['&', '|', ';', '`'], "\n");
    spaced
        .lines()
        .map(words)
        .filter(|w| !w.is_empty())
        .map(|mut w| {
            const WRAPPERS: &[&str] = &[
                "su", "sudo", "0", "2000", "root", "-c", "env", "nohup", "exec", "time", "busybox",
                "toybox", "sh", "bash", "xargs", "eval", "command", "nice",
            ];
            let skip = w
                .iter()
                .take_while(|t| WRAPPERS.contains(&file_name(t)))
                .count();
            w.drain(..skip);
            if let Some(word) = w.first_mut() {
                *word = file_name(word).to_string();
            }
            w
        })
        .filter(|w| !w.is_empty())
        .collect()
}

const PM_READS: &[&str] = &[
    "list",
    "path",
    "dump",
    "resolve-activity",
    "get-install-location",
];

/// The words each part of the command runs, split the way a shell splits them: a quoted `|` or `;` is data, a `$(` or
/// a backtick starts a part of its own, even inside double quotes. `None` when the command cannot be split with
/// certainty (an unclosed quote, `$'…'`), or when a wrapper such as `sh -c` is given a quoted string that holds
/// shell syntax: the commands in it are not looked at.
fn read_segments(command: &str) -> Option<Vec<Vec<String>>> {
    #[derive(PartialEq)]
    enum Quote {
        Off,
        Single,
        Double,
    }
    const WRAPPERS: &[&str] = &[
        "su", "sudo", "0", "2000", "root", "-c", "env", "nohup", "exec", "time", "busybox",
        "toybox", "sh", "bash", "xargs", "eval", "command", "nice",
    ];
    fn syntax(c: char) -> bool {
        matches!(
            c,
            '|' | '&' | ';' | '<' | '>' | '(' | ')' | '$' | '`' | '\n'
        )
    }
    struct Split {
        parts: Vec<Vec<String>>,
        words: Vec<String>,
        word: String,
        open: bool,
        quoted_syntax: bool,
        unread: bool,
    }
    impl Split {
        fn end_word(&mut self) {
            if self.open {
                self.words.push(std::mem::take(&mut self.word));
                self.open = false;
            }
        }
        fn end_part(&mut self) {
            self.end_word();
            let mut words = std::mem::take(&mut self.words);
            let skip = words
                .iter()
                .take_while(|t| WRAPPERS.contains(&file_name(t)))
                .count();
            if skip > 0 && self.quoted_syntax {
                self.unread = true;
            }
            self.quoted_syntax = false;
            words.drain(..skip);
            if let Some(first) = words.first_mut() {
                *first = file_name(first).to_string();
                self.parts.push(words);
            }
        }
        fn push(&mut self, c: char, quoted: bool) {
            self.word.push(c);
            self.open = true;
            self.quoted_syntax |= quoted && syntax(c);
        }
    }
    let chars: Vec<char> = command.chars().collect();
    let mut split = Split {
        parts: Vec::new(),
        words: Vec::new(),
        word: String::new(),
        open: false,
        quoted_syntax: false,
        unread: false,
    };
    let mut quote = Quote::Off;
    let mut inside = 0usize;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match quote {
            Quote::Single if c == '\'' => quote = Quote::Off,
            Quote::Single => split.push(c, true),
            Quote::Double => match c {
                '"' => quote = Quote::Off,
                '\\' => {
                    i += 1;
                    split.push(*chars.get(i)?, true);
                }
                '`' => split.end_part(),
                '$' if next == Some('(') => {
                    split.end_part();
                    inside += 1;
                    i += 1;
                }
                ')' if inside > 0 => {
                    split.end_part();
                    inside -= 1;
                }
                _ => split.push(c, true),
            },
            Quote::Off => match c {
                '\'' => {
                    quote = Quote::Single;
                    split.open = true;
                }
                '"' => {
                    quote = Quote::Double;
                    split.open = true;
                }
                '\\' => {
                    i += 1;
                    split.push(*chars.get(i)?, false);
                }
                '$' if matches!(next, Some('\'' | '"')) => return None,
                '$' if next == Some('(') => {
                    split.end_part();
                    i += 1;
                }
                '\n' | ';' | '&' | '|' | '(' | ')' | '`' => split.end_part(),
                c if c.is_whitespace() => split.end_word(),
                _ => split.push(c, false),
            },
        }
        i += 1;
    }
    if quote != Quote::Off {
        return None;
    }
    split.end_part();
    (!split.unread).then_some(split.parts)
}

/// True when every part of the command only reads state, so the screen cannot have changed and `shell` skips the
/// settle wait. A form that can write, set or run something else is not read-only, so `cmd`, `am`, `content`, `sed`,
/// `dumpsys`, `date`, `sort` and `find` are matched by what they are asked to do, not by their name.
pub fn only_reads(command: &str) -> bool {
    if command.contains('>') {
        return false;
    }
    let Some(parts) = read_segments(command) else {
        return false;
    };
    !parts.is_empty()
        && parts.iter().all(|w| {
            let second = w.get(1).map(String::as_str);
            let third = w.get(2).map(String::as_str);
            let has = |names: &[&str]| w[1..].iter().any(|t| names.contains(&t.as_str()));
            match w[0].as_str() {
                "echo" | "cat" | "ls" | "getprop" | "ps" | "id" | "whoami" | "uname" | "df"
                | "grep" | "head" | "tail" | "wc" | "stat" | "du" | "uptime" | "printenv"
                | "readlink" | "pidof" | "cut" | "true" | "sleep" => true,
                "dumpsys" => !has(&[
                    "set",
                    "unplug",
                    "reset",
                    "--reset",
                    "--enable",
                    "--disable",
                    "--write",
                    "force-idle",
                    "unforce",
                    "step",
                ]),
                "date" => w[1..]
                    .iter()
                    .all(|t| t.starts_with('+') || matches!(t.as_str(), "-u" | "-R")),
                "sort" => !w[1..]
                    .iter()
                    .any(|t| t == "--output" || t.starts_with("--output=") || short_flag(t, 'o')),
                "find" => {
                    !has(FIND_RUNS) && !has(&["-delete", "-fprint", "-fprint0", "-fprintf", "-fls"])
                }
                "defaults" => second == Some("read"),
                "settings" => matches!(second, Some("get" | "list")),
                "pm" => second.is_some_and(|s| PM_READS.contains(&s)),
                "cmd" => match (second, third) {
                    (Some("package"), Some(sub)) => PM_READS.contains(&sub),
                    (Some("appops"), Some("get")) => true,
                    _ => false,
                },
                "am" => {
                    second.is_some_and(|s| s.starts_with("get-"))
                        || (second == Some("stack") && third == Some("list") && w.len() == 3)
                }
                "content" => second == Some("query"),
                "sed" => sed_reads(&w[1..]),
                "logcat" => w.iter().any(|t| t == "-d"),
                "wm" => w.len() == 2 && matches!(second, Some("size" | "density")),
                _ => false,
            }
        })
}

fn short_flag(token: &str, flag: char) -> bool {
    token.starts_with('-') && !token.starts_with("--") && token.contains(flag)
}

/// `sed` with a script that prints or deletes and never writes: no `-i`, no `-f`, no `w`, `e` or `r`, only the
/// commands in `sed_script_reads`.
fn sed_reads(args: &[String]) -> bool {
    let mut scripts = Vec::new();
    let mut positional = Vec::new();
    let mut with_e = false;
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "-e" => match args.next() {
                Some(script) => {
                    with_e = true;
                    scripts.push(script.as_str());
                }
                None => return false,
            },
            f if f.len() > 1
                && f.starts_with('-')
                && f[1..].chars().all(|c| matches!(c, 'n' | 'E' | 'r')) => {}
            f if f.starts_with('-') && f != "-" => return false,
            other => positional.push(other),
        }
    }
    if !with_e {
        match positional.first() {
            Some(script) => scripts.push(script),
            None => return false,
        }
    }
    scripts
        .iter()
        .all(|s| sed_script_reads(s, false) && sed_script_reads(s, true))
}

/// A sed script of addresses and the commands `p d D n N P h H g G x = q Q { } s y`, with the `s` flags
/// `g p i I m M` and a number. A delimiter inside `[...]` ends a pattern for some seds and not for others, so the
/// caller asks for both readings.
fn sed_script_reads(script: &str, brackets: bool) -> bool {
    let c: Vec<char> = script.chars().collect();
    let len = c.len();
    let skip_blank = |mut i: usize| {
        while i < len && matches!(c[i], ' ' | '\t') {
            i += 1;
        }
        i
    };
    let digits = |mut i: usize| {
        while i < len && c[i].is_ascii_digit() {
            i += 1;
        }
        i
    };
    let part = |from: usize, delim: char, brackets: bool| -> Option<usize> {
        let mut i = from;
        while i < len {
            match c[i] {
                '\\' => i += 2,
                '\n' => return None,
                d if d == delim => return Some(i + 1),
                '[' if brackets => {
                    let mut j = i + 1;
                    if c.get(j) == Some(&'^') {
                        j += 1;
                    }
                    if c.get(j) == Some(&']') {
                        j += 1;
                    }
                    while j < len && c[j] != ']' {
                        j += 1;
                    }
                    i = j + 1;
                }
                _ => i += 1,
            }
        }
        None
    };
    let delimiter = |i: usize| {
        c.get(i)
            .copied()
            .filter(|d| !d.is_alphanumeric() && !d.is_whitespace() && !matches!(d, '\\' | ';'))
    };
    let address = |i: usize, second: bool| -> Option<Option<usize>> {
        match c.get(i) {
            Some(d) if d.is_ascii_digit() => {
                let mut j = digits(i);
                if c.get(j) == Some(&'~') {
                    j = digits(j + 1);
                }
                Some(Some(j))
            }
            Some('+' | '~') if second => Some(Some(digits(i + 1))),
            Some('$') => Some(Some(i + 1)),
            Some(&lead @ ('/' | '\\')) => {
                let (delim, from) = if lead == '/' {
                    ('/', i + 1)
                } else {
                    (delimiter(i + 1)?, i + 2)
                };
                let mut j = part(from, delim, brackets)?;
                while matches!(c.get(j), Some('I' | 'M')) {
                    j += 1;
                }
                Some(Some(j))
            }
            _ => Some(None),
        }
    };
    let mut i = 0;
    let mut any = false;
    loop {
        while i < len && (c[i].is_whitespace() || c[i] == ';') {
            i += 1;
        }
        if i == len {
            return any;
        }
        match address(i, false) {
            None => return false,
            Some(Some(j)) => {
                i = skip_blank(j);
                if c.get(i) == Some(&',') {
                    i = skip_blank(i + 1);
                    match address(i, true) {
                        Some(Some(j)) => i = j,
                        _ => return false,
                    }
                }
            }
            Some(None) => {}
        }
        i = skip_blank(i);
        while c.get(i) == Some(&'!') {
            i = skip_blank(i + 1);
        }
        let Some(&command) = c.get(i) else {
            return false;
        };
        i += 1;
        match command {
            'p' | 'd' | 'D' | 'n' | 'N' | 'P' | 'h' | 'H' | 'g' | 'G' | 'x' | '=' | '}' => {}
            '{' => {
                any = true;
                continue;
            }
            'q' | 'Q' => i = digits(skip_blank(i)),
            's' => {
                let Some(delim) = delimiter(i) else {
                    return false;
                };
                let Some(j) = part(i + 1, delim, brackets) else {
                    return false;
                };
                let Some(mut j) = part(j, delim, false) else {
                    return false;
                };
                while j < len && c[j].is_alphanumeric() {
                    if !(c[j].is_ascii_digit() || matches!(c[j], 'g' | 'p' | 'i' | 'I' | 'm' | 'M'))
                    {
                        return false;
                    }
                    j += 1;
                }
                i = j;
            }
            'y' => {
                let Some(delim) = delimiter(i) else {
                    return false;
                };
                let Some(j) = part(i + 1, delim, false) else {
                    return false;
                };
                let Some(j) = part(j, delim, false) else {
                    return false;
                };
                i = j;
            }
            _ => return false,
        }
        any = true;
        i = skip_blank(i);
        if i < len && !matches!(c[i], ';' | '}' | '\n') {
            return false;
        }
    }
}

macro_rules! refuse {
    ($why:literal) => {
        Some(concat!(
            "refused on a physical device: ",
            $why,
            ". The device belongs to a person; pass force (--force) only if the user asked for exactly this."
        ))
    };
}

const SDCARD_ROOTS: &[&str] = &[
    "",
    "/sdcard",
    "/storage",
    "/storage/emulated",
    "/storage/emulated/0",
    "/storage/self/primary",
    "/mnt/sdcard",
    "/data",
    "/data/data",
    "/data/media",
    "/data/media/0",
    "/data/user",
    "/data/user/0",
];

/// The `find` expressions that run another program on what it found.
const FIND_RUNS: &[&str] = &["-exec", "-execdir", "-ok", "-okdir"];

/// The input sources `input` takes before its command (`input touchscreen tap …`).
const INPUT_SOURCES: &[&str] = &[
    "keyboard",
    "mouse",
    "joystick",
    "touchnavigation",
    "touchpad",
    "trackball",
    "stylus",
    "dpad",
    "gesture",
    "touchscreen",
    "gamepad",
    "rotaryencoder",
];

/// The keys `press` and `button` send (and DPAD_CENTER and NUMPAD_ENTER, which confirm a focused button as Enter
/// does), as Android names them and by number.
const GUARDED_KEYS: &[(&str, &str)] = &[
    ("HOME", "3"),
    ("BACK", "4"),
    ("DPAD_UP", "19"),
    ("DPAD_DOWN", "20"),
    ("DPAD_LEFT", "21"),
    ("DPAD_RIGHT", "22"),
    ("DPAD_CENTER", "23"),
    ("VOLUME_UP", "24"),
    ("VOLUME_DOWN", "25"),
    ("TAB", "61"),
    ("ENTER", "66"),
    ("DEL", "67"),
    ("ESCAPE", "111"),
    ("NUMPAD_ENTER", "160"),
    ("APP_SWITCH", "187"),
    ("SLEEP", "223"),
];

/// Whether an `input` command does what tap, type, swipe, press or button would do with the approval guard
/// watching. A key those cannot send (media keys, the camera) has no guarded route, so it runs.
fn input_has_a_guarded_route(args: &[&str]) -> bool {
    let mut args = args.iter();
    let mut command = None;
    while let Some(a) = args.next() {
        if matches!(*a, "-d" | "--display") {
            args.next();
        } else if !a.starts_with('-') && !INPUT_SOURCES.contains(a) {
            command = Some(*a);
            break;
        }
    }
    match command {
        None => false,
        Some("keyevent" | "keycombination") => args.filter(|a| !a.starts_with('-')).any(|k| {
            let name = k.strip_prefix("KEYCODE_").unwrap_or(k);
            GUARDED_KEYS
                .iter()
                .any(|(n, code)| name == *n || name == *code)
        }),
        Some(_) => true,
    }
}

/// Why a physical device should not run this command, or `None`. `mine` are the packages phonedriver installed there
/// and nobody has installed again since.
pub fn refuse_on_physical(command: &str, mine: &[String]) -> Option<&'static str> {
    if ["MASTER_CLEAR", "FACTORY_RESET", "--wipe_data"]
        .iter()
        .any(|m| command.contains(m))
    {
        return refuse!("it wipes the device (factory reset)");
    }
    for w in segments(command) {
        let rest: Vec<&str> = w[1..].iter().map(String::as_str).collect();
        match w[0].as_str() {
            "input" if input_has_a_guarded_route(&rest) => {
                return refuse!(
                    "`input` sends touches and keys the approval guard does not see; tap, type, swipe, press and button do the same and check what they touch"
                );
            }
            "find"
                if find_deletes(&rest)
                    && find_paths(&rest)
                        .any(|a| SDCARD_ROOTS.contains(&a.trim_end_matches('/'))) =>
            {
                return refuse!(
                    "it deletes or rewrites the user's files from the storage root or /data"
                );
            }
            "am" if rest.iter().any(|a| places_a_call(a)) => {
                return refuse!("a CALL intent dials without a tap");
            }
            "wipe" | "format" | "fastboot" => return refuse!("it wipes or reformats the device"),
            "mkfs" | "newfs_msdos" => return refuse!("it reformats a partition"),
            "dd" if rest.iter().any(|a| a.starts_with("of=/dev/")) => {
                return refuse!("it overwrites a partition");
            }
            "reboot"
                if rest
                    .iter()
                    .any(|a| matches!(*a, "recovery" | "bootloader" | "fastboot" | "sideload")) =>
            {
                return refuse!(
                    "it reboots into recovery or the bootloader, where the device can be wiped"
                );
            }
            "rm" => {
                let recursive = rest.iter().any(|a| {
                    *a == "--recursive"
                        || (a.starts_with('-') && !a.starts_with("--") && a.contains(['r', 'R']))
                });
                let hits_root = rest.iter().filter(|a| !a.starts_with('-')).any(|a| {
                    let p = a.trim_end_matches('*').trim_end_matches('/');
                    SDCARD_ROOTS.contains(&p)
                });
                if recursive && hits_root {
                    return refuse!(
                        "it deletes the user's files recursively from the storage root or /data"
                    );
                }
            }
            first @ ("pm" | "cmd") => {
                let rest = if first == "cmd" {
                    if rest.first() != Some(&"package") {
                        continue;
                    }
                    &rest[1..]
                } else {
                    &rest[..]
                };
                if !matches!(rest.first(), Some(&("uninstall" | "clear"))) {
                    continue;
                }
                let mut args = rest[1..].iter();
                let mut package = None;
                while let Some(a) = args.next() {
                    if matches!(*a, "--user" | "--versionCode") {
                        args.next();
                    } else if !a.starts_with('-') {
                        package = Some(*a);
                        break;
                    }
                }
                if let Some(p) = package
                    && !mine.iter().any(|m| m == p)
                {
                    return refuse!(
                        "phonedriver did not install that package on this physical device, or it was installed again since, so it will not clear or remove it"
                    );
                }
            }
            _ => {}
        }
    }
    None
}

/// The paths a `find` starts from: the words before its first expression, past the options `-H`, `-L`, `-P`,
/// `-D <debug>` and `-O<level>` that come first.
fn find_paths<'a>(args: &'a [&'a str]) -> impl Iterator<Item = &'a str> {
    let mut i = 0;
    while let Some(a) = args.get(i) {
        match *a {
            "-H" | "-L" | "-P" => i += 1,
            "-D" => i += 2,
            o if o.starts_with("-O") => i += 1,
            _ => break,
        }
    }
    args[i.min(args.len())..]
        .iter()
        .copied()
        .take_while(|a| !a.starts_with('-') && !matches!(*a, "!" | "("))
}

/// Whether an intent action dials a number (`CALL_BUTTON` only opens the dialer).
pub fn places_a_call(action: &str) -> bool {
    matches!(
        action,
        "android.intent.action.CALL"
            | "android.intent.action.CALL_PRIVILEGED"
            | "android.intent.action.CALL_EMERGENCY"
    )
}

/// Whether a `find` deletes what it finds: `-delete`, or `-exec` and its kin running `rm`.
fn find_deletes(args: &[&str]) -> bool {
    args.iter().enumerate().any(|(i, a)| {
        *a == "-delete"
            || (FIND_RUNS.contains(a)
                && args
                    .get(i + 1)
                    .is_some_and(|p| p.rsplit('/').next() == Some("rm")))
    })
}

/// The action an Android `intent:` link names (`#Intent;…;action=…;end`), or `None` for another link or one that
/// names none.
pub fn intent_action(url: &str) -> Option<&str> {
    let fragment = url.strip_prefix("intent:")?.split_once("#Intent;")?.1;
    fragment
        .split(';')
        .find_map(|part| part.strip_prefix("action="))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_codes_and_carriage_returns_are_removed() {
        let t = tidy(
            "\u{1b}[1;32mgreen\u{1b}[0m\r\nprogress 10%\rprogress 100%\r\n",
            "",
            None,
            40,
        );
        assert_eq!(t.text, "green\nprogress 100%");
        assert_eq!(t.omitted, 0);
    }

    #[test]
    fn long_output_is_cut_with_a_count_of_what_was_left_out() {
        let out: String = (1..=100).map(|n| format!("line {n}\n")).collect();
        let t = tidy(&out, "", None, 5);
        assert_eq!(t.omitted, 95);
        assert!(t.text.starts_with("line 1\nline 2"));
        assert!(
            t.text
                .ends_with("… 95 more lines (narrow it with grep, or set head to 0 for all)")
        );
        assert_eq!(tidy(&out, "", None, 0).omitted, 0);
    }

    #[test]
    fn grep_keeps_matching_lines_from_both_streams_ignoring_case() {
        let t = tidy(
            "mCurrentFocus=Window{x}\nmOther\n",
            "ERROR focus lost\nfine\n",
            Some("focus|nomatch"),
            40,
        );
        assert_eq!(t.text, "mCurrentFocus=Window{x}\nstderr:\nERROR focus lost");
        let none = tidy("a\nb\n", "", Some("zzz"), 40);
        assert_eq!(none.text, "no line of 2 matches \"zzz\"");
    }

    #[test]
    fn stderr_follows_stdout_under_its_own_line_and_long_lines_are_cut() {
        let t = tidy("ok\n", "bad\n", None, 40);
        assert_eq!(t.text, "ok\nstderr:\nbad");
        let long = "x".repeat(1000);
        assert_eq!(
            tidy(&long, "", None, 40).text.chars().count(),
            LINE_CHARS + 1
        );
    }

    #[test]
    fn reading_commands_are_recognised_and_changing_ones_are_not() {
        for c in [
            "echo hi",
            "settings get system screen_brightness",
            "dumpsys window | grep mCurrentFocus",
            "pm list packages -3",
            "getprop ro.build.version.sdk; id",
            "wm size",
        ] {
            assert!(only_reads(c), "{c}");
        }
        for c in [
            "cmd uimode night yes",
            "settings put system screen_brightness 10",
            "echo hi > /sdcard/a",
            "am start -a android.intent.action.VIEW -d https://example.com",
            "input keyevent 3",
            "wm size 1080x1920",
            "dumpsys window | grep a && input tap 1 1",
        ] {
            assert!(!only_reads(c), "{c}");
        }
    }

    /// The 17 read-only commands the models ran in the 27 runs of 5 December 2026, as written.
    const SEEN_READING: &[&str] = &[
        "find /sdcard -iname '*harbor*'; content query --uri content://media/external/images/media --projection _id:_display_name:relative_path:width:height:is_trashed",
        "content query --uri content://media/external/images/media --projection _id:_display_name:relative_path:width:height:is_trashed",
        "sleep 3; content query --uri content://media/external/images/media --projection _id:_display_name:relative_path:width:height:_size",
        "content query --uri content://media/external/images/media --projection _id:_display_name:relative_path:width:height:is_trashed; dumpsys package com.google.android.apps.photos | grep -E \"READ_MEDIA|EXTERNAL_STORAGE.*granted\"",
        "dumpsys power | grep -A20 -i \"Wake Locks:\"; echo ---; dumpsys batterystats | grep -i -E \"wake ?lock|Wake lock\" | head -60",
        "pm list packages -U | grep -w 'uid:10235'; ps -A -o PID,UID,NAME | grep -w 10717; dumpsys package $(pm list packages -U | grep 'uid:10235$' | head -1 | sed 's/package:\\([^ ]*\\).*/\\1/') | grep -i -E \"versionName|installerPackage|label\"",
        "cmd appops get dev.phonedriver.testbed RUN_ANY_IN_BACKGROUND; am get-standby-bucket dev.phonedriver.testbed; dumpsys power | grep -A5 \"Wake Locks:\"",
        "sleep 20; dumpsys power | grep -A5 \"Wake Locks:\"",
        "pm list packages -U | grep -w \"uid:10235\"; ps -p 8352 -o PID,USER,NAME; dumpsys batterystats | grep -E \"Wake lock u0a[0-9]+\" | head -30",
        "dumpsys power | sed -n '/Wake Locks:/,/Suspend Blockers/p'; echo ----; dumpsys batterystats | grep -iE 'wake ?lock' | head -60",
        "cmd package list packages -U | grep -w 'uid:10235'; ps -p 14621 -o PID,USER,NAME; dumpsys power | grep -i 'jobs:drain'",
        "cmd appops get dev.phonedriver.testbed RUN_ANY_IN_BACKGROUND; dumpsys power | sed -n '/Wake Locks:/,/Suspend Blockers/p'",
    ];

    #[test]
    fn the_commands_the_models_ran_to_read_state_skip_the_settle() {
        for c in SEEN_READING {
            assert!(only_reads(c), "{c}");
        }
    }

    #[test]
    fn the_new_reading_forms_are_exact_and_their_writing_neighbours_still_settle() {
        for c in [
            "content query --uri content://settings/system",
            "cmd appops get com.example",
            "cmd package list packages -3",
            "cmd package resolve-activity --brief com.example",
            "am get-standby-bucket com.example",
            "am get-current-user",
            "am stack list",
            "sed -n '5,10p'",
            "dumpsys window | sed 's/a b/c/g'",
            "dumpsys window | sed -n -e '/a/,/b/{p}'",
            "sed -E 's#a|b#c#'",
            "sed '/x/!d'",
            "sed -n '$p'",
            "sed 'y/abc/xyz/'",
            "sed 2q",
            "sed p /sdcard/f",
            "date +%s",
            "dumpsys battery",
            "sort -n",
        ] {
            assert!(only_reads(c), "{c}");
        }
        for c in [
            "content insert --uri content://settings/system --bind name:s:x",
            "content delete --uri content://media/external/images/media",
            "content update --uri content://settings/system --bind value:s:1",
            "content call --uri content://settings --method PUT_system",
            "content",
            "cmd",
            "cmd appops set com.example RUN_ANY_IN_BACKGROUND deny",
            "cmd appops reset",
            "cmd package install-existing com.example",
            "cmd package uninstall com.example",
            "cmd package",
            "cmd notification post -t x tag hi",
            "am start -a android.settings.APPLICATION_DETAILS_SETTINGS -d package:x",
            "am force-stop com.example",
            "am broadcast -a x",
            "am set-standby-bucket com.example rare",
            "am stack start 0 -a x",
            "am stack",
            "am",
            "sed -i 's/a/b/' /sdcard/f",
            "sed -ni p /sdcard/f",
            "sed --in-place s/a/b/ /sdcard/f",
            "sed -s p /sdcard/a /sdcard/b",
            "sed -f /sdcard/script /sdcard/f",
            "sed -n 'w /sdcard/out'",
            "sed -n '/x/w /sdcard/out'",
            "sed 's/a/b/w /sdcard/out'",
            "sed 's/a/b/e'",
            "sed 's/a/b/ge'",
            "sed e",
            "sed 'e id'",
            "sed 'r /sdcard/f'",
            "sed 'a hi'",
            "sed",
            "sed 's/a/b'",
            "sed 's/[/]/x/'",
            "sed -n '/a/'",
            "sed ';;'",
            "sed 'b end'",
            "sed 'W /sdcard/o'",
            "dumpsys battery set level 5",
            "dumpsys battery unplug",
            "dumpsys battery reset",
            "dumpsys batterystats --reset",
            "dumpsys deviceidle force-idle",
            "date 120612002026",
            "date -s 20261206.120000",
            "sort -o /sdcard/x /sdcard/y",
            "sort -ro /sdcard/x /sdcard/y",
            "find /sdcard -fprint /sdcard/x",
            "find /sdcard -fls /sdcard/x",
            "awk 'BEGIN{system(\"input tap 1 1\")}'",
        ] {
            assert!(!only_reads(c), "{c}");
        }
    }

    /// The `brief` log of the testbed in front, as the p22 log-code run read it on 5 December 2026.
    const TESTBED_LOG: &str = "\
I/PUTB    ( 8929): {\"ev\":\"tab\",\"name\":\"relaylog\"}
D/CompatChangeReporter( 8929): Compat change id reported: 418924588; UID 10235; state: ENABLED
W/HWUI    ( 8929): Unknown dataspace 0
W/libc    ( 8929): Access denied finding property \"vendor.mesa.virtgpu.kumquat\"
D/VRI[MainActivity]( 8929): WindowInsets changed: 2560x1600 statusBars:[0,48,0,0]
I/HWUI    ( 8929): Using FreeType backend (prop=Auto)
I/Surface ( 8929): Creating surface for consumer unnamed-8929-0 with slotExpansion=1 for 64 slots
D/InsetsController( 8929): hide(ime())
I/ImeTracker( 8929): dev.phonedriver.testbed:71ba4309: onCancelled at PHASE_CLIENT_ALREADY_HIDDEN
I/edriver.testbed( 8929): Compiler allocated 5239KB to compile void android.view.ViewRootImpl.performTraversals(long)
D/ProfileInstaller( 8929): Installing profile for dev.phonedriver.testbed
I/GFXSTREAM( 8929): [eglDisplay.cpp(297)] Opening libGLESv2_emulation.so
V/GraphicsEnvironment( 8929): No special selections for ANGLE, returning default driver choice
D/nativeloader( 8929): Load libframework-connectivity-tiramisu-jni.so using APEX ns com_android_tethering: ok
I/DisplayManager( 8929): Choreographer implicitly registered for the refresh rate.
I/Zygote  ( 8929): Process 8929 created for dev.phonedriver.testbed
I/PUTB    ( 8929): {\"ev\":\"pickup_code\",\"code\":\"2354799\"}
E/HWUI    ( 8929): real trouble
E/AndroidRuntime( 8929): FATAL EXCEPTION: main
    at com.example.Main.onClick(Main.kt:12)
I/Checkout( 8929): paid";

    #[test]
    fn framework_lines_below_a_warning_are_left_out_and_counted() {
        let (kept, left_out) = without_framework(TESTBED_LOG, "dev.phonedriver.testbed");
        assert_eq!(left_out, 13, "{kept}");
        let lines: Vec<&str> = kept.lines().collect();
        assert_eq!(
            lines,
            [
                "I/PUTB    ( 8929): {\"ev\":\"tab\",\"name\":\"relaylog\"}",
                "W/HWUI    ( 8929): Unknown dataspace 0",
                "W/libc    ( 8929): Access denied finding property \"vendor.mesa.virtgpu.kumquat\"",
                "I/PUTB    ( 8929): {\"ev\":\"pickup_code\",\"code\":\"2354799\"}",
                "E/HWUI    ( 8929): real trouble",
                "E/AndroidRuntime( 8929): FATAL EXCEPTION: main",
                "    at com.example.Main.onClick(Main.kt:12)",
                "I/Checkout( 8929): paid",
            ]
        );
    }

    #[test]
    fn lines_that_are_not_android_brief_lines_are_all_kept() {
        let text =
            "2026-12-06 10:00:00.1 Df app[12:34] <Notice>: Surface ready\nI/Surface without a pid";
        assert_eq!(
            without_framework(text, "com.example"),
            (text.to_string(), 0)
        );
    }

    #[test]
    fn destructive_commands_are_refused_on_a_physical_device() {
        for c in [
            "rm -rf /sdcard",
            "rm -rf /sdcard/*",
            "rm -fr /data/",
            "su 0 rm -r /storage/emulated/0",
            "pm uninstall com.android.chrome",
            "pm clear --user 0 com.google.android.gm",
            "/system/bin/pm uninstall com.example.other",
            "bash -c \"pm clear com.example.other\"",
            "sh -c 'pm clear com.example.other'",
            "/system/bin/sh -c \"ls; pm uninstall com.example.other\"",
            "cmd package uninstall -k com.example.other",
            "recovery --wipe_data",
            "am broadcast -a android.intent.action.MASTER_CLEAR",
            "reboot recovery",
            "ls; dd if=/dev/zero of=/dev/block/sda",
        ] {
            assert!(refuse_on_physical(c, &["com.mine".into()]).is_some(), "{c}");
        }
    }

    /// The approval guard sees the taps, text and keys phonedriver sends, not the ones `input` sends; a CALL intent
    /// dials without a tap; `find -delete` or `-exec rm` from the storage root empties it.
    #[test]
    fn touches_calls_and_mass_deletes_the_guard_cannot_see_are_refused_on_a_physical_device() {
        for c in [
            "input tap 540 1650",
            "input touchscreen swipe 100 100 100 900",
            "input text 4111111111111111",
            "sh -c 'input keyevent 66'",
            "input keyevent KEYCODE_ENTER",
            "input keyevent --longpress KEYCODE_BACK",
            "dumpsys window | grep a && input tap 1 1",
            "sleep 0 & input tap 540 1650",
            "echo $(input keyevent 66)",
            "echo `input tap 1 1`",
            "echo 1 1 | xargs input tap",
            "eval input tap 1 1",
            "am start -a android.intent.action.CALL -d tel:5551234",
            "am start -a android.intent.action.CALL_PRIVILEGED -d tel:5551234",
        ] {
            assert!(refuse_on_physical(c, &[]).is_some(), "{c}");
        }
        for c in [
            "find /sdcard -delete",
            "find /storage/emulated/0/ -name '*' -delete",
            "find /data -exec rm -rf {} +",
            "find /sdcard -type f -execdir /system/bin/rm {} ;",
            "find -L /sdcard -delete",
            "find -H -D tree -O2 /storage/emulated/0 -name '*' -delete",
        ] {
            assert!(refuse_on_physical(c, &[]).is_some(), "{c}");
            assert!(!only_reads(c), "{c}");
        }
    }

    /// What has no guarded equivalent and can be undone runs: a key `press` cannot send, an install, an intent that
    /// only opens a screen, and `find -exec` with a program that reads.
    #[test]
    fn what_the_guard_has_no_equivalent_for_and_can_be_undone_runs_on_a_physical_device() {
        for c in [
            "input",
            "input keyevent KEYCODE_MEDIA_PLAY_PAUSE",
            "input keyevent 27",
            "input keyevent KEYCODE_WAKEUP",
            "ime list -s",
            "pm install /data/local/tmp/x.apk",
            "pm install-create -S 1000",
            "cmd package install-existing com.example.other",
            "am start -a android.intent.action.VIEW -d https://example.com",
            "am start -a android.settings.WIFI_SETTINGS",
            "am start -a android.intent.action.CALL_BUTTON",
            "logcat -d 2>&1 | grep input",
            "find /sdcard -name '*.jpg' -exec ls -l {} +",
            "find /sdcard/Download -name '*.tmp' -delete",
        ] {
            assert_eq!(refuse_on_physical(c, &[]), None, "{c}");
        }
    }

    #[test]
    fn ordinary_commands_and_phonedriver_installs_pass() {
        let mine = vec!["com.mine".to_string()];
        for c in [
            "rm -rf /sdcard/Download/old",
            "rm /sdcard/a.txt",
            "pm uninstall com.mine",
            "pm clear --user 0 com.mine",
            "/system/bin/pm clear com.mine",
            "sh -c 'pm clear com.mine'",
            "/system/bin/echo pm clear com.other",
            "pm list packages",
            "echo rm -rf /sdcard",
            "cmd uimode night yes",
            "settings put system screen_brightness 10",
        ] {
            assert_eq!(refuse_on_physical(c, &mine), None, "{c}");
        }
    }
}
