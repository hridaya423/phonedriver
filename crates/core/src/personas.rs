//! Test personas (decision D536): fixed, local identities that fill the `{{blanks}}` of a saved run, so one run meets the
//! names and values that break forms. Nothing here is random, asks a model or reaches the network.

/// The blanks every persona defines, in the order `--help` lists them.
pub const BLANKS: [&str; 11] = [
    "name", "first", "last", "email", "phone", "username", "birthday", "address", "city",
    "company", "bio",
];

/// Names that hold a secret. A persona defines none of them, and a replay refuses to fill one from a persona.
pub const SECRET_LIKE: [&str; 7] = [
    "password", "passcode", "pin", "otp", "secret", "token", "code",
];

pub struct Persona {
    pub name: &'static str,
    pub about: &'static str,
    pub values: [&'static str; BLANKS.len()],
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
            "Åkesson & Søn AB",
            "Café ☕ naïve résumé — “quotes” 😀 👩🏽‍💻",
        ],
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
            "شركة الأمل",
            "مرحبا بالعالم — hello مختلط 123",
        ],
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
            "The International Association of Extraordinarily Long Company Names and Associated Holdings Limited",
            "This biography keeps going well past the length any sign-up form planned for. This biography keeps going well past the length any sign-up form planned for. This biography keeps going well past the length any sign-up form planned for. This biography keeps going well past the length any sign-up form planned for. This biography keeps going well past the length any sign-up form planned for.",
        ],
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
            "Quadrennial Ltd",
            "Born on a leap day: 29 February 2000.",
        ],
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
            "Nothing Ltd",
            "An address with two at signs and two dots in a row.",
        ],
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

impl Persona {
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
    fn every_persona_fills_every_blank_and_none_is_secret() {
        for p in &PERSONAS {
            assert_eq!(p.vars().len(), BLANKS.len(), "{}", p.name);
            assert!(p.values.iter().all(|v| !v.is_empty()), "{}", p.name);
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
