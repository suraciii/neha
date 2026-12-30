//! Native capture may stall waiting for the desktop.
//! A disposable Neha process owns the connection. Its only input is a request
//! for another screenshot. Dropping the viewer kills a pending capture too.
use std::io;
use std::io::{Read, Write};
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio::process::Command;

use super::LocalScreen;
use super::pacing;
use super::rfb;
#[cfg(target_os = "linux")]
use super::{CaptureRegistration, CaptureScope, CaptureShape};
use crate::Picture;
use neha_computer::picture::{MAX_EDGE, MAX_PICTURE_BYTES, MEDIA_TYPE};

/// The request byte that asks the capture child for a frame carrying the
/// original display shape as well as the bounded RFB frame shape.
const EXTENDED_FRAME_REQUEST: u8 = 2;

pub(super) fn visible_picture(
    frame: neha_computer::picture::CapturedPicture,
) -> io::Result<Picture> {
    if frame.black {
        return Err(io::Error::other("the screen is locked or unavailable"));
    }
    Ok(frame.picture)
}

impl LocalScreen {
    /// Serves bounded pictures on the private pipes of `computer capture-screen`.
    pub fn capture_requested_pictures(&self) -> io::Result<()> {
        let mut input = io::stdin().lock();
        let mut output = io::stdout().lock();
        loop {
            let mut request = [0_u8; 1];
            if input.read(&mut request)? == 0 {
                break;
            }
            let Some(extended) = frame_request(request[0]) else {
                break;
            };
            let picture = self.watch_picture()?;
            write_capture_frame(&mut output, &picture, extended)?;
            output.flush()?;
        }
        Ok(())
    }
}

/// Interprets one frame request byte: `None` ends the capture loop, `Some`
/// says whether the caller accepts the extended display-shape header.
fn frame_request(byte: u8) -> Option<bool> {
    match byte {
        0 => None,
        EXTENDED_FRAME_REQUEST => Some(true),
        // Older callers sent any non-zero byte; keep their frame shape.
        _ => Some(false),
    }
}

/// Writes one capture frame to the private frame pipe.
fn write_capture_frame(
    output: &mut impl Write,
    picture: &Picture,
    extended: bool,
) -> io::Result<()> {
    if extended {
        output.write_all(&picture.display_width.to_be_bytes())?;
        output.write_all(&picture.display_height.to_be_bytes())?;
    }
    output.write_all(&picture.width.to_be_bytes())?;
    output.write_all(&picture.height.to_be_bytes())?;
    output.write_all(&(picture.bytes.len() as u32).to_be_bytes())?;
    output.write_all(&picture.bytes)?;
    Ok(())
}

/// One Local viewer's byte stream and the task that owns its capture process.
pub struct LocalWatch {
    stream: DuplexStream,
    server: Option<tokio::task::JoinHandle<io::Result<u64>>>,
    /// Shape registration retired when this watch drops or closes.
    #[cfg(target_os = "linux")]
    capture: Option<CaptureRegistration>,
}

/// How the capture child chooses its display backend.
#[derive(Debug, PartialEq, Eq)]
struct CaptureBackend<'a> {
    /// Whether the child captures through the Wayland portal.
    wayland: bool,
    /// The X11 display named for the child, when not Wayland.
    display: Option<&'a str>,
    /// Whether the child must be pinned to X11 so a Wayland host's
    /// environment detection cannot select the portal instead.
    #[cfg(target_os = "linux")]
    x11_override: bool,
}

fn capture_backend(screen: &LocalScreen) -> CaptureBackend<'_> {
    #[cfg(target_os = "linux")]
    let wayland = screen.wayland;
    #[cfg(not(target_os = "linux"))]
    let wayland = false;
    CaptureBackend {
        wayland,
        display: if wayland {
            None
        } else {
            screen.display.as_deref()
        },
        #[cfg(target_os = "linux")]
        x11_override: !wayland,
    }
}

#[cfg(target_os = "linux")]
fn capture_scope(backend: &CaptureBackend<'_>) -> CaptureScope {
    if backend.wayland {
        CaptureScope::Wayland
    } else {
        CaptureScope::X11(backend.display.unwrap_or_default().to_owned())
    }
}

impl LocalWatch {
    pub(super) fn open(screen: &LocalScreen) -> io::Result<Self> {
        let (stream, peer) = tokio::io::duplex(64 * 1024);
        let mut command = Command::new(std::env::current_exe()?);
        let backend = capture_backend(screen);
        if backend.wayland {
            // The capture child detects Wayland from the inherited
            // WAYLAND_DISPLAY or XDG_SESSION_TYPE; an inherited X11 DISPLAY
            // must not make it choose the X11 backend.
            command.env_remove("DISPLAY");
        } else {
            if let Some(display) = backend.display {
                command.env("DISPLAY", display);
            } else {
                command.env_remove("DISPLAY");
            }
            #[cfg(target_os = "linux")]
            if backend.x11_override {
                // An explicit X11 LocalScreen on a Wayland host must not let
                // the child's environment detection select the portal instead.
                command.env("NEHA_SCREEN_BACKEND", "x11");
            }
        }
        let mut child = command
            .args(["computer", "capture-screen"])
            .env("TOKIO_WORKER_THREADS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().expect("piped stdin");
        let output = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let activity = pacing::activity();
        #[cfg(target_os = "linux")]
        let capture = Some(CaptureRegistration::new(capture_scope(&backend)));
        #[cfg(target_os = "linux")]
        let task_capture = capture.clone();
        let server = tokio::spawn(async move {
            // Drain diagnostics while serving so a noisy native backend cannot
            // fill stderr and stall its frame pipe. Keep only the final error.
            #[cfg(target_os = "linux")]
            let pictures = match task_capture {
                Some(registration) => Capture::with_registration(input, output, registration),
                None => Capture::new(input, output),
            };
            #[cfg(not(target_os = "linux"))]
            let pictures = Capture::new(input, output);
            let serve = async {
                let result = rfb::serve(peer, pictures, activity).await;
                let _ = child.kill().await;
                result
            };
            let (result, diagnostic) = tokio::join!(serve, capture_diagnostic(stderr));
            result.map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "Local screen unavailable: {}",
                        diagnostic.as_deref().unwrap_or(&error.to_string())
                    ),
                )
            })
        });
        Ok(Self {
            stream,
            server: Some(server),
            #[cfg(target_os = "linux")]
            capture,
        })
    }

    // The peer pipe closes as soon as RFB stops, just before the capture task
    // finishes. Deliver its result to the channel instead of hiding it as EOF.
    fn poll_result(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(task) = &mut self.server {
            let result = std::task::ready!(Pin::new(task).poll(cx));
            self.server = None;
            result??;
        }
        Poll::Ready(Ok(()))
    }
}

async fn capture_diagnostic(mut stderr: impl AsyncRead + Unpin) -> Option<String> {
    let mut last = std::collections::VecDeque::with_capacity(512);
    let mut buf = [0; 512];
    while let Ok(n) = stderr.read(&mut buf).await {
        if n == 0 {
            break;
        }
        last.drain(..(last.len() + n).saturating_sub(buf.len()));
        last.extend(&buf[..n]);
    }
    String::from_utf8_lossy(last.make_contiguous())
        .lines()
        .last()
        .map(|s| s.trim_start_matches("Error: ").to_owned())
}
struct Capture<W, R> {
    input: W,
    output: R,
    #[cfg(target_os = "linux")]
    registration: Option<CaptureRegistration>,
}

impl<W, R> Capture<W, R> {
    fn new(input: W, output: R) -> Self {
        Self {
            input,
            output,
            #[cfg(target_os = "linux")]
            registration: None,
        }
    }

    #[cfg(target_os = "linux")]
    fn with_registration(input: W, output: R, registration: CaptureRegistration) -> Self {
        Self {
            input,
            output,
            registration: Some(registration),
        }
    }
}

impl<W, R> Drop for Capture<W, R> {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(registration) = &self.registration {
            registration.retire();
        }
    }
}
impl<W: AsyncWrite + Unpin + Send, R: AsyncRead + Unpin + Send> rfb::Pictures for Capture<W, R> {
    async fn next(&mut self) -> io::Result<Picture> {
        tokio::time::timeout(Duration::from_secs(5), async {
            self.input.write_u8(EXTENDED_FRAME_REQUEST).await?;
            let display_width = self.output.read_u32().await?;
            let display_height = self.output.read_u32().await?;
            let width = self.output.read_u32().await?;
            let height = self.output.read_u32().await?;
            let size = self.output.read_u32().await? as usize;
            if !(1..=u32::from(u16::MAX)).contains(&display_width)
                || !(1..=u32::from(u16::MAX)).contains(&display_height)
                || !(1..=MAX_EDGE).contains(&width)
                || !(1..=MAX_EDGE).contains(&height)
                || !(1..=MAX_PICTURE_BYTES).contains(&size)
            {
                return Err(io::Error::other("invalid screen picture"));
            }
            let mut bytes = vec![0; size];
            self.output.read_exact(&mut bytes).await?;
            #[cfg(target_os = "linux")]
            if let Some(registration) = &self.registration {
                registration.note(CaptureShape {
                    display: (display_width, display_height),
                    frame: (width, height),
                });
            }
            Ok(Picture {
                media_type: MEDIA_TYPE,
                width,
                height,
                display_width,
                display_height,
                bytes: bytes.into(),
            })
        })
        .await?
    }
}
impl Drop for LocalWatch {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(capture) = &self.capture {
            capture.retire();
        }
        if let Some(task) = &self.server {
            task.abort();
        }
    }
}

impl AsyncRead for LocalWatch {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let filled = buf.filled().len();
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        std::task::ready!(Pin::new(&mut self.stream).poll_read(cx, buf))?;
        if buf.filled().len() == filled {
            self.poll_result(cx)
        } else {
            Poll::Ready(Ok(()))
        }
    }
}
impl AsyncWrite for LocalWatch {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match std::task::ready!(Pin::new(&mut self.stream).poll_write(cx, buf)) {
            Ok(n) => Poll::Ready(Ok(n)),
            Err(error) => {
                std::task::ready!(self.poll_result(cx))?;
                Poll::Ready(Err(error))
            }
        }
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::rfb::Pictures;
    use super::*;

    #[tokio::test]
    async fn closing_the_frame_pipe_delivers_the_capture_failure() {
        let (stream, peer) = tokio::io::duplex(16);
        let task = tokio::spawn(async move {
            drop(peer);
            Err(io::Error::other("screen_recording: denied"))
        });
        let mut watch = LocalWatch {
            stream,
            server: Some(task),
            #[cfg(target_os = "linux")]
            capture: None,
        };
        assert_eq!(
            watch.read_u8().await.unwrap_err().to_string(),
            "screen_recording: denied"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_capture_expires_even_after_a_partial_header() {
        let (mut child, output) = tokio::io::duplex(16);
        child.write_u32(64).await.unwrap();
        let mut capture = Capture::new(tokio::io::sink(), output);
        assert_eq!(
            capture.next().await.unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn black_pixels_fail_closed_before_a_picture_can_be_sent() {
        let frame = |value| neha_computer::picture::encode_captured(vec![value; 3], 1, 1).unwrap();
        assert!(visible_picture(frame(0)).is_err());
        assert!(visible_picture(frame(127)).is_ok());
    }

    #[test]
    fn a_capture_frame_carries_both_the_display_and_the_rfb_frame_shape() {
        let picture = neha_computer::picture::encode_picture(&[240; 60], 5, 4).unwrap();
        let mut extended = Vec::new();
        write_capture_frame(&mut extended, &picture, true).unwrap();
        assert_eq!(&extended[..4], &picture.display_width.to_be_bytes());
        assert_eq!(&extended[4..8], &picture.display_height.to_be_bytes());
        assert_eq!(&extended[8..12], &picture.width.to_be_bytes());
        assert_eq!(&extended[12..16], &picture.height.to_be_bytes());
        assert_eq!(
            u32::from_be_bytes(extended[16..20].try_into().unwrap()) as usize,
            picture.bytes.len()
        );
        assert_eq!(&extended[20..], &picture.bytes[..]);

        // Older callers still get the original header and frame bytes.
        let mut legacy = Vec::new();
        write_capture_frame(&mut legacy, &picture, false).unwrap();
        assert_eq!(&legacy[..4], &picture.width.to_be_bytes());
        assert_eq!(&legacy[12..], &picture.bytes[..]);
        assert_eq!(frame_request(1), Some(false));
        assert_eq!(frame_request(2), Some(true));
        assert_eq!(frame_request(0), None);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_extended_frame_records_the_display_shape_for_wayland_mapping() {
        let picture = neha_computer::picture::encode_picture(&[240; 12], 2, 2).unwrap();
        let mut frame = Vec::new();
        write_capture_frame(&mut frame, &picture, true).unwrap();
        let (mut child, output) = tokio::io::duplex(1024);
        child.write_all(&frame).await.unwrap();
        let scope = CaptureScope::X11(":watch-shape-test".to_owned());
        let registration = CaptureRegistration::new(scope.clone());
        let mut capture =
            Capture::with_registration(tokio::io::sink(), output, registration.clone());
        let received = capture.next().await.unwrap();
        assert_eq!(
            (received.display_width, received.display_height),
            (picture.display_width, picture.display_height)
        );
        assert_eq!((received.width, received.height), (2, 2));
        assert_eq!(
            super::super::capture_shape_for(&scope),
            Some(CaptureShape {
                display: (2, 2),
                frame: (2, 2),
            })
        );
        // Dropping the capture (its task ending) retires its shape.
        drop(capture);
        assert_eq!(super::super::capture_shape_for(&scope), None);
        registration.retire();
    }

    #[cfg(target_os = "linux")]
    fn registered_watch(scope: CaptureScope) -> (LocalWatch, CaptureRegistration) {
        let registration = CaptureRegistration::new(scope);
        let (stream, _peer) = tokio::io::duplex(8);
        (
            LocalWatch {
                stream,
                server: None,
                capture: Some(registration.clone()),
            },
            registration,
        )
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn two_local_watches_on_different_displays_keep_and_retire_their_own_shapes() {
        let _shape_lock = super::super::CAPTURE_SHAPE_TEST_LOCK.lock().unwrap();
        super::super::clear_direct_capture_shape();
        let scope_a = CaptureScope::X11(":display-a".to_owned());
        let scope_b = CaptureScope::X11(":display-b".to_owned());
        let (watch_a, registration_a) = registered_watch(scope_a.clone());
        let (watch_b, registration_b) = registered_watch(scope_b.clone());
        let shape_a = CaptureShape {
            display: (1920, 1080),
            frame: neha_computer::picture::fit(1920, 1080),
        };
        let shape_b = CaptureShape {
            display: (2560, 1440),
            frame: neha_computer::picture::fit(2560, 1440),
        };
        registration_a.note(shape_a);
        registration_b.note(shape_b);
        assert_eq!(
            super::super::capture_shape_for(&scope_a),
            Some(shape_a),
            "display A's watch records only A's shape"
        );
        assert_eq!(
            super::super::capture_shape_for(&scope_b),
            Some(shape_b),
            "display B's watch records only B's shape"
        );
        assert_eq!(
            super::super::wayland_capture_shape(),
            None,
            "X11 watches never fill the Wayland pointer-mapping scope"
        );

        drop(watch_a);
        assert_eq!(
            super::super::capture_shape_for(&scope_a),
            None,
            "dropping the watch retires its captured shape"
        );
        assert_eq!(
            super::super::capture_shape_for(&scope_b),
            Some(shape_b),
            "another display's watch is untouched"
        );
        drop(watch_b);
        assert_eq!(super::super::capture_shape_for(&scope_b), None);
        // Retiring again (capture task or watch) is idempotent.
        registration_a.retire();
        registration_b.retire();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn conflicting_captures_on_one_display_fail_closed_until_one_retires() {
        let _shape_lock = super::super::CAPTURE_SHAPE_TEST_LOCK.lock().unwrap();
        let scope = CaptureScope::X11(":display-conflict".to_owned());
        let (watch_a, registration_a) = registered_watch(scope.clone());
        let (watch_b, registration_b) = registered_watch(scope.clone());
        let shape_a = CaptureShape {
            display: (1920, 1080),
            frame: neha_computer::picture::fit(1920, 1080),
        };
        let shape_b = CaptureShape {
            display: (1366, 768),
            frame: neha_computer::picture::fit(1366, 768),
        };
        registration_a.note(shape_a);
        registration_b.note(shape_b);
        assert_eq!(
            super::super::capture_shape_for(&scope),
            None,
            "conflicting shapes for one display fail closed instead of last-writer poisoning"
        );
        drop(watch_a);
        assert_eq!(
            super::super::capture_shape_for(&scope),
            Some(shape_b),
            "after one watch retires, the surviving watch defines the shape"
        );
        drop(watch_b);
        assert_eq!(super::super::capture_shape_for(&scope), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_wayland_watch_registers_and_retires_the_portal_scope_shape() {
        let _shape_lock = super::super::CAPTURE_SHAPE_TEST_LOCK.lock().unwrap();
        super::super::clear_direct_capture_shape();
        let (watch, registration) = registered_watch(CaptureScope::Wayland);
        let shape = CaptureShape {
            display: (1920, 1080),
            frame: neha_computer::picture::fit(1920, 1080),
        };
        registration.note(shape);
        assert_eq!(super::super::wayland_capture_shape(), Some(shape));
        drop(watch);
        assert_eq!(
            super::super::wayland_capture_shape(),
            None,
            "dropping the Wayland watch retires the portal mapping shape"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_direct_capture_never_conflicts_with_a_resized_watch_and_is_not_reused_after_drop() {
        let _shape_lock = super::super::CAPTURE_SHAPE_TEST_LOCK.lock().unwrap();
        super::super::clear_direct_capture_shape();
        let old = CaptureShape {
            display: (1920, 1080),
            frame: neha_computer::picture::fit(1920, 1080),
        };
        let resized = CaptureShape {
            display: (1280, 800),
            frame: neha_computer::picture::fit(1280, 800),
        };
        super::super::note_direct_capture_shape(old);
        assert_eq!(super::super::wayland_capture_shape(), Some(old));

        // The display resizes and the viewer watch captures the new shape.
        // The direct capture must not produce a permanent conflict.
        let (watch, registration) = registered_watch(CaptureScope::Wayland);
        registration.note(resized);
        assert_eq!(super::super::wayland_capture_shape(), Some(resized));

        // Dropping the watch must fail closed (the old direct shape from
        // before the watch is gone), not resurrect the stale 1920x1080 shape.
        drop(watch);
        assert_eq!(
            super::super::wayland_capture_shape(),
            None,
            "stale direct capture must not satisfy mapping after the watch drops"
        );
        super::super::clear_direct_capture_shape();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn direct_and_watch_conflicts_use_the_watch_and_recover_cleanly() {
        let _shape_lock = super::super::CAPTURE_SHAPE_TEST_LOCK.lock().unwrap();
        super::super::clear_direct_capture_shape();
        let shape_a = CaptureShape {
            display: (1920, 1080),
            frame: neha_computer::picture::fit(1920, 1080),
        };
        let shape_b = CaptureShape {
            display: (1280, 800),
            frame: neha_computer::picture::fit(1280, 800),
        };
        let shape_c = CaptureShape {
            display: (1600, 900),
            frame: neha_computer::picture::fit(1600, 900),
        };
        super::super::note_direct_capture_shape(shape_a);
        let (watch, registration) = registered_watch(CaptureScope::Wayland);
        registration.note(shape_b);
        assert_eq!(
            super::super::wayland_capture_shape(),
            Some(shape_b),
            "the active watch is authoritative over a conflicting direct capture"
        );

        // A direct capture while the watch is active updates only the direct
        // slot and still does not conflict with the watch.
        super::super::note_direct_capture_shape(shape_c);
        assert_eq!(super::super::wayland_capture_shape(), Some(shape_b));
        // A later watch frame retires that direct capture too.
        registration.note(shape_b);
        drop(watch);
        assert_eq!(super::super::wayland_capture_shape(), None);

        // A fresh direct capture after the watch is gone is valid, and the
        // latest direct capture replaces the older one.
        super::super::note_direct_capture_shape(shape_a);
        assert_eq!(super::super::wayland_capture_shape(), Some(shape_a));
        super::super::note_direct_capture_shape(shape_c);
        assert_eq!(
            super::super::wayland_capture_shape(),
            Some(shape_c),
            "latest direct capture replaces the old direct slot"
        );
        super::super::clear_direct_capture_shape();

        // A direct capture made after the last watch frame remains fresh
        // when that watch drops later.
        let (watch, registration) = registered_watch(CaptureScope::Wayland);
        registration.note(shape_b);
        super::super::note_direct_capture_shape(shape_a);
        drop(watch);
        assert_eq!(
            super::super::wayland_capture_shape(),
            Some(shape_a),
            "a direct capture newer than the watch frame is valid after drop"
        );
        super::super::clear_direct_capture_shape();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn direct_only_captures_fail_closed_when_no_capture_has_happened() {
        let _shape_lock = super::super::CAPTURE_SHAPE_TEST_LOCK.lock().unwrap();
        super::super::clear_direct_capture_shape();
        assert_eq!(super::super::wayland_capture_shape(), None);
        let shape = CaptureShape {
            display: (1920, 1080),
            frame: neha_computer::picture::fit(1920, 1080),
        };
        super::super::note_direct_capture_shape(shape);
        assert_eq!(super::super::wayland_capture_shape(), Some(shape));
        super::super::clear_direct_capture_shape();
        assert_eq!(super::super::wayland_capture_shape(), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_watch_scope_matches_its_backend_and_display() {
        let explicit = LocalScreen::new(Some(":12".into()));
        assert_eq!(
            capture_scope(&capture_backend(&explicit)),
            CaptureScope::X11(":12".to_owned())
        );
        let portal = LocalScreen {
            display: None,
            wayland: true,
        };
        assert_eq!(
            capture_scope(&capture_backend(&portal)),
            CaptureScope::Wayland
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_explicit_x11_screen_pins_the_capture_child_to_x11() {
        let explicit = LocalScreen::new(Some(":12".into()));
        assert_eq!(
            capture_backend(&explicit),
            CaptureBackend {
                wayland: false,
                display: Some(":12"),
                x11_override: true,
            }
        );
        let no_display = LocalScreen::new(None);
        assert_eq!(
            capture_backend(&no_display),
            CaptureBackend {
                wayland: false,
                display: None,
                x11_override: true,
            }
        );
        let portal = LocalScreen {
            display: None,
            wayland: true,
        };
        assert_eq!(
            capture_backend(&portal),
            CaptureBackend {
                wayland: true,
                display: None,
                x11_override: false,
            }
        );
    }
}
