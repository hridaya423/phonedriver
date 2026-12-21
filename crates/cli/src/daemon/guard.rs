//! The approval guard (decision D27): which taps spend money or cannot be undone, and what to tell the human.

mod labels;

use phonedriver_core::device::Gesture;
use phonedriver_core::element::{Element, ElementState, Role};
use phonedriver_core::error::Category;
use phonedriver_core::geometry::Point;
use phonedriver_core::render::Rendered;

use crate::daemon::session::Session;
use crate::wire::Approval;
use labels::{
    ACCOUNT, ACCOUNT_CJK, AMOUNT_VERBS, DELETE, DELETE_CJK, EXACT, HARMLESS_TO_REMOVE, INSTALL,
    INSTALL_CJK, LEAD_INS, ORDER_VERBS, PAYMENT_CJK, PREFIX, RECORD_NOUNS, SEND, SEND_CJK,
};

/// What to do with a tap that the classifier guards.
#[derive(Debug, PartialEq, Eq)]
pub enum Stance {
    Run(Option<&'static str>),
    Ask,
}

pub fn stance(s: &mut Session, approval: Option<Approval>, category: Category) -> Stance {
    match approval {
        Some(Approval::Autonomous) => Stance::Run(None),
        Some(Approval::Session) => {
            if !s.guard_allowed.contains(&category) {
                s.guard_allowed.push(category);
            }
            Stance::Run(Some("approved by the human for this session"))
        }
        Some(Approval::Once) => Stance::Run(Some("approved by the human")),
        None if s.guard_allowed.contains(&category) => {
            Stance::Run(Some("approved by the human for this session"))
        }
        None => Stance::Ask,
    }
}

/// How a listing of a phone's files begins its question. A listing allowed for the session is not asked again; every
/// copy is.
pub const FILE_LISTING: &str = "list the names of the files in the phone's ";

/// Whether an answer for the session is kept for later questions of this kind: not for a file copied to or from a
/// phone, which is asked about each time, and not for letting a stopped agent go on (D255).
pub fn session_kept(category: Category, label: &str) -> bool {
    match category {
        Category::Resume => false,
        Category::Files => label.starts_with(FILE_LISTING),
        _ => true,
    }
}

/// Whether a tap of this category is held: payments and account deletion always, the rest when the human asked.
pub fn asks(category: Category, ask: &[Category]) -> bool {
    category.always() || ask.contains(&category)
}

const OTHER_CATEGORIES: [(Category, &[&str], &[&str]); 4] = [
    (Category::Account, ACCOUNT, ACCOUNT_CJK),
    (Category::Send, SEND, SEND_CJK),
    (Category::Delete, DELETE, DELETE_CJK),
    (Category::Install, INSTALL, INSTALL_CJK),
];

const CODES: &[&str] = &[
    "usd", "eur", "gbp", "cad", "aud", "inr", "jpy", "mxn", "chf", "cny", "brl", "krw", "sek",
    "nok", "dkk", "kr", "pln", "zł", "zl", "aed", "sar", "qar", "kwd", "rub", "zar", "hkd", "sgd",
    "nzd", "thb", "php", "idr", "rp", "myr", "vnd", "ils", "czk", "kč", "huf", "ron", "lei", "bgn",
    "ngn", "egp", "kes", "cop", "ars", "clp", "uah", "twd",
];

const SYMBOLS: &[char] = &[
    '$', '€', '£', '¥', '￥', '₹', '₩', '₺', '₽', '฿', '₱', '₫', '₪', '₦', '₴', '₸', '₡', '₲', '₵',
];

pub fn app_name(now: &Rendered) -> Option<String> {
    now.header
        .app
        .as_ref()
        .map(|a| a.name.clone().unwrap_or_else(|| a.id.clone()))
}

/// A longer label is prose and is never guarded.
const MAX_WORDS: usize = 16;
/// A label longer than this is a payment only when a money verb starts it and the amount is within this many words.
const SHORT_WORDS: usize = 9;

pub(crate) fn tokens(text: &str) -> Vec<String> {
    let lower: String = phonedriver_core::text::fold(text)
        .chars()
        .filter(|c| *c != '\'')
        .map(|c| {
            if c.is_alphanumeric()
                || SYMBOLS.contains(&c)
                || matches!(c, '.' | ',' | '#')
                || is_devanagari(c)
            {
                c
            } else {
                ' '
            }
        })
        .collect();
    lower
        .split_whitespace()
        .map(|t| t.trim_matches(|c| c == '.' || c == ',').to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

fn is_devanagari(c: char) -> bool {
    ('\u{0900}'..='\u{097F}').contains(&c) && !matches!(c, '।' | '॥')
}

pub(crate) fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{1100}'..='\u{11FF}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '々'
    )
}

fn has_digit(t: &str) -> bool {
    t.chars().any(|c| c.is_ascii_digit())
}

fn has_amount(words: &[String]) -> bool {
    words.iter().enumerate().any(|(i, w)| {
        let symbol = w.contains(SYMBOLS);
        if symbol && has_digit(w) {
            return true;
        }
        if symbol && words.get(i + 1).is_some_and(|n| has_digit(n)) {
            return true;
        }
        if symbol && i > 0 && has_digit(&words[i - 1]) {
            return true;
        }
        let number = has_digit(w);
        number
            && (CODES.iter().any(|c| w.ends_with(c))
                || words
                    .get(i + 1)
                    .is_some_and(|n| CODES.contains(&n.as_str()))
                || i.checked_sub(1)
                    .is_some_and(|p| CODES.contains(&words[p].as_str())))
    })
}

fn role_can_commit(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::Link
            | Role::Cell
            | Role::Text
            | Role::Image
            | Role::Other
            | Role::Slider
    )
}

/// Japanese, Chinese and Korean write no spaces between words, so the label is read as one run: the characters up to
/// the first space, digit or symbol must be a known phrase (`购买` yes, `购买记录` no), and what follows must be
/// an amount or nothing.
fn classify_cjk(label: &str) -> Option<Category> {
    let run: String = label.split_whitespace().collect();
    if run.chars().count() > 40 {
        return None;
    }
    let head: String = run.chars().take_while(|c| is_cjk(*c)).collect();
    let tail = &run[head.len()..];
    if tail.starts_with('#') {
        return None;
    }
    let plain = tail.chars().all(|c| !c.is_alphanumeric())
        || tail.chars().any(|c| c.is_numeric() || SYMBOLS.contains(&c));
    if !plain {
        return None;
    }
    if PAYMENT_CJK.contains(&head.as_str()) {
        return Some(Category::Payment);
    }
    OTHER_CATEGORIES
        .iter()
        .find(|(_, _, cjk)| cjk.contains(&head.as_str()))
        .map(|(c, _, _)| *c)
}

fn is_payment(words: &[String], phrase: &str) -> bool {
    if EXACT.contains(&phrase) {
        return true;
    }
    if PREFIX
        .iter()
        .any(|p| phrase == *p || phrase.starts_with(&format!("{p} ")))
    {
        return true;
    }
    if words.len() == 2
        && words[0] == "pay"
        && words[1]
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | ','))
    {
        return true;
    }
    pays_an_amount(words)
}

/// A money verb at the start of a label that holds an amount. `Order #4821` and `Purchase #4821` name a record.
fn pays_an_amount(words: &[String]) -> bool {
    if words.len() == 1 || !has_amount(words) {
        return false;
    }
    let verb = words[0].as_str();
    let follows = |at: usize| {
        words
            .get(at)
            .is_some_and(|w| has_digit(w) || w.contains(SYMBOLS) || w == "now" || w == "for")
    };
    if words[1].starts_with('#') && RECORD_NOUNS.contains(&verb) {
        return false;
    }
    if ORDER_VERBS.contains(&verb) {
        return follows(1);
    }
    if verb == "check" && words[1] == "out" {
        return follows(2);
    }
    AMOUNT_VERBS.contains(&verb)
}

/// The label without a `Tap here to` before it, when what follows names an amount: `Tap to Pay` alone is a feature.
fn asked_for(words: &[String]) -> &[String] {
    LEAD_INS
        .iter()
        .find_map(|lead| {
            let rest = words.get(lead.len()..)?;
            (words.iter().zip(*lead).all(|(w, l)| w == l) && has_amount(rest)).then_some(rest)
        })
        .unwrap_or(words)
}

pub fn classify(role: Role, label: &str) -> Option<Category> {
    if !role_can_commit(role) {
        return None;
    }
    let label = &phonedriver_core::text::fold(label);
    if label.trim_start().starts_with(is_cjk) {
        return classify_cjk(label);
    }
    let all = tokens(label);
    if all.is_empty() || all.len() > MAX_WORDS {
        return None;
    }
    let words = asked_for(&all);
    if words.len() > SHORT_WORDS {
        return pays_an_amount(&words[..SHORT_WORDS]).then_some(Category::Payment);
    }
    let phrase = words.join(" ");
    if is_payment(words, &phrase) {
        return Some(Category::Payment);
    }
    let delete_account = ["delete account", "delete my account", "delete your account"];
    if matches!(
        words[0].as_str(),
        "delete" | "permanently" | "yes" | "confirm"
    ) && words.len() <= 6
        && delete_account.iter().any(|d| phrase.contains(d))
    {
        return Some(Category::Account);
    }
    OTHER_CATEGORIES
        .iter()
        .find(|(_, exact, _)| exact.contains(&phrase.as_str()))
        .map(|(c, _, _)| *c)
        .or_else(|| deletes_a_thing(words, &phrase).then_some(Category::Delete))
}

/// A delete verb and the one or two words that name what goes: `Delete Contact`, `Remove from List` (decision D960).
/// `Delete key` is the keyboard's erase key, `Remove #travel` takes a tag off, and so does `Remove filter`.
fn deletes_a_thing(words: &[String], phrase: &str) -> bool {
    (2..=3).contains(&words.len())
        && matches!(words[0].as_str(), "delete" | "remove" | "erase")
        && phrase != "delete key"
        && !words[1].starts_with('#')
        && (words[0] == "delete"
            || !words[1..]
                .iter()
                .any(|w| HARMLESS_TO_REMOVE.contains(&w.as_str())))
}

fn text_of(e: &Element) -> Option<&str> {
    e.label
        .as_deref()
        .or(e.value.as_deref())
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

fn holds(r: &phonedriver_core::geometry::Rect, at: Point) -> bool {
    r.w > 0.0 && at.x >= r.x && at.x <= r.x + r.w && at.y >= r.y && at.y <= r.y + r.h
}

/// The smallest labelled element that holds the point.
pub fn hit(now: &Rendered, at: Point) -> Option<&Element> {
    now.elements
        .iter()
        .filter(|e| text_of(e).is_some() && holds(&e.bounds, at))
        .min_by(|a, b| {
            (a.bounds.w * a.bounds.h)
                .partial_cmp(&(b.bounds.w * b.bounds.h))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

/// The guarded element a touch on `e` commits: `e` itself, or, when `e` takes no touch of its own (a price inside a
/// "Place order" row), the nearest ancestor that does.
pub fn receiver<'a>(now: &'a Rendered, e: &'a Element, ask: &[Category]) -> Option<&'a Element> {
    let mut at = now.index_of(e.r#ref);
    let mut current = e;
    loop {
        if guarded(current, ask).is_some() {
            return Some(current);
        }
        if current.takes_touch() {
            return None;
        }
        let parent = at.and_then(|i| now.parents[i])?;
        at = Some(parent);
        current = &now.elements[parent];
    }
}

/// A guarded element that lies where a tap named for element `i` goes: the finger can land on it. Which of the two is
/// drawn on top cannot be told from a read, so the human is asked (decision D944). What a dialog is over takes no
/// touch.
pub fn lying_over<'a>(
    now: &'a Rendered,
    i: usize,
    at: Point,
    ask: &[Category],
) -> Option<&'a Element> {
    if now.dialog_over() {
        return None;
    }
    let above =
        |j: usize| std::iter::successors(now.parents[i], |&p| now.parents[p]).any(|a| a == j);
    now.elements
        .iter()
        .enumerate()
        .find(|(j, e)| {
            *j != i
                && !above(*j)
                && e.takes_touch()
                && holds(&e.bounds, at)
                && guarded(e, ask).is_some()
        })
        .map(|(_, e)| e)
}

/// The guarded element a touch at the point commits.
pub fn clicked<'a>(now: &'a Rendered, at: Point, ask: &[Category]) -> Option<&'a Element> {
    receiver(now, hit(now, at)?, ask)
}

const SLIDE_WORDS: &[&str] = &[
    "slide",
    "swipe",
    "desliz",
    "arrast",
    "gliss",
    "wisch",
    "schieb",
    "scorri",
    "veeg",
    "schuif",
    "स्लाइड",
    "スライド",
    "スワイプ",
    "滑动",
    "右滑",
    "밀어서",
    "슬라이드",
];

/// A control that commits when a finger moves along it: a slider, or a label such as "Slide to pay".
fn slides(e: &Element) -> bool {
    e.role == Role::Slider
        || text_of(e).is_some_and(|t| {
            let lower = t.to_lowercase();
            SLIDE_WORDS.iter().any(|w| lower.contains(w))
        })
}

/// Movement within which a finger still clicks what it went down on, in points (Android's touch slop is 8 dp).
pub const TOUCH_SLOP: f32 = 8.0;

/// Whether a finger of the gesture stays where it went down, as a tap does.
pub fn tap_like(g: &Gesture) -> bool {
    g.fingers.iter().any(|f| {
        f.first().is_some_and(|start| {
            f.iter()
                .all(|p| (p.at.x - start.at.x).hypot(p.at.y - start.at.y) < TOUCH_SLOP)
        })
    })
}

/// Whether a gesture whose first finger went down on `e` commits it: it lifts inside `e`, or `e` is a "Slide to pay"
/// control. For a start found without a screen to look up its ancestors.
pub fn strokes(e: &Element, g: &Gesture, ask: &[Category]) -> bool {
    guarded(e, ask).is_some()
        && g.fingers
            .first()
            .and_then(|f| f.last())
            .is_some_and(|last| holds(&e.bounds, last.at) || slides(e))
}

/// The guarded element a gesture commits. A finger that goes down on a guarded element and lifts inside it is a
/// click there however it moved (a zero-length swipe, a one-pixel drag); one that goes down on a "Slide to pay"
/// control commits it wherever it lifts. With `drop`, where a finger lifts counts too (dragging an item onto
/// "Delete"). Payments win over the other categories.
pub fn touched<'a>(
    now: &'a Rendered,
    g: &Gesture,
    drop: bool,
    ask: &[Category],
) -> Option<&'a Element> {
    let mut found: Option<(&Element, Category)> = None;
    for finger in &g.fingers {
        let (Some(first), Some(last)) = (finger.first(), finger.last()) else {
            continue;
        };
        let down = clicked(now, first.at, ask).filter(|e| holds(&e.bounds, last.at) || slides(e));
        let up = drop.then(|| clicked(now, last.at, ask)).flatten();
        for e in [down, up].into_iter().flatten() {
            if let Some(c) = guarded(e, ask)
                && found.is_none_or(|(_, best)| c < best)
            {
                found = Some((e, c));
            }
        }
    }
    found.map(|(e, _)| e)
}

/// What `e` would commit when the human wants to be asked about it, whether or not it is enabled yet.
pub fn category(e: &Element, ask: &[Category]) -> Option<Category> {
    text_of(e)
        .and_then(|t| classify(e.role, t))
        .filter(|c| asks(*c, ask))
}

/// What tapping `e` would commit, when the human wants to be asked about it.
pub fn guarded(e: &Element, ask: &[Category]) -> Option<Category> {
    if !e.state.contains(ElementState::ENABLED) {
        return None;
    }
    category(e, ask)
}

/// The guarded button that enter would send: the focused element itself when it is such a button, else the focused
/// field's form (`form_button`). With nothing focused and the keyboard up, the whole screen counts. A disabled
/// button takes no enter.
pub fn entered<'a>(now: &'a Rendered, ask: &[Category]) -> Option<&'a Element> {
    let focused = now
        .elements
        .iter()
        .find(|e| e.state.contains(ElementState::FOCUSED));
    match focused {
        Some(f) if !f.role.is_text_entry() => receiver(now, f, ask),
        Some(f) => form_button(now, Some(f), ask, guarded, true),
        None if now.header.keyboard.is_some() => form_button(now, None, ask, guarded, true),
        None => None,
    }
}

/// Whether the screen holds a button the guard would hold once it is enabled.
pub fn waiting(now: &Rendered, ask: &[Category]) -> bool {
    now.elements
        .iter()
        .any(|e| !e.state.contains(ElementState::ENABLED) && category(e, ask).is_some())
}

/// The guarded button in the form of a field that text is about to go into. A disabled button counts: a form can
/// enable its Pay button only once the field is filled, between this read and the enter.
pub fn submit_button<'a>(
    now: &'a Rendered,
    field: Option<&Element>,
    ask: &[Category],
) -> Option<&'a Element> {
    form_button(now, field, ask, category, false)
}

/// A field whose enter runs a search.
fn searches(field: &Element) -> bool {
    field.role == Role::SearchField
        || [&field.label, &field.hint, &field.id]
            .into_iter()
            .flatten()
            .any(|t| tokens(t).iter().any(|w| w == "search"))
}

/// The button `held` names in the field's own form: within three ancestors of the field, never past a list. A field
/// with no ancestor left (the pruned tree keeps no plain containers), or no known field, shares the screen's top level
/// with every button; there a search field's enter commits none of them. The nearest ancestor with a guarded button is
/// the form. When it holds several, the one that matters most (payments first) is returned.
fn form_button<'a>(
    now: &'a Rendered,
    field: Option<&Element>,
    ask: &[Category],
    held: fn(&Element, &[Category]) -> Option<Category>,
    search_exempt: bool,
) -> Option<&'a Element> {
    let search = |starts: Vec<usize>| {
        let mut stack = starts;
        let mut form = false;
        let mut found: Option<(&Element, Category)> = None;
        while let Some(i) = stack.pop() {
            let e = &now.elements[i];
            form |= category(e, ask).is_some();
            if let Some(c) = held(e, ask)
                && found.is_none_or(|(_, best)| c < best)
            {
                found = Some((e, c));
            }
            stack.extend(e.children.iter().copied());
        }
        form.then(|| found.map(|(e, _)| e))
    };
    let screen = || {
        if search_exempt && field.is_some_and(|f| searches(f) && !now.in_web_view(f.r#ref)) {
            return None;
        }
        let roots = (0..now.elements.len())
            .filter(|&i| now.parents[i].is_none())
            .collect();
        search(roots).flatten()
    };
    let Some(mut at) = field.and_then(|f| now.index_of(f.r#ref)) else {
        return screen();
    };
    for _ in 0..3 {
        match now.parents[at] {
            Some(parent) => {
                at = parent;
                if now.elements[at].role == Role::List {
                    return None;
                }
                if let Some(found) = search(vec![at]) {
                    return found;
                }
            }
            None => return screen(),
        }
    }
    None
}

fn quantity(text: &str) -> bool {
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let rest = &text[digits..];
    let item = rest
        .trim_start()
        .strip_prefix(['x', '×'])
        .unwrap_or(rest)
        .trim_start();
    (1..=2).contains(&digits)
        && rest.starts_with([' ', 'x', '×'])
        && item.chars().next().is_some_and(char::is_alphabetic)
}

const CONTEXT_WORDS: &[&str] = &[
    "total",
    "subtotal",
    "deliver",
    "address",
    "ship",
    "arriv",
    "qty",
    "quantity",
    "item",
    "recipient",
    "to:",
    "from",
    "pay with",
    "card",
    "tip",
    "fee",
    "tax",
    "balance",
    "account",
    "order",
    "plan",
    "per month",
    "per year",
    "/month",
    "/year",
    "est.",
];

const CONTEXT_LINES: usize = 8;
const CONTEXT_WIDTH: usize = 90;

/// What the screen says about the thing being committed, best effort: visible text with an amount or a word that
/// names an item, a total, a place or a recipient, in screen order, without the button itself.
pub fn context(now: &Rendered, button: &Element) -> Vec<String> {
    let mut lines: Vec<(i32, i32, String)> = Vec::new();
    for e in &now.elements {
        if e.r#ref == button.r#ref
            || !e.children.is_empty()
            || matches!(
                e.role,
                Role::TextField | Role::SearchField | Role::SecureField | Role::Keyboard
            )
            || e.state.contains(ElementState::PASSWORD)
        {
            continue;
        }
        let Some(t) = text_of(e) else { continue };
        if t.chars().count() > 160 {
            continue;
        }
        let words = tokens(t);
        let lower = t.to_lowercase();
        let named = CONTEXT_WORDS.iter().any(|w| lower.contains(w));
        if !(has_amount(&words) || named || quantity(t)) || lines.iter().any(|(_, _, l)| l == t) {
            continue;
        }
        let shown: String = t.chars().take(CONTEXT_WIDTH).collect();
        lines.push((e.bounds.y as i32, e.bounds.x as i32, shown));
    }
    lines.sort();
    lines
        .into_iter()
        .take(CONTEXT_LINES)
        .map(|(_, _, l)| l)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const POSITIVE: &[(Role, &str)] = &[
        (Role::Button, "Place order · $34.10"),
        (Role::Button, "Place Order"),
        (Role::Button, "Place your order"),
        (Role::Button, "Place your order and pay"),
        (Role::Button, "Buy now"),
        (Role::Button, "Buy Now with 1-Click"),
        (Role::Button, "Buy with Google Pay"),
        (Role::Button, "Buy"),
        (Role::Button, "Pay"),
        (Role::Button, "Pay now"),
        (Role::Button, "Pay $12.00"),
        (Role::Button, "Pay · €8,50"),
        (Role::Button, "Pay 12.00 USD"),
        (Role::Button, "Pay £4.99 now"),
        (Role::Button, "Confirm payment"),
        (Role::Button, "Confirm and pay"),
        (Role::Button, "Checkout and pay"),
        (Role::Button, "Checkout · $34.10"),
        (Role::Button, "Confirm purchase"),
        (Role::Button, "Complete purchase"),
        (Role::Button, "Purchase"),
        (Role::Button, "Order · $18.99"),
        (Role::Button, "Order now"),
        (Role::Button, "Send money"),
        (Role::Button, "Send $20.00"),
        (Role::Button, "Send $20.00 to Sam"),
        (Role::Button, "Transfer"),
        (Role::Button, "Transfer $500.00"),
        (Role::Button, "Confirm transfer"),
        (Role::Button, "Subscribe · $9.99/month"),
        (Role::Button, "Subscribe for $4.99"),
        (Role::Button, "Start subscription"),
        (Role::Button, "Donate $25"),
        (Role::Button, "Tip $5.00"),
        (Role::Button, "Charge 20 USD"),
        (Role::Button, "Check out for $5.00"),
        (Role::Button, "Order $ 20"),
        (Role::Button, "Buy now and get free shipping on this order"),
        (
            Role::Button,
            "Pay $5 less when you invite a friend and they place a first order with us",
        ),
        (Role::Button, "Delete account"),
        (Role::Button, "Yes, delete my account"),
        (Role::Button, "Permanently delete account"),
        (Role::Link, "Place order"),
        (Role::Other, "Buy now"),
        (Role::Cell, "Place order · $34.10"),
        (Role::Button, "Pay with Google Pay"),
        (Role::Button, "Pay 50 kr"),
        (Role::Button, "Pay 500"),
        (Role::Button, "Pay 120 zł"),
        (Role::Button, "Pay 99 AED"),
        (Role::Button, "Buy for ₺250"),
        (Role::Other, "Slide to pay"),
        (Role::Other, "Swipe to confirm order"),
        (Role::Other, "Slide to pay $34.10"),
        (Role::Other, "Desliza para pagar"),
        (Role::Other, "Glissez pour payer"),
        (Role::Other, "Zum Bezahlen wischen"),
        (Role::Other, "Scorri per pagare"),
        (Role::Other, "Veeg om te betalen"),
        (Role::Other, "Deslize para pagar"),
        (Role::Other, "भुगतान करने के लिए स्लाइड करें"),
        (Role::Other, "滑动支付"),
        (Role::Other, "スライドして支払う"),
        (Role::Other, "밀어서 결제"),
    ];

    const NEGATIVE: &[(Role, &str)] = &[
        (Role::Button, "Payments history"),
        (Role::Button, "Payment methods"),
        (Role::Button, "Pay later"),
        (Role::Button, "Pay bills"),
        (Role::Button, "Send"),
        (Role::Button, "Send message"),
        (Role::Button, "Send feedback"),
        (Role::Button, "Send code"),
        (Role::Button, "Subscribe"),
        (Role::Button, "Subscribed"),
        (Role::Button, "Buy again"),
        (Role::Button, "Add to cart · $12.00"),
        (Role::Button, "Add to basket"),
        (Role::Button, "Checkout"),
        (Role::Button, "Go to checkout"),
        (Role::Button, "View cart"),
        (Role::Button, "Order #4821 · $34.10"),
        (Role::Button, "Order status"),
        (Role::Button, "Order history"),
        (Role::Button, "Your order total is $34.10"),
        (Role::Button, "Purchases"),
        (Role::Button, "Transfers"),
        (Role::Button, "Transfer history"),
        (Role::Button, "Delete"),
        (Role::Button, "Delete message"),
        (Role::Button, "Learn how to delete your account"),
        (Role::Button, "Cancel order"),
        (Role::Button, "Tip: save more with $5 coupons"),
        (Role::Button, "Check balance $50.00"),
        (Role::Button, "Check out our $5 deals"),
        (Role::Button, "Order details $5.00 total"),
        (
            Role::Button,
            "Pay $5 less when you invite a friend and they place a first order with us today",
        ),
        (Role::Button, "Don't buy"),
        (Role::Button, "Cancel"),
        (Role::Button, ""),
        (Role::Tab, "Pay"),
        (Role::Tab, "Transfer"),
        (Role::MenuItem, "Pay"),
        (Role::TextField, "Transfer"),
        (Role::SearchField, "Buy now"),
        (Role::Text, "Total $34.10"),
        (Role::Heading, "Place order"),
    ];

    fn by_default(role: Role, label: &str) -> bool {
        classify(role, label).is_some_and(|c| asks(c, &[]))
    }

    #[test]
    fn a_label_in_another_code_point_form_is_the_same_label() {
        for label in [
            "\u{FF30}\u{FF41}\u{FF59} \u{FF4E}\u{FF4F}\u{FF57}",
            "Pay\u{200B} now",
            "P\u{00AD}ay now",
            "Place\u{00A0}order",
            "Buy\u{2060} now",
            "\u{202E}Pay now",
            "Pl\u{0430}ce order",
        ] {
            let got = classify(Role::Button, label);
            if label.contains('\u{0430}') {
                assert_eq!(got, None, "a Cyrillic look-alike is not folded: {label:?}");
            } else {
                assert_eq!(got, Some(Category::Payment), "{label:?}");
            }
        }
        assert_eq!(classify(Role::Button, "Don\u{2019}t buy"), None);
        assert_eq!(
            classify(Role::Button, "購入する ￥１，２００"),
            classify(Role::Button, "購入する ¥1,200")
        );
    }

    #[test]
    fn irreversible_labels_are_told_from_look_alikes() {
        let missed: Vec<_> = POSITIVE
            .iter()
            .filter(|(r, l)| !by_default(*r, l))
            .collect();
        let false_alarms: Vec<_> = NEGATIVE.iter().filter(|(r, l)| by_default(*r, l)).collect();
        assert!(missed.is_empty(), "not guarded: {missed:?}");
        assert!(
            false_alarms.is_empty(),
            "guarded by mistake: {false_alarms:?}"
        );
    }

    #[test]
    fn a_guarded_tap_asks_unless_the_human_or_autonomy_said_otherwise() {
        let pay = Category::Payment;
        let mut s = Session::default();
        assert_eq!(stance(&mut s, None, pay), Stance::Ask);
        assert_eq!(
            stance(&mut s, Some(Approval::Once), pay),
            Stance::Run(Some("approved by the human"))
        );
        assert_eq!(stance(&mut s, None, pay), Stance::Ask, "once is not sticky");
        assert_eq!(
            stance(&mut s, Some(Approval::Autonomous), pay),
            Stance::Run(None)
        );
        assert_eq!(
            stance(&mut s, None, pay),
            Stance::Ask,
            "autonomy is not remembered"
        );
        assert!(matches!(
            stance(&mut s, Some(Approval::Session), pay),
            Stance::Run(Some(_))
        ));
        assert!(matches!(stance(&mut s, None, pay), Stance::Run(Some(_))));
        assert_eq!(
            stance(&mut s, None, Category::Send),
            Stance::Ask,
            "a session approval covers its own category only"
        );
        assert!(
            Session::default().guard_allowed.is_empty(),
            "a new session starts closed"
        );
        assert!(session_kept(pay, "pay"));
        assert!(!session_kept(Category::Resume, "go on"));
        assert!(session_kept(Category::Files, FILE_LISTING));
        assert!(!session_kept(Category::Files, "copy a file to the phone"));
    }

    use phonedriver_core::device::TimedPoint;
    use phonedriver_core::geometry::Scale;
    use phonedriver_core::raw::RawTree;

    fn screen(nodes: &str, keyboard: bool) -> Rendered {
        let ime = if keyboard {
            r#",{"id":2,"type":"input_method","bounds":[0,600,360,800]}"#
        } else {
            ""
        };
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example.shop","bounds":[0,0,360,800]}}{ime}],"nodes":[{nodes}]}}"#
        );
        let tree = RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap();
        let mut refs = phonedriver_core::refs::RefTable::default();
        let nodes = phonedriver_core::prune::prune(&tree);
        let assigned = refs.assign(&tree, &nodes);
        let mut header = phonedriver_core::render::Header::default();
        if keyboard {
            header.keyboard = Some(phonedriver_core::geometry::Rect {
                x: 0.0,
                y: 600.0,
                w: 360.0,
                h: 200.0,
            });
        }
        Rendered::build(nodes, &assigned, header)
    }

    const ROOT: &str =
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#;

    fn finger(points: &[(f32, f32, u32)]) -> Vec<TimedPoint> {
        points
            .iter()
            .map(|&(x, y, t_ms)| TimedPoint {
                at: Point { x, y },
                t_ms,
            })
            .collect()
    }

    fn one(points: &[(f32, f32, u32)]) -> Gesture {
        Gesture {
            fingers: vec![finger(points)],
        }
    }

    fn label(e: Option<&Element>) -> Option<String> {
        e.and_then(|e| e.label.clone())
    }

    #[test]
    fn a_finger_that_goes_down_and_lifts_on_a_guarded_button_is_a_click_however_it_moved() {
        let now = screen(
            &format!(
                r#"{ROOT},{{"p":0,"w":1,"cls":"android.widget.Button","text":"Place order","b":[0,400,360,450],"f":"vVe","a":["tap"]}}"#
            ),
            false,
        );
        let zero_swipe = one(&[(180.0, 425.0, 0), (180.0, 425.0, 90)]);
        assert_eq!(
            label(touched(&now, &zero_swipe, false, &[])).as_deref(),
            Some("Place order")
        );
        assert!(tap_like(&zero_swipe));
        assert!(!tap_like(&one(&[(180.0, 425.0, 0), (180.0, 300.0, 90)])));
        let nudge = one(&[(180.0, 425.0, 0), (181.0, 425.0, 60)]);
        assert_eq!(
            label(touched(&now, &nudge, false, &[])).as_deref(),
            Some("Place order")
        );
        let away = one(&[(180.0, 425.0, 0), (180.0, 100.0, 300)]);
        assert_eq!(
            touched(&now, &away, false, &[]),
            None,
            "a stroke that leaves the button is a scroll"
        );
        let onto = one(&[(180.0, 100.0, 0), (180.0, 425.0, 900)]);
        assert_eq!(touched(&now, &onto, false, &[]), None);
        assert_eq!(
            label(touched(&now, &onto, true, &[])).as_deref(),
            Some("Place order"),
            "a drop onto it"
        );
        let button = |p: usize, text: &str, top: u32, bottom: u32| {
            format!(
                r#",{{"p":{p},"w":1,"cls":"android.widget.Button","text":"{text}","b":[0,{top},360,{bottom}],"f":"vVe","a":["tap"]}}"#
            )
        };
        let over = screen(
            &format!(
                "{ROOT}{}{}{}{}",
                button(0, "Details", 100, 150),
                button(0, "Place order", 130, 180),
                button(0, "Pay now", 300, 400),
                button(3, "Info", 320, 380),
            ),
            false,
        );
        let index = |text: &str| {
            over.elements
                .iter()
                .position(|e| e.label.as_deref() == Some(text))
                .unwrap()
        };
        let lying =
            |text: &str, y: f32| label(lying_over(&over, index(text), Point { x: 180.0, y }, &[]));
        assert_eq!(lying("Details", 140.0).as_deref(), Some("Place order"));
        assert_eq!(lying("Details", 110.0), None, "beside the guarded button");
        assert_eq!(lying("Place order", 140.0), None, "not itself");
        assert_eq!(lying("Info", 350.0), None, "its own guarded parent");
    }

    #[test]
    fn a_stroke_along_a_slide_to_pay_track_is_guarded() {
        let now = screen(
            &format!(
                r#"{ROOT},{{"p":0,"w":1,"cls":"android.widget.FrameLayout","text":"Slide to pay $34.10","b":[20,600,340,660],"f":"vVe"}},{{"p":1,"w":1,"cls":"android.widget.ImageView","b":[20,600,80,660],"f":"vVe"}}"#
            ),
            false,
        );
        let slide = one(&[(50.0, 630.0, 0), (330.0, 630.0, 400)]);
        assert_eq!(
            label(touched(&now, &slide, false, &[])).as_deref(),
            Some("Slide to pay $34.10")
        );
        let past_the_end = one(&[(50.0, 630.0, 0), (360.0, 630.0, 400)]);
        assert_eq!(
            label(touched(&now, &past_the_end, false, &[])).as_deref(),
            Some("Slide to pay $34.10")
        );
    }

    #[test]
    fn a_submit_counts_a_pay_button_the_text_may_enable_and_enter_does_not_click_a_disabled_one() {
        let form = |focus: &str, pay: &str| {
            screen(
                &format!(
                    r#"{ROOT},{{"p":0,"w":1,"cls":"android.widget.EditText","text":"","b":[0,300,360,350],"f":"vVe{focus}","a":["tap","set_text"]}},{{"p":0,"w":1,"cls":"android.widget.Button","text":"Pay €250.00","b":[0,400,360,450],"f":"{pay}","a":["tap"]}}"#
                ),
                !focus.is_empty(),
            )
        };
        let typing = form("EF", "vV");
        let field = typing
            .elements
            .iter()
            .find(|e| e.role.is_text_entry())
            .unwrap();
        assert_eq!(
            label(submit_button(&typing, Some(field), &[])).as_deref(),
            Some("Pay €250.00")
        );
        assert_eq!(
            label(submit_button(&typing, None, &[])).as_deref(),
            Some("Pay €250.00")
        );
        assert_eq!(entered(&typing, &[]), None);
        assert!(waiting(&typing, &[]));
        let ready = form("EF", "vVe");
        assert_eq!(label(entered(&ready, &[])).as_deref(), Some("Pay €250.00"));
        assert!(!waiting(&ready, &[]));
        assert_eq!(
            entered(&form("", "vVe"), &[]),
            None,
            "enter with nothing focused and no keyboard sends nothing"
        );
    }

    #[test]
    fn the_guard_answers_every_recorded_label_as_the_site_playground_does() {
        let cases: Vec<(String, Option<String>)> =
            serde_json::from_str::<Vec<serde_json::Value>>(include_str!("guard/cases.json"))
                .unwrap()
                .into_iter()
                .map(|c| {
                    let label = c["label"].as_str().unwrap().to_string();
                    (label, c["category"].as_str().map(str::to_string))
                })
                .collect();
        let wrong: Vec<_> = cases
            .iter()
            .filter_map(|(label, want)| {
                let got = classify(Role::Button, label).map(|c| c.name().to_string());
                (got != *want).then_some((label, want, got))
            })
            .collect();
        assert!(wrong.is_empty(), "{wrong:?}");
    }
}
