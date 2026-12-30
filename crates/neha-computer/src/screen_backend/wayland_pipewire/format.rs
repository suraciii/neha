//! SPA video-format negotiation for the PipeWire screen-cast consumer.
//!
//! SPA pods are native-endian, and PipeWire reads a pod through its C
//! pointer, which must be 8-byte aligned. The writer therefore backs each pod
//! with `u64` words instead of a byte vector, and this module contains no
//! unsafe code.

#![deny(unsafe_code)]

use std::ffi::c_void;

use super::{MAX_FRAME_BYTES, MAX_IMAGE_EDGE, MAX_OFFERED_EDGE};

const SPA_TYPE_ID: u32 = 3;
const SPA_TYPE_INT: u32 = 4;
const SPA_TYPE_RECTANGLE: u32 = 10;
const SPA_TYPE_FRACTION: u32 = 11;
const SPA_TYPE_OBJECT: u32 = 15;
const SPA_TYPE_CHOICE: u32 = 19;
const SPA_TYPE_OBJECT_FORMAT: u32 = 0x0004_0003;
const SPA_TYPE_OBJECT_PARAM_BUFFERS: u32 = 0x0004_0004;
const SPA_PARAM_ENUM_FORMAT: u32 = 3;
pub(super) const SPA_PARAM_FORMAT: u32 = 4;
const SPA_PARAM_BUFFERS: u32 = 5;
const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
const SPA_FORMAT_VIDEO_FORMAT: u32 = 0x0002_0001;
const SPA_FORMAT_VIDEO_SIZE: u32 = 0x0002_0003;
const SPA_FORMAT_VIDEO_FRAMERATE: u32 = 0x0002_0004;
const SPA_FORMAT_VIDEO_MAX_FRAMERATE: u32 = 0x0002_0005;
const SPA_PARAM_BUFFERS_BUFFERS: u32 = 1;
const SPA_PARAM_BUFFERS_BLOCKS: u32 = 2;
const SPA_PARAM_BUFFERS_DATA_TYPE: u32 = 6;
const SPA_MEDIA_TYPE_VIDEO: u32 = 2;
const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;
const SPA_CHOICE_RANGE: u32 = 1;
const SPA_CHOICE_ENUM: u32 = 3;
const SPA_CHOICE_FLAGS: u32 = 4;
pub(super) const SPA_DATA_MEM_PTR: u32 = 1;
pub(super) const SPA_DATA_MEM_FD: u32 = 2;
pub(super) const SPA_CHUNK_FLAG_CORRUPTED: i32 = 1 << 0;
pub(super) const SPA_CHUNK_FLAG_EMPTY: i32 = 1 << 1;
pub(super) const SPA_POD_MAX_SIZE: u32 = 1 << 20;

/// One raw video layout the consumer can copy into RGB.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PixelFormat {
    /// Four bytes per pixel: red, green, blue, unused.
    Rgbx = 7,
    /// Four bytes per pixel: blue, green, red, unused.
    Bgrx = 8,
    /// Four bytes per pixel: red, green, blue, alpha.
    Rgba = 11,
    /// Four bytes per pixel: blue, green, red, alpha.
    Bgra = 12,
}

impl PixelFormat {
    fn from_spa(value: u32) -> Option<Self> {
        match value {
            7 => Some(Self::Rgbx),
            8 => Some(Self::Bgrx),
            11 => Some(Self::Rgba),
            12 => Some(Self::Bgra),
            _ => None,
        }
    }

    fn spa(self) -> u32 {
        self as u32
    }
}

/// The layout the compositor fixated for the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Negotiated {
    pub(super) format: PixelFormat,
    pub(super) width: u32,
    pub(super) height: u32,
}

/// A serialized SPA pod backed by 8-byte-aligned native-endian words.
#[derive(Default)]
pub(super) struct Pod {
    words: Vec<u64>,
    len: usize,
}

impl Pod {
    /// The pod's first byte, aligned for the SPA C API.
    pub(super) fn as_ptr(&self) -> *const c_void {
        self.words.as_ptr().cast()
    }

    fn word(&mut self, value: u32) {
        let offset = self.len;
        if offset.is_multiple_of(8) {
            self.words.push(0);
        }
        self.set_word(offset, value);
        self.len += 4;
    }

    fn set_word(&mut self, offset: usize, value: u32) {
        let mut bytes = self.words[offset / 8].to_ne_bytes();
        bytes[offset % 8..offset % 8 + 4].copy_from_slice(&value.to_ne_bytes());
        self.words[offset / 8] = u64::from_ne_bytes(bytes);
    }

    fn words(&mut self, values: &[u32]) {
        for &value in values {
            self.word(value);
        }
    }

    fn pairs(&mut self, values: &[(u32, u32)]) {
        for &(first, second) in values {
            self.word(first);
            self.word(second);
        }
    }

    fn pad_to_8(&mut self) {
        while !self.len.is_multiple_of(8) {
            self.word(0);
        }
    }

    fn pod(&mut self, pod_type: u32, fields: &[u32], write: impl FnOnce(&mut Self)) {
        let start = self.len;
        self.word(0);
        self.word(pod_type);
        self.words(fields);
        write(self);
        let size = self.len - start - 8;
        self.set_word(start, size as u32);
    }

    fn leaf(&mut self, pod_type: u32, fields: &[u32]) {
        self.pod(pod_type, fields, |_| {});
    }

    fn object(&mut self, object_type: u32, id: u32, write: impl FnOnce(&mut Self)) {
        self.pod(SPA_TYPE_OBJECT, &[object_type, id], write);
    }

    fn property(&mut self, key: u32, write: impl FnOnce(&mut Self)) {
        self.word(key);
        self.word(0);
        write(self);
        self.pad_to_8();
    }

    fn id(&mut self, value: u32) {
        self.leaf(SPA_TYPE_ID, &[value]);
    }

    fn int(&mut self, value: i32) {
        self.leaf(SPA_TYPE_INT, &[value as u32]);
    }

    fn choice(
        &mut self,
        choice_type: u32,
        child_size: u32,
        child_type: u32,
        write: impl FnOnce(&mut Self),
    ) {
        self.pod(
            SPA_TYPE_CHOICE,
            &[choice_type, 0, child_size, child_type],
            write,
        );
    }
}

/// The serialized EnumFormat for raw video in shared memory.
///
/// The size range is seeded with the portal's optional logical size but the
/// compositor fixates the real pixel size. The rate is damage-driven with a
/// 30 fps cap.
pub(super) fn enum_format_pod(width: u32, height: u32) -> Pod {
    let mut pod = Pod::default();
    pod.object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT, |pod| {
        pod.property(SPA_FORMAT_MEDIA_TYPE, |pod| pod.id(SPA_MEDIA_TYPE_VIDEO));
        pod.property(SPA_FORMAT_MEDIA_SUBTYPE, |pod| {
            pod.id(SPA_MEDIA_SUBTYPE_RAW);
        });
        pod.property(SPA_FORMAT_VIDEO_FORMAT, |pod| {
            pod.choice(SPA_CHOICE_ENUM, 4, SPA_TYPE_ID, |pod| {
                pod.words(
                    &[
                        PixelFormat::Bgrx,
                        PixelFormat::Bgrx,
                        PixelFormat::Bgra,
                        PixelFormat::Rgbx,
                        PixelFormat::Rgba,
                    ]
                    .map(PixelFormat::spa),
                );
            });
        });
        pod.property(SPA_FORMAT_VIDEO_SIZE, |pod| {
            pod.choice(SPA_CHOICE_RANGE, 8, SPA_TYPE_RECTANGLE, |pod| {
                pod.pairs(&[
                    (width, height),
                    (1, 1),
                    (MAX_OFFERED_EDGE, MAX_OFFERED_EDGE),
                ]);
            });
        });
        pod.property(SPA_FORMAT_VIDEO_FRAMERATE, |pod| {
            pod.choice(SPA_CHOICE_RANGE, 8, SPA_TYPE_FRACTION, |pod| {
                pod.pairs(&[(0, 1), (0, 1), (30, 1)]);
            });
        });
        pod.property(SPA_FORMAT_VIDEO_MAX_FRAMERATE, |pod| {
            pod.choice(SPA_CHOICE_RANGE, 8, SPA_TYPE_FRACTION, |pod| {
                pod.pairs(&[(30, 1), (1, 1), (30, 1)]);
            });
        });
    });
    pod
}

/// The Buffers parameter that accepts shared-memory frames in either form the
/// compositor may expose them: a memfd to map or a plain pointer.
pub(super) fn buffers_pod() -> Pod {
    let data_types = (1_u32 << SPA_DATA_MEM_FD) | (1_u32 << SPA_DATA_MEM_PTR);
    let mut pod = Pod::default();
    pod.object(SPA_TYPE_OBJECT_PARAM_BUFFERS, SPA_PARAM_BUFFERS, |pod| {
        pod.property(SPA_PARAM_BUFFERS_BUFFERS, |pod| {
            pod.choice(SPA_CHOICE_RANGE, 4, SPA_TYPE_INT, |pod| {
                pod.words(&[4, 2, 16]);
            });
        });
        pod.property(SPA_PARAM_BUFFERS_BLOCKS, |pod| pod.int(1));
        pod.property(SPA_PARAM_BUFFERS_DATA_TYPE, |pod| {
            pod.choice(SPA_CHOICE_FLAGS, 4, SPA_TYPE_INT, |pod| {
                pod.words(&[data_types]);
            });
        });
    });
    pod
}

/// Follows producer format changes, asking for buffers only on first connect.
pub(super) fn accept_format(slot: &mut Option<Negotiated>, bytes: &[u8]) -> Result<bool, String> {
    Ok(slot.replace(parse_format(bytes)?).is_none())
}

fn parse_format(bytes: &[u8]) -> Result<Negotiated, String> {
    let (tag, object) = pod_body(bytes)?;
    if tag != SPA_TYPE_OBJECT {
        return Err("the negotiated pipewire format is not an object".to_owned());
    }
    if word(object, 0)? != SPA_TYPE_OBJECT_FORMAT {
        return Err("the negotiated pipewire format is not a video format".to_owned());
    }
    let mut format = None;
    let mut rectangle = None;
    let properties = object.get(8..).unwrap_or_default();
    let mut offset = 0;
    while offset + 16 <= properties.len() {
        let key = word(properties, offset)?;
        let (tag, value) = pod_body(&properties[offset + 8..])?;
        if key == SPA_FORMAT_VIDEO_FORMAT {
            let value = fixated_body(tag, value, SPA_TYPE_ID, "video format")?;
            format = Some(word(value, 0)?);
        } else if key == SPA_FORMAT_VIDEO_SIZE {
            let value = fixated_body(tag, value, SPA_TYPE_RECTANGLE, "video size")?;
            rectangle = Some((word(value, 0)?, word(value, 4)?));
        }
        offset += 8 + align8(8 + value.len());
    }
    let format = format.ok_or_else(|| "the stream negotiated no video format".to_owned())?;
    let format = PixelFormat::from_spa(format)
        .ok_or_else(|| format!("the stream negotiated unsupported video format {format}"))?;
    let (width, height) =
        rectangle.ok_or_else(|| "the stream negotiated no video size".to_owned())?;
    if width == 0
        || height == 0
        || width > MAX_IMAGE_EDGE
        || height > MAX_IMAGE_EDGE
        || u64::from(width) * u64::from(height) * 4 > MAX_FRAME_BYTES as u64
    {
        return Err(format!(
            "the stream negotiated an unusable video size {width}x{height}"
        ));
    }
    Ok(Negotiated {
        format,
        width,
        height,
    })
}

/// Takes the fixated value, or the first value of a choice for that type.
fn fixated_body<'a>(
    tag: u32,
    body: &'a [u8],
    expected: u32,
    what: &str,
) -> Result<&'a [u8], String> {
    if tag == expected {
        return Ok(body);
    }
    if tag != SPA_TYPE_CHOICE {
        return Err(format!("the negotiated {what} has an unexpected type"));
    }
    if word(body, 12)? != expected {
        return Err(format!("the negotiated {what} choice has the wrong type"));
    }
    body.get(16..)
        .ok_or_else(|| format!("the negotiated {what} choice is truncated"))
}

fn pod_body(pod: &[u8]) -> Result<(u32, &[u8]), String> {
    let size = word(pod, 0)?;
    if size > SPA_POD_MAX_SIZE {
        return Err("a pipewire pod is larger than the protocol allows".to_owned());
    }
    let tag = word(pod, 4)?;
    let body = pod
        .get(8..8 + size as usize)
        .ok_or_else(|| "a pipewire pod extends past its buffer".to_owned())?;
    Ok((tag, body))
}

fn word(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let bytes = bytes
        .get(offset..)
        .and_then(|bytes| bytes.first_chunk::<4>())
        .ok_or_else(|| "the negotiated pipewire pod is truncated".to_owned())?;
    Ok(u32::from_ne_bytes(*bytes))
}

fn align8(value: usize) -> usize {
    (value + 7) & !7
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_bytes(pod: &Pod) -> Vec<u8> {
        pod.words
            .iter()
            .flat_map(|word| word.to_ne_bytes())
            .take(pod.len)
            .collect()
    }

    fn fixated_format_pod(format: PixelFormat, width: u32, height: u32) -> Pod {
        let mut pod = Pod::default();
        pod.object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_FORMAT, |pod| {
            pod.property(SPA_FORMAT_VIDEO_FORMAT, |pod| pod.id(format.spa()));
            pod.property(SPA_FORMAT_VIDEO_SIZE, |pod| {
                pod.leaf(SPA_TYPE_RECTANGLE, &[width, height]);
            });
        });
        pod
    }

    #[cfg(target_endian = "little")]
    fn hex(bytes: &[u8]) -> Vec<String> {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn the_stream_format_and_buffers_match_the_reference_spa_encoding() {
        // Generated with the PipeWire 1.6.2 SPA pod builder from
        // `spa/param/format.h`, `spa/param/video/raw.h`, and
        // `spa/param/buffers.h` for a 1920x1080 default size with a 1x1 to
        // 8192x8192 range.
        let format = to_bytes(&enum_format_pod(1920, 1080));
        assert_eq!(
            hex(&format).join(" "),
            "18 01 00 00 0f 00 00 00 03 00 04 00 03 00 00 00 01 00 00 00 \
             00 00 00 00 04 00 00 00 03 00 00 00 02 00 00 00 00 00 00 00 \
             02 00 00 00 00 00 00 00 04 00 00 00 03 00 00 00 01 00 00 00 \
             00 00 00 00 01 00 02 00 00 00 00 00 24 00 00 00 13 00 00 00 \
             03 00 00 00 00 00 00 00 04 00 00 00 03 00 00 00 08 00 00 00 \
             08 00 00 00 0c 00 00 00 07 00 00 00 0b 00 00 00 00 00 00 00 \
             03 00 02 00 00 00 00 00 28 00 00 00 13 00 00 00 01 00 00 00 \
             00 00 00 00 08 00 00 00 0a 00 00 00 80 07 00 00 38 04 00 00 \
             01 00 00 00 01 00 00 00 00 20 00 00 00 20 00 00 04 00 02 00 \
             00 00 00 00 28 00 00 00 13 00 00 00 01 00 00 00 00 00 00 00 \
             08 00 00 00 0b 00 00 00 00 00 00 00 01 00 00 00 00 00 00 00 \
             01 00 00 00 1e 00 00 00 01 00 00 00 05 00 02 00 00 00 00 00 \
             28 00 00 00 13 00 00 00 01 00 00 00 00 00 00 00 08 00 00 00 \
             0b 00 00 00 1e 00 00 00 01 00 00 00 01 00 00 00 01 00 00 00 \
             1e 00 00 00 01 00 00 00"
        );
        let buffers = to_bytes(&buffers_pod());
        assert_eq!(
            hex(&buffers).join(" "),
            "78 00 00 00 0f 00 00 00 04 00 04 00 05 00 00 00 01 00 00 00 \
             00 00 00 00 1c 00 00 00 13 00 00 00 01 00 00 00 00 00 00 00 \
             04 00 00 00 04 00 00 00 04 00 00 00 02 00 00 00 10 00 00 00 \
             00 00 00 00 02 00 00 00 00 00 00 00 04 00 00 00 04 00 00 00 \
             01 00 00 00 00 00 00 00 06 00 00 00 00 00 00 00 14 00 00 00 \
             13 00 00 00 04 00 00 00 00 00 00 00 04 00 00 00 04 00 00 00 \
             06 00 00 00 00 00 00 00"
        );
    }

    #[test]
    fn offered_pods_are_aligned_native_endian_pods() {
        for pod in [enum_format_pod(1920, 1080), buffers_pod()] {
            assert_eq!(pod.as_ptr() as usize % 8, 0);
            let bytes = to_bytes(&pod);
            assert_eq!(
                u32::from_ne_bytes(bytes[..4].try_into().unwrap()),
                (bytes.len() - 8) as u32
            );
        }
    }

    #[test]
    fn a_second_negotiated_format_updates_the_layout_without_requesting_buffers() {
        let mut choice = Pod::default();
        choice.object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_FORMAT, |pod| {
            pod.property(SPA_FORMAT_VIDEO_FORMAT, |pod| {
                pod.choice(SPA_CHOICE_ENUM, 4, SPA_TYPE_ID, |pod| {
                    pod.words(&[PixelFormat::Rgba.spa(), PixelFormat::Bgra.spa()]);
                });
            });
            pod.property(SPA_FORMAT_VIDEO_SIZE, |pod| {
                pod.choice(SPA_CHOICE_RANGE, 8, SPA_TYPE_RECTANGLE, |pod| {
                    pod.pairs(&[(2560, 1440), (1, 1), (8192, 8192)]);
                });
            });
        });
        let mut slot = None;
        let first = Negotiated {
            format: PixelFormat::Bgra,
            width: 1920,
            height: 1080,
        };
        assert_eq!(
            accept_format(
                &mut slot,
                &to_bytes(&fixated_format_pod(PixelFormat::Bgra, 1920, 1080))
            ),
            Ok(true)
        );
        assert_eq!(slot, Some(first));
        assert_eq!(
            accept_format(&mut slot, &to_bytes(&choice)),
            Ok(false),
            "a live stream's format is never renegotiated"
        );
        let updated = slot.unwrap();
        assert_eq!(updated.format, PixelFormat::Rgba);
        assert_eq!(
            (updated.width, updated.height),
            (2560, 1440),
            "read the new layout without renegotiating"
        );
        assert!(accept_format(&mut None, b"not a format pod").is_err());
    }
}
