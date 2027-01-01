//! H.264 for VNC's Open H.264 encoding: the decoders the RFB crate asks for
//! ([`rfb::video`]), on `crates/media` as RDP's are: NVDEC, VA-API or libavcodec's
//! own, by `--decoder` or whichever opens first.
use rfb::video::{Decoder, Frame, Video};

/// What [`rfb::Options::video`] takes.
pub const VIDEO: Video = Video(open);

fn open(width: u32, height: u32) -> Result<Box<dyn Decoder>, String> {
    Ok(Box::new(Stream { decoder: media::VideoDecoder::new(width, height)? }))
}

/// One context's stream.
struct Stream {
    decoder: media::VideoDecoder,
}

impl Decoder for Stream {
    fn decode(&mut self, data: &[u8], width: u32, height: u32) -> Result<Option<Frame>, String> {
        let (mut last, mut wrong) = (None, None);
        // Every frame is decoded, whatever the one before it did: the decoder keeps in
        // step with the stream. A frame that failed spoils those after it, which are
        // made from it, until one that needs none before it.
        for unit in media::access_units(data) {
            match self.decoder.decode(unit) {
                Ok(Some(picture)) => {
                    if media::has_idr(unit) {
                        wrong = None;
                    }
                    last = Some(pack(&picture, width, height));
                }
                Ok(None) => {}
                Err(why) => wrong = Some(why),
            }
        }
        // A hardware decoder that gave up without the stream's earlier pictures: what
        // the one in its place decodes is wrong until the next key frame.
        if self.decoder.take_keyframe_request() && wrong.is_none() {
            wrong = Some("the hardware decoder failed, and the pictures it had decoded are lost".into());
        }
        match wrong {
            Some(why) => Err(why),
            None => Ok(last),
        }
    }
}

/// `picture`, cut at its right and bottom to `width`×`height`, its three planes packed.
fn pack(picture: &media::Picture<'_>, width: u32, height: u32) -> Frame {
    let (w, h) = (picture.width.min(width) as usize, picture.height.min(height) as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let mut yuv = Vec::with_capacity(w * h + 2 * cw * ch);
    for (plane, (across, down)) in [(w, h), (cw, ch), (cw, ch)].into_iter().enumerate() {
        let stride = picture.strides[plane] as usize;
        for row in 0..down {
            yuv.extend_from_slice(&picture.planes[plane][row * stride..][..across]);
        }
    }
    // A stream that doesn't say takes BT.601's weights, as the encoding's first
    // viewer (TigerVNC's) does for every stream.
    let colours = remote::Colours::Video { hd: picture.bt709.unwrap_or(false), full: picture.full_range };
    Frame { width: w as u32, height: h as u32, yuv, colours }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 64×64 from x264: a key frame and five that follow it, each with a delimiter.
    const STREAM: &[u8] = include_bytes!("../../../media/testdata/idr-then-p.h264");

    fn opened(width: u32, height: u32) -> Stream {
        Stream { decoder: media::VideoDecoder::open_for(media::Backend::Software, width, height).unwrap() }
    }

    #[test]
    fn a_rectangles_frames_are_all_decoded_and_the_last_picture_is_the_answer() {
        let units = media::access_units(STREAM);
        assert_eq!(units.len(), 6);
        // One by one, and all in one rectangle: the same last picture.
        let mut one = opened(64, 64);
        let mut each = Vec::new();
        for unit in &units {
            each.push(one.decode(unit, 64, 64).unwrap().expect("a picture for each frame"));
        }
        let all = opened(64, 64).decode(STREAM, 64, 64).unwrap().expect("a picture");
        assert_eq!(&all, each.last().unwrap());
        assert_ne!(each[0], each[5], "the frames differ");
        // Its planes packed, and the colours of a stream that says nothing of them.
        assert_eq!((all.width, all.height, all.yuv.len()), (64, 64, 64 * 64 * 3 / 2));
        assert_eq!(all.colours, remote::Colours::Video { hd: false, full: false });
        // The first three, then the rest: where the stream is cut between rectangles
        // makes no difference.
        let mut parts = opened(64, 64);
        assert_eq!(parts.decode(&units[..3].concat(), 64, 64).unwrap().as_ref(), Some(&each[2]));
        assert_eq!(parts.decode(&units[3..].concat(), 64, 64).unwrap().as_ref(), Some(&each[5]));
    }

    #[test]
    fn a_picture_larger_than_its_rectangle_is_cut_at_the_right_and_the_bottom() {
        let whole = opened(64, 64).decode(STREAM, 64, 64).unwrap().unwrap();
        // 61×50 of it: odd across, so the colour planes are 31 wide.
        let cut = opened(61, 50).decode(STREAM, 61, 50).unwrap().unwrap();
        assert_eq!((cut.width, cut.height, cut.yuv.len()), (61, 50, 61 * 50 + 2 * 31 * 25));
        for row in 0..50 {
            assert_eq!(cut.yuv[row * 61..][..61], whole.yuv[row * 64..][..61], "row {row}");
        }
        let (colours, colours_whole) = (&cut.yuv[61 * 50..], &whole.yuv[64 * 64..]);
        for plane in 0..2 {
            for row in 0..25 {
                assert_eq!(colours[plane * 31 * 25 + row * 31..][..31], colours_whole[plane * 32 * 32 + row * 32..][..31], "plane {plane}, row {row}");
            }
        }
        // A rectangle larger than the picture (a server shouldn't): the picture as it is.
        let small = opened(80, 80).decode(STREAM, 80, 80).unwrap().unwrap();
        assert_eq!((small.width, small.height), (64, 64));
        assert_eq!(small, whole);
    }

    #[test]
    fn what_isnt_a_stream_is_an_error_and_a_key_frame_mends_it() {
        let units = media::access_units(STREAM);
        let mut s = opened(64, 64);
        // Frames with none before them, and bytes that are no frame.
        assert!(!matches!(s.decode(units[1], 64, 64), Ok(Some(_))));
        assert!(!matches!(s.decode(&[0, 0, 0, 1, 0x65, 0xff, 0x00, 0x12], 64, 64), Ok(Some(_))));
        assert_eq!(s.decode(&[], 64, 64), Ok(None));
        // The stream from its key frame on decodes as in a new decoder.
        let fresh = opened(64, 64).decode(STREAM, 64, 64).unwrap();
        assert_eq!(s.decode(STREAM, 64, 64).unwrap(), fresh);
        // The decoder the session opens (whichever backend this machine has) gives a
        // picture of the same size.
        let mut real = VIDEO.0(64, 64).expect("an H.264 decoder");
        let picture = real.decode(STREAM, 64, 64).unwrap().expect("a picture");
        assert_eq!((picture.width, picture.height, picture.yuv.len()), (64, 64, 64 * 64 * 3 / 2));
    }
}
