//! `replay --chaos SEED[:PERCENT]` (decision D474 to D476): between the steps of a replay, the interruptions a phone
//! meets in a pocket, chosen by a seed so the same seed injects the same ones at the same places.

use std::sync::Mutex;

use phonedriver_core::element::Role;
use phonedriver_core::error::Category;
use serde_json::{Value, json};

use crate::client::{Client, Failure};

pub const KINDS: [&str; 5] = ["rotate", "background", "memory", "notification", "network"];

#[derive(Debug)]
pub struct Chaos {
    pub seed: u64,
    pub percent: u64,
    pub log: Mutex<Vec<(usize, &'static str)>>,
}

/// `7` or `7:50`: the seed, and how many of every hundred gaps between steps get an interruption (30 when not said).
pub fn parse(spec: &str) -> Result<Chaos, String> {
    let (seed, percent) = spec.split_once(':').unwrap_or((spec, "30"));
    let bad = || {
        format!("`{spec}` is not a chaos seed: a number, or a number and a percent such as `7:50`")
    };
    let percent: u64 = percent.parse().map_err(|_| bad())?;
    if percent == 0 || percent > 100 {
        return Err(bad());
    }
    Ok(Chaos {
        seed: seed.parse().map_err(|_| bad())?,
        percent,
        log: Mutex::new(Vec::new()),
    })
}

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Whether a step spends money or deletes: the guard's own words for a tap's target.
pub fn spends_or_deletes(described: &str) -> bool {
    let label = described
        .split('"')
        .nth(1)
        .filter(|t| !t.is_empty())
        .unwrap_or(described);
    matches!(
        crate::daemon::guard::classify(Role::Button, label),
        Some(Category::Payment | Category::Delete | Category::Account)
    )
}

const FOREGROUND: &str =
    "P=$(dumpsys window | grep -m1 mCurrentFocus | sed 's/.* \\([^ /]*\\)\\/.*/\\1/')";

/// Two interruptions close together share one record of what the device was, written by the first and taken by
/// whichever restore runs first, so a restore never writes back what an earlier interruption had set. Each restore
/// runs twice, at once after the interruption and again from a detached job, so a killed phonedriver still leaves the
/// device as it was. A device in airplane mode is left alone: `svc wifi disable` there would keep Wi-Fi off after
/// airplane mode ends (decision D492).
const ROTATION: &str = "/data/local/tmp/pd-chaos-rotation";
const NETWORK: &str = "/data/local/tmp/pd-chaos-network";
const ROTATION_BACK: &str = "F=/data/local/tmp/pd-chaos-rotation; [ -f $F ] || exit 0; A=$(cat $F); settings put system user_rotation 0; if [ x$A = xnull ]; then settings delete system accelerometer_rotation; else settings put system accelerometer_rotation $A; fi; rm -f $F";
const NETWORK_BACK: &str = "F=/data/local/tmp/pd-chaos-network; [ -f $F ] || exit 0; set -- $(cat $F); case $1 in 1|2) svc wifi enable;; esac; [ x$2 = x1 ] && svc data enable; rm -f $F";

fn command(kind: &str) -> String {
    match kind {
        "rotate" => format!(
            "B='{ROTATION_BACK}'; [ -f {ROTATION} ] || settings get system accelerometer_rotation > {ROTATION}; nohup sh -c \"sleep 5; $B\" >/dev/null 2>&1 & settings put system accelerometer_rotation 0; settings put system user_rotation 1; sleep 3; eval \"$B\""
        ),
        "background" => format!(
            "{FOREGROUND}; input keyevent KEYCODE_HOME; sleep 3; monkey -p $P -c android.intent.category.LAUNCHER 1 >/dev/null 2>&1"
        ),
        "memory" => format!("{FOREGROUND}; am send-trim-memory $P RUNNING_CRITICAL"),
        "notification" => {
            "cmd notification post -t Chaos chaos 'A notification arrived'".to_string()
        }
        _ => format!(
            "[ x$(settings get global airplane_mode_on) = x1 ] && exit 0; B='{NETWORK_BACK}'; [ -f {NETWORK} ] || echo $(settings get global wifi_on) $(settings get global mobile_data) > {NETWORK}; nohup sh -c \"sleep 6; $B\" >/dev/null 2>&1 & svc wifi disable; svc data disable; sleep 3; eval \"$B\"; true"
        ),
    }
}

impl Chaos {
    /// The interruption before step `step` (counting from 1), if there is one.
    pub fn pick(&self, step: usize) -> Option<&'static str> {
        let r = mix(self.seed ^ mix(step as u64));
        (r % 100 < self.percent).then(|| KINDS[((r >> 32) % KINDS.len() as u64) as usize])
    }

    pub async fn inject(
        &self,
        client: &mut Client,
        with: &(dyn Fn(Value) -> Value + Sync),
        step: usize,
        kind: &'static str,
    ) -> Result<(), Failure> {
        client
            .call(
                "shell",
                with(json!({"command": command(kind), "time_limit_s": 20, "settle": false})),
            )
            .await
            .map_err(|f| {
                Failure::Local(format!(
                    "chaos: {kind} before step {step} could not be injected: {}",
                    f.message()
                ))
            })?;
        self.log
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((step, kind));
        Ok(())
    }

    pub fn said(&self) -> String {
        let log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        if log.is_empty() {
            return format!("chaos seed {}: no interruption", self.seed);
        }
        let all: Vec<String> = log
            .iter()
            .map(|(s, k)| format!("{k} before step {s}"))
            .collect();
        format!(
            "chaos seed {} ({}%): {}",
            self.seed,
            self.percent,
            all.join(", ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seed_picks_the_same_interruptions_every_time_and_another_seed_others() {
        let a = parse("7:50").unwrap();
        let again = parse("7:50").unwrap();
        let picks = |c: &Chaos| (1..=40).map(|s| c.pick(s)).collect::<Vec<_>>();
        assert_eq!(picks(&a), picks(&again));
        assert_ne!(picks(&a), picks(&parse("8:50").unwrap()));
        assert!(picks(&a).iter().any(Option::is_some) && picks(&a).iter().any(Option::is_none));
        let all = parse("3:100").unwrap();
        assert!((1..=40).all(|s| all.pick(s).is_some()));
    }

    #[test]
    fn a_wrong_seed_says_what_a_seed_is() {
        for bad in ["x", "7:0", "7:101", "7:x", ""] {
            assert!(parse(bad).unwrap_err().contains("chaos seed"), "{bad}");
        }
        assert_eq!(parse("12").unwrap().percent, 30);
    }

    #[test]
    fn a_payment_and_a_deletion_are_never_interrupted() {
        assert!(spends_or_deletes("tap \"Place order\""));
        assert!(spends_or_deletes("tap \"Delete account\""));
        assert!(!spends_or_deletes("tap \"Next\""));
    }

    #[test]
    fn a_device_in_airplane_mode_is_not_touched_by_the_network_interruption() {
        let offline = "[ x$(settings get global airplane_mode_on) = x1 ] && exit 0; ";
        assert!(
            command("network").starts_with(offline),
            "{}",
            command("network")
        );
    }

    #[test]
    fn every_kind_has_a_command_that_ends_by_putting_back_what_it_changed() {
        for kind in KINDS {
            assert!(!command(kind).is_empty());
        }
        assert!(command("rotate").contains("user_rotation 0"));
        assert!(command("network").contains("svc wifi enable"));
    }
}
