//! Which adb connections are one device, and under which id it goes (decisions D817, D818).

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

use phonedriver_android::identity::{Identity, is_network, rank};

pub(super) type Link = (String, Option<u32>);

pub(super) type Live = [(Link, Option<Identity>)];

pub(super) struct Proof {
    pub a: Link,
    pub b: Link,
    pub same: bool,
}

struct Phone {
    id: String,
    identity: Identity,
    /// Connections shown to reach this device, and not gone or taken up again since.
    members: Vec<Link>,
    /// Names that reached it before and have not been shown to since. They name it while they are not listed, and the
    /// id's own name always does.
    past: Vec<String>,
    live: Vec<String>,
    via: Option<String>,
    silent: Option<String>,
}

impl Phone {
    fn holds(&self, name: &str) -> bool {
        self.names().any(|n| n == name)
    }

    fn names(&self) -> impl Iterator<Item = &str> {
        let proven = self.members.iter().map(|(n, _)| n.as_str());
        proven.chain(self.past.iter().map(String::as_str))
    }

    fn unprove(&mut self, name: &str) {
        let before = self.members.len();
        self.members.retain(|m| m.0 != name);
        if self.members.len() != before {
            self.past.push(name.to_string());
        }
        self.live.retain(|w| w != name);
        self.silent.take_if(|s| s == name);
    }

    fn proven(&self, link: &Link) -> bool {
        self.members.contains(link)
    }

    /// The one in use first, and one that stopped answering only when there is no other.
    fn ways(&self) -> Vec<String> {
        let mut ways = self.live.clone();
        if ways.iter().any(|w| Some(w) != self.silent.as_ref()) {
            ways.retain(|w| Some(w) != self.silent.as_ref());
        }
        ways.sort_by_key(|w| (Some(w) != self.via.as_ref(), rank(w), w.clone()));
        ways
    }
}

#[derive(Default)]
struct Kept {
    phones: Vec<Phone>,
    used: Vec<String>,
    /// The connection each device or lane was last opened over, and the boot id it was shown to be then.
    opened: HashMap<String, (String, Option<String>)>,
    refuted: HashSet<(Link, Link)>,
}

#[derive(Default)]
pub(super) struct Phones(Mutex<Kept>);

fn pair(a: &Link, b: &Link) -> (Link, Link) {
    match a <= b {
        true => (a.clone(), b.clone()),
        false => (b.clone(), a.clone()),
    }
}

impl Phones {
    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn unproven(&self, live: &Live) -> Vec<(Link, Link)> {
        let kept = self.kept();
        let mut out = Vec::new();
        for (i, (a, ia)) in live.iter().enumerate() {
            for (b, ib) in &live[i + 1..] {
                let alike = ia.is_some() && ia == ib && (is_network(&a.0) || is_network(&b.0));
                let known = kept.refuted.contains(&pair(a, b))
                    || kept.phones.iter().any(|p| p.proven(a) && p.proven(b));
                if alike && !known {
                    out.push(pair(a, b));
                }
            }
        }
        out
    }

    /// The connection `name` went, or was taken up again: nothing it was shown to be holds until it is shown anew.
    pub fn lost(&self, name: &str) {
        let mut kept = self.kept();
        kept.refuted.retain(|(a, b)| a.0 != name && b.0 != name);
        for phone in &mut kept.phones {
            phone.unprove(name);
        }
    }

    /// Takes in one look at the connections. A name leaves its device when it now reaches another one: it says
    /// something else about itself, or is shown not to be one of the others. A device whose id's name does is
    /// forgotten. A new connection under a member's name is a member only once shown to be.
    pub fn learn(&self, live: &Live, proofs: Vec<Proof>) {
        let mut kept = self.kept();
        let listed: HashMap<&str, &Link> = live.iter().map(|(l, _)| (l.0.as_str(), l)).collect();
        let said: HashMap<&str, &Identity> = live
            .iter()
            .filter_map(|(link, i)| Some((link.0.as_str(), i.as_ref()?)))
            .collect();
        for p in proofs.iter().filter(|p| !p.same) {
            kept.refuted.insert(pair(&p.a, &p.b));
        }
        let refuted = kept.refuted.clone();
        kept.phones.retain_mut(|phone| {
            let unchanged: Vec<Link> = phone
                .members
                .iter()
                .filter(|m| listed.get(m.0.as_str()) == Some(m))
                .cloned()
                .collect();
            let other: Vec<String> = phone
                .names()
                .filter(|name| {
                    let another = said.get(name).is_some_and(|i| **i != phone.identity);
                    let refuted = listed.get(name).is_some_and(|link| {
                        unchanged
                            .iter()
                            .any(|u| u.0 != *name && refuted.contains(&pair(u, link)))
                    });
                    another || refuted
                })
                .map(str::to_string)
                .collect();
            phone.members.retain(|m| !other.contains(&m.0));
            phone.past.retain(|n| !other.contains(n));
            let renewed: Vec<String> = phone
                .members
                .iter()
                .filter(|m| listed.get(m.0.as_str()).is_some_and(|link| *link != *m))
                .map(|m| m.0.clone())
                .collect();
            for name in renewed {
                phone.unprove(&name);
            }
            !other.contains(&phone.id)
        });
        for p in proofs.into_iter().filter(|p| p.same) {
            let Some(identity) = said.get(p.a.0.as_str()) else {
                continue;
            };
            let identity = (*identity).clone();
            let (mut ours, others): (Vec<Phone>, Vec<Phone>) = std::mem::take(&mut kept.phones)
                .into_iter()
                .partition(|q| q.identity == identity && (q.holds(&p.a.0) || q.holds(&p.b.0)));
            kept.phones = others;
            ours.sort_by_key(|q| {
                kept.used
                    .iter()
                    .position(|u| *u == q.id)
                    .unwrap_or(usize::MAX)
            });
            let mut ours = ours.into_iter();
            let mut phone = ours.next().unwrap_or_else(|| {
                let mut names = [&p.a.0, &p.b.0];
                names.sort_by_key(|n| {
                    let used = kept.used.iter().position(|u| u == *n);
                    (used.unwrap_or(usize::MAX), rank(n), n.to_string())
                });
                Phone {
                    id: names[0].clone(),
                    identity: identity.clone(),
                    members: Vec::new(),
                    past: Vec::new(),
                    live: Vec::new(),
                    silent: None,
                    via: kept
                        .used
                        .iter()
                        .find(|u| **u == p.a.0 || **u == p.b.0)
                        .cloned(),
                }
            });
            let mut merged: Vec<Link> = Vec::new();
            for q in ours {
                merged.extend(q.members);
                phone.past.extend(q.past);
            }
            for link in merged.into_iter().chain([p.a, p.b]) {
                phone.members.retain(|m| m.0 != link.0);
                phone.members.push(link);
            }
            let proven: Vec<&String> = phone.members.iter().map(|m| &m.0).collect();
            phone.past.retain(|n| !proven.contains(&n));
            kept.phones.push(phone);
        }
        for phone in &mut kept.phones {
            let id = &phone.id;
            phone
                .past
                .retain(|n| n == id || !said.contains_key(n.as_str()));
            phone.past.sort();
            phone.past.dedup();
            phone.live = live
                .iter()
                .filter(|(link, _)| phone.proven(link))
                .map(|(link, _)| link.0.clone())
                .collect();
        }
    }

    pub fn of(&self, link: &Link) -> Option<String> {
        let kept = self.kept();
        kept.phones
            .iter()
            .find(|p| p.proven(link))
            .map(|p| p.id.clone())
    }

    /// Whether `name` has been a device's, or a device was opened over it.
    pub fn seen(&self, name: &str) -> bool {
        let kept = self.kept();
        kept.used.iter().any(|u| u == name) || kept.phones.iter().any(|p| p.holds(name))
    }

    pub fn known(&self, name: &str) -> bool {
        self.kept().phones.iter().any(|p| p.holds(name))
    }

    pub fn aliases(&self) -> Vec<(String, Vec<String>)> {
        self.kept()
            .phones
            .iter()
            .map(|p| {
                let others = p.names().filter(|n| *n != p.id);
                (p.id.clone(), others.map(str::to_string).collect())
            })
            .collect()
    }

    pub fn ways(&self, id: &str) -> Vec<String> {
        let kept = self.kept();
        kept.phones
            .iter()
            .find(|p| p.id == id)
            .map(Phone::ways)
            .unwrap_or_default()
    }

    pub fn via(&self, id: &str) -> Option<String> {
        self.kept().opened.get(id).map(|o| o.0.clone())
    }

    /// The boot id the device or lane `id` was last opened as.
    pub fn opened_as(&self, id: &str) -> Option<String> {
        self.kept().opened.get(id).and_then(|o| o.1.clone())
    }

    /// The boot id of the running device the phone `name` was shown to be.
    pub fn boot(&self, name: &str) -> Option<String> {
        let kept = self.kept();
        let phone = kept.phones.iter().find(|p| p.id == name);
        phone.map(|p| p.identity.boot.clone())
    }

    /// Every connection proven to be the device `id`, whether or not it is there now.
    pub fn members(&self, id: &str) -> Vec<String> {
        let kept = self.kept();
        kept.phones
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.members.iter().map(|m| m.0.clone()).collect())
            .unwrap_or_default()
    }

    /// Every name the phone `name` has been reached by and has not been seen to leave.
    pub fn names(&self, name: &str) -> Vec<String> {
        let kept = self.kept();
        kept.phones
            .iter()
            .find(|p| p.id == name)
            .map(|p| p.names().map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// `way` of the phone `name` stopped answering: it is the last to be tried until a new connection of its name.
    pub fn silenced(&self, name: &str, way: &str) {
        let mut kept = self.kept();
        if let Some(p) = kept.phones.iter_mut().find(|p| p.id == name) {
            p.silent = Some(way.to_string());
        }
    }

    /// The device or lane `id` of the phone `name` was opened over `way`, as the running device `boot`.
    pub fn opened(&self, id: &str, name: &str, way: &str, boot: Option<String>) {
        let mut kept = self.kept();
        if !kept.used.iter().any(|u| u == way) {
            kept.used.push(way.to_string());
        }
        kept.opened.insert(id.to_string(), (way.to_string(), boot));
        if let Some(p) = kept.phones.iter_mut().find(|p| p.id == name) {
            p.via = Some(way.to_string());
            p.silent.take_if(|silent| silent == way);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_lane_is_open_over_is_not_what_its_phone_is_open_over() {
        let phones = Phones::default();
        phones.opened("android:A1", "A1", "A1", None);
        phones.opened("android:A1+a", "A1", "192.168.1.20:5555", None);
        assert_eq!(phones.via("android:A1").as_deref(), Some("A1"));
        assert_eq!(
            phones.via("android:A1+a").as_deref(),
            Some("192.168.1.20:5555")
        );
    }
}
