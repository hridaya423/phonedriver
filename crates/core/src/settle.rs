use std::time::Duration;

use crate::geometry::Rect;

/// Settle parameters (architecture 4.6).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Config {
    /// How long to wait for a first significant change; `None` skips that phase (snapshot).
    pub expect_change: Option<Duration>,
    pub quiet: Duration,
    /// Changed area in square points above which a frame counts as a change.
    pub significant_area: f32,
    /// Changed area above which a frame counts as the first change after an action.
    /// A switch toggle changes at most 432 pt², a blinking caret 96 pt² (spike A3).
    pub first_change_area: f32,
    pub timeout: Duration,
}

impl Config {
    pub fn action() -> Config {
        Config {
            expect_change: Some(Duration::from_millis(500)),
            quiet: Duration::from_millis(250),
            significant_area: 4096.0,
            first_change_area: 128.0,
            timeout: Duration::from_secs(5),
        }
    }

    pub fn launch() -> Config {
        Config {
            expect_change: Some(Duration::from_millis(3000)),
            ..Config::action()
        }
    }

    pub fn snapshot() -> Config {
        Config {
            expect_change: None,
            timeout: Duration::from_secs(2),
            ..Config::action()
        }
    }
}

/// A timestamped observation of the screen. There is deliberately no content-change input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input {
    WindowChanged,
    Frame {
        changed_area_pt2: f32,
        changed_box: Rect,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    Waiting,
    /// `settled: false` at timeout is a normal result, not an error.
    Done {
        settled: bool,
        changed: bool,
        still_changing: Option<Rect>,
        elapsed: Duration,
    },
}

/// A pure two-phase settle state machine. Time is passed in; it never reads a clock.
#[derive(Debug, Clone)]
pub struct Detector {
    config: Config,
    start: Duration,
    last_significant: Option<Duration>,
    changing: Option<Rect>,
    result: Option<State>,
}

impl Detector {
    pub fn new(config: Config, start: Duration) -> Detector {
        Detector {
            config,
            start,
            last_significant: None,
            changing: None,
            result: None,
        }
    }

    pub fn feed(&mut self, input: Input, at: Duration) {
        if self.result.is_some() {
            return;
        }
        let changed_box = match input {
            Input::WindowChanged => None,
            Input::Frame {
                changed_area_pt2,
                changed_box,
            } => {
                let first = self.last_significant.is_none()
                    && self.config.expect_change.is_some()
                    && changed_area_pt2 > self.config.first_change_area;
                if changed_area_pt2 <= self.config.significant_area && !first {
                    return;
                }
                Some(changed_box)
            }
        };
        let burst_continues = self
            .last_significant
            .is_some_and(|t| at < t + self.config.quiet);
        if let Some(b) = changed_box {
            self.changing = match self.changing {
                Some(prev) if burst_continues => Some(prev.union(b)),
                _ => Some(b),
            };
        }
        self.last_significant = Some(self.last_significant.map_or(at, |t| t.max(at)));
    }

    /// Takes back a `Done`, so that what the stream delivers late is still fed in.
    pub fn reopen(&mut self) {
        self.result = None;
    }

    pub fn last_significant(&self) -> Option<Duration> {
        self.last_significant
    }

    /// The earliest time at which `poll` can end the settle with no further input; `None` once it has ended.
    pub fn next_deadline(&self) -> Option<Duration> {
        if self.result.is_some() {
            return None;
        }
        let quiet_ends = match (self.last_significant, self.config.expect_change) {
            (Some(t), _) => t + self.config.quiet,
            (None, None) => self.start + self.config.quiet,
            (None, Some(expect)) => self.start + expect,
        };
        Some(quiet_ends.min(self.start + self.config.timeout))
    }

    pub fn poll(&mut self, now: Duration) -> State {
        if let Some(r) = self.result {
            return r;
        }
        let elapsed = now.saturating_sub(self.start);
        let changed = self.last_significant.is_some();
        let state = if elapsed >= self.config.timeout {
            State::Done {
                settled: false,
                changed,
                still_changing: self.changing,
                elapsed,
            }
        } else {
            let quiet_since = match (self.last_significant, self.config.expect_change) {
                (Some(t), _) => Some(t),
                (None, None) => Some(self.start),
                (None, Some(expect)) if elapsed >= expect => {
                    return self.finish(State::Done {
                        settled: true,
                        changed: false,
                        still_changing: None,
                        elapsed,
                    });
                }
                (None, Some(_)) => None,
            };
            match quiet_since {
                Some(t) if now >= t + self.config.quiet => State::Done {
                    settled: true,
                    changed,
                    still_changing: None,
                    elapsed,
                },
                _ => State::Waiting,
            }
        };
        self.finish(state)
    }

    fn finish(&mut self, state: State) -> State {
        if let State::Done { .. } = state {
            self.result = Some(state);
        }
        state
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use proptest::prelude::*;

    use super::*;
    use crate::geometry::Rect;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn frame(area: f32) -> Input {
        Input::Frame {
            changed_area_pt2: area,
            changed_box: Rect {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: area / 100.0,
            },
        }
    }

    proptest! {
        #[test]
        fn polling_only_at_the_deadline_ends_where_polling_every_millisecond_does(
            inputs in prop::collection::vec((0u64..6_000, prop_oneof![Just(None), (0f32..60_000.0).prop_map(Some)]), 0..40),
            config in prop_oneof![Just(Config::action()), Just(Config::launch()), Just(Config::snapshot())],
        ) {
            let mut inputs = inputs;
            inputs.sort_by_key(|(t, _)| *t);
            let input = |area: Option<f32>| match area { None => Input::WindowChanged, Some(a) => frame(a) };
            let mut every = Detector::new(config, ms(0));
            let mut ended_every = None;
            let mut next = 0;
            for now in 0..=6_000u64 {
                while next < inputs.len() && inputs[next].0 <= now {
                    every.feed(input(inputs[next].1), ms(inputs[next].0));
                    next += 1;
                }
                if let State::Done { .. } = every.poll(ms(now)) {
                    ended_every = Some(now);
                    break;
                }
            }
            let mut woken = Detector::new(config, ms(0));
            let mut now = 0u64;
            let mut next = 0;
            let ended_woken = loop {
                while next < inputs.len() && inputs[next].0 <= now {
                    woken.feed(input(inputs[next].1), ms(inputs[next].0));
                    next += 1;
                }
                if let State::Done { .. } = woken.poll(ms(now)) {
                    break now;
                }
                let deadline = woken.next_deadline().expect("a deadline while waiting");
                prop_assert!(deadline > ms(now), "deadline {deadline:?} not after {now}");
                let arrival = inputs.get(next).map(|(t, _)| *t);
                now = arrival.map_or(deadline.as_millis() as u64, |t| t.min(deadline.as_millis() as u64));
            };
            prop_assert_eq!(Some(ended_woken), ended_every);
        }

        #[test]
        fn settles_between_last_significant_plus_quiet_and_timeout(
            inputs in prop::collection::vec((0u64..6_000, prop_oneof![Just(None), (0f32..60_000.0).prop_map(Some)]), 0..60),
            launch in any::<bool>(),
        ) {
            let config = if launch { Config::launch() } else { Config::action() };
            let mut inputs = inputs;
            inputs.sort_by_key(|(t, _)| *t);
            let mut d = Detector::new(config, ms(0));
            let mut last_significant: Option<u64> = None;
            let mut next = 0;
            for now in 0..=6_000u64 {
                while next < inputs.len() && inputs[next].0 <= now {
                    let (t, area) = inputs[next];
                    let input = match area { None => Input::WindowChanged, Some(a) => frame(a) };
                    if area.is_none_or(|a| a > config.significant_area || (last_significant.is_none() && config.expect_change.is_some() && a > config.first_change_area)) { last_significant = Some(t); }
                    d.feed(input, ms(t));
                    next += 1;
                }
                if let State::Done { settled, .. } = d.poll(ms(now)) {
                    prop_assert!(now <= 5_000, "done at {now}, after timeout");
                    if settled {
                        if let Some(l) = last_significant { prop_assert!(now >= l + 250, "settled at {now}, last change {l}"); }
                    } else {
                        prop_assert_eq!(now, 5_000);
                    }
                    break;
                }
                prop_assert!(now < 5_000, "still waiting at timeout");
            }
        }
    }

    fn big(w: f32) -> Input {
        Input::Frame {
            changed_area_pt2: 5000.0,
            changed_box: Rect {
                x: 0.0,
                y: 0.0,
                w,
                h: 10.0,
            },
        }
    }

    #[test]
    fn each_config_ends_where_it_says_and_a_timeout_names_the_area_still_changing() {
        let settles = |config, inputs: &[(u64, Input)], at: u64| {
            let mut d = Detector::new(config, ms(0));
            for (t, input) in inputs {
                d.feed(*input, ms(*t));
            }
            assert_eq!(d.poll(ms(at - 1)), State::Waiting, "not before {at}");
            d.poll(ms(at))
        };
        let quiet = |changed, at| State::Done {
            settled: true,
            changed,
            still_changing: None,
            elapsed: ms(at),
        };
        assert_eq!(settles(Config::launch(), &[], 3000), quiet(false, 3000));
        assert_eq!(settles(Config::snapshot(), &[], 250), quiet(false, 250));
        let small = [(100, frame(100.0))];
        assert_eq!(settles(Config::action(), &small, 500), quiet(false, 500));
        let first = [(100, frame(200.0))];
        assert_eq!(settles(Config::action(), &first, 350), quiet(true, 350));
        assert_eq!(settles(Config::snapshot(), &first, 250), quiet(false, 250));

        let still = |config, inputs: Vec<(u64, Input)>, at| {
            let State::Done {
                settled: false,
                changed: true,
                still_changing: Some(area),
                elapsed,
            } = settles(config, &inputs, at)
            else {
                panic!("not timed out at {at}");
            };
            assert_eq!(elapsed, ms(at));
            area.w
        };
        let every_200 = |from, to, w: &dyn Fn(u64) -> f32| {
            (from..to)
                .step_by(200)
                .map(|t| (t, big(w(t))))
                .collect::<Vec<_>>()
        };
        let widening = every_200(100, 5000, &|t| 6000.0 - t as f32);
        assert_eq!(still(Config::action(), widening, 5000), 5900.0);
        let mut new_burst = vec![(100, big(4000.0))];
        new_burst.extend(every_200(350, 5000, &|_| 10.0));
        assert_eq!(still(Config::action(), new_burst, 5000), 10.0);
        assert_eq!(
            still(Config::snapshot(), every_200(100, 2000, &|_| 10.0), 2000),
            10.0
        );

        let mut late = Detector::new(Config::action(), ms(0));
        late.feed(big(10.0), ms(100));
        assert_eq!(late.poll(ms(400)), quiet(true, 400));
        late.feed(big(10.0), ms(450));
        assert_eq!(late.poll(ms(800)), quiet(true, 400));
        late.reopen();
        late.feed(big(10.0), ms(450));
        assert_eq!(late.poll(ms(800)), quiet(true, 800));
    }
}
