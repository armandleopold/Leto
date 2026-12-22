//! A colour for every pixel (4:4:4), in pictures any decoder takes.
//!
//! Video keeps one colour for each square of four pixels (4:2:0). In a film
//! nobody sees it; thin coloured text on a coloured ground is smeared by
//! it. Codecs have a way to keep every colour, but few graphics cards
//! decode it, and those of phones and of Snapdragon PCs do not. So Leto's
//! own host lays the three full planes out in an ordinary 4:2:0 picture
//! twice as high, which holds exactly as many samples, and the client puts
//! them back in place as it draws. Any encoder and any decoder of ordinary
//! pictures does. Windows' Remote Desktop has the same idea (AVC 444, in
//! MS-RDPEGFX), with two pictures where this has one.
//!
//! For a picture `width` by `height`, both even, the tall one holds:
//!
//! - in its brightness, rows 0 to `height`: the brightness;
//! - in the rows below, the colours of the odd columns, every row: the first
//!   colour (U) in the left half, the second (V) in the right half;
//! - in its colours, rows 0 to `height / 2`: those of the even columns of
//!   the even rows, so that the top half is a picture by itself;
//! - in the rows below, those of the even columns of the odd rows.
//!
//! Each part looks like a smaller copy of the picture, which is what an
//! encoder is good at. Nothing is averaged: what comes out is what went in,
//! but for what the encoder loses.
//!
//! The layout is written here, in the card's program that makes it
//! (`screen/windows/convert.rs`) and in those that undo it (`straight.rs`
//! and `card.rs`). Host and client are not always of the same version: once
//! released it does not change, and another one gets another name in
//! `serverinfo`.

/// Lays the planes of a picture `width` by `height`, one byte a pixel each
/// (brightness, then the two colours), out in the three planes of a picture
/// twice as high in I420. Returns `false`, and leaves `tall` alone, when a
/// side is odd or a plane is not of that size.
pub fn pack(
    (width, height): (usize, usize),
    [luma, blue, red]: [&[u8]; 3],
    [tall_luma, tall_blue, tall_red]: [&mut Vec<u8>; 3],
) -> bool {
    let pixels = width * height;
    if pixels == 0
        || !width.is_multiple_of(2)
        || !height.is_multiple_of(2)
        || [luma, blue, red].iter().any(|plane| plane.len() != pixels)
    {
        return false;
    }
    tall_luma.clear();
    tall_luma.extend_from_slice(luma);
    for (blue, red) in blue.chunks_exact(width).zip(red.chunks_exact(width)) {
        tall_luma.extend(blue.iter().skip(1).step_by(2));
        tall_luma.extend(red.iter().skip(1).step_by(2));
    }
    for (tall, plane) in [(tall_blue, blue), (tall_red, red)] {
        tall.clear();
        for first in [0, 1] {
            for row in plane.chunks_exact(width).skip(first).step_by(2) {
                tall.extend(row.iter().step_by(2));
            }
        }
    }
    true
}

/// The two colours of the pixel at `x`, `y` of a picture `width` by
/// `height`, from the planes of the tall one in NV12, rows `stride` bytes
/// apart in both.
pub(crate) fn colour_at(
    (width, height): (usize, usize),
    stride: usize,
    luma: &[u8],
    chroma: &[u8],
    (x, y): (usize, usize),
) -> [u8; 2] {
    if x % 2 == 1 {
        let row = (height + y) * stride;
        [luma[row + x / 2], luma[row + width / 2 + x / 2]]
    } else {
        let at = (y / 2 + (y % 2) * (height / 2)) * stride + x;
        [chroma[at], chroma[at + 1]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Planes, convert::Nv12};

    #[test]
    fn every_pixel_gets_its_own_colour_back() {
        let (width, height) = (10, 6);
        let plane = |seed: usize| -> Vec<u8> {
            (0..width * height).map(|at| ((at * 37 + seed * 91) % 251) as u8).collect()
        };
        let (y, u, v) = (plane(0), plane(1), plane(2));
        let mut tall = [Vec::new(), Vec::new(), Vec::new()];
        let [a, b, c] = &mut tall;
        assert!(pack((width, height), [&y, &u, &v], [a, b, c]));
        let [luma, blue, red] = &tall;
        // As many samples as an ordinary picture twice as high.
        assert_eq!(luma.len(), width * height * 2);
        assert_eq!((blue.len(), red.len()), (width * height / 2, width * height / 2));

        // Through a decoder that pads its rows.
        let mut planes = Planes::default();
        let stride = 16;
        let padded: Vec<u8> =
            luma.chunks_exact(width).flat_map(|row| row.iter().copied().chain([0; 6])).collect();
        let pairs: Vec<u8> = blue.iter().zip(red).flat_map(|(&blue, &red)| [blue, red]).collect();
        let pairs: Vec<u8> =
            pairs.chunks_exact(width).flat_map(|row| row.iter().copied().chain([0; 6])).collect();
        let source = Nv12 { width, height: height * 2, stride, luma: &padded, chroma: &pairs };
        assert!(planes.copy_nv12(&source));
        assert!(planes.unfold(width, height));
        assert_eq!((planes.width, planes.height), (width, height));
        for at in 0..width * height {
            let place = (at % width, at / width);
            let colour =
                colour_at((width, height), planes.stride, &planes.luma, &planes.chroma, place);
            assert_eq!(colour, [u[at], v[at]], "{place:?}");
            assert_eq!(planes.luma[at], y[at], "{place:?}");
        }
    }

    #[test]
    fn an_odd_size_or_a_short_plane_is_refused() {
        let plane = [0u8; 12];
        let mut tall = [Vec::new(), Vec::new(), Vec::new()];
        let [a, b, c] = &mut tall;
        assert!(!pack((3, 4), [&plane; 3], [a, b, c]));
        assert!(!pack((4, 3), [&plane; 3], [a, b, c]));
        assert!(!pack((4, 4), [&plane; 3], [a, b, c]));
    }
}
