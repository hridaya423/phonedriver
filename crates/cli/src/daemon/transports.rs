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
    members: Vec<Link>,
    live: Vec<String>,
    via: Option<String>,
    silent: Option<String>,
}

impl Phone {
    fn holds(&self, name: &str) -> bool {
        self.members.iter().any(|(n, _)| n == name)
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
    opened: HashMap<String, String>,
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

    /// Takes in one look at the connections. A connection leaves its device when it now reaches another one: it says
    /// something else about itself, or a new connection of that name is shown not to be one of the others.
    pub fn learn(&self, live: &Live, proofs: Vec<Proof>) {
        let mut kept = self.kept();
        let said: HashMap<&str, (&Link, &Identity)> = live
            .iter()
            .filter_map(|(link, i)| Some((link.0.as_str(), (link, i.as_ref()?))))
            .collect();
        for p in proofs.iter().filter(|p| !p.same) {
            kept.refuted.insert(pair(&p.a, &p.b));
        }
        let refuted = kept.refuted.clone();
        kept.phones.retain_mut(|phone| {
            let unchanged: Vec<Link> = phone
                .members
                .iter()
                .filter(|m| live.iter().any(|(link, _)| link == *m))
                .cloned()
                .collect();
            let mut named_gone = false;
            phone.members.retain_mut(|member| {
                let Some((link, identity)) = said.get(member.0.as_str()) else {
                    return true;
                };
                let another = **identity != phone.identity
                    || unchanged
                        .iter()
                        .any(|u| u.0 != member.0 && refuted.contains(&pair(u, link)));
                if another {
                    named_gone |= member.0 == phone.id;
                    return false;
                }
                if unchanged.iter().all(|u| u.0 == member.0) {
                    *member = (*link).clone();
                }
                if !unchanged.contains(link) && phone.silent.as_ref() == Some(&member.0) {
                    phone.silent = None;
                }
                true
            });
            !named_gone
        });
        for p in proofs.into_iter().filter(|p| p.same) {
            let Some((_, identity)) = said.get(p.a.0.as_str()) else {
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
                    live: Vec::new(),
                    silent: None,
                    via: kept
                        .used
                        .iter()
                        .find(|u| **u == p.a.0 || **u == p.b.0)
                        .cloned(),
                }
            });
            let merged: Vec<Link> = ours.flat_map(|q| q.members).collect();
            for link in merged.into_iter().chain([p.a, p.b]) {
                phone.members.retain(|m| m.0 != link.0);
                phone.members.push(link);
            }
            kept.phones.push(phone);
        }
        for phone in &mut kept.phones {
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

    pub fn known(&self, name: &str) -> bool {
        self.kept().phones.iter().any(|p| p.holds(name))
    }

    pub fn aliases(&self) -> Vec<(String, Vec<String>)> {
        self.kept()
            .phones
            .iter()
            .map(|p| {
                let others = p.members.iter().filter(|m| m.0 != p.id);
                (p.id.clone(), others.map(|m| m.0.clone()).collect())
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
        self.kept().opened.get(id).cloned()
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

    /// `way` of the phone `name` stopped answering: it is the last to be tried until a new connection of its name.
    pub fn silenced(&self, name: &str, way: &str) {
        let mut kept = self.kept();
        if let Some(p) = kept.phones.iter_mut().find(|p| p.id == name) {
            p.silent = Some(way.to_string());
        }
    }

    /// The device or lane `id` of the phone `name` was opened over `way`.
    pub fn opened(&self, id: &str, name: &str, way: &str) {
        let mut kept = self.kept();
        if !kept.used.iter().any(|u| u == way) {
            kept.used.push(way.to_string());
        }
        kept.opened.insert(id.to_string(), way.to_string());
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
        phones.opened("android:A1", "A1", "A1");
        phones.opened("android:A1+a", "A1", "192.168.1.20:5555");
        assert_eq!(phones.via("android:A1").as_deref(), Some("A1"));
        assert_eq!(
            phones.via("android:A1+a").as_deref(),
            Some("192.168.1.20:5555")
        );
    }
}
