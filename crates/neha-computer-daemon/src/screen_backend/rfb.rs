//! A single authenticated viewer's RFB 3.8 conversation. Its only device
//! operation is obtaining a picture. Nothing here has access to an input driver.
use std::{io, sync::Arc};

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use super::pacing::InputActivity;
use crate::Picture;

const VERSION: &[u8; 12] = b"RFB 003.008\n";
const DEFAULT_FORMAT: [u8; 16] = [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0];
const JPEG: i32 = 21;
const EXTENDED_DESKTOP_SIZE: i32 = -308;

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "unsupported Local screen request",
    )
}

async fn bytes<const N: usize>(io: &mut DuplexStream) -> io::Result<[u8; N]> {
    let mut buf = [0; N];
    io.read_exact(&mut buf).await?;
    Ok(buf)
}

// True-colour formats used by noVNC and other 32-bit clients, in either byte order.
fn pixel_order(format: [u8; 16]) -> io::Result<[usize; 3]> {
    if format[0] != 32 || format[1] != 24 || format[2] > 1 || format[3..10] != DEFAULT_FORMAT[3..10]
    {
        return Err(invalid());
    }
    let mut order = [0; 3];
    for (index, shift) in format[10..13].iter().enumerate() {
        if ![0, 8, 16, 24].contains(shift) || format[10..10 + index].contains(shift) {
            return Err(invalid());
        }
        let byte = usize::from(*shift / 8);
        order[index] = if format[2] == 0 { byte } else { 3 - byte };
    }
    Ok(order)
}

#[derive(Clone, Copy)]
struct Rect {
    x: u16,
    y: u16,
    w: u16,
    h: u16,
}

/// The last picture this viewer's capture produced, by exact identity.
struct Frame {
    width: u32,
    height: u32,
    bytes: Arc<[u8]>,
}

impl Frame {
    fn new(picture: Picture) -> Self {
        Self {
            width: picture.width,
            height: picture.height,
            bytes: picture.bytes,
        }
    }

    fn matches(&self, picture: &Picture) -> bool {
        self.width == picture.width && self.height == picture.height && self.bytes == picture.bytes
    }
}

/// One content rectangle: its header and either JPEG bytes or Raw pixels.
fn content_rect(
    picture: &Picture,
    rect: Rect,
    order: [usize; 3],
    jpeg: bool,
) -> io::Result<Vec<u8>> {
    let Rect { x, y, w, h } = rect;
    let mut response = Vec::new();
    for value in [x, y, w, h] {
        response.extend(value.to_be_bytes());
    }
    // Full-screen JPEG is already in the capture's native wire format. A
    // partial rectangle uses Raw, which every RFB client accepts.
    if jpeg && x == 0 && y == 0 && u32::from(w) == picture.width && u32::from(h) == picture.height {
        response.extend(JPEG.to_be_bytes());
        response.extend_from_slice(&picture.bytes);
    } else {
        response.extend(0_i32.to_be_bytes());
        let rgb = image::load_from_memory_with_format(&picture.bytes, image::ImageFormat::Jpeg)
            .map_err(io::Error::other)?
            .into_rgb8();
        if rgb.dimensions() != (picture.width, picture.height) {
            return Err(invalid());
        }
        response.reserve(usize::from(w) * usize::from(h) * 4);
        for row in u32::from(y)..u32::from(y) + u32::from(h) {
            for col in u32::from(x)..u32::from(x) + u32::from(w) {
                let rgb = rgb.get_pixel(col, row);
                let mut pixel = [0; 4];
                for channel in 0..3 {
                    pixel[order[channel]] = rgb[channel];
                }
                response.extend(pixel);
            }
        }
    }
    Ok(response)
}

/// Builds one FramebufferUpdate holding the given rectangles, already encoded.
fn framebuffer_update(rects: &[Vec<u8>]) -> Vec<u8> {
    let mut response = Vec::new();
    response.push(0); // FramebufferUpdate
    response.push(0); // padding
    response.extend((rects.len() as u16).to_be_bytes());
    for rect in rects {
        response.extend_from_slice(rect);
    }
    response
}

/// The ExtendedDesktopSize pseudo-rectangle for one full-width screen.
///
/// `reason` is 0 for a server-side size change and 1 for a client resize
/// request; `status` carries the outcome of a client request.
fn extended_desktop_rect(reason: u16, status: u16, width: u16, height: u16) -> Vec<u8> {
    let mut rect = Vec::with_capacity(32);
    for value in [reason, status, width, height] {
        rect.extend(value.to_be_bytes());
    }
    rect.extend(EXTENDED_DESKTOP_SIZE.to_be_bytes());
    rect.push(1); // one screen
    rect.extend([0, 0, 0]); // padding
    rect.extend(1_u32.to_be_bytes()); // screen id
    rect.extend(0_u16.to_be_bytes()); // screen x-position
    rect.extend(0_u16.to_be_bytes()); // screen y-position
    rect.extend(width.to_be_bytes());
    rect.extend(height.to_be_bytes());
    rect.extend(0_u32.to_be_bytes()); // flags
    rect
}

/// Encodes one viewed rectangle off the runtime and hands the picture back so
/// the next picture can be compared with it.
async fn render(
    picture: Picture,
    rect: Rect,
    order: [usize; 3],
    jpeg: bool,
) -> io::Result<(Vec<u8>, Picture)> {
    tokio::task::spawn_blocking(move || {
        let content = content_rect(&picture, rect, order, jpeg)?;
        Ok((content, picture))
    })
    .await?
}

pub(super) trait Pictures {
    fn next(&mut self) -> impl Future<Output = io::Result<Picture>> + Send;
}

pub(super) async fn serve(
    mut io: DuplexStream,
    mut pictures: impl Pictures,
    activity: Arc<InputActivity>,
) -> io::Result<u64> {
    io.write_all(VERSION).await?;
    if bytes::<12>(&mut io).await? != *VERSION {
        return Err(invalid());
    }
    io.write_all(&[1, 1]).await?;
    if io.read_u8().await? != 1 {
        return Err(invalid());
    }
    io.write_u32(0).await?;
    let _shared = io.read_u8().await?;
    let initial = pictures.next().await?;
    activity.note_capture();
    let mut width = u16::try_from(initial.width).map_err(|_| invalid())?;
    let mut height = u16::try_from(initial.height).map_err(|_| invalid())?;
    let name = b"Local Computer";
    io.write_u16(width).await?;
    io.write_u16(height).await?;
    io.write_all(&DEFAULT_FORMAT).await?;
    io.write_u32(name.len() as u32).await?;
    io.write_all(name).await?;
    let mut first = Some(initial);
    let mut jpeg = false;
    let mut extended_desktop = false;
    // SetDesktopSize is refused on the next FramebufferUpdate response rather
    // than with an unsolicited update. Repeated requests coalesce into one
    // refusal so a client cannot make a response grow.
    let mut pending_resize_refusal = false;
    let mut order = pixel_order(DEFAULT_FORMAT)?;
    let mut discarded = 0_u64;
    // A run of identical captures backs the capture rate off. The client's
    // last full frame decides whether an incremental request can be left empty.
    let mut identical_frames = 1_u32;
    let mut last_frame: Option<Frame> = None;
    let mut has_full_frame = false;
    while let Some(kind) = match io.read_u8().await {
        Ok(kind) => Some(kind),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => None,
        Err(e) => return Err(e),
    } {
        match kind {
            0 => {
                bytes::<3>(&mut io).await?;
                order = pixel_order(bytes(&mut io).await?)?;
            }
            2 => {
                bytes::<1>(&mut io).await?;
                let count = io.read_u16().await?;
                if count > 1024 {
                    return Err(invalid());
                }
                jpeg = false;
                extended_desktop = false;
                for _ in 0..count {
                    match io.read_i32().await? {
                        JPEG => jpeg = true,
                        EXTENDED_DESKTOP_SIZE => extended_desktop = true,
                        _ => {}
                    }
                }
                if !extended_desktop {
                    pending_resize_refusal = false;
                }
            }
            3 => {
                let incremental = io.read_u8().await? != 0;
                let x = io.read_u16().await?;
                let y = io.read_u16().await?;
                let w = io.read_u16().await?.min(width.saturating_sub(x));
                let h = io.read_u16().await?.min(height.saturating_sub(y));

                // A refused SetDesktopSize is answered on the next
                // FramebufferUpdate the client asks for, never with an
                // unsolicited update, so one request still maps to one update.
                // An incremental request may answer with the refusal alone.
                // A non-incremental request still returns the current frame's
                // pixels: the refusal travels in front of them.
                let mut prefix = Vec::new();
                if pending_resize_refusal && extended_desktop {
                    pending_resize_refusal = false;
                    if incremental {
                        let response =
                            framebuffer_update(&[extended_desktop_rect(1, 1, width, height)]);
                        io.write_all(&response).await?;
                        continue;
                    }
                    prefix.push(extended_desktop_rect(1, 1, width, height));
                }

                // A request already in flight when the desktop shrank still
                // gets exactly one update instead of closing the stream. An
                // incremental request may have nothing to show; a
                // non-incremental request asked for current pixels, so it
                // answers with the whole screen instead.
                let (x, y, w, h) = if (w == 0 || h == 0) && !incremental {
                    (0, 0, width, height)
                } else {
                    (x, y, w, h)
                };
                if w == 0 || h == 0 {
                    io.write_all(&[0, 0, 0, 0]).await?;
                    continue;
                }

                let full_request = x == 0 && y == 0 && w == width && h == height;
                let picture = match first.take() {
                    Some(picture) => picture,
                    None => {
                        // Bound capture demand even if a client requests frames continuously.
                        activity.wait_for_capture(identical_frames).await;
                        let picture = pictures.next().await?;
                        activity.note_capture();
                        picture
                    }
                };
                let picture_width = u16::try_from(picture.width).map_err(|_| invalid())?;
                let picture_height = u16::try_from(picture.height).map_err(|_| invalid())?;
                let resized = picture_width != width || picture_height != height;
                if resized && !extended_desktop {
                    return Err(io::Error::other(
                        "the display size changed; reopen the screen",
                    ));
                }
                let same_frame = !resized
                    && last_frame
                        .as_ref()
                        .is_some_and(|last| last.matches(&picture));
                identical_frames = if same_frame {
                    identical_frames.saturating_add(1)
                } else {
                    1
                };
                let announces_size = resized || (!incremental && extended_desktop);
                if resized {
                    width = picture_width;
                    height = picture_height;
                }
                if !announces_size
                    && incremental
                    && full_request
                    && same_frame
                    && has_full_frame
                    && activity.is_static(identical_frames)
                {
                    // In the static state an incremental request for the whole
                    // frame has nothing new to show. A valid update with zero
                    // rectangles keeps noVNC's request loop alive without
                    // resending the JPEG.
                    io.write_all(&[0, 0, 0, 0]).await?;
                    continue;
                }
                // A size change still has a freshly captured new-size frame:
                // send that whole frame after the ExtendedDesktopSize
                // pseudo-rectangle in the same update instead of discarding
                // it. Otherwise RFC 6143 §7.5.3 requires a non-incremental
                // request to return the current pixels of the requested
                // region.
                let rect = if resized {
                    Rect {
                        x: 0,
                        y: 0,
                        w: width,
                        h: height,
                    }
                } else {
                    Rect { x, y, w, h }
                };
                let full_content =
                    rect.x == 0 && rect.y == 0 && rect.w == width && rect.h == height;
                let (content, picture) = render(picture, rect, order, jpeg).await?;
                let mut rects = prefix;
                if announces_size {
                    rects.push(extended_desktop_rect(0, 0, width, height));
                }
                rects.push(content);
                let response = framebuffer_update(&rects);
                io.write_all(&response).await?;
                if full_content {
                    has_full_frame = true;
                } else if !same_frame {
                    has_full_frame = false;
                }
                last_frame = Some(Frame::new(picture));
            }
            4 => {
                bytes::<7>(&mut io).await?;
                discarded += 1;
            }
            5 => {
                // PointerEvent: button mask plus x and y.
                bytes::<5>(&mut io).await?;
                discarded += 1;
            }
            6 => {
                bytes::<3>(&mut io).await?;
                // Never allocate or retain clipboard content. Even large, fragmented
                // messages can be drained in fixed-size chunks before the next request.
                let len = io.read_u32().await?;
                let n =
                    tokio::io::copy(&mut (&mut io).take(u64::from(len)), &mut tokio::io::sink())
                        .await?;
                if n != u64::from(len) {
                    return Err(invalid());
                }
                discarded += 1;
            }
            251 => {
                // SetDesktopSize: padding, width, height, screens, padding, screens.
                let _pad = io.read_u8().await?;
                let _width = io.read_u16().await?;
                let _height = io.read_u16().await?;
                let screens = io.read_u8().await?;
                let _pad = io.read_u8().await?;
                for _ in 0..screens {
                    bytes::<16>(&mut io).await?;
                }
                discarded += 1;
                if extended_desktop {
                    // This server only resizes when the desktop itself does, so
                    // every client-requested layout is administratively
                    // prohibited. The refusal travels on the response to the
                    // next FramebufferUpdateRequest instead of an unsolicited
                    // update.
                    pending_resize_refusal = true;
                }
            }
            _ => return Err(invalid()),
        }
    }
    Ok(discarded)
}

#[cfg(test)]
mod tests {
    use std::{sync::Mutex, time::Duration};

    use super::*;

    struct Red;
    impl Pictures for Red {
        async fn next(&mut self) -> io::Result<Picture> {
            Ok(neha_computer::picture::encode_picture(&[240, 0, 0].repeat(6), 3, 2).unwrap())
        }
    }

    fn picture(width: u32, height: u32, color: [u8; 3]) -> Picture {
        let pixels = usize::try_from(width * height).unwrap();
        neha_computer::picture::encode_picture(&color.repeat(pixels), width, height).unwrap()
    }

    /// A scripted capture: yields the listed frames, then repeats the last one,
    /// and records when each capture was requested.
    struct Scripted {
        frames: Vec<Picture>,
        index: usize,
        start: tokio::time::Instant,
        captures: Arc<Mutex<Vec<Duration>>>,
    }

    impl Scripted {
        fn new(frames: Vec<Picture>) -> (Self, Arc<Mutex<Vec<Duration>>>) {
            let captures = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    frames,
                    index: 0,
                    start: tokio::time::Instant::now(),
                    captures: Arc::clone(&captures),
                },
                captures,
            )
        }
    }

    impl Pictures for Scripted {
        async fn next(&mut self) -> io::Result<Picture> {
            self.captures.lock().unwrap().push(self.start.elapsed());
            let index = self.index.min(self.frames.len() - 1);
            self.index += 1;
            Ok(self.frames[index].clone())
        }
    }

    async fn set_encodings(client: &mut DuplexStream, encodings: &[i32]) {
        client.write_u8(2).await.unwrap();
        client.write_u8(0).await.unwrap();
        client
            .write_u16(u16::try_from(encodings.len()).unwrap())
            .await
            .unwrap();
        for &encoding in encodings {
            client.write_i32(encoding).await.unwrap();
        }
    }

    /// Completes version and security negotiation, reads ServerInit, selects
    /// noVNC's RGBX pixel format, and sends the given encodings.
    async fn negotiate(client: &mut DuplexStream, width: u16, height: u16, encodings: &[i32]) {
        assert_eq!(&bytes::<12>(client).await.unwrap(), b"RFB 003.008\n");
        client.write_all(b"RFB 003.008\n").await.unwrap();
        assert_eq!(bytes::<2>(client).await.unwrap(), [1, 1]);
        client.write_u8(1).await.unwrap();
        assert_eq!(client.read_u32().await.unwrap(), 0);
        client.write_u8(1).await.unwrap();
        assert_eq!(client.read_u16().await.unwrap(), width);
        assert_eq!(client.read_u16().await.unwrap(), height);
        assert_eq!(bytes::<16>(client).await.unwrap()[0], 32);
        let name = client.read_u32().await.unwrap();
        let mut title = vec![0; name as usize];
        client.read_exact(&mut title).await.unwrap();
        client
            .write_all(&[
                0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0,
            ])
            .await
            .unwrap();
        set_encodings(client, encodings).await;
    }

    async fn request(client: &mut DuplexStream, incremental: bool, x: u16, y: u16, w: u16, h: u16) {
        client.write_all(&[3, u8::from(incremental)]).await.unwrap();
        for value in [x, y, w, h] {
            client.write_u16(value).await.unwrap();
        }
    }

    async fn read_bytes(client: &mut DuplexStream, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        client.read_exact(&mut bytes).await.unwrap();
        bytes
    }

    async fn read_update(client: &mut DuplexStream, expected: &[u8]) {
        assert_eq!(read_bytes(client, expected.len()).await, expected);
    }

    /// Lets the server consume pending messages and fails if it already wrote
    /// an update nobody requested.
    async fn assert_no_update_sent(client: &mut DuplexStream, message: &str) {
        for _ in 0..2 {
            tokio::select! {
                biased;
                byte = client.read_u8() => {
                    panic!("{message}: received byte {:?}", byte.unwrap());
                }
                () = tokio::task::yield_now() => {}
            }
        }
    }

    fn framebuffer_update_bytes(rects: &[Vec<u8>]) -> Vec<u8> {
        let mut update = vec![0, 0];
        update.extend(u16::try_from(rects.len()).unwrap().to_be_bytes());
        for rect in rects {
            update.extend_from_slice(rect);
        }
        update
    }

    fn jpeg_update(picture: &Picture, x: u16, y: u16, w: u16, h: u16) -> Vec<u8> {
        framebuffer_update_bytes(&[jpeg_rect(picture, x, y, w, h)])
    }

    fn jpeg_rect(picture: &Picture, x: u16, y: u16, w: u16, h: u16) -> Vec<u8> {
        let mut rect = Vec::new();
        for value in [x, y, w, h] {
            rect.extend(value.to_be_bytes());
        }
        rect.extend(21_i32.to_be_bytes());
        rect.extend_from_slice(&picture.bytes);
        rect
    }

    fn raw_rect_header(x: u16, y: u16, w: u16, h: u16) -> Vec<u8> {
        let mut update = Vec::new();
        for value in [x, y, w, h] {
            update.extend(value.to_be_bytes());
        }
        update.extend(0_i32.to_be_bytes());
        update
    }

    fn raw_header(x: u16, y: u16, w: u16, h: u16) -> Vec<u8> {
        let mut update = vec![0, 0, 0, 1];
        update.extend(raw_rect_header(x, y, w, h));
        update
    }

    fn extended_desktop_rect_bytes(reason: u16, status: u16, width: u16, height: u16) -> Vec<u8> {
        let mut rect = Vec::new();
        rect.extend(reason.to_be_bytes());
        rect.extend(status.to_be_bytes());
        rect.extend(width.to_be_bytes());
        rect.extend(height.to_be_bytes());
        rect.extend((-308_i32).to_be_bytes());
        rect.push(1); // number-of-screens
        rect.extend([0, 0, 0]); // padding
        rect.extend(1_u32.to_be_bytes()); // screen id
        rect.extend(0_u16.to_be_bytes()); // screen x-position
        rect.extend(0_u16.to_be_bytes()); // screen y-position
        rect.extend(width.to_be_bytes());
        rect.extend(height.to_be_bytes());
        rect.extend(0_u32.to_be_bytes()); // flags
        rect
    }

    fn extended_desktop_update(reason: u16, status: u16, width: u16, height: u16) -> Vec<u8> {
        framebuffer_update_bytes(&[extended_desktop_rect_bytes(reason, status, width, height)])
    }

    async fn expect_raw_pixels(
        client: &mut DuplexStream,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        color: [u8; 3],
    ) {
        read_update(client, &raw_header(x, y, w, h)).await;
        expect_raw_pixel_bytes(client, w, h, color).await;
    }

    async fn expect_raw_pixel_bytes(client: &mut DuplexStream, w: u16, h: u16, color: [u8; 3]) {
        let pixels = read_bytes(client, usize::from(w) * usize::from(h) * 4).await;
        for pixel in pixels.as_chunks::<4>().0 {
            assert!(
                (0..3).all(|channel| pixel[channel].abs_diff(color[channel]) <= 8),
                "{pixel:?} does not show {color:?}"
            );
            assert_eq!(pixel[3], 0, "unused pixel byte");
        }
    }

    /// Reads one two-rectangle update: current size announcement followed by
    /// raw pixels for the requested rectangle.
    async fn expect_size_and_raw_pixels(
        client: &mut DuplexStream,
        size: (u16, u16),
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        color: [u8; 3],
    ) {
        let mut expected = vec![0, 0, 0, 2];
        expected.extend(extended_desktop_rect_bytes(0, 0, size.0, size.1));
        expected.extend(raw_rect_header(x, y, w, h));
        read_update(client, &expected).await;
        expect_raw_pixel_bytes(client, w, h, color).await;
    }

    /// Reads one two-rectangle update: current size announcement followed by
    /// the full JPEG frame.
    async fn expect_size_and_jpeg(client: &mut DuplexStream, size: (u16, u16), picture: &Picture) {
        let expected = framebuffer_update_bytes(&[
            extended_desktop_rect_bytes(0, 0, size.0, size.1),
            jpeg_rect(picture, 0, 0, size.0, size.1),
        ]);
        read_update(client, &expected).await;
    }

    async fn set_desktop_size(
        client: &mut DuplexStream,
        width: u16,
        height: u16,
        screens: &[(u32, u16, u16, u16, u16, u32)],
    ) {
        client.write_u8(251).await.unwrap();
        client.write_u8(0).await.unwrap(); // padding
        client.write_u16(width).await.unwrap();
        client.write_u16(height).await.unwrap();
        client
            .write_u8(u8::try_from(screens.len()).unwrap())
            .await
            .unwrap();
        client.write_u8(0).await.unwrap(); // padding
        for &(id, x, y, screen_width, screen_height, flags) in screens {
            client.write_u32(id).await.unwrap();
            client.write_u16(x).await.unwrap();
            client.write_u16(y).await.unwrap();
            client.write_u16(screen_width).await.unwrap();
            client.write_u16(screen_height).await.unwrap();
            client.write_u32(flags).await.unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_viewer_negotiates_pixels_requests_rectangles_and_discards_all_input() {
        let (mut client, server) = tokio::io::duplex(1024);
        let serving = tokio::spawn(serve(server, Red, Arc::new(InputActivity::new())));
        assert_eq!(&bytes::<12>(&mut client).await.unwrap(), b"RFB 003.008\n");
        client.write_all(b"RFB 003.008\n").await.unwrap();
        assert_eq!(bytes::<2>(&mut client).await.unwrap(), [1, 1]);
        client.write_u8(1).await.unwrap();
        assert_eq!(client.read_u32().await.unwrap(), 0);
        client.write_u8(1).await.unwrap();
        assert_eq!(bytes::<4>(&mut client).await.unwrap(), [0, 3, 0, 2]);
        assert_eq!(bytes::<16>(&mut client).await.unwrap()[0], 32);
        let name = client.read_u32().await.unwrap();
        let mut title = vec![0; name as usize];
        client.read_exact(&mut title).await.unwrap();
        // SetPixelFormat (noVNC's RGBX), followed by SetEncodings (JPEG, Raw).
        client
            .write_all(&[
                0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0, 2, 0, 0, 2, 0,
                0, 0, 21, 0, 0, 0, 0,
            ])
            .await
            .unwrap();
        // RFB client messages are a byte stream, independent of WS or pipe boundaries.
        for fragment in [
            &[4, 1, 0][..],
            &[0, 0, 0, 0, 65, 5],
            &[1, 0, 1, 0, 1],
            &[6, 0, 0, 0],
        ] {
            client.write_all(fragment).await.unwrap();
        }
        let clipboard_len = 2 * 1024 * 1024;
        client.write_u32(clipboard_len).await.unwrap();
        let sent = tokio::io::copy(
            &mut tokio::io::repeat(b'x').take(u64::from(clipboard_len)),
            &mut client,
        )
        .await
        .unwrap();
        assert_eq!(sent, u64::from(clipboard_len));
        client
            .write_all(&[3, 0, 0, 1, 0, 0, 0, 1, 0, 1])
            .await
            .unwrap();
        assert_eq!(
            bytes::<16>(&mut client).await.unwrap(),
            [0, 0, 0, 1, 0, 1, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0]
        );
        let pixel = bytes::<4>(&mut client).await.unwrap();
        assert!(pixel[0] > 230 && pixel[1] < 4 && pixel[2] < 4, "{pixel:?}");
        let requested = tokio::time::Instant::now();
        client
            .write_all(&[3, 1, 0, 0, 0, 0, 0, 3, 0, 2])
            .await
            .unwrap();
        assert_eq!(
            bytes::<16>(&mut client).await.unwrap(),
            [0, 0, 0, 1, 0, 0, 0, 0, 0, 3, 0, 2, 0, 0, 0, 21]
        );
        assert!(requested.elapsed() >= Duration::from_millis(180));
        let mut jpeg = vec![0; Red.next().await.unwrap().bytes.len()];
        client.read_exact(&mut jpeg).await.unwrap();
        assert_eq!(image::load_from_memory(&jpeg).unwrap().width(), 3);
        drop(client);
        assert_eq!(serving.await.unwrap().unwrap(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_static_screen_backs_off_and_skips_identical_full_incremental_frames() {
        let red = picture(3, 2, [240, 0, 0]);
        let (pictures, captures) = Scripted::new(vec![red.clone()]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 3, 2, &[JPEG]).await;

        // The first request is answered from the picture captured at startup.
        let start = tokio::time::Instant::now();
        request(&mut client, false, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        assert_eq!(
            start.elapsed(),
            Duration::ZERO,
            "the first frame is immediate"
        );

        // Frames 2-4 repeat it while viewing; they are still delivered.
        for expected_at in [180, 360, 540] {
            let start = tokio::time::Instant::now();
            request(&mut client, true, 0, 0, 3, 2).await;
            read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
            assert_eq!(start.elapsed(), Duration::from_millis(180));
            assert_eq!(
                captures.lock().unwrap().last().copied(),
                Some(Duration::from_millis(expected_at))
            );
        }

        // The fifth identical frame enters the static state and sends no pixels.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &[0, 0, 0, 0]).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        // The next request waits out the static interval instead of 180ms.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &[0, 0, 0, 0]).await;
        assert_eq!(start.elapsed(), Duration::from_millis(500));

        assert_eq!(
            *captures.lock().unwrap(),
            vec![
                Duration::from_millis(0),
                Duration::from_millis(180),
                Duration::from_millis(360),
                Duration::from_millis(540),
                Duration::from_millis(720),
                Duration::from_millis(1220),
            ]
        );
        drop(client);
        assert_eq!(serving.await.unwrap().unwrap(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn viewer_input_wakes_a_static_wait_and_restores_the_active_cadence() {
        let red = picture(3, 2, [240, 0, 0]);
        let (pictures, captures) = Scripted::new(vec![red.clone()]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 3, 2, &[JPEG]).await;

        request(&mut client, false, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        for _ in 0..3 {
            request(&mut client, true, 0, 0, 3, 2).await;
            read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        }
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &[0, 0, 0, 0]).await;

        // The next request is in the 500ms static wait; input 100ms in wakes it.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        activity.note_input();
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(100));

        // Active input makes the next capture wait only 60ms.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(60));

        // Once the active window expires, the static 500ms cadence returns.
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &[0, 0, 0, 0]).await;
        assert_eq!(start.elapsed(), Duration::from_millis(500));

        assert_eq!(
            *captures.lock().unwrap(),
            vec![
                Duration::from_millis(0),
                Duration::from_millis(180),
                Duration::from_millis(360),
                Duration::from_millis(540),
                Duration::from_millis(720),
                Duration::from_millis(820),
                Duration::from_millis(880),
                Duration::from_millis(2880),
            ]
        );
        drop(client);
        assert_eq!(serving.await.unwrap().unwrap(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_incremental_request_gets_pixels_until_a_full_frame_was_sent() {
        let red = picture(3, 2, [240, 0, 0]);
        let (pictures, captures) = Scripted::new(vec![red.clone()]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 3, 2, &[JPEG]).await;

        // Only partial rectangles are requested; the client never receives a
        // full frame even after the capture enters its static state.
        request(&mut client, false, 1, 0, 1, 1).await;
        expect_raw_pixels(&mut client, 1, 0, 1, 1, [240, 0, 0]).await;
        for _ in 0..4 {
            request(&mut client, true, 1, 0, 1, 1).await;
            expect_raw_pixels(&mut client, 1, 0, 1, 1, [240, 0, 0]).await;
        }

        // A full incremental request in the static state must still send the
        // full frame once, since the client has never received the whole one.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(500));

        // With the full frame delivered, the next static request is empty.
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &[0, 0, 0, 0]).await;

        assert_eq!(
            *captures.lock().unwrap(),
            vec![
                Duration::from_millis(0),
                Duration::from_millis(180),
                Duration::from_millis(360),
                Duration::from_millis(540),
                Duration::from_millis(720),
                Duration::from_millis(1220),
                Duration::from_millis(1720),
            ]
        );
        drop(client);
        assert_eq!(serving.await.unwrap().unwrap(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn non_incremental_and_partial_requests_always_get_content_in_the_static_state() {
        let red = picture(3, 2, [240, 0, 0]);
        let (pictures, _captures) = Scripted::new(vec![red.clone()]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 3, 2, &[JPEG]).await;

        request(&mut client, false, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        for _ in 0..3 {
            request(&mut client, true, 0, 0, 3, 2).await;
            read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        }
        // The fifth identical frame is the static state: an incremental full
        // request is empty from here on.
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &[0, 0, 0, 0]).await;

        // A partial incremental request still gets its pixels.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 1, 2, 1).await;
        expect_raw_pixels(&mut client, 0, 1, 2, 1, [240, 0, 0]).await;
        assert_eq!(start.elapsed(), Duration::from_millis(500));

        // A non-incremental full request still gets the full frame.
        let start = tokio::time::Instant::now();
        request(&mut client, false, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(500));

        drop(client);
        assert_eq!(serving.await.unwrap().unwrap(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn non_incremental_requests_return_the_current_frame_with_the_size() {
        let red = picture(3, 2, [240, 0, 0]);
        let (pictures, captures) = Scripted::new(vec![red.clone()]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 3, 2, &[JPEG, EXTENDED_DESKTOP_SIZE]).await;

        // The initial non-incremental request gets exactly one update carrying
        // both the current size and the startup frame's pixels.
        let start = tokio::time::Instant::now();
        request(&mut client, false, 0, 0, 3, 2).await;
        expect_size_and_jpeg(&mut client, (3, 2), &red).await;
        assert_eq!(start.elapsed(), Duration::ZERO);

        // The next incremental request captures at the viewing cadence.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        // Any non-incremental request returns current pixels together with the
        // size announcement, even when the size is unchanged.
        let start = tokio::time::Instant::now();
        request(&mut client, false, 0, 0, 3, 2).await;
        expect_size_and_jpeg(&mut client, (3, 2), &red).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        assert_eq!(
            *captures.lock().unwrap(),
            vec![
                Duration::from_millis(0),
                Duration::from_millis(180),
                Duration::from_millis(360),
                Duration::from_millis(540),
            ]
        );
        drop(client);
        assert_eq!(serving.await.unwrap().unwrap(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_non_incremental_and_a_resize_update_carry_the_new_frame() {
        let red = picture(3, 2, [240, 0, 0]);
        let blue = picture(4, 3, [0, 0, 240]);
        let (pictures, captures) = Scripted::new(vec![red.clone(), blue.clone()]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 3, 2, &[JPEG, EXTENDED_DESKTOP_SIZE]).await;

        let start = tokio::time::Instant::now();
        request(&mut client, false, 0, 0, 3, 2).await;
        expect_size_and_jpeg(&mut client, (3, 2), &red).await;
        assert_eq!(start.elapsed(), Duration::ZERO);

        // The next request captures the new size: one two-rectangle update
        // announces the size and carries the already-captured new frame.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        expect_size_and_jpeg(&mut client, (4, 3), &blue).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        // Incremental requests afterwards carry content without a new size
        // announcement.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 4, 3).await;
        read_update(&mut client, &jpeg_update(&blue, 0, 0, 4, 3)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        assert_eq!(
            *captures.lock().unwrap(),
            vec![
                Duration::from_millis(0),
                Duration::from_millis(180),
                Duration::from_millis(360),
            ]
        );
        drop(client);
        assert_eq!(serving.await.unwrap().unwrap(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_resize_with_extended_desktop_carries_the_new_frame_in_the_same_update() {
        let red = picture(3, 2, [240, 0, 0]);
        let blue = picture(4, 3, [0, 0, 240]);
        // Red is captured at startup and for four more requests so the pacer
        // reaches its static state before the desktop changes size.
        let (pictures, captures) = Scripted::new(vec![
            red.clone(),
            red.clone(),
            red.clone(),
            red.clone(),
            red.clone(),
            blue.clone(),
        ]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 3, 2, &[JPEG, EXTENDED_DESKTOP_SIZE]).await;

        // The non-incremental request returns the size and the startup frame.
        request(&mut client, false, 0, 0, 3, 2).await;
        expect_size_and_jpeg(&mut client, (3, 2), &red).await;
        for _ in 0..3 {
            request(&mut client, true, 0, 0, 3, 2).await;
            read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        }
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &[0, 0, 0, 0]).await;

        // The static wait captures a desktop that changed size. The client
        // advertised -308, so its one update carries the new size and the
        // freshly captured new-size frame together.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        expect_size_and_jpeg(&mut client, (4, 3), &blue).await;
        assert_eq!(start.elapsed(), Duration::from_millis(500));
        assert_eq!(
            captures.lock().unwrap().last().copied(),
            Some(Duration::from_millis(1220))
        );

        // The resize restarts the identical-frame run, so the next request
        // captures 180ms later, not at the static 500ms cadence.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 4, 3).await;
        read_update(&mut client, &jpeg_update(&blue, 0, 0, 4, 3)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 4, 3).await;
        read_update(&mut client, &jpeg_update(&blue, 0, 0, 4, 3)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        // A non-incremental partial request clips to the new bounds and
        // returns its pixels together with the size announcement; the
        // following incremental partial request clips the same way.
        let start = tokio::time::Instant::now();
        request(&mut client, false, 1, 1, 100, 100).await;
        expect_size_and_raw_pixels(&mut client, (4, 3), 1, 1, 3, 2, [0, 0, 240]).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        let start = tokio::time::Instant::now();
        request(&mut client, true, 1, 1, 100, 100).await;
        expect_raw_pixels(&mut client, 1, 1, 3, 2, [0, 0, 240]).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        assert_eq!(
            *captures.lock().unwrap(),
            vec![
                Duration::from_millis(0),
                Duration::from_millis(180),
                Duration::from_millis(360),
                Duration::from_millis(540),
                Duration::from_millis(720),
                Duration::from_millis(1220),
                Duration::from_millis(1400),
                Duration::from_millis(1580),
                Duration::from_millis(1760),
                Duration::from_millis(1940),
            ]
        );
        drop(client);
        assert_eq!(serving.await.unwrap().unwrap(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_resize_without_extended_desktop_keeps_the_size_changed_error() {
        let red = picture(3, 2, [240, 0, 0]);
        let blue = picture(4, 3, [0, 0, 240]);
        let (pictures, _captures) = Scripted::new(vec![red.clone(), blue]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 3, 2, &[JPEG]).await;

        request(&mut client, false, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        request(&mut client, true, 0, 0, 3, 2).await;
        let error = serving.await.unwrap().unwrap_err();
        assert_eq!(
            error.to_string(),
            "the display size changed; reopen the screen"
        );
        assert_eq!(
            client.read_u8().await.unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof,
            "no mismatched content is written before the error"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn set_encodings_toggles_extended_desktop_support() {
        let red = picture(3, 2, [240, 0, 0]);
        let green = picture(4, 3, [0, 240, 0]);
        let blue = picture(5, 2, [0, 0, 240]);
        let (pictures, _captures) =
            Scripted::new(vec![red.clone(), green.clone(), green.clone(), blue]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 3, 2, &[JPEG]).await;

        request(&mut client, false, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;

        // Advertising -308 makes the next size change a resize instead of an
        // error. The resize update carries the size and the new frame together.
        set_encodings(&mut client, &[JPEG, EXTENDED_DESKTOP_SIZE]).await;
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        expect_size_and_jpeg(&mut client, (4, 3), &green).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 4, 3).await;
        read_update(&mut client, &jpeg_update(&green, 0, 0, 4, 3)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        // Replacing the encodings without -308 restores the old refusal.
        set_encodings(&mut client, &[JPEG]).await;
        request(&mut client, true, 0, 0, 4, 3).await;
        let error = serving.await.unwrap().unwrap_err();
        assert_eq!(
            error.to_string(),
            "the display size changed; reopen the screen"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn set_desktop_size_consumes_its_whole_body_without_desyncing() {
        let red = picture(3, 2, [240, 0, 0]);
        // With -308 advertised, a resize request is answered as prohibited and
        // the following key event and frame request still line up.
        let (pictures, _captures) = Scripted::new(vec![red.clone()]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 3, 2, &[JPEG, EXTENDED_DESKTOP_SIZE]).await;
        set_desktop_size(
            &mut client,
            100,
            80,
            &[(1, 0, 0, 100, 80, 0), (2, 100, 0, 100, 80, 0)],
        )
        .await;
        client.write_all(&[4, 1, 0, 0, 0, 0, 0, 65]).await.unwrap();
        // The refused resize and the non-incremental screen configuration share
        // the one response to this request; nothing was sent before it.
        assert_no_update_sent(&mut client, "SetDesktopSize alone must not send an update").await;
        request(&mut client, false, 0, 0, 3, 2).await;
        read_update(
            &mut client,
            &framebuffer_update_bytes(&[
                extended_desktop_rect_bytes(1, 1, 3, 2),
                extended_desktop_rect_bytes(0, 0, 3, 2),
                jpeg_rect(&red, 0, 0, 3, 2),
            ]),
        )
        .await;
        // The next request fetches the frame.
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        drop(client);
        assert_eq!(
            serving.await.unwrap().unwrap(),
            2,
            "one SetDesktopSize and one KeyEvent were consumed"
        );

        // Without -308 the message is still consumed whole and produces no reply.
        let (pictures, _captures) = Scripted::new(vec![red.clone()]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 3, 2, &[JPEG]).await;
        set_desktop_size(&mut client, 100, 80, &[(1, 0, 0, 100, 80, 0)]).await;
        client.write_all(&[4, 1, 0, 0, 0, 0, 0, 65]).await.unwrap();
        assert_no_update_sent(
            &mut client,
            "SetDesktopSize without -308 must not send an update",
        )
        .await;
        request(&mut client, false, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        drop(client);
        assert_eq!(serving.await.unwrap().unwrap(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_desktop_size_is_answered_on_the_next_request_alone() {
        let red = picture(3, 2, [240, 0, 0]);
        let (pictures, captures) = Scripted::new(vec![red.clone()]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 3, 2, &[JPEG, EXTENDED_DESKTOP_SIZE]).await;

        request(&mut client, false, 0, 0, 3, 2).await;
        expect_size_and_jpeg(&mut client, (3, 2), &red).await;
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;

        // SetDesktopSize alone sends nothing; the next request carries the
        // refusal as its one response.
        set_desktop_size(&mut client, 100, 80, &[(1, 0, 0, 100, 80, 0)]).await;
        assert_no_update_sent(&mut client, "SetDesktopSize alone must not send an update").await;
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &extended_desktop_update(1, 1, 3, 2)).await;
        assert_eq!(start.elapsed(), Duration::ZERO);

        // The following request gets its pixels again, with no size rectangle.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        assert_eq!(
            *captures.lock().unwrap(),
            vec![
                Duration::from_millis(0),
                Duration::from_millis(180),
                Duration::from_millis(360),
            ]
        );
        drop(client);
        assert_eq!(
            serving.await.unwrap().unwrap(),
            1,
            "one SetDesktopSize was consumed"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn requests_outside_a_shrunk_desktop_get_one_update_without_closing_the_stream() {
        let red = picture(4, 3, [240, 0, 0]);
        let green = picture(2, 2, [0, 240, 0]);
        let (pictures, captures) = Scripted::new(vec![red.clone(), green.clone()]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 4, 3, &[JPEG, EXTENDED_DESKTOP_SIZE]).await;

        request(&mut client, false, 0, 0, 4, 3).await;
        expect_size_and_jpeg(&mut client, (4, 3), &red).await;

        // The desktop shrinks while a request for a rectangle in the old bounds
        // is answered; the response carries the new size and the new frame.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 4, 3).await;
        expect_size_and_jpeg(&mut client, (2, 2), &green).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        // Requests still anchored outside the new bounds get one update instead
        // of disconnecting: an empty update for incremental requests, and the
        // current frame with its size for a non-incremental request.
        request(&mut client, true, 3, 0, 1, 3).await;
        read_update(&mut client, &[0, 0, 0, 0]).await;
        request(&mut client, true, 0, 2, 2, 1).await;
        read_update(&mut client, &[0, 0, 0, 0]).await;
        let start = tokio::time::Instant::now();
        request(&mut client, false, 3, 0, 1, 3).await;
        expect_size_and_jpeg(&mut client, (2, 2), &green).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        // The stream is still aligned and the next full request captures again.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 2, 2).await;
        read_update(&mut client, &jpeg_update(&green, 0, 0, 2, 2)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        assert_eq!(
            *captures.lock().unwrap(),
            vec![
                Duration::from_millis(0),
                Duration::from_millis(180),
                Duration::from_millis(360),
                Duration::from_millis(540),
            ]
        );
        drop(client);
        assert_eq!(serving.await.unwrap().unwrap(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn input_after_a_capture_wakes_a_wait_no_sooner_than_the_active_interval() {
        let red = picture(3, 2, [240, 0, 0]);
        let (pictures, captures) = Scripted::new(vec![red.clone()]);
        let activity = Arc::new(InputActivity::new());
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(serve(server, pictures, Arc::clone(&activity)));
        negotiate(&mut client, 3, 2, &[JPEG]).await;

        request(&mut client, false, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;

        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(180));

        // Input 10ms after the capture ends the viewing wait early, but the
        // next capture still waits out the 60ms active interval.
        let start = tokio::time::Instant::now();
        request(&mut client, true, 0, 0, 3, 2).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        activity.note_input();
        read_update(&mut client, &jpeg_update(&red, 0, 0, 3, 2)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(60));

        assert_eq!(
            *captures.lock().unwrap(),
            vec![
                Duration::from_millis(0),
                Duration::from_millis(180),
                Duration::from_millis(240),
            ]
        );
        drop(client);
        assert_eq!(serving.await.unwrap().unwrap(), 0);
    }
}
