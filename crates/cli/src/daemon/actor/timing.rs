use super::*;

pub const LEASE_TTL: Duration = Duration::from_secs(600);
/// A session of command lines gives the device to another session once it has been idle this long. A person tries
/// `phonedriver snapshot` in a terminal and then starts an agent: with the 10 minute lease the agent was refused
/// ("leased by session default") until the person ran `phonedriver release` (seen in an agent run, 2026-11-12).
/// The device stays connected, so the terminal's next command is not a cold start.
pub const TERMINAL_HOLD: Duration = Duration::from_secs(30);
/// Around a tap, frames are read whole even inside what moves by itself (D153): a control drawn over a video can
/// change its look and nothing the tree shows. A 48 dp target is about this far across from its middle.
pub(super) const TOUCH_RADIUS: f32 = 32.0;
pub(super) const SETTING_LINES: usize = 12;
pub(super) const AUDIT_LINES: usize = 20;
pub(super) const LOGS_SINCE_S: u64 = 60;
pub(super) const VPN_POLL: Duration = Duration::from_secs(1);
pub(super) const CRASH_WATCH_WAIT: Duration = Duration::from_secs(5);
pub(super) const NOTICE_POLL: Duration = Duration::from_secs(1);
pub(super) const NOTICES_LISTED: u32 = 20;
/// How far before a wait began a notification may have been posted and still be the answer to the session's last
/// action.
pub(super) const NOTICE_LOOK_BACK: Duration = Duration::from_secs(120);
pub(super) const LOG_LINE_CHARS: usize = 400;
/// Added to an action's own time when its crash log is read, for the action's preparation before the clock started.
pub(in crate::daemon) const CRASH_MARGIN: Duration = Duration::from_secs(2);
/// The taps in a row after which nothing was drawn, on different elements, that make a Simulator suspect (D246).
pub(super) const UNTOUCHED_TAPS: usize = 3;
pub(super) const SETTING_LINES_OF_MANY: usize = 4;
pub(super) const SETTING_SCREENS_NEAR: usize = 4;
pub(super) const SCREEN_WAIT: Duration = Duration::from_secs(3);
/// How long a launch waits for the app to draw something to read or tap. A Flutter debug build logged its first screen
/// 3.7 to 6.2 s after a cold start on the API 37 emulator (guest load about 6), past `SCREEN_WAIT` (D281).
pub(super) const LAUNCH_DRAW_WAIT: Duration = Duration::from_secs(10);
/// How long `hide-keyboard` waits for the keyboard's window to leave the tree. On the API 37 emulator at load 6 the
/// screen went quiet 330 ms after `back` and the app saw the keyboard go about 700 ms after it (Flutter testbed).
pub(super) const KEYBOARD_GONE_WAIT: Duration = Duration::from_secs(2);

/// How long a focused text field with no keyboard window in the tree is given to show one: the test iPhone's runner
/// listed none for up to a second after a `type` into a field with the keyboard up.
pub(super) const KEYBOARD_APPEARS_WAIT: Duration = Duration::from_millis(1500);

/// How long after a read first lists the keyboard its screen is still moving: a tap sent 260 ms after such a read
/// reached the tab bar, which the keyboard was still lifting, and the tab did not change (2 of 60 runs).
pub(super) const KEYBOARD_SETTLE: Duration = Duration::from_millis(450);
/// About 2,000 tokens: a mobile Wikipedia article with its sections closed is 6,086 characters.
pub(super) const PAGE_CHARS: usize = 8000;
/// A page puts a label and its value on separate lines: Wikipedia's "Born" is followed by the birth name, then the date.
pub(super) const GREP_LINES_AFTER: usize = 2;
pub(super) const KEYGUARD_WAIT: Duration = Duration::from_millis(1000);
/// System UI was back in 2 s on a quiet emulator; one restarted for an ANR under load took longer.
pub(super) const ASSUMED_LOCK_WAIT: Duration = Duration::from_secs(20);
pub(super) const ASSUMED_LOCK: &str =
    "System UI restarted, and Android reports a lock screen until it is back";
pub(super) const WAIT_DEBOUNCE: Duration = Duration::from_millis(100);
/// Typed text is already in the field when the call returns (the paste waits for it), so unlike after a tap there is
/// no effect still to come: the first-change wait and the quiet period after it are short.
pub(super) const TYPED_QUIET: Duration = Duration::from_millis(150);
/// A tree read that starts this long after the last significant frame can already show where the screen ended up.
pub(super) const READ_LAG: Duration = Duration::from_millis(120);
/// With no frame yet, the tree is read this long after the action to see whether the screen changed without one.
/// A shorter first-change window (typed text) is already over before a read says more than the text just typed.
pub(super) const FIRST_READ_MIN_WINDOW: Duration = Duration::from_millis(400);
pub(super) const FIRST_READ: Duration = Duration::from_millis(100);
pub(super) const TOGGLE_WAIT: Duration = Duration::from_secs(3);
/// How long a tap on a control with a state of its own waits for the state to show, when the screen after it does not.
pub(super) const CONFIRM_WAIT: Duration = Duration::from_secs(1);
pub(super) const MAX_CHECKBOXES: usize = 16;
pub(super) const TREE_STEP: Duration = Duration::from_millis(100);
/// How long a target the agent saw is waited for while the tree still holds it in its place but marks it as not
/// visible to the user. An API 37 emulator under load did so to the fields at the bottom while a keyboard slid in,
/// for about a second, before it listed the keyboard.
pub(super) const HIDDEN_WAIT: Duration = Duration::from_secs(3);
/// How long a settle about to say `no change` waits for frames the device says it presented and the video has not
/// delivered (decision D284). On the API 37 emulator under load, such frames arrived up to 5 s late; this many
/// seconds covered tap 33 of the second pass's trace, and past it the reply says the video is behind.
pub(super) const PRESENTED_WAIT: Duration = Duration::from_secs(2);
pub(super) const FOCUS_FOLLOW_WAIT: Duration = Duration::from_secs(5);
pub(super) const FOCUS_KEYBOARD_WAIT: Duration = Duration::from_millis(1200);

/// A web field this many times wider after its focus tap means the page zoomed in on it. Safari on iOS does that for
/// an input whose font is under 16 px, and WebKit then reports frames that taps miss.
pub(super) const PAGE_ZOOMED: f32 = 1.3;

/// How many text fields a `not_focused` error names.
pub(super) const NOT_FOCUSED_FIELDS: usize = 5;

/// A `no_app` error lists every installed app when there are at most this many, so the agent need not call `apps`
/// next.
pub(super) const NO_APP_LIST: usize = 40;

/// How many of them it names, the apps the person installed before the system's: a Simulator has about 40, and the
/// system posters in it are no use to an agent that asked for a missing app.
pub(super) const NO_APP_SHOWN: usize = 12;

/// How many drags `type` makes to bring back a field the keyboard pushed out of its list.
pub(super) const BRING_BACK_DRAGS: u32 = 4;

/// How long a replayed step waits for the kind of screen it was saved on before it is refused. Android goes on
/// reporting a page that slides in as a window short of one edge after the settle is over, and that reads as a
/// dialog: 16 of 40 replays of plain Settings steps stopped on it, and none of 64 that waited (issue #53).
pub(super) const SCREEN_KIND_WAIT: Duration = Duration::from_secs(1);
pub(super) const TREE_STABLE_WAIT: Duration = Duration::from_secs(1);
pub(super) const LOADING_WAIT: Duration = Duration::from_secs(4);
/// How long the look between two fields of a `set` stays open after a switch it toggled. Android's permission prompt
/// is displayed 0.93 to 1.19 s after the tap that asks for it (5 of 5, API 37 emulator), after that tap's settle ended
/// at about 0.5 s, so the look that followed the settle saw the form and the prompt took the next field's tap (D196).
pub(super) const LATE_PROMPT_WAIT: Duration = Duration::from_secs(1);
/// How long a reply waits for a tree that lists elements. A read right after an app starts can list none (observed
/// on the first launch after a daemon restart: a header and no lines), and the reply must carry the screen.
pub(super) const CONTENT_WAIT: Duration = Duration::from_secs(2);
/// The same in an app that listed nothing for all of it before. A read between two activities is empty for about
/// 350 ms (API 37).
pub(super) const DRAWN_WAIT: Duration = Duration::from_millis(400);
/// How long the tree must hold still before a reply lists content that arrived late, and how long the reply waits for
/// that: the app's first frames of a sheet can come, then none for longer than the settle's quiet while it builds the
/// rest, and the title is in the tree before the button (D361).
pub(super) const CONTENT_HELD: Duration = Duration::from_millis(400);
/// How long a sliding window is given to land before a touch on it. A page took 170 ms from its first whole read on an
/// Honor X8.
pub(super) const SLIDE_LANDS: Duration = Duration::from_millis(600);
pub(super) const SLIDE_LOOK: Duration = Duration::from_millis(10);
pub(super) const CONTENT_HELD_CAP: Duration = Duration::from_millis(1500);
/// How long a reply waits for a web view's page to reach the tree, on a device whose pages lag their web views
/// (`Device::web_page_lags`). The runner's first read after the testbed's web tab opened held the web view with
/// nothing readable in it, and the page 675 ms later (iOS 26.5 Simulator, D277).
pub(super) const WEB_PAGE_WAIT: Duration = Duration::from_secs(3);
/// The line a reply ends with when its web view had no readable text after `WEB_PAGE_WAIT`: true of a page still
/// loading and of a page that is one picture, which never gets text (decision D283).
pub(super) const WEB_VIEW_UNREADABLE: &str = "\nthe web view has no readable text: its page may be loading or a picture; snapshot again or take a screenshot";
/// Chrome exposes a web field's new text to accessibility up to a second after the page shows it (Domino's checkout,
/// keys typed in a batch, API 37 emulator).
/// How long an opened link may take to put its page in the tree before the reply goes out with what is there.
pub(super) const PAGE_WAIT: Duration = Duration::from_secs(5);
pub(super) const WEB_TEXT_WAIT: Duration = Duration::from_millis(1500);
/// Observed in Photos on the API 37 tablet emulator, 3 of 3 opens of the editor: the reply listed "Cancel edits" and
/// "Save copy" only, and the tabs reached the tree 0.2 to 0.5 s later. On the first open after a boot the screen
/// was one progress indicator for longer than `LOADING_WAIT`, so such a screen gets `SPINNER_WAIT` more. In three benchmark runs the agent then spent two to
/// four calls (screenshot, snapshot, wait) to see the editor.
pub(super) const BARE_WAIT: Duration = Duration::from_millis(1200);
pub(super) const SPINNER_WAIT: Duration = Duration::from_secs(4);
pub(super) const FOCUS_WAIT: Duration = Duration::from_secs(1);
pub(super) const FOCUS_STEP: Duration = Duration::from_millis(30);
/// An app a tap opens takes the screen over about a second, and until then the accessibility service can still name
/// the old one with its field focused: the testbed went inactive 11 ms after a tap that opened Settings on an iOS
/// 26.5 Simulator, and to the background 800 ms after one on an iPhone 13 Pro Max (decision D891).
pub(super) const LEFT_SHOWS: Duration = Duration::from_secs(1);
/// Observed in Clock's city search on the API 37 emulators: the suggestions reached the tree 300 to 600 ms after the
/// text did, the reply showed the field and "Clear text" only, and the agent took a snapshot after every city.
pub(super) const SEARCH_WAIT: Duration = Duration::from_millis(1500);
pub(super) const WEB_VIEW_WAIT: Duration = Duration::from_secs(10);
pub(super) const LEAVE_WAIT: Duration = Duration::from_millis(2500);
pub(super) const SPRINGBOARD: &str = "com.apple.springboard";
/// The view id of the `Updating...` text on the screen System UI puts over an app it has just updated (API 37).
pub(super) const UPDATE_SCREEN: &str = "com.android.systemui:id/package_update_text";
/// That screen stayed about 2 s after `adb install -r` returned on the API 37 emulator.
pub(super) const UPDATE_WAIT: Duration = Duration::from_secs(5);
/// Observed on the API 37 emulator, bench task files-new-folder: Files was launched twice, the launcher was still in
/// front 2.8 s and 3.0 s later, and Files came to the front about 7 s after the second launch. Each reply said "it may
/// have quit at start", and the agent spent four more calls on `am start` and `dumpsys` to find it.
pub(super) const LATE_START_WAIT: Duration = Duration::from_secs(6);
pub(super) const LATE_START_STEP: Duration = Duration::from_millis(250);
pub(super) const KEYBOARD_STAYED: &str =
    ", and enter left the keyboard up (`press hide-keyboard` closes it)";
/// Decision D319: an app gives the keyboard 2.5 s to answer each key, then handles the key itself and handles it again
/// when the keyboard answers.
pub(super) const KEY_TWICE: &str =
    " · the keyboard was slow to answer: this key may have arrived twice";
pub(super) const TEXT_TWICE: &str =
    " · the keyboard was slow to answer: the text may have arrived twice";
/// Observed on the API 37 tablet emulator: the first "Add alarm" tap after a cold Clock launch opened its time picker
/// after more than 500 ms, so the reply said "no change" while the dialog was on its way, and the agent tapped again.
pub(super) const COLD_APP_WINDOW: Duration = Duration::from_secs(30);
pub(super) const COLD_CHANGE_WAIT: Duration = Duration::from_millis(2000);
/// How long a tap whose frames changed but whose elements did not waits for a page that starts late.
pub(super) const LATE_PAGE_WAIT: Duration = Duration::from_millis(600);
/// How long a Simulator tap that drew only its press waits for what the app shows late. The testbed's sheet that
/// rises 1000 ms after its button's tap was answered `no change` at 260 to 282 ms, 10 of 10 (iPhone 17 Pro, iOS 26.5;
/// issue #74: a React Native sheet that opened after the reply).
pub(super) const PRESSED_LATE_WAIT: Duration = Duration::from_millis(1000);
/// How long a Simulator launch of the app already in front waits for a change: as long as a tap on a control that
/// drew nothing (decisions D258, D293).
pub(super) const IN_FRONT_LAUNCH_WAIT: Duration = Duration::from_millis(1250);
/// All the reads a reply makes after its settle, together: each wait below has its own limit, and a spinner that
/// became a web view that never filled ran three of them end to end for 16 s.
pub(super) const REPORT_WAIT: Duration = WEB_VIEW_WAIT;
