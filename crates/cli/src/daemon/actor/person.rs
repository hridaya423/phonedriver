use super::*;
use crate::wire::PersonInput;

/// How many points a touch from the page may carry: about 8 s of a drag at 60 a second.
const TOUCH_POINTS: usize = 512;

impl Actor {
    /// Plays what a person did on the live page (decision D172). Nothing here asks the guard: the person's own
    /// hand is the answer.
    pub(super) async fn person(&mut self, input: PersonInput) -> Result<(), Error> {
        let device = self.device()?;
        match input {
            PersonInput::Touch { path } => {
                if path.is_empty() || path.len() > TOUCH_POINTS {
                    return Err(Error::Refused {
                        detail: format!("a touch has 1 to {TOUCH_POINTS} points"),
                    });
                }
                let screen = self.screen_rect();
                let mut finger: Vec<TimedPoint> = path
                    .iter()
                    .map(|[x, y, t]| TimedPoint {
                        at: Point {
                            x: x.clamp(0.0, 1.0) * screen.w,
                            y: y.clamp(0.0, 1.0) * screen.h,
                        },
                        t_ms: t.max(0.0) as u32,
                    })
                    .collect();
                if finger.len() == 1 {
                    let mut up = finger[0];
                    up.t_ms += 50;
                    finger.push(up);
                }
                self.watching(device.gesture(Gesture {
                    fingers: vec![finger],
                }))
                .await
            }
            PersonInput::Text { text } => {
                self.watching(device.text(TextInput::Keystrokes(text)))
                    .await
            }
            PersonInput::Key { key } => self.watching(device.key(key)).await,
            PersonInput::Button { button } => self.watching(device.button(button)).await,
        }
    }

    /// Remembers as secrets what the person left in a password, code or card-code field, so that no later reply,
    /// trace or event shows it (decision D209).
    pub(super) async fn remember_what_the_person_typed(&mut self) -> Result<(), Error> {
        let tree = self.device()?.tree().await?;
        let mut now = self.build(&mut Session::default(), &tree, None);
        self.secrets.with(super::wait::typed_secrets(&mut now));
        Ok(())
    }

    /// The reply to a session's first call that acts after a person handed the device back: nothing was done, and
    /// here is the whole screen they left.
    pub(super) async fn after_hand_back(&mut self, s: &mut Session) -> Result<Value, Error> {
        let now = self.fresh(s).await?;
        let screen = now.text(&Filters::default()).unwrap_or_default();
        s.set_last(Some(now));
        Err(Error::HandedBack {
            screen: Some(screen),
        })
    }
}
