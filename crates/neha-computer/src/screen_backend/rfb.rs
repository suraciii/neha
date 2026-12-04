//! A single authenticated viewer's RFB 3.8 conversation. Its only device
//! operation is obtaining a picture. Nothing here has access to an input driver.
use std::{io, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use crate::Picture;

const VERSION: &[u8; 12] = b"RFB 003.008\n";
const DEFAULT_FORMAT: [u8; 16] = [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0];
const JPEG: i32 = 21;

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

fn update(picture: Picture, rect: Rect, order: [usize; 3], jpeg: bool) -> io::Result<Vec<u8>> {
    let Rect { x, y, w, h } = rect;
    let mut response = vec![0, 0, 0, 1];
    for value in [x, y, w, h] {
        response.extend(value.to_be_bytes());
    }
    // Full-screen JPEG is already in the capture's native wire format. A
    // partial rectangle uses Raw, which every RFB client accepts.
    if jpeg && x == 0 && y == 0 && u32::from(w) == picture.width && u32::from(h) == picture.height {
        response.extend(JPEG.to_be_bytes());
        response.extend(picture.bytes);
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

pub(super) trait Pictures {
    fn next(&mut self) -> impl Future<Output = io::Result<Picture>> + Send;
}

pub(super) async fn serve(mut io: DuplexStream, mut pictures: impl Pictures) -> io::Result<u64> {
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
    let width = u16::try_from(initial.width).map_err(|_| invalid())?;
    let height = u16::try_from(initial.height).map_err(|_| invalid())?;
    let name = b"Local Computer";
    io.write_u16(width).await?;
    io.write_u16(height).await?;
    io.write_all(&DEFAULT_FORMAT).await?;
    io.write_u32(name.len() as u32).await?;
    io.write_all(name).await?;
    let mut first = Some(initial);
    let mut jpeg = false;
    let mut order = pixel_order(DEFAULT_FORMAT)?;
    let mut discarded = 0_u64;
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
                for _ in 0..count {
                    jpeg |= io.read_i32().await? == JPEG;
                }
            }
            3 => {
                let _incremental = io.read_u8().await?;
                let x = io.read_u16().await?;
                let y = io.read_u16().await?;
                let w = io.read_u16().await?.min(width.saturating_sub(x));
                let h = io.read_u16().await?.min(height.saturating_sub(y));
                if w == 0 || h == 0 {
                    return Err(invalid());
                }
                let picture = match first.take() {
                    Some(picture) => picture,
                    None => {
                        // Bound capture demand even if a client requests frames continuously.
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        pictures.next().await?
                    }
                };
                if picture.width != u32::from(width) || picture.height != u32::from(height) {
                    return Err(io::Error::other(
                        "the display size changed; reopen the screen",
                    ));
                }
                let response = tokio::task::spawn_blocking(move || {
                    update(picture, Rect { x, y, w, h }, order, jpeg)
                })
                .await??;
                io.write_all(&response).await?;
            }
            4 => {
                bytes::<7>(&mut io).await?;
                discarded += 1;
            }
            5 => {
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
            _ => return Err(invalid()),
        }
    }
    Ok(discarded)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Red;
    impl Pictures for Red {
        async fn next(&mut self) -> io::Result<Picture> {
            Ok(crate::picture::encode_picture(&[240, 0, 0].repeat(6), 3, 2).unwrap())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_viewer_negotiates_pixels_requests_rectangles_and_discards_all_input() {
        let (mut client, server) = tokio::io::duplex(1024);
        let serving = tokio::spawn(serve(server, Red));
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
        assert!(requested.elapsed() >= Duration::from_millis(200));
        let mut jpeg = vec![0; Red.next().await.unwrap().bytes.len()];
        client.read_exact(&mut jpeg).await.unwrap();
        assert_eq!(image::load_from_memory(&jpeg).unwrap().width(), 3);
        drop(client);
        assert_eq!(serving.await.unwrap().unwrap(), 3);
    }
}
