//! `snapshot --layout` (decision D585): the screen in front checked for what is drawn wrong, from a screenshot at the
//! screen's own pixels and the text this machine reads in it.

use phonedriver_core::contrast::Pixels;
use phonedriver_core::device::{Image, ImageFormat};
use phonedriver_core::layout::{self, Before, Look};
use phonedriver_core::ocr::TextBox;

use super::*;
use crate::wire::{LAYOUT_UNCHECKED, LAYOUT_WINDOW_CHANGED, LayoutLine};

const LINES: usize = 20;

type Seen = (Result<Pixels, String>, Result<Vec<TextBox>, String>);

fn unchecked(why: String) -> LayoutLine {
    LayoutLine {
        kind: LAYOUT_UNCHECKED.into(),
        line: why,
        fix: None,
    }
}

fn look_at(image: &Image, screen: Size) -> Seen {
    if image.format != ImageFormat::Png {
        let why = "this device's screenshot is not a PNG".to_string();
        return (Err(why.clone()), Err(why));
    }
    let pixels = phonedriver_video::marks::rgb(&image.bytes).map(|(w, h, rgb)| Pixels {
        w,
        h,
        rgb,
        per_point: w as f32 / screen.w,
    });
    let boxes = crate::ocr::recognize(&image.bytes, screen).map_err(|e| e.to_string());
    (pixels, boxes)
}

impl Actor {
    pub(super) async fn laid_out(
        &mut self,
        s: &mut Session,
        tree: &RawTree,
        rendered: &Rendered,
    ) -> Result<(String, Vec<LayoutLine>), Error> {
        let screen = rendered.header.device.as_ref().map(|d| d.screen);
        let (pixels, boxes): Seen = match (screen, self.device()?.screenshot_pixels().await) {
            (Some(screen), Ok(image)) => {
                tokio::task::spawn_blocking(move || look_at(&image, screen))
                    .await
                    .map_err(|e| Error::Transport {
                        detail: format!("the layout check failed: {e}"),
                    })?
            }
            (_, Err(e)) => (Err(e.to_string()), Err(e.to_string())),
            (None, _) => {
                let why = "the screen's size is not known".to_string();
                (Err(why.clone()), Err(why))
            }
        };
        let boxes =
            boxes.map(|b| layout::readable(b, rendered, |text| self.secrets.masked(text) != text));
        let found = layout::check(&Look {
            rendered,
            raw: tree,
            boxes: boxes.as_ref().ok().map(Vec::as_slice),
            pixels: pixels.as_ref().ok(),
            before: s.layout.as_ref(),
        });
        // The tree was read before the picture. A permission dialog opened between them and its scrim dimmed the tab
        // bar the tree still listed (the testbed's `map` screen, API 37 emulator).
        if self.device()?.tree().await?.windows != tree.windows {
            s.layout = None;
            let said = "\nlayout: a window opened or closed while the screen was checked, so nothing is reported: call again";
            return Ok((
                said.to_string(),
                vec![unchecked(LAYOUT_WINDOW_CHANGED.into())],
            ));
        }
        let mut said = if found.is_empty() {
            "\nlayout: nothing drawn wrong found".to_string()
        } else {
            format!("\nlayout: {}", plural(found.len() as u64, "finding"))
        };
        for f in found.iter().take(LINES) {
            said.push('\n');
            said.push_str(&f.line);
            if let Some(fix) = &f.fix {
                said.push_str("\n  ");
                said.push_str(fix);
            }
        }
        if found.len() > LINES {
            said.push_str(&format!("\nand {} more", found.len() - LINES));
        }
        let unread = boxes.as_ref().err().or(pixels.as_ref().err()).cloned();
        if let Some(why) = &unread {
            said.push_str(&format!(
                "\ncut text, contrast and frozen frames were not checked: {why}"
            ));
        }
        s.layout = pixels.ok().map(|pixels| Before {
            texts: layout::texts(rendered),
            pixels,
        });
        let lines = found
            .into_iter()
            .map(|f| LayoutLine {
                kind: f.kind.word().into(),
                line: f.line,
                fix: f.fix,
            })
            .chain(
                unread
                    .map(|why| unchecked(format!("cut text, contrast and frozen frames ({why})"))),
            )
            .collect();
        Ok((said, lines))
    }
}
