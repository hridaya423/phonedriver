use serde_json::json;

#[test]
fn a_hash_names_an_element_by_its_id_and_keeps_the_text_for_a_label_that_starts_with_one() {
    assert_eq!(
        super::parse_target("#tab-map"),
        json!({"id": "tab-map", "text": "#tab-map"})
    );
    assert_eq!(super::parse_target("#"), json!({"text": "#"}));
    assert_eq!(super::parse_target("# 1"), json!({"text": "# 1"}));
}

/// A switch as two replays of one run saw it: its picture differs from the kept one until the app draws again.
struct Frozen {
    began: tokio::time::Instant,
    for_ms: u64,
}

#[async_trait::async_trait]
impl super::Shots<Vec<u8>, ()> for Frozen {
    async fn next(&mut self) -> Result<Vec<u8>, ()> {
        Ok(
            if self.began.elapsed() < std::time::Duration::from_millis(self.for_ms) {
                b"halfway".to_vec()
            } else {
                b"kept".to_vec()
            },
        )
    }
}

async fn looked_at(frozen_ms: u64) -> super::Looked<Vec<u8>> {
    let thumb = phonedriver_core::geometry::Rect {
        x: 386.0,
        y: 97.0,
        w: 27.0,
        h: 27.0,
    };
    let compare = |now: &Vec<u8>| -> Result<crate::compare::Report, ()> {
        Ok(if now == b"kept" {
            crate::compare::Report::default()
        } else {
            crate::compare::Report {
                regions: vec![thumb],
                share: 0.002,
                text: vec![crate::compare::TextChange::Removed {
                    text: "e".into(),
                    at: thumb,
                }],
                unread: None,
            }
        })
    };
    let mut shots = Frozen {
        began: tokio::time::Instant::now(),
        for_ms: frozen_ms,
    };
    super::look(
        b"halfway".to_vec(),
        &mut shots,
        compare,
        |a: &Vec<u8>, b: &Vec<u8>| Ok(a == b),
    )
    .await
    .unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_screen_whose_app_drew_nothing_for_two_and_a_half_seconds_still_matches_when_it_does() {
    assert!(matches!(looked_at(2584).await, super::Looked::Same(_)));
}

#[tokio::test(start_paused = true)]
async fn a_screen_that_stays_different_is_told_with_its_picture_once_it_has_been_still() {
    let began = tokio::time::Instant::now();
    let super::Looked::Different(report, now) = looked_at(60_000).await else {
        panic!("a screen that never matched was not told");
    };
    assert_eq!(now, b"halfway");
    assert_eq!(report.regions.len(), 1);
    assert!(began.elapsed() <= super::LOOK_FOR, "{:?}", began.elapsed());
}

/// The tab button just tapped, as an API 37 emulator drew it: shaded for about a second after the tap, then not.
/// `unread` is why a host with no OCR did not compare the text.
async fn shaded_for(ms: u64, unread: Option<&str>) -> super::Looked<Vec<u8>> {
    let button = phonedriver_core::geometry::Rect {
        x: 88.0,
        y: 56.0,
        w: 88.0,
        h: 40.0,
    };
    let compare = |now: &Vec<u8>| -> Result<crate::compare::Report, ()> {
        Ok(if now == b"kept" {
            crate::compare::Report::default()
        } else {
            crate::compare::Report {
                regions: vec![button],
                share: 0.009,
                unread: unread.map(String::from),
                ..Default::default()
            }
        })
    };
    let mut shots = Frozen {
        began: tokio::time::Instant::now(),
        for_ms: ms,
    };
    super::look(
        b"halfway".to_vec(),
        &mut shots,
        compare,
        |a: &Vec<u8>, b: &Vec<u8>| Ok(a == b),
    )
    .await
    .unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_region_with_no_text_that_stays_changed_is_noted_once_it_has_been_still() {
    let began = tokio::time::Instant::now();
    let super::Looked::Silent(now, regions) = shaded_for(60_000, None).await else {
        panic!("a region that stayed changed was not noted");
    };
    assert_eq!((now, regions), (b"halfway".to_vec(), 1));
    assert!(began.elapsed() >= super::STILL_FOR, "{:?}", began.elapsed());
    assert!(began.elapsed() <= super::LOOK_FOR, "{:?}", began.elapsed());
}

#[test]
fn a_saved_step_that_is_not_an_action_gets_no_action_key_and_an_old_one_is_dropped() {
    let shell = json!({"method": "shell", "params": {"command": "exit 3"}});
    let typed = json!({"method": "act", "params": {"action": {"kind": "type", "text": "", "secret": true}}});
    let mut steps = vec![shell.clone(), typed];
    super::name_secrets(&mut steps);
    assert_eq!(steps[0], shell);
    assert_eq!(
        steps[1]["params"]["action"]["secret_env"],
        "PHONEDRIVER_SECRET_1"
    );
    let saved_by_0_1_7 = json!({"command": "exit 3", "action": null, "device": "fake:1"});
    assert_eq!(
        super::own_params(&saved_by_0_1_7),
        json!({"command": "exit 3"})
    );
}

use super::*;

fn tap(autonomous: bool) -> Verb {
    Verb::Tap(TapVerb {
        target: "Pay".into(),
        role: None,
        count: None,
        long: None,
        select: None,
        autonomous,
    })
}

#[test]
fn the_guard_is_off_only_by_the_flag_or_the_environment() {
    assert_eq!(guard_override(&tap(false), None, None), None);
    assert_eq!(guard_override(&tap(false), None, Some("on")), None);
    assert_eq!(guard_override(&tap(false), None, Some("")), None);
    assert_eq!(
        guard_override(&tap(true), None, None),
        Some(Approval::Autonomous)
    );
    assert_eq!(
        guard_override(&tap(false), None, Some("off")),
        Some(Approval::Autonomous)
    );
    assert_eq!(
        guard_override(&tap(false), None, Some("OFF")),
        Some(Approval::Autonomous)
    );
    assert_eq!(
        guard_override(&tap(false), Some(Approval::Once), None),
        Some(Approval::Once)
    );
}

#[test]
fn the_ask_list_takes_the_opt_in_categories_and_refuses_the_rest() {
    use phonedriver_core::error::Category::{Delete, Install, Send};
    assert_eq!(parse_ask(None), Ok(vec![]));
    assert_eq!(parse_ask(Some("")), Ok(vec![]));
    assert_eq!(parse_ask(Some("send")), Ok(vec![Send]));
    assert_eq!(
        parse_ask(Some(" Send, delete ,INSTALL,send,")),
        Ok(vec![Send, Delete, Install])
    );
    for bad in ["sned", "all", "payment", "send;delete"] {
        let e = parse_ask(Some(bad)).unwrap_err();
        assert!(
            e.contains("PHONEDRIVER_ASK") && e.contains("send, delete, install"),
            "{e}"
        );
    }
}
