//! A decoded picture handed out where it is ([`Kept`]): in the GPU's memory, which the
//! same GPU can draw from with nothing copied back, or in ours. It is libavcodec's own
//! picture, held by reference: the decoder goes on meanwhile and doesn't write to it.

use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::{error, sys, Backend, H264Decoder, P};

/// Pictures a hardware decoder has room for beyond those its stream needs, so that this
/// many can be handed out: it has a fixed number, and with none free it fails. An AVC444
/// update is two pictures; one is drawn while the next is decoded, and a third is waited
/// for by the GPU.
pub(super) const SPARE: usize = 6;

/// Whether each hardware backend's pictures may stay in the GPU's memory ([`keep`]).
static KEEP: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];

/// Whether who draws the pictures can draw from `backend`'s memory (at first: no, and
/// they are copied back). It may say so before there is a decoder, and take it back when
/// a picture of it couldn't be drawn from: [`Kept::copied`] then helps that one.
pub fn keep(backend: Backend, on: bool) {
    if let Some(slot) = backend.slot() {
        KEEP[slot].store(on, Ordering::Relaxed);
    }
}

/// Copy every picture to our memory, whatever [`keep`] says: to compare, or where drawing
/// from the decoder's goes wrong in a way that can't be told.
pub fn copy_always() {
    COPY.store(true, Ordering::Relaxed);
}

static COPY: AtomicBool = AtomicBool::new(false);

fn keeps(backend: Backend) -> bool {
    !COPY.load(Ordering::Relaxed) && backend.slot().is_some_and(|slot| KEEP[slot].load(Ordering::Relaxed))
}

/// An `AVFrame` of ours, freed (its hold on the picture given up) with this.
struct Frame(*mut sys::AVFrame);

// A frame is only read once made, and libavutil counts its references atomically. What
// giving up the last one does (CUDA, VA-API) may be done on any thread.
unsafe impl Send for Frame {}
unsafe impl Sync for Frame {}

impl Frame {
    /// Another hold on the picture `f` holds.
    unsafe fn of(f: *const sys::AVFrame) -> Result<Self, String> {
        match sys::av_frame_clone(f) {
            c if c.is_null() => Err("out of memory".into()),
            c => Ok(Self(c)),
        }
    }

    fn empty() -> Result<Self, String> {
        match unsafe { sys::av_frame_alloc() } {
            f if f.is_null() => Err("out of memory".into()),
            f => Ok(Self(f)),
        }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe { sys::av_frame_free(&mut self.0) }
    }
}

/// A decoded picture (4:2:0), held until this is dropped.
pub struct Kept {
    /// The descriptors of `frame`'s memory (VA-API); goes before it.
    shared: Option<Frame>,
    frame: Frame,
    /// Where `frame` is, if not in our memory.
    on: Option<Backend>,
    /// What shows of it, and all that was decoded (whole macroblocks).
    size: (u32, u32),
    coded: (u32, u32),
    /// Counted by its decoder ([`SPARE`]).
    _out: Arc<()>,
}

/// One plane's worth of a picture's memory shared as descriptors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    /// DRM's name for its pixels (`R8  ` brightness, `GR88` colours).
    pub fourcc: u32,
    pub modifier: u64,
    /// Descriptor (the picture's own), offset and bytes a row of each part.
    pub parts: Vec<(RawFd, u32, u32)>,
}

/// Where a picture's planes are: the brightness, then the two colours at half size, as
/// pairs in one plane (NV12) unless said otherwise.
pub enum Memory<'a> {
    /// Ours: each plane with its bytes a row; three planes, or two with `paired` colours.
    System { planes: [(&'a [u8], usize); 3], paired: bool },
    /// CUDA's: its context and stream, the two planes' addresses and their bytes a row.
    Cuda { context: *mut std::ffi::c_void, stream: *mut std::ffi::c_void, planes: [(u64, usize); 2] },
    /// The GPU's, as descriptors to import: the two planes.
    DmaBuf { layers: [Layer; 2] },
}

/// AV_HWFRAME_MAP_READ.
const MAP_READ: i32 = 1;

/// The first members of `AVCUDADeviceContext` (its header needs NVIDIA's).
#[repr(C)]
struct CudaDevice {
    context: *mut std::ffi::c_void,
    stream: *mut std::ffi::c_void,
}

impl H264Decoder {
    /// Decode one access unit, and hand its picture out where it is: in the GPU's memory
    /// if the hardware decoded it, whoever draws can use it there ([`keep`]) and not too
    /// many are out already, else in ours. Errors and falling back are as
    /// [`decode`](Self::decode)'s.
    pub fn decode_kept(&mut self, data: &[u8]) -> Result<Option<Kept>, String> {
        let stays = self.spare > 0 && keeps(self.backend) && Arc::strong_count(&self.out) <= self.spare;
        // (A picture that can't be shared as descriptors is no failure of the decoder's.)
        if !self.advance(data, if stays { |_| Ok(()) } else { Self::copy_back })? {
            return Ok(None);
        }
        let hardware = self.decoded_by() != Backend::Software;
        if !(stays && hardware) {
            let copied = hardware.then_some(self.sw);
            return self.hold(copied.unwrap_or(self.frame), None).map(Some);
        }
        if self.backend != Backend::Vaapi {
            return self.hold(self.frame, None).map(Some);
        }
        // (Shared, but in a way that can't be drawn from, is no better than not shared.)
        match unsafe { share(self.frame) }.and_then(|shared| self.hold(self.frame, Some(shared))) {
            Ok(kept) => Ok(Some(kept)),
            Err(e) => {
                eprintln!("H.264: {e}; pictures are copied through memory");
                keep(self.backend, false);
                self.copy_back()?;
                self.hold(self.sw, None).map(Some)
            }
        }
    }

    /// All that was decoded of the latest picture, which shows `size`. In the GPU's memory
    /// it is what was made room for: the GPU reads that much, so it has to be this
    /// picture's own and not what the stream has come to say since.
    fn coded(&self, size: (u32, u32)) -> (u32, u32) {
        let side = |v: i32| u32::try_from(v).unwrap_or(0);
        // SAFETY: our own frame and context; a hardware frame's context is an
        // `AVHWFramesContext`, alive while the frame is.
        unsafe {
            match at!(frame, self.frame, hw_frames_ctx).as_ref() {
                Some(b) => {
                    let room = b.data.cast::<sys::AVHWFramesContext>();
                    (side(at!(frames, room, width)), side(at!(frames, room, height)))
                }
                None => {
                    let c = self.ctx;
                    coded_of(size, (side(at!(ctx, c, width)), side(at!(ctx, c, height))), (side(at!(ctx, c, coded_width)), side(at!(ctx, c, coded_height))))
                }
            }
        }
    }

    fn hold(&self, frame: *const sys::AVFrame, shared: Option<Frame>) -> Result<Kept, String> {
        let copied = std::ptr::eq(frame, self.sw);
        let side = |v: i32| u32::try_from(v).unwrap_or(0);
        unsafe {
            let f = &*frame;
            let size = (side(f.width), side(f.height));
            let kept = Kept {
                shared,
                frame: Frame::of(frame)?,
                on: (!copied && !self.in_software).then_some(self.backend).filter(|b| *b != Backend::Software),
                size,
                coded: self.coded(size),
                _out: self.out.clone(),
            };
            kept.check()?;
            Ok(kept)
        }
    }
}

/// All that was decoded of a picture that shows `size`, where the stream's latest header
/// says `shows` and `coded`. A picture may come out after the header that follows it (a
/// stream that reorders its pictures): the header isn't its own then, and it was decoded
/// in whole macroblocks.
fn coded_of(size: (u32, u32), shows: (u32, u32), coded: (u32, u32)) -> (u32, u32) {
    let whole = (size.0.next_multiple_of(16), size.1.next_multiple_of(16));
    if size == shows { (coded.0.max(size.0), coded.1.max(size.1)) } else { whole }
}

/// The memory of VA-API's picture `f` as descriptors, once it is decoded (this waits).
unsafe fn share(f: *const sys::AVFrame) -> Result<Frame, String> {
    let shared = Frame::empty()?;
    (*shared.0).format = sys::drm_prime();
    match sys::av_hwframe_map(shared.0, f, MAP_READ) {
        rc if rc < 0 => Err(format!("the decoder's memory can't be shared: {}", error(rc))),
        _ => Ok(shared),
    }
}

impl Kept {
    /// What shows of the picture.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// All that was decoded, in whole macroblocks.
    pub fn coded(&self) -> (u32, u32) {
        self.coded
    }

    /// The bytes it holds, wherever they are.
    pub fn bytes(&self) -> usize {
        self.coded.0 as usize * self.coded.1 as usize * 3 / 2
    }

    /// Whether it is in the GPU's memory, and which decoder's.
    pub fn on(&self) -> Option<Backend> {
        self.on
    }

    /// The same picture copied to our memory, when it couldn't be drawn from where it is.
    pub fn copied(&self) -> Result<Kept, String> {
        let to = Frame::empty()?;
        match unsafe { sys::av_hwframe_transfer_data(to.0, self.frame.0, 0) } {
            rc if rc < 0 => Err(format!("av_hwframe_transfer_data: {}", error(rc))),
            _ => {
                let copy = Kept { shared: None, frame: to, on: None, size: self.size, coded: self.coded, _out: self._out.clone() };
                copy.check()?;
                Ok(copy)
            }
        }
    }

    /// Whether [`memory`](Self::memory) can say where it is.
    fn check(&self) -> Result<(), String> {
        self.read().map(|_| ())
    }

    /// Where its planes are.
    pub fn memory(&self) -> Memory<'_> {
        // (Checked when it was made.)
        self.read().unwrap_or(Memory::System { planes: [(&[], 0); 3], paired: false })
    }

    fn read(&self) -> Result<Memory<'_>, String> {
        let f = unsafe { &*self.frame.0 };
        if self.size.0 == 0 || self.size.1 == 0 || self.size.0 > self.coded.0 || self.size.1 > self.coded.1 {
            return Err("bad picture layout".into());
        }
        match self.on {
            None => self.in_memory(f),
            Some(Backend::Vaapi) => self.descriptors(),
            Some(_) => {
                // SAFETY: our own frame.
                let room = unsafe { at!(frame, self.frame.0, hw_frames_ctx) };
                if f.data[0].is_null() || f.data[1].is_null() || f.linesize[0] < f.width || f.linesize[1] < f.width || room.is_null() {
                    return Err("bad picture layout".into());
                }
                // SAFETY: a CUDA frame's context is `AVHWFramesContext`, its device's
                // `hwctx` an `AVCUDADeviceContext`, both alive while the frame is.
                let device = unsafe {
                    let frames = (*room).data.cast::<sys::AVHWFramesContext>();
                    &*at!(device, at!(frames, frames, device_ctx), hwctx).cast::<CudaDevice>()
                };
                let plane = |i: usize| (f.data[i] as u64, f.linesize[i] as usize);
                Ok(Memory::Cuda { context: device.context, stream: device.stream, planes: [plane(0), plane(1)] })
            }
        }
    }

    fn in_memory(&self, f: &sys::AVFrame) -> Result<Memory<'_>, String> {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let paired = f.format == P::AV_PIX_FMT_NV12.0;
        if !paired && f.format != P::AV_PIX_FMT_YUV420P.0 && f.format != P::AV_PIX_FMT_YUVJ420P.0 {
            return Err(format!("unexpected pixel format {}", f.format));
        }
        let plane = |i: usize, across: usize, rows: usize| {
            let stride = usize::try_from(f.linesize[i]).unwrap_or(0);
            if f.data[i].is_null() || stride < across {
                return Err("bad picture layout".to_string());
            }
            // SAFETY: libavutil's plane of at least `rows` rows of `stride` bytes.
            Ok((unsafe { std::slice::from_raw_parts(f.data[i], stride * rows) }, stride))
        };
        let planes = if paired { [plane(0, w, h)?, plane(1, 2 * cw, ch)?, (&[][..], 0)] } else { [plane(0, w, h)?, plane(1, cw, ch)?, plane(2, cw, ch)?] };
        Ok(Memory::System { planes, paired })
    }

    fn descriptors(&self) -> Result<Memory<'_>, String> {
        let shared = self.shared.as_ref().ok_or("no descriptors")?;
        // SAFETY: a DRM_PRIME frame's first plane is its descriptor, alive with it.
        let d = unsafe { (*shared.0).data[0].cast::<sys::AVDRMFrameDescriptor>().as_ref() }.ok_or("no descriptors")?;
        if d.nb_layers != 2 {
            return Err(format!("the decoder's memory has {} layers, not a plane each", d.nb_layers));
        }
        // (Rows of the brightness, and of the colours.)
        let layer = |i: usize, rows: u32| {
            let l = &d.layers[i];
            let mut layer = Layer { fourcc: l.format, modifier: 0, parts: Vec::new() };
            for p in l.planes.get(..usize::try_from(l.nb_planes).unwrap_or(0)).unwrap_or(&[]) {
                let o = usize::try_from(p.object_index).ok().filter(|&o| o < d.nb_objects.max(0) as usize).and_then(|o| d.objects.get(o)).ok_or("bad descriptors")?;
                let (Ok(offset), Ok(pitch)) = (u32::try_from(p.offset), u32::try_from(p.pitch)) else { return Err("bad descriptors") };
                // Who imports it is told its size: it must be there. (Of a layer's parts only
                // the first is pixels; some memory's size isn't known.)
                let end = u64::from(offset) + u64::from(pitch) * u64::from(rows);
                if layer.parts.is_empty() && o.size > 0 && end > o.size as u64 {
                    return Err("the decoder's memory is smaller than its picture");
                }
                layer.modifier = o.format_modifier;
                layer.parts.push((o.fd, offset, pitch));
            }
            if layer.parts.is_empty() { Err("bad descriptors") } else { Ok(layer) }
        };
        Ok(Memory::DmaBuf { layers: [layer(0, self.coded.1)?, layer(1, self.coded.1.div_ceil(2))?] })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The planes of `m` (in our memory) without their padding, the colours apart.
    fn packed(k: &Kept) -> Vec<u8> {
        let (w, h) = (k.size().0 as usize, k.size().1 as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let Memory::System { planes, paired } = k.memory() else { panic!("not in our memory") };
        let mut out: Vec<u8> = (0..h).flat_map(|y| planes[0].0[y * planes[0].1..][..w].to_vec()).collect();
        for c in 0..2 {
            let (plane, step, at) = if paired { (planes[1], 2, c) } else { (planes[1 + c], 1, 0) };
            out.extend((0..ch).flat_map(|y| (0..cw).map(move |x| plane.0[y * plane.1 + x * step + at])));
        }
        out
    }

    /// Pictures handed out are the ones a copying decoder gives, wherever they are, and stay
    /// so while the decoder goes on; past its spare ones a hardware decoder copies.
    #[test]
    fn pictures_handed_out_stay_as_they_are() {
        let units = crate::tests::units();
        for b in [Backend::Software, Backend::Cuda, Backend::Vaapi] {
            keep(b, true);
            let Ok(mut d) = H264Decoder::open_limited(b, 0, SPARE) else { continue };
            let mut plain = H264Decoder::open(b).unwrap();
            let mut held = Vec::new();
            // (The stream again and again, to hold more than there is room for.)
            for u in units.iter().cycle().take(3 * SPARE.max(units.len())) {
                let Some(p) = plain.decode(u).unwrap() else { continue };
                let (w, h) = (p.width as usize, p.height as usize);
                let mut want = Vec::new();
                for (i, (w, h)) in [(w, h), (w.div_ceil(2), h.div_ceil(2)), (w.div_ceil(2), h.div_ceil(2))].into_iter().enumerate() {
                    (0..h).for_each(|y| want.extend_from_slice(&p.planes[i][y * p.strides[i] as usize..][..w]));
                }
                held.push((d.decode_kept(u).unwrap().expect("a picture"), want));
            }
            let in_place = held.iter().filter(|(k, _)| k.on().is_some()).count();
            println!("{}: {} pictures held, {in_place} on the GPU", b.name(), held.len());
            assert!(held.len() > SPARE && in_place <= SPARE);
            for (i, (k, want)) in held.iter().enumerate() {
                let got = if k.on().is_some() { packed(&k.copied().unwrap()) } else { packed(k) };
                assert!(got == *want, "{}: picture {i} changed", b.name());
            }
            // Given back, there is room again.
            held.clear();
            assert_eq!(Arc::strong_count(&d.out), 1);
            assert_eq!(d.decode_kept(units[0]).unwrap().unwrap().on().is_some(), in_place > 0);
        }
    }

    /// A 320×180 stream that reorders its pictures and goes on at 640×360, made with
    /// x264: its last small pictures come out after the header of the large ones.
    const REORDERED: &[u8] = include_bytes!("../testdata/reordered-size-change.h264");

    /// A picture is as large as its own memory, whatever the stream has said since: the
    /// GPU copies and imports that much. (Only sizes are looked at: none is drawn.)
    #[test]
    fn a_pictures_size_is_its_own_when_the_stream_changes() {
        for b in [Backend::Software, Backend::Cuda, Backend::Vaapi] {
            keep(b, true);
            for spare in [0, SPARE] {
                let Ok(mut d) = H264Decoder::open_limited(b, 0, spare) else { continue };
                let (mut late, mut in_place, mut large) = (0, 0, 0);
                for u in crate::access_units(REORDERED) {
                    let Some(k) = d.decode_kept(u).unwrap() else { continue };
                    let coded = if k.size() == (320, 180) { (320, 192) } else { (640, 368) };
                    assert_eq!((k.coded(), k.bytes()), (coded, (coded.0 * coded.1 * 3 / 2) as usize), "{}", b.name());
                    let now = unsafe { (at!(ctx, d.ctx, coded_width), at!(ctx, d.ctx, coded_height)) };
                    late += usize::from(now != (coded.0 as i32, coded.1 as i32));
                    in_place += usize::from(k.on().is_some());
                    large += usize::from(k.size() == (640, 360));
                }
                println!("{}, {spare} spare: {late} late, {in_place} on the GPU, {large} large", b.name());
                assert!(late > 0 && large > 0, "the stream is what the test needs");
                assert!(spare > 0 || in_place == 0);
            }
        }
    }

    #[test]
    fn a_late_picture_is_whole_macroblocks_of_its_own() {
        // The stream's own header: what it says, more than one macroblock of it unseen too.
        assert_eq!(coded_of((1680, 1050), (1680, 1050), (1696, 1056)), (1696, 1056));
        assert_eq!(coded_of((640, 480), (1280, 720), (1280, 720)), (640, 480));
        assert_eq!(coded_of((1366, 768), (640, 480), (640, 480)), (1376, 768));
    }
}
