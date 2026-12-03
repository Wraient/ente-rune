//! Dedicated, single-buffer full-image lane. See `docs/design/viewer.md`.
use crate::{DecodeError, Rgba, Wake};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError, mpsc},
};

pub const MAX_FULL_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FullTicket {
    pub generation: u64,
    pub attempt: u64,
    pub file_id: i64,
}
#[derive(Clone, Debug)]
pub enum FullSource {
    Path(PathBuf),
    Synthetic { seed: u64 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullBusy {
    Busy,
    Wedged,
    Closed,
}
#[derive(Debug)]
pub enum FullError {
    Decode(DecodeError),
    Io(std::io::Error),
    Worker,
}

impl From<DecodeError> for FullError {
    fn from(error: DecodeError) -> Self {
        Self::Decode(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneState {
    Ready,
    Running { ticket: FullTicket, bytes: usize },
    Wedged { ticket: FullTicket, bytes: usize },
    Handoff { ticket: FullTicket, bytes: usize },
    Closing { ticket: FullTicket, bytes: usize },
    Closed,
}
enum LaneEvent {
    Submit { ticket: FullTicket, bytes: usize },
    Retire(FullTicket),
    Complete(FullTicket),
    Begin(FullTicket),
    Release(FullTicket),
    Close,
}
#[derive(PartialEq, Eq)]
enum LaneEffect {
    Start,
    Deliver,
    Wake,
    Refuse(FullBusy),
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn step(state: &mut LaneState, event: LaneEvent) -> Vec<LaneEffect> {
    use LaneEffect as Fx;
    use LaneEvent as Ev;
    use LaneState as St;
    match (*state, event) {
        (St::Ready, Ev::Submit { ticket, bytes }) => {
            *state = St::Running { ticket, bytes };
            vec![Fx::Start]
        }
        (St::Running { .. } | St::Handoff { .. }, Ev::Submit { .. }) => vec![Fx::Refuse(FullBusy::Busy)],
        (St::Wedged { .. }, Ev::Submit { .. }) => vec![Fx::Refuse(FullBusy::Wedged)],
        (St::Closed | St::Closing { .. }, Ev::Submit { .. }) => vec![Fx::Refuse(FullBusy::Closed)],
        (St::Running { ticket, bytes }, Ev::Retire(t)) => {
            if ticket == t {
                *state = St::Wedged { ticket, bytes };
            }
            vec![]
        }
        (St::Running { ticket, .. }, Ev::Begin(t)) => {
            if ticket == t {
                vec![Fx::Start]
            } else {
                vec![]
            }
        }
        (St::Ready | St::Wedged { .. } | St::Handoff { .. } | St::Closing { .. } | St::Closed, Ev::Begin(_)) => vec![],
        (St::Running { ticket, bytes }, Ev::Complete(t)) => {
            if ticket == t {
                *state = St::Handoff { ticket, bytes };
                vec![Fx::Deliver]
            } else {
                vec![]
            }
        }
        (St::Handoff { ticket, .. } | St::Wedged { ticket, .. }, Ev::Release(t)) => {
            if ticket == t {
                *state = St::Ready;
                vec![Fx::Wake]
            } else {
                vec![]
            }
        }
        (St::Closing { ticket, .. }, Ev::Release(t)) => {
            if ticket == t {
                *state = St::Closed;
                vec![Fx::Wake]
            } else {
                vec![]
            }
        }
        (St::Ready | St::Closed, Ev::Close) => {
            *state = St::Closed;
            vec![]
        }
        (
            St::Running { ticket, bytes }
            | St::Wedged { ticket, bytes }
            | St::Handoff { ticket, bytes }
            | St::Closing { ticket, bytes },
            Ev::Close,
        ) => {
            *state = St::Closing { ticket, bytes };
            vec![]
        }
        (St::Ready | St::Wedged { .. } | St::Handoff { .. } | St::Closing { .. } | St::Closed, Ev::Retire(_))
        | (St::Ready | St::Wedged { .. } | St::Handoff { .. } | St::Closing { .. } | St::Closed, Ev::Complete(_))
        | (St::Ready | St::Running { .. } | St::Closed, Ev::Release(_)) => vec![],
    }
}
struct Shared {
    state: Mutex<LaneState>,
    wake: Wake,
    #[cfg(test)]
    during: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}
impl Shared {
    fn transition(&self, event: LaneEvent) -> Vec<LaneEffect> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        #[cfg(test)]
        if matches!(event, LaneEvent::Complete(_))
            && let Some((entered, release)) = self.during.lock().unwrap().take()
        {
            entered.send(()).unwrap();
            release.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        }
        step(&mut state, event)
    }
    fn release(&self, ticket: FullTicket) {
        if self.transition(LaneEvent::Release(ticket)).contains(&LaneEffect::Wake) {
            (self.wake)();
        }
    }
}

/// Move-only lease; the lane remains occupied through the answer queue. Transfer
/// into the viewer's accounted cache with `into_rgba`, or drop to discard it.
#[derive(Debug)]
pub struct FullImage {
    rgba: Option<Rgba>,
    ticket: FullTicket,
    shared: Arc<Shared>,
}
impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FullDecodeLane")
    }
}
impl FullImage {
    pub fn into_rgba(mut self) -> Rgba {
        // Always Some until this consuming transfer; Option only supports moving from Drop.
        self.rgba
            .take()
            .unwrap_or_else(|| unreachable!("image already transferred"))
    }
}
impl Drop for FullImage {
    fn drop(&mut self) {
        drop(self.rgba.take()); // free the buffer BEFORE admitting another allocation
        self.shared.release(self.ticket);
    }
}

type Answer = Box<dyn FnOnce(Result<FullImage, FullError>) + Send>;
struct Work {
    ticket: FullTicket,
    source: FullSource,
    bytes: usize,
    answer: Answer,
    allowed: Box<dyn FnOnce() -> bool + Send>,
}
/// One dedicated thread, one admission permit, no unbounded queue. A retired
/// running worker retains its byte reservation until its buffer is dropped.
pub struct FullDecodeLane {
    shared: Arc<Shared>,
    sender: mpsc::SyncSender<Work>,
}
impl FullDecodeLane {
    pub fn new(wake: Wake) -> std::io::Result<Self> {
        Self::with_decoder(wake, decode_full)
    }
    /// Injected decoders must honor the issued byte cap. Production uses `decode_full`.
    pub fn with_decoder(
        wake: Wake,
        decoder: impl Fn(&FullSource, usize) -> Result<Rgba, FullError> + Send + 'static,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(LaneState::Ready),
            wake,
            #[cfg(test)]
            during: Mutex::new(None),
        });
        let (sender, receiver) = mpsc::sync_channel::<Work>(1);
        let worker = shared.clone();
        std::thread::Builder::new().name("ente-full-decode".into()).spawn(move || {
            for job in receiver {
                if !matches!(*worker.state.lock().unwrap_or_else(PoisonError::into_inner), LaneState::Running { ticket, .. } if ticket == job.ticket) {
                    worker.release(job.ticket);
                    continue;
                }
                if !(job.allowed)() {
                    worker.transition(LaneEvent::Retire(job.ticket));
                    worker.release(job.ticket);
                    continue;
                }
                if !worker.transition(LaneEvent::Begin(job.ticket)).contains(&LaneEffect::Start) {
                    worker.release(job.ticket);
                    continue;
                }
                // reason: foreign decoder panic is a terminal answer, not a dead lane.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decoder(&job.source, job.bytes)))
                    .unwrap_or_else(|_| Err(FullError::Worker));
                let deliver = worker.transition(LaneEvent::Complete(job.ticket)).contains(&LaneEffect::Deliver);
                if deliver {
                    let result = result.map(|rgba| FullImage { rgba: Some(rgba), ticket: job.ticket, shared: worker.clone() });
                    if result.is_err() { worker.release(job.ticket); }
                    (job.answer)(result);
                } else {
                    drop(result);
                    worker.release(job.ticket);
                }
            }
        })?;
        Ok(Self { shared, sender })
    }
    pub fn state(&self) -> LaneState {
        *self.shared.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn retire(&self, ticket: FullTicket) {
        self.shared.transition(LaneEvent::Retire(ticket));
    }
    /// `allowed` rechecks the caller's deadline on the worker. It and `answer`
    /// must be nonblocking and panic-free; callbacks run outside the lane lock.
    pub fn submit(
        &self,
        ticket: FullTicket,
        source: FullSource,
        bytes: usize,
        answer: Answer,
        allowed: Box<dyn FnOnce() -> bool + Send>,
    ) -> Result<(), FullBusy> {
        let effects = self.shared.transition(LaneEvent::Submit {
            ticket,
            bytes: bytes.min(MAX_FULL_BYTES),
        });
        if let Some(LaneEffect::Refuse(why)) = effects.first() {
            return Err(*why);
        }
        if self
            .sender
            .try_send(Work {
                ticket,
                source,
                bytes: bytes.min(MAX_FULL_BYTES),
                answer,
                allowed,
            })
            .is_err()
        {
            self.shared.transition(LaneEvent::Close);
            self.shared.release(ticket);
            return Err(FullBusy::Closed);
        }
        Ok(())
    }
}
impl Drop for FullDecodeLane {
    fn drop(&mut self) {
        self.shared.transition(LaneEvent::Close);
    }
}

/// Native resolution, with dimension validation BEFORE allocating decoded pixels.
/// Official web/packages/gallery/components/viewer/data-source-core.ts:278-284
/// at 82415ed loads original image content, retaining its native dimensions.
/// Codec scratch memory is separately limited by image's `max_alloc` (best effort).
pub fn decode_full(source: &FullSource, max_bytes: usize) -> Result<Rgba, FullError> {
    let cap = max_bytes.min(MAX_FULL_BYTES);
    let path = match source {
        FullSource::Path(path) => path,
        FullSource::Synthetic { seed } => {
            if cap < 4 {
                return Err(DecodeError::TooLarge.into());
            }
            return Ok(Rgba {
                width: 1,
                height: 1,
                pixels: vec![*seed as u8, 80, 120, 255],
            });
        }
    };
    let malformed = FullError::Io;
    let input = std::fs::File::open(path).map_err(malformed)?;
    // JPEG's constructor reads its entire input before accepting image limits.
    if input.metadata().map_err(malformed)?.len() > MAX_FULL_BYTES as u64 {
        return Err(DecodeError::TooLarge.into());
    }
    decode_input(input, cap, MAX_FULL_BYTES as u64)
}

/// Enforces the cap on actual reads/seeks too: a file can grow after metadata.
struct CappedInput<R> {
    inner: R,
    limit: u64,
}
impl<R: std::io::Read + std::io::Seek> std::io::Read for CappedInput<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let position = self.inner.stream_position()?;
        if position > self.limit {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        let remaining = self.limit.saturating_sub(position);
        if remaining == 0 {
            let mut probe = [0];
            if self.inner.read(&mut probe)? == 0 {
                return Ok(0);
            }
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        let length = buffer.len().min(remaining as usize);
        self.inner.read(&mut buffer[..length])
    }
}
impl<R: std::io::Seek> std::io::Seek for CappedInput<R> {
    fn seek(&mut self, position: std::io::SeekFrom) -> std::io::Result<u64> {
        let position = self.inner.seek(position)?;
        if position > self.limit {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        Ok(position)
    }
}
fn io_error(error: std::io::Error) -> FullError {
    if error.kind() == std::io::ErrorKind::FileTooLarge {
        DecodeError::TooLarge.into()
    } else {
        FullError::Io(error)
    }
}
fn decode_input(input: impl std::io::Read + std::io::Seek, cap: usize, encoded_limit: u64) -> Result<Rgba, FullError> {
    use image::ImageDecoder;
    let input = CappedInput {
        inner: input,
        limit: encoded_limit,
    };
    let mut reader = image::ImageReader::new(std::io::BufReader::new(input))
        .with_guessed_format()
        .map_err(io_error)?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(cap as u64);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(image_error)?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > cap as u64 / 4 {
        return Err(DecodeError::TooLarge.into());
    }
    let orientation = decoder.orientation().map_err(image_error)?;
    let native = decoder.total_bytes() as usize;
    let rgba_bytes = width as usize * height as usize * 4;
    if native > cap || (native > rgba_bytes && native + rgba_bytes > cap) {
        return Err(DecodeError::TooLarge.into());
    }
    let color = decoder.color_type();
    let channels = color.channel_count() as usize;
    let sample = usize::from(color.bits_per_pixel()) / channels / 8;
    if !(1..=2).contains(&sample) {
        return Err(DecodeError::Malformed("unsupported sample format".into()).into());
    }
    // One allocation serves both decoder output and RGBA conversion. In
    // particular RGB -> RGBA and EXIF rotation never duplicate a full image.
    let mut pixels = vec![0; native.max(rgba_bytes)];
    decoder.read_image(&mut pixels[..native]).map_err(image_error)?;
    let stride = channels * sample;
    let convert = |pixels: &mut [u8], i: usize| {
        let mut c = [255; 4];
        for (j, channel) in c.iter_mut().enumerate().take(channels) {
            let offset = i * stride + j * sample;
            *channel = if sample == 1 {
                pixels[offset]
            } else {
                (u16::from_ne_bytes([pixels[offset], pixels[offset + 1]]) >> 8) as u8
            };
        }
        let rgba = match channels {
            1 => [c[0], c[0], c[0], 255],
            2 => [c[0], c[0], c[0], c[1]],
            3 | 4 => c,
            _ => unreachable!(),
        };
        pixels[i * 4..i * 4 + 4].copy_from_slice(&rgba);
    };
    if stride <= 4 {
        for i in (0..rgba_bytes / 4).rev() {
            convert(&mut pixels, i);
        }
    } else {
        for i in 0..rgba_bytes / 4 {
            convert(&mut pixels, i);
        }
    }
    pixels.truncate(rgba_bytes);
    let pixels = pixels.into_boxed_slice().into_vec();
    Ok(orient(Rgba { width, height, pixels }, orientation))
}

fn orient(mut rgba: Rgba, orientation: image::metadata::Orientation) -> Rgba {
    use image::metadata::Orientation as O;
    if orientation == O::NoTransforms {
        return rgba;
    }
    let (w, h) = (rgba.width as usize, rgba.height as usize);
    let transpose = matches!(
        orientation,
        O::Rotate90 | O::Rotate270 | O::Rotate90FlipH | O::Rotate270FlipH
    );
    let (ow, oh) = if transpose { (h, w) } else { (w, h) };
    let destination = |i: usize| {
        let (x, y) = (i % w, i / w);
        let (x, y) = match orientation {
            O::NoTransforms => (x, y),
            O::Rotate90 => (h - 1 - y, x),
            O::Rotate180 => (w - 1 - x, h - 1 - y),
            O::Rotate270 => (y, w - 1 - x),
            O::FlipHorizontal => (w - 1 - x, y),
            O::FlipVertical => (x, h - 1 - y),
            O::Rotate90FlipH => (y, x),
            O::Rotate270FlipH => (h - 1 - y, w - 1 - x),
        };
        y * ow + x
    };
    // A bit per pixel (<4 MiB at the full cap), rather than a second RGBA buffer.
    let mut seen = vec![0u8; (w * h).div_ceil(8)];
    for start in 0..w * h {
        if seen[start / 8] & (1 << (start % 8)) != 0 {
            continue;
        }
        let mut pixel = [0; 4];
        pixel.copy_from_slice(&rgba.pixels[start * 4..start * 4 + 4]);
        let mut current = start;
        loop {
            seen[current / 8] |= 1 << (current % 8);
            let next = destination(current);
            for (j, component) in pixel.iter_mut().enumerate() {
                std::mem::swap(component, &mut rgba.pixels[next * 4 + j]);
            }
            current = next;
            if current == start {
                break;
            }
        }
    }
    rgba.width = ow as u32;
    rgba.height = oh as u32;
    rgba
}

fn image_error(error: image::ImageError) -> FullError {
    match error {
        image::ImageError::IoError(error) if error.kind() != std::io::ErrorKind::UnexpectedEof => io_error(error),
        image::ImageError::Limits(_) => DecodeError::TooLarge.into(),
        other => DecodeError::Malformed(other.to_string()).into(),
    }
}

#[cfg(test)]
#[path = "full_tests.rs"]
mod tests;
