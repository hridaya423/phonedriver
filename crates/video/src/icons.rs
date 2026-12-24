//! The small pictures of a list's rows that differ from row to row: an arrow for a missed call and one for a call made
//! (decision D1412). The app lists both as the same unnamed image.

use std::collections::BTreeMap;

use phonedriver_core::element::Ref;
use phonedriver_core::geometry::Rect;

use crate::marks::{Canvas, Tile, decode, encode, strip};
use crate::pan::softened;

/// Icons in more looks than this are photos, covers or initials.
const LOOKS: usize = 5;
/// The rows it takes to call their pictures a column.
const ROWS: usize = 3;
/// How much of what is drawn differs in another icon. The same arrow half a pixel lower differs by 0.3.
const DIFFERS: f32 = 0.5;
const LARGER: usize = 2;

struct Look {
    w: usize,
    h: usize,
    rgb: Vec<[u8; 3]>,
    soft: Vec<[u8; 3]>,
}

impl Look {
    fn of(shot: &Canvas, at: Rect) -> Option<Look> {
        let (x, y) = (at.x.round() as usize, at.y.round() as usize);
        let (w, h) = (at.w.round() as usize, at.h.round() as usize);
        if w < 6 || h < 6 || x + w > shot.w || y + h > shot.h {
            return None;
        }
        let (pixels, _) = shot.rgb.as_chunks::<3>();
        let rgb: Vec<[u8; 3]> = (y..y + h)
            .flat_map(|y| pixels[y * shot.w + x..][..w].iter().copied())
            .collect();
        let soft = softened(rgb.as_flattened(), w, h);
        Some(Look { w, h, rgb, soft })
    }

    fn at(&self, x: i32, y: i32) -> [u8; 3] {
        self.soft[y as usize * self.w + x as usize]
    }

    /// The same drawing, up to one pixel beside its place: what differs is little beside what is drawn.
    fn same(&self, other: &Look) -> bool {
        let (w, h) = (self.w.min(other.w) as i32, self.h.min(other.h) as i32);
        let apart = |a: [u8; 3], b: [u8; 3]| -> u32 {
            (0..3).map(|i| u32::from(a[i].abs_diff(b[i]))).sum()
        };
        let differs = |dx: i32, dy: i32| {
            let (mut off, mut drawn) = (0, 0);
            for y in 1..h - 1 {
                for x in 1..w - 1 {
                    let (a, b) = (self.at(x, y), other.at(x + dx, y + dy));
                    off += apart(a, b);
                    drawn += apart(a, self.at(0, 0)) + apart(b, other.at(0, 0));
                }
            }
            off as f32 * 2.0 / drawn.max(1) as f32
        };
        (-1..=1).any(|dy| (-1..=1).any(|dx| differs(dx, dy) < DIFFERS))
    }
}

#[derive(Default)]
struct Column {
    /// The height of a picture that no edge of the list cuts.
    high: f32,
    looks: Vec<Look>,
    rows: BTreeMap<Ref, usize>,
}

/// The numbers of each row's pictures, and one picture (a PNG) of what each number stands for.
pub type Told = (BTreeMap<Ref, String>, Vec<u8>);

/// What the unnamed pictures of a list's rows look like, by where they stand in the row.
#[derive(Default)]
pub struct Icons {
    columns: BTreeMap<[i32; 2], Column>,
}

impl Icons {
    /// Whether a picture of the screen would tell something of these: each a row and the place of an unnamed picture.
    pub fn wants(&self, found: &[(Ref, Rect)]) -> bool {
        found.iter().any(|(row, at)| {
            let column = self.columns.get(&key(*at));
            let new = column.is_none_or(|c| c.looks.len() <= LOOKS && !c.rows.contains_key(row));
            new && (column.is_some()
                || found.iter().filter(|(_, b)| key(*b) == key(*at)).count() > 1)
        })
    }

    pub fn see(&mut self, png: &[u8], found: &[(Ref, Rect)]) -> Result<(), String> {
        let shot = decode(png)?;
        for (row, at) in found {
            let column = self.columns.entry(key(*at)).or_default();
            if at.h > column.high + 1.0 {
                *column = Column {
                    high: at.h,
                    ..Column::default()
                };
            }
            let cut = at.h < column.high - 1.0;
            if cut || column.looks.len() > LOOKS || column.rows.contains_key(row) {
                continue;
            }
            let Some(look) = Look::of(&shot, *at) else {
                continue;
            };
            let had = column.looks.iter().position(|l| l.same(&look));
            let which = had.unwrap_or(column.looks.len());
            if had.is_none() {
                column.looks.push(look);
            }
            column.rows.insert(*row, which);
        }
        Ok(())
    }

    /// The numbers of each row's pictures, and one picture of what each number stands for. Nothing where the rows
    /// carry the same picture, or each its own.
    pub fn told(&self) -> Result<Option<Told>, String> {
        let telling = self.columns.values().filter(|c| {
            (2..=LOOKS).contains(&c.looks.len())
                && c.rows.len() >= ROWS
                && c.looks.len() * 2 <= c.rows.len() + 1
        });
        let mut rows: BTreeMap<Ref, String> = BTreeMap::new();
        let mut looks: Vec<&Look> = Vec::new();
        for column in telling {
            let from = looks.len() + 1;
            for (row, which) in &column.rows {
                let said = rows.entry(*row).or_default();
                if !said.is_empty() {
                    said.push('+');
                }
                said.push_str(&(from + which).to_string());
            }
            looks.extend(&column.looks);
        }
        if looks.is_empty() {
            return Ok(None);
        }
        let mut all = Canvas {
            w: looks.iter().map(|l| l.w * LARGER).sum(),
            h: looks.iter().map(|l| l.h * LARGER).max().unwrap_or(0),
            rgb: Vec::new(),
        };
        all.rgb = vec![255; all.w * all.h * 3];
        let mut x = 0;
        let mut tiles = Vec::new();
        for (n, look) in looks.into_iter().enumerate() {
            for (i, c) in look.rgb.iter().enumerate() {
                let (dx, dy) = (i % look.w * LARGER, i / look.w * LARGER);
                all.fill((x + dx) as i64, dy as i64, LARGER, LARGER, *c);
            }
            tiles.push(Tile {
                label: (n + 1).to_string(),
                x: x as u32,
                y: 0,
                w: (look.w * LARGER) as u32,
                h: (look.h * LARGER) as u32,
            });
            x += look.w * LARGER;
        }
        let (_, _, png) = strip(&encode(all.w, all.h, &all.rgb)?, &tiles)?;
        Ok(Some((rows, png)))
    }
}

/// Pictures of one width at one place of the row are a column.
fn key(at: Rect) -> [i32; 2] {
    [at.x, at.w].map(|v| v.round() as i32)
}
