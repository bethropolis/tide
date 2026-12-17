//! Kitty graphics direct-transfer presenter.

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

#[derive(Default)]
pub(crate) struct Graphics {
    visible: Vec<u64>,
}

// Use IDs in our own range so cleanup only deletes Tide's placements.
const FIRST_ID: u32 = 0x5449_0001;
const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

impl Graphics {
    pub(crate) fn present(
        &mut self,
        out: &mut impl Write,
        images: &[Graphic<'_>],
    ) -> io::Result<()> {
        let next: Vec<_> = images
            .iter()
            .map(|image| {
                let mut hasher = DefaultHasher::new();
                image.hash(&mut hasher);
                hasher.finish()
            })
            .collect();
        if next == self.visible {
            return Ok(());
        }
        write!(out, "\x1b7")?;
        for index in 0..next.len().max(self.visible.len()) {
            if next.get(index) == self.visible.get(index) {
                continue;
            }
            let id = FIRST_ID + index as u32;
            if index < self.visible.len() {
                delete(out, id)?;
            }
            if let Some(image) = images.get(index) {
                // Track the ID before writing so teardown can clean up a
                // transmission that fails partway through.
                if index >= self.visible.len() {
                    self.visible.push(0);
                }
                transmit(out, id, image)?;
            }
        }
        write!(out, "\x1b8")?;
        out.flush()?;
        self.visible = next;
        Ok(())
    }

    pub(crate) fn clear(&mut self, out: &mut impl Write) -> io::Result<()> {
        if self.visible.is_empty() {
            return Ok(());
        }
        for index in 0..self.visible.len() {
            delete(out, FIRST_ID + index as u32)?;
        }
        out.flush()?;
        self.visible.clear();
        Ok(())
    }
}

fn delete(out: &mut impl Write, id: u32) -> io::Result<()> {
    write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

fn transmit(out: &mut impl Write, id: u32, image: &Graphic<'_>) -> io::Result<()> {
    write!(
        out,
        "\x1b[{};{}H",
        u32::from(image.y) + 1,
        u32::from(image.x) + 1
    )?;
    // 3,072 input bytes are 4,096 Base64 bytes, the protocol's chunk limit.
    let mut chunks = image.rgba.chunks(3072).peekable();
    let mut first = true;
    let mut encoded = [0_u8; 4096];
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        if first {
            write!(
                out,
                "\x1b_Ga=T,t=d,f=32,q=2,C=1,i={id},s={},v={},c={},r={},m={more};",
                image.width, image.height, image.cols, image.rows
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

    #[test]
    fn native_images_are_chunked_reused_and_deleted_by_id() {
        let mut graphics = Graphics::default();
        let rgba = vec![255; 32 * 32 * 4];
        let image = Graphic {
            x: 1,
            y: 2,
            cols: 4,
            rows: 2,
            width: 32,
            height: 32,
            rgba: &rgba,
        };
        let mut out = Vec::new();
        graphics
            .present(&mut out, std::slice::from_ref(&image))
            .unwrap();
        let output = std::str::from_utf8(&out).unwrap();
        assert!(output.starts_with("\x1b7\x1b[3;2H\x1b_Ga=T,"));
        assert!(output.contains("s=32,v=32,c=4,r=2,m=1;"));
        assert!(output.contains("\x1b_Gm=0;"));
        assert!(output.ends_with("==\x1b\\\x1b8"));
        out.clear();
        graphics.present(&mut out, &[image]).unwrap();
        assert!(out.is_empty());
        graphics.present(&mut out, &[]).unwrap();
        assert!(
            std::str::from_utf8(&out)
                .unwrap()
                .contains(&format!("d=I,i={FIRST_ID},"))
        );
    }
}
