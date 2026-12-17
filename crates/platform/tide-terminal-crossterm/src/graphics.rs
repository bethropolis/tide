//! Kitty graphics direct-transfer presenter.
//!
//! Pixels are uploaded once per distinct image (kitty image ids follow
//! the *content*, not the screen slot) and shown with cheap placement
//! commands, so scrolling a list of avatars moves placements instead of
//! re-sending every image's pixels.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Write};

/// A visible RGBA raster and its placement in terminal cells.
#[derive(Hash)]
pub struct Graphic<'a> {
    pub x: u16,
    pub y: u16,
    pub cols: u16,
    pub rows: u16,
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
}

/// Where one image is shown: its content key plus the cell rectangle.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Placed {
    content: u64,
    x: u16,
    y: u16,
    cols: u16,
    rows: u16,
}

pub(crate) struct Graphics {
    /// What each screen slot currently shows.
    placed: Vec<Option<Placed>>,
    /// Images the terminal holds, oldest first: `(content, kitty id)`.
    uploaded: Vec<(u64, u32)>,
    next_id: u32,
}

impl Default for Graphics {
    fn default() -> Self {
        Self {
            placed: Vec::new(),
            uploaded: Vec::new(),
            next_id: FIRST_ID,
        }
    }
}

// Use IDs in our own range so cleanup only deletes Tide's images.
const FIRST_ID: u32 = 0x5449_0001;
/// Placement ids are per slot, in their own range.
const FIRST_PLACEMENT: u32 = 0x5449_0001;
/// Most distinct images kept uploaded; the oldest unused are deleted.
const MAX_UPLOADED: usize = 256;
const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn content_key(image: &Graphic<'_>) -> u64 {
    let mut hasher = DefaultHasher::new();
    image.width.hash(&mut hasher);
    image.height.hash(&mut hasher);
    image.rgba.hash(&mut hasher);
    hasher.finish()
}

impl Graphics {
    pub(crate) fn present(
        &mut self,
        out: &mut impl Write,
        images: &[Graphic<'_>],
    ) -> io::Result<()> {
        let next: Vec<Placed> = images
            .iter()
            .map(|image| Placed {
                content: content_key(image),
                x: image.x,
                y: image.y,
                cols: image.cols,
                rows: image.rows,
            })
            .collect();
        let unchanged = next.len() == self.placed.len()
            && next
                .iter()
                .zip(&self.placed)
                .all(|(new, old)| *old == Some(*new));
        if unchanged {
            return Ok(());
        }
        write!(out, "\x1b7")?;
        #[allow(clippy::needless_range_loop)]
        for slot in 0..next.len().max(self.placed.len()) {
            let new = next.get(slot).copied();
            if self.placed.get(slot).copied().flatten() == new {
                continue;
            }
            let placement = FIRST_PLACEMENT + slot as u32;
            if let Some(old) = self.placed.get(slot).copied().flatten()
                && let Some(id) = self.id_of(old.content)
            {
                write!(out, "\x1b_Ga=d,d=i,i={id},p={placement},q=2\x1b\\")?;
            }
            if let Some(new) = new {
                let image = images
                    .get(slot)
                    .expect("a slot with a placement has an image");
                let id = self.ensure_uploaded(out, new.content, image, &next)?;
                write!(
                    out,
                    "\x1b[{};{}H\x1b_Ga=p,i={id},p={placement},c={},r={},C=1,q=2\x1b\\",
                    u32::from(new.y) + 1,
                    u32::from(new.x) + 1,
                    new.cols,
                    new.rows
                )?;
            }
        }
        write!(out, "\x1b8")?;
        out.flush()?;
        self.placed = next.into_iter().map(Some).collect();
        Ok(())
    }

    fn id_of(&self, content: u64) -> Option<u32> {
        self.uploaded
            .iter()
            .find(|(key, _)| *key == content)
            .map(|(_, id)| *id)
    }

    /// The kitty id holding `content`'s pixels, uploading them first when
    /// the terminal does not have them yet. Evicts the oldest uploads that
    /// this frame does not need once the cap is reached.
    fn ensure_uploaded(
        &mut self,
        out: &mut impl Write,
        content: u64,
        image: &Graphic<'_>,
        needed: &[Placed],
    ) -> io::Result<u32> {
        if let Some(id) = self.id_of(content) {
            return Ok(id);
        }
        while self.uploaded.len() >= MAX_UPLOADED {
            let Some(victim) = self
                .uploaded
                .iter()
                .position(|(key, _)| !needed.iter().any(|placed| placed.content == *key))
            else {
                break;
            };
            let (_, id) = self.uploaded.remove(victim);
            delete_image(out, id)?;
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(FIRST_ID);
        // Track the id before writing so teardown can clean up an
        // upload that fails partway through.
        self.uploaded.push((content, id));
        transmit(out, id, image)?;
        Ok(id)
    }

    pub(crate) fn clear(&mut self, out: &mut impl Write) -> io::Result<()> {
        if self.uploaded.is_empty() && self.placed.is_empty() {
            return Ok(());
        }
        for (_, id) in &self.uploaded {
            delete_image(out, *id)?;
        }
        out.flush()?;
        self.uploaded.clear();
        self.placed.clear();
        Ok(())
    }
}

/// Deletes an image and every placement of it, freeing its pixels.
fn delete_image(out: &mut impl Write, id: u32) -> io::Result<()> {
    write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

fn transmit(out: &mut impl Write, id: u32, image: &Graphic<'_>) -> io::Result<()> {
    // 3,072 input bytes are 4,096 Base64 bytes, the protocol's chunk limit.
    let mut chunks = image.rgba.chunks(3072).peekable();
    let mut first = true;
    let mut encoded = [0_u8; 4096];
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        if first {
            write!(
                out,
                "\x1b_Ga=t,t=d,f=32,q=2,i={id},s={},v={},m={more};",
                image.width, image.height
            )?;
            first = false;
        } else {
            write!(out, "\x1b_Gm={more};")?;
        }
        let mut len = 0;
        for group in chunk.chunks(3) {
            let a = group[0];
            let b = group.get(1).copied().unwrap_or_default();
            let c = group.get(2).copied().unwrap_or_default();
            encoded[len] = BASE64[usize::from(a >> 2)];
            encoded[len + 1] = BASE64[usize::from((a & 3) << 4 | b >> 4)];
            encoded[len + 2] = if group.len() > 1 {
                BASE64[usize::from((b & 15) << 2 | c >> 6)]
            } else {
                b'='
            };
            encoded[len + 3] = if group.len() > 2 {
                BASE64[usize::from(c & 63)]
            } else {
                b'='
            };
            len += 4;
        }
        out.write_all(&encoded[..len])?;
        out.write_all(b"\x1b\\")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graphic(rgba: &[u8], x: u16, y: u16) -> Graphic<'_> {
        Graphic {
            x,
            y,
            cols: 4,
            rows: 2,
            width: 32,
            height: 32,
            rgba,
        }
    }

    #[test]
    fn images_upload_once_then_only_placements_move() {
        let mut graphics = Graphics::default();
        let rgba = vec![255; 32 * 32 * 4];
        let mut out = Vec::new();
        graphics.present(&mut out, &[graphic(&rgba, 1, 2)]).unwrap();
        let first = std::str::from_utf8(&out).unwrap().to_owned();
        assert!(first.starts_with("\x1b7\x1b_Ga=t,t=d,f=32,q=2,"));
        assert!(first.contains("s=32,v=32,m=1;"));
        assert!(first.contains("\x1b_Gm=0;"));
        assert!(first.contains("\x1b[3;2H\x1b_Ga=p,"));
        assert!(first.ends_with("\x1b8"));
        let first_bytes = out.len();

        // Same frame again: nothing is written.
        out.clear();
        graphics.present(&mut out, &[graphic(&rgba, 1, 2)]).unwrap();
        assert!(out.is_empty());

        // Scrolled: the pixels are not sent again, only a placement move.
        graphics.present(&mut out, &[graphic(&rgba, 1, 5)]).unwrap();
        let moved = std::str::from_utf8(&out).unwrap();
        assert!(!moved.contains("a=t"), "no re-upload: {moved:?}");
        assert!(moved.contains("a=d,d=i,"));
        assert!(moved.contains("\x1b[6;2H\x1b_Ga=p,"));
        assert!(
            out.len() * 20 < first_bytes,
            "move {} B vs upload {first_bytes} B",
            out.len()
        );

        // Gone: the placement goes away; the image is freed at teardown.
        out.clear();
        graphics.present(&mut out, &[]).unwrap();
        assert!(std::str::from_utf8(&out).unwrap().contains("a=d,d=i,"));
        out.clear();
        graphics.clear(&mut out).unwrap();
        assert!(
            std::str::from_utf8(&out)
                .unwrap()
                .contains(&format!("d=I,i={FIRST_ID},"))
        );
    }

    #[test]
    fn identical_pixels_in_two_slots_share_one_upload() {
        let mut graphics = Graphics::default();
        let rgba = vec![7; 32 * 32 * 4];
        let mut out = Vec::new();
        graphics
            .present(&mut out, &[graphic(&rgba, 0, 0), graphic(&rgba, 0, 3)])
            .unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert_eq!(text.matches("a=t,").count(), 1);
        assert_eq!(text.matches("a=p,").count(), 2);
    }
}
