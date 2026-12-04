//! Test personas (decisions D536, D1122): fixed, local identities that fill the `{{blanks}}` of a saved run, or the
//! fields of the form on screen, so one run meets the names and values that break forms. Nothing here is random, asks
//! a model or reaches the network.

/// The blanks every persona defines, in the order `--help` lists them.
pub const BLANKS: [&str; 12] = [
    "name", "first", "last", "email", "phone", "username", "birthday", "address", "city", "zip",
    "company", "bio",
];

/// Names that hold a secret. A persona gives none of them as a blank, and a replay refuses to fill one from a
/// persona.
pub const SECRET_LIKE: [&str; 7] = [
    "password", "passcode", "pin", "otp", "secret", "token", "code",
];

pub struct Persona {
    pub name: &'static str,
    pub about: &'static str,
    pub values: [&'static str; BLANKS.len()],
    /// What `set --persona` types into a password field, as a secret.
    pub password: &'static str,
}

pub const PERSONAS: [Persona; 5] = [
    Persona {
        name: "edge-unicode",
        about: "accents, a CJK name, an apostrophe and a plus in the email, an emoji sequence",
        values: [
            "Zoë Łukasiewicz-Çelik 山田",
            "Zoë",
            "Łukasiewicz-Çelik",
            "jürgen.o'brien+tag@example.com",
            "+49 (0)151 234 5678",
            "zoë_山田",
            "1990-12-31",
            "Straße 5, 80331 München",
            "Zürich",
            "80331",
            "Åkesson & Søn AB",
            "Café ☕ naïve résumé — “quotes” 😀 👩🏽‍💻",
        ],
        password: "Pd-Zoë-ß-9!pw",
    },
    Persona {
        name: "rtl-arabic",
        about: "right-to-left Arabic text with Arabic-Indic digits and a mixed-direction line",
        values: [
            "محمد الفاسي",
            "محمد",
            "الفاسي",
            "mohammed.alfassi@example.com",
            "+٩٦٦ ٥٠ ١٢٣ ٤٥٦٧",
            "محمد_88",
            "1990-12-31",
            "شارع الملك فهد 12",
            "الرياض",
            "١٢٣٤٥",
            "شركة الأمل",
            "مرحبا بالعالم — hello مختلط 123",
        ],
        password: "Pd-Rtl-مرور-7!",
    },
    Persona {
        name: "long-names",
        about: "values at and past the lengths forms plan for",
        values: [
            "Bartholomew-Maximilian-Alexander-Christopher Wolfeschlegelsteinhausenbergerdorff-Vandenberghe-Montgomery-Featherstonehaugh",
            "Bartholomew-Maximilian-Alexander-Christopher",
            "Wolfeschlegelsteinhausenbergerdorff-Vandenberghe-Montgomery-Featherstonehaugh",
            "a.very.long.local.part.of.sixty.four.characters.is.used.here.ok@subdomain.example-company.org",
            "+44 20 7946 0958 ext. 123456789",
            "bartholomew_maximilian_alexander",
            "1990-12-31",
            "Flat 12B, The Old Royal Naval College Cottages, Llanfairpwllgwyngyllgogerychwyrndrobwllllantysiliogogogoch Road, Anglesey",
            "Llanfairpwllgwyngyllgogerychwyrndrobwllllantysiliogogogoch",
            "99999-9999-9999",
            "The International Association of Extraordinarily Long Company Names and Associated Holdings Limited",
            "This biography keeps going well past the length any sign-up form planned for. This biography keeps going well past the length any sign-up form planned for. This biography keeps going well past the length any sign-up form planned for. This biography keeps going well past the length any sign-up form planned for. This biography keeps going well past the length any sign-up form planned for.",
        ],
        password: "Pd-Long-password-Long-password-Long-password-Long-password-Long-password-1!",
    },
    Persona {
        name: "leap-day",
        about: "a birthday on 29 February",
        values: [
            "Leap Day",
            "Leap",
            "Day",
            "leap.day+0229@example.com",
            "+1 555 0229",
            "feb29",
            "2000-02-29",
            "29 Leap Street",
            "Leapfrog",
            "02290",
            "Quadrennial Ltd",
            "Born on a leap day: 29 February 2000.",
        ],
        password: "Pd-Leap-0229-pw!",
    },
    Persona {
        name: "invalid-email",
        about: "an email address no form should accept",
        values: [
            "Ivy Invalid",
            "Ivy",
            "Invalid",
            "user@@example..com",
            "+1 555 0100",
            "ivy_invalid",
            "1990-12-31",
            "1 Nowhere Road",
            "Nowhere",
            "00000",
            "Nothing Ltd",
            "An address with two at signs and two dots in a row.",
        ],
        password: "Pd-Invalid-0100-pw!",
    },
];

pub fn get(name: &str) -> Option<&'static Persona> {
    PERSONAS.iter().find(|p| p.name == name)
}

pub fn names() -> String {
    PERSONAS
        .iter()
        .map(|p| p.name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The blank, or `password`, that a form field asks for, going by its label and then its id: `None` unless the words
/// plainly say so, since a wrong value in a field is worse than an empty one.
pub fn blank_for(label: Option<&str>, id: Option<&str>, secure: bool) -> Option<&'static str> {
    let id = id.map(|id| id.rsplit(['/', ':']).next().unwrap_or(id));
    let named = [label, id]
        .into_iter()
        .flatten()
        .map(words)
        .filter(|w| !w.is_empty());
    let mut said = false;
    for words in named {
        said = true;
        let has = |w: &str| words.iter().any(|own| own == w);
        if secure {
            return (!["pin", "otp", "code", "cvv", "cvc"].iter().any(|w| has(w)))
                .then_some("password");
        }
        if let Some(blank) = asked(&words) {
            return Some(blank);
        }
    }
    (secure && !said).then_some("password")
}

/// `emailAddress`, `Email address*` and `email_address` are all `email`, `address`.
fn words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut lower = false;
    for c in text.chars() {
        if (!c.is_alphanumeric() || (c.is_uppercase() && lower)) && !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        if c.is_alphanumeric() {
            word.extend(c.to_lowercase());
        }
        lower = c.is_lowercase();
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn asked(words: &[String]) -> Option<&'static str> {
    let has = |w: &str| words.iter().any(|own| own == w);
    let any = |all: &[&str]| all.iter().any(|w| has(w));
    let pair = |a: &str, b: &str| words.windows(2).any(|w| w[0] == a && w[1] == b);
    let only = |key: &[&str], beside: &[&str]| {
        any(key)
            && words.iter().all(|w| {
                key.contains(&w.as_str())
                    || beside.contains(&w.as_str())
                    || ["your", "enter", "required", "optional", "field", "input"]
                        .contains(&w.as_str())
            })
    };
    if any(&["search", "find", "hint"]) {
        return None;
    }
    if any(&["password", "passwd"]) || pair("pass", "word") {
        return Some("password");
    }
    if any(&["email"]) || pair("e", "mail") {
        return Some("email");
    }
    if any(&["username"]) || pair("user", "name") {
        return Some("username");
    }
    if any(&["company", "organisation", "organization"]) {
        return Some("company");
    }
    if any(&["firstname"]) || pair("first", "name") || pair("given", "name") {
        return Some("first");
    }
    if any(&["lastname", "surname"]) || pair("last", "name") || pair("family", "name") {
        return Some("last");
    }
    if only(
        &["name", "fullname"],
        &["full", "legal", "display", "complete"],
    ) {
        return Some("name");
    }
    if only(
        &["phone", "mobile", "telephone", "tel"],
        &["number", "no", "cell", "contact"],
    ) {
        return Some("phone");
    }
    if any(&["birthday", "birthdate", "dob"]) || pair("birth", "date") || pair("of", "birth") {
        return Some("birthday");
    }
    if any(&["zip", "zipcode", "postcode"]) || pair("postal", "code") || pair("post", "code") {
        return Some("zip");
    }
    if any(&["address", "street"]) {
        let elsewhere = any(&[
            "ip", "mac", "web", "wallet", "2", "3", "apt", "suite", "unit",
        ]);
        return (!elsewhere).then_some("address");
    }
    if any(&["city", "town"]) {
        return Some("city");
    }
    if any(&["bio", "biography"]) || pair("about", "you") {
        return Some("bio");
    }
    None
}

impl Persona {
    /// What the persona gives a blank of [`blank_for`].
    pub fn value(&self, blank: &str) -> Option<&'static str> {
        if blank == "password" {
            return Some(self.password);
        }
        let at = BLANKS.iter().position(|b| *b == blank)?;
        Some(self.values[at])
    }

    /// The blank and its value, for each blank the persona defines.
    pub fn vars(&self) -> Vec<(String, String)> {
        BLANKS
            .iter()
            .zip(self.values)
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_is_filled_only_when_its_words_plainly_ask() {
        for (label, blank) in [
            ("Full name", Some("name")),
            ("Name*", Some("name")),
            ("Your name (optional)", Some("name")),
            ("firstName", Some("first")),
            ("Family name", Some("last")),
            ("E-mail", Some("email")),
            ("Email address", Some("email")),
            ("User name", Some("username")),
            ("Mobile number", Some("phone")),
            ("Date of birth", Some("birthday")),
            ("Street address", Some("address")),
            ("Address line 2", None),
            ("IP address", None),
            ("Town / City", Some("city")),
            ("ZIP code", Some("zip")),
            ("Postal code", Some("zip")),
            ("Company name", Some("company")),
            ("About you", Some("bio")),
            ("Password", Some("password")),
            ("Name on card", None),
            ("Card number", None),
            ("Promo code", None),
            ("Search by name", None),
            ("Password hint", None),
            ("Phone model", None),
        ] {
            assert_eq!(blank_for(Some(label), None, false), blank, "{label}");
        }
        assert_eq!(
            blank_for(None, Some("com.example:id/emailInput"), false),
            Some("email")
        );
        assert_eq!(
            blank_for(Some("you@example"), Some("last_name"), false),
            Some("last")
        );
        assert_eq!(blank_for(Some("Confirm it"), None, true), Some("password"));
        assert_eq!(blank_for(None, None, true), Some("password"));
        assert_eq!(blank_for(Some("PIN"), None, true), None);
        assert_eq!(blank_for(None, None, false), None);
    }

    #[test]
    fn every_persona_fills_every_blank_and_none_is_secret() {
        for p in &PERSONAS {
            assert_eq!(p.vars().len(), BLANKS.len(), "{}", p.name);
            assert!(p.values.iter().all(|v| !v.is_empty()), "{}", p.name);
            assert!(
                p.password.len() >= 8 && !p.values.contains(&p.password),
                "{}",
                p.name
            );
        }
        assert!(BLANKS.iter().all(|b| !SECRET_LIKE.contains(b)));
    }

    #[test]
    fn the_names_are_unique_and_a_lookup_finds_each() {
        for p in &PERSONAS {
            assert_eq!(get(p.name).map(|f| f.name), Some(p.name));
        }
        assert!(get("nobody").is_none());
        assert_eq!(names().split(", ").count(), 5);
    }

    #[test]
    fn each_persona_has_the_edge_it_is_named_for() {
        let value = |who: &str, blank: &str| {
            let p = get(who).unwrap();
            p.values[BLANKS.iter().position(|b| *b == blank).unwrap()]
        };
        assert!(!value("edge-unicode", "name").is_ascii());
        assert!(
            value("rtl-arabic", "name")
                .chars()
                .any(|c| ('\u{0600}'..='\u{06FF}').contains(&c))
        );
        let email = value("long-names", "email");
        assert!(email.split('@').next().unwrap().len() <= 64 && email.len() > 80);
        assert!(value("long-names", "bio").len() >= 300);
        assert_eq!(&value("leap-day", "birthday")[5..], "02-29");
        assert!(value("invalid-email", "email").contains("@@"));
    }
}
