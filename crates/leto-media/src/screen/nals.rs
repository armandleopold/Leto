//! What is in an encoded picture, as far as a host needs to know: whether a
//! decoder can start with it, and whether it carries what a decoder needs
//! to know first.
//!
//! H.264 and H.265 pictures are units that each start with 0, 0, 1 and a
//! byte that says what the unit is. AV1 pictures are units that each say
//! their own length.

use leto_core::engine::Codec;

/// The kinds of the units of an H.264 or H.265 picture, in order.
fn kinds(codec: Codec, data: &[u8]) -> impl Iterator<Item = u8> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        while at + 3 < data.len() {
            if data[at] == 0 && data[at + 1] == 0 && data[at + 2] == 1 {
                let said = data[at + 3];
                at += 4;
                return Some(match codec {
                    Codec::H264 => said & 0x1f,
                    _ => (said >> 1) & 0x3f,
                });
            }
            at += 1;
        }
        None
    })
}

/// The kinds of the units of an AV1 picture, in order. Units that do not
/// say their length end the list: the rest cannot be told apart.
fn av1_kinds(data: &[u8]) -> impl Iterator<Item = u8> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let said = *data.get(at)?;
        let kind = (said >> 3) & 0x0f;
        let (extended, sized) = (said & 0x04 != 0, said & 0x02 != 0);
        at += 1 + usize::from(extended);
        if sized {
            // The length, seven bits a byte, the lowest first.
            let mut length = 0usize;
            for shift in 0..4 {
                let Some(byte) = data.get(at) else { break };
                at += 1;
                length |= usize::from(byte & 0x7f) << (7 * shift);
                if byte & 0x80 == 0 {
                    break;
                }
            }
            at = at.saturating_add(length);
        } else {
            at = usize::MAX;
        }
        Some(kind)
    })
}

/// Whether a decoder can start with this picture.
pub fn starts_anew(codec: Codec, data: &[u8]) -> bool {
    match codec {
        // A picture all of whose parts stand alone.
        Codec::H264 => kinds(codec, data).any(|kind| kind == 5),
        // The pictures a decoder may enter at.
        Codec::H265 => kinds(codec, data).any(|kind| (16..=23).contains(&kind)),
        // What a decoder needs to know first is sent with those pictures.
        Codec::Av1 => av1_kinds(data).any(|kind| kind == 1),
    }
}

/// Whether the picture carries what a decoder needs to know before any
/// picture: the sizes and the ways of the stream.
pub fn says_how(codec: Codec, data: &[u8]) -> bool {
    match codec {
        Codec::H264 => kinds(codec, data).any(|kind| kind == 7),
        Codec::H265 => kinds(codec, data).any(|kind| kind == 33),
        Codec::Av1 => av1_kinds(data).any(|kind| kind == 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_h264_picture_says_whether_a_decoder_can_start_with_it() {
        // What a decoder needs first, then a picture that stands alone.
        let whole = [0, 0, 0, 1, 0x67, 9, 9, 0, 0, 0, 1, 0x68, 9, 0, 0, 1, 0x65, 1, 2, 3];
        assert!(starts_anew(Codec::H264, &whole));
        assert!(says_how(Codec::H264, &whole));
        // A picture that leans on the one before.
        let leaning = [0, 0, 0, 1, 0x09, 0x10, 0, 0, 1, 0x41, 1, 2, 3];
        assert!(!starts_anew(Codec::H264, &leaning));
        assert!(!says_how(Codec::H264, &leaning));
        // One that stands alone and says nothing first.
        let bare = [0, 0, 1, 0x65, 1, 2, 3];
        assert!(starts_anew(Codec::H264, &bare));
        assert!(!says_how(Codec::H264, &bare));
        assert!(!starts_anew(Codec::H264, &[]));
        assert!(!starts_anew(Codec::H264, &[0, 0, 1]));
    }

    #[test]
    fn an_h265_picture_says_it_too() {
        // Kinds 32, 33 and 34, then 19: the byte holds the kind one bit up.
        let whole =
            [0, 0, 0, 1, 0x40, 1, 0, 0, 0, 1, 0x42, 1, 0, 0, 0, 1, 0x44, 1, 0, 0, 1, 0x26, 1, 7];
        assert!(starts_anew(Codec::H265, &whole));
        assert!(says_how(Codec::H265, &whole));
        // Kind 1: a picture that leans on others.
        let leaning = [0, 0, 0, 1, 0x02, 1, 7, 7];
        assert!(!starts_anew(Codec::H265, &leaning));
        assert!(!says_how(Codec::H265, &leaning));
    }

    #[test]
    fn an_av1_picture_that_says_how_the_stream_is_made_starts_anew() {
        // A delimiter of no length, what a decoder needs first on three
        // bytes, then a picture.
        let whole = [0x12, 0, 0x0a, 3, 1, 2, 3, 0x32, 2, 9, 9];
        assert!(starts_anew(Codec::Av1, &whole));
        let leaning = [0x12, 0, 0x32, 2, 9, 9];
        assert!(!starts_anew(Codec::Av1, &leaning));
        // A length that goes past the end ends the list.
        assert!(!starts_anew(Codec::Av1, &[0x32, 0xff, 0xff, 0xff]));
    }
}
