use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use crate::conversation::valid_id;
use serde::Deserialize;
use std::collections::VecDeque;
use std::io::{self, Cursor, Read};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use ureq::http::Method;
use zune_jpeg::zune_core::{colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::JpegDecoder;

pub const ATTACHMENT_LIMIT: u64 = 20 * 1024 * 1024;
const MAX_RGBA: usize = 64 * 1024 * 1024;
const CACHE_RGBA: usize = 8 * 1024 * 1024;
const CACHE_ENTRIES: usize = 128;
const RESPONSE_SCRATCH: usize = 256 * 1024;
const TOO_LARGE: &str = "Attach up to 32 files, 20 MiB in total.";

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub enum Preview {
    Image(Arc<Image>),
    File(crate::conversation::Attachment),
}

#[derive(Default)]
pub struct ImageWorker {
    entries: VecDeque<(Key, Arc<Image>)>,
    bytes: usize,
    token: Option<crate::auth::Token>,
}

#[derive(Eq, PartialEq)]
struct Key {
    gateway: Box<str>,
    node: Box<str>,
    session: Box<str>,
    sha: Box<str>,
    room: [usize; 2],
}

impl ImageWorker {
    /// Decoded RGBA retained in the worker cache, excluding in-flight deliveries.
    pub fn cached_rgba_bytes(&self) -> usize {
        self.bytes
    }

    /// Call on the image worker. Without a `node`, `session` is a Crew thread. Only bounded RGBA and metadata return to the window.
    pub fn preview(
        &mut self,
        client: &mut Client,
        node: &str,
        session: &str,
        sha: &str,
        file: (&str, u64),
        room: [usize; 2],
    ) -> Result<Preview, Error> {
        if self.token.as_ref() != client.token.as_ref() {
            self.entries.clear();
            self.bytes = 0;
            self.token = client.token.clone();
        }
        if client.token.is_none() {
            return Err(ErrorKind::SignedOut.into());
        }
        if !valid_id(session) || !valid_sha(sha) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let key = Key {
            gateway: client.gateway.origin().into(),
            node: node.into(),
            session: session.into(),
            sha: sha.into(),
            room,
        };
        let image = if let Some(index) = self
            .entries
            .iter()
            .position(|(existing, _)| existing == &key)
        {
            self.entries.remove(index).unwrap().1
        } else {
            let (path, node) = if node.is_empty() {
                (format!("/api/crew/threads/{session}/blobs/{sha}"), None)
            } else {
                (format!("/api/sessions/{session}/blobs/{sha}"), Some(node))
            };
            let decoded = client
                .read(&path, node, Timeout::Long)
                .map(|response| {
                    (decode_bounded(response.bytes, CACHE_RGBA / 4, room), response.bytes.len() as u64)
                });
            client.release_large_response(RESPONSE_SCRATCH);
            let (image, size) = decoded?;
            let Some(image) = image else {
                return Ok(Preview::File(crate::conversation::Attachment {
                    sha: sha.into(),
                    name: file.0.into(),
                    size: Some(if file.1 == 0 { size } else { file.1 }),
                    file: true,
                }));
            };
            while self.bytes + image.rgba.len() > CACHE_RGBA || self.entries.len() >= CACHE_ENTRIES
            {
                let (_, old) = self.entries.pop_back().expect("cache accounts its bytes");
                self.bytes -= old.rgba.len();
            }
            self.bytes += image.rgba.len();
            Arc::new(image)
        };
        let output = Arc::clone(&image);
        self.entries.push_front((key, image));
        Ok(Preview::Image(output))
    }
}

pub fn decode(bytes: &[u8], max_pixels: usize) -> Option<Image> {
    decode_bounded(bytes, max_pixels, [usize::MAX; 2])
}

fn decode_bounded(bytes: &[u8], max_pixels: usize, room: [usize; 2]) -> Option<Image> {
    let (width, height, samples, channels) = if bytes.starts_with(b"\xff\xd8") {
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
        let mut decoder = JpegDecoder::new_with_options(Cursor::new(bytes), options);
        decoder.decode_headers().ok()?;
        let (width, height) = decoder.dimensions()?;
        let expected = checked_pixels(width, height)? * 4;
        let samples = decoder.decode().ok()?;
        if samples.len() != expected {
            return None;
        }
        (width, height, samples, png::ColorType::Rgba)
    } else {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        decoder.set_limits(png::Limits { bytes: MAX_RGBA });
        let mut reader = decoder.read_info().ok()?;
        checked_pixels(reader.info().width as usize, reader.info().height as usize)?;
        let mut bytes = vec![0; reader.output_buffer_size()?];
        let frame = reader.next_frame(&mut bytes).ok()?;
        if frame.bit_depth != png::BitDepth::Eight || frame.color_type == png::ColorType::Indexed {
            return None;
        }
        (
            frame.width as usize,
            frame.height as usize,
            bytes,
            frame.color_type,
        )
    };
    let maximum = max_pixels.min(MAX_RGBA / 4);
    if maximum == 0 {
        return None;
    }
    let scale = (maximum as f64 / (width * height) as f64)
        .sqrt()
        .min(room[0] as f64 / width as f64)
        .min(room[1] as f64 / height as f64)
        .min(1.0);
    let w = ((width as f64 * scale) as usize).max(1).min(maximum);
    let h = ((height as f64 * scale) as usize).max(1).min(maximum / w);
    if w == width && h == height && channels == png::ColorType::Rgba {
        return Some(Image {
            width: w as u32,
            height: h as u32,
            rgba: samples,
        });
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    let stride = channels.samples();
    // Each pixel is the mean of what it covers, by area and alpha: strokes keep one width and clear pixels lend no colour.
    let covered = |to: usize, from: usize, size: usize| to * from / size..((to + 1) * from).div_ceil(size);
    let share = |at: usize, to: usize, from: usize, size: usize| (((at + 1) * size).min((to + 1) * from) - (at * size).max(to * from)) as u64;
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0u64; 4];
            for row in covered(y, height, h) {
                let tall = share(row, y, height, h);
                for column in covered(x, width, w) {
                    let at = (row * width + column) * stride;
                    let [r, g, b, a] = match *samples.get(at..at + stride)? {
                        [gray] => [gray, gray, gray, 255],
                        [gray, a] => [gray, gray, gray, a],
                        [r, g, b] => [r, g, b, 255],
                        [r, g, b, a, ..] => [r, g, b, a],
                        [] => return None,
                    };
                    let part = tall * share(column, x, width, w) * u64::from(a);
                    for (sum, value) in sum.iter_mut().zip([r, g, b]) { *sum += u64::from(value) * part; }
                    sum[3] += part;
                }
            }
            let alpha = sum[3].max(1);
            rgba.extend(sum[..3].iter().map(|sum| ((sum + alpha / 2) / alpha) as u8));
            rgba.push((sum[3] / (width * height) as u64) as u8);
        }
    }
    Some(Image {
        width: w as u32,
        height: h as u32,
        rgba,
    })
}

fn checked_pixels(width: usize, height: usize) -> Option<usize> {
    let pixels = width.checked_mul(height)?;
    (pixels > 0 && pixels <= MAX_RGBA / 4).then_some(pixels)
}

fn valid_sha(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Debug)]
pub enum UploadError {
    File(io::Error),
    TooLarge(&'static str),
    Gateway(Error),
}

#[derive(Deserialize)]
pub struct Uploaded {
    pub sha: Box<str>,
    pub mime: Box<str>,
    #[serde(skip)]
    pub dimensions: Option<(u32, u32)>,
}

/// A draft attachment, retained across Retry. Native clipboard and selected files are read
/// on the image worker before they enter the composer.
#[derive(Clone)]
pub enum Attachment {
    Path(String),
    Bytes {
        name: Box<str>,
        contents: Arc<Vec<u8>>,
    },
}

impl From<String> for Attachment {
    fn from(path: String) -> Self {
        Self::Path(path)
    }
}

impl From<&str> for Attachment {
    fn from(path: &str) -> Self {
        Self::Path(path.into())
    }
}

impl Attachment {
    pub fn name(&self) -> &str {
        match self {
            Self::Path(path) => Path::new(path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(path),
            Self::Bytes { name, .. } => name,
        }
    }

    /// Names this file's thumbnail, as a number and as a path; no gateway file starts with "draft:".
    pub fn preview_key(&self) -> (usize, String) {
        // Its size and its middle tell one picture from another without reading all of it every frame.
        let sample = match self {
            Self::Path(_) => &[][..],
            Self::Bytes { contents, .. } => &contents[contents.len() / 2..contents.len().min(contents.len() / 2 + 64)],
        };
        let path = match self { Self::Path(path) => path, Self::Bytes { name, .. } => &**name };
        let mut hash = std::hash::DefaultHasher::new();
        std::hash::Hash::hash(&(path, self.resident_bytes(), sample), &mut hash);
        let id = std::hash::Hasher::finish(&hash);
        ((id as usize).max(1), format!("draft:{id:016x}"))
    }

    /// The file as a small picture, read and decoded here.
    pub fn thumbnail(&self, max_side: usize) -> Option<Image> {
        let side = max_side.min(1024);
        decode_bounded(&self.read(ATTACHMENT_LIMIT).ok()?, side * side, [side; 2])
    }

    pub fn resident_bytes(&self) -> u64 {
        match self {
            Self::Path(_) => 0,
            Self::Bytes { contents, .. } => contents.len() as u64,
        }
    }

    pub(crate) fn read(&self, limit: u64) -> Result<std::borrow::Cow<'_, [u8]>, UploadError> {
        match self {
            Self::Path(path) => read_file(Path::new(path), limit).map(std::borrow::Cow::Owned),
            Self::Bytes { contents, .. } if contents.len() as u64 <= limit => {
                Ok(std::borrow::Cow::Borrowed(contents))
            }
            Self::Bytes { .. } => Err(UploadError::TooLarge(TOO_LARGE)),
        }
    }
}

fn read_file(path: &Path, limit: u64) -> Result<Vec<u8>, UploadError> {
    let file = std::fs::File::open(path).map_err(UploadError::File)?;
    let metadata = file.metadata().map_err(UploadError::File)?;
    if !metadata.is_file() {
        return Err(UploadError::File(io::ErrorKind::InvalidInput.into()));
    }
    if metadata.len() > limit {
        return Err(UploadError::TooLarge(TOO_LARGE));
    }
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(UploadError::File)?;
    if bytes.len() as u64 > limit {
        return Err(UploadError::TooLarge(TOO_LARGE));
    }
    Ok(bytes)
}

impl Client {
    /// Call serially from one worker. The gateway expects the file itself as the request body.
    pub fn upload_image(
        &mut self,
        node: &str,
        session: &str,
        file: &Path,
    ) -> Result<Uploaded, UploadError> {
        self.check_upload(session)?;
        let bytes = read_file(file, ATTACHMENT_LIMIT)?;
        self.upload_attachment(node, session, &bytes)
    }

    pub(crate) fn check_upload(&self, session: &str) -> Result<(), UploadError> {
        if self.token.is_none() {
            return Err(UploadError::Gateway(ErrorKind::SignedOut.into()));
        }
        if !valid_id(session) {
            return Err(UploadError::Gateway(ErrorKind::InvalidResponse.into()));
        }
        Ok(())
    }

    /// Uploads what a message carries, 32 files and 20 MiB at most. Without a `node`, `session` is a Crew thread.
    pub(crate) fn upload_attachments(&mut self, node: &str, session: &str, files: &[Attachment]) -> Result<Vec<Uploaded>, crate::client::Error> {
        if files.len() > 32 { return Err(ErrorKind::InvalidResponse.into()); }
        let failed = |error| match error {
            UploadError::Gateway(error) => error,
            UploadError::File(_) | UploadError::TooLarge(_) => ErrorKind::InvalidResponse.into(),
        };
        if !files.is_empty() { self.check_upload(session).map_err(failed)?; }
        let mut remaining = ATTACHMENT_LIMIT;
        files.iter().map(|file| {
            let bytes = file.read(remaining).map_err(failed)?;
            remaining -= bytes.len() as u64;
            self.upload_attachment(node, session, &bytes).map_err(failed)
        }).collect()
    }

    pub(crate) fn upload_attachment(
        &mut self,
        node: &str,
        session: &str,
        bytes: &[u8],
    ) -> Result<Uploaded, UploadError> {
        let path = if node.is_empty() { format!("/api/crew/threads/{session}/blobs") } else { format!("/api/sessions/{session}/conversation/blobs") };
        let body = self
            .request(
                Method::POST,
                &path,
                Some(bytes),
                Options {
                    node: Some(node).filter(|node| !node.is_empty()),
                    timeout: Some(Duration::from_secs(30)),
                    mime: Some("application/octet-stream"),
                    ..Options::default()
                },
            )
            .map_err(UploadError::Gateway)?;
        let mut upload: Uploaded = crate::readers::decode(body).map_err(UploadError::Gateway)?;
        if !valid_sha(&upload.sha) {
            return Err(UploadError::Gateway(ErrorKind::InvalidResponse.into()));
        }
        upload.dimensions = dimensions(bytes, &upload.mime);
        Ok(upload)
    }
}

fn dimensions(bytes: &[u8], mime: &str) -> Option<(u32, u32)> {
    match mime {
        "image/png" => {
            let mut decoder = png::Decoder::new(Cursor::new(bytes));
            let info = decoder.read_header_info().ok()?;
            Some(info.size())
        }
        "image/jpeg" => {
            let mut decoder = JpegDecoder::new(Cursor::new(bytes));
            decoder.decode_headers().ok()?;
            decoder
                .dimensions()
                .map(|(width, height)| (width as u32, height as u32))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attached_pictures_have_their_own_thumbnails() {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 200, 100);
        encoder.set_color(png::ColorType::Rgb);
        encoder.write_header().unwrap().write_image_data(&[90; 200 * 100 * 3]).unwrap();
        let file = |contents: Vec<u8>| Attachment::Bytes { name: "a.png".into(), contents: Arc::new(contents) };
        let small = file(bytes.clone()).thumbnail(64).unwrap();
        assert_eq!((small.width, small.height), (64, 32));
        assert_eq!(file(bytes.clone()).preview_key(), file(bytes.clone()).preview_key());
        assert_ne!(file(bytes.clone()).preview_key(), file(vec![1; bytes.len()]).preview_key());
        assert!(file(b"notes".to_vec()).thumbnail(64).is_none());
    }

    #[test]
    fn a_smaller_picture_blends_its_pixels() {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 4, 1);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.write_header().unwrap().write_image_data(&[0, 200, 100, 100]).unwrap();
        assert_eq!(decode(&bytes, 2).unwrap().rgba, [100, 100, 100, 255, 100, 100, 100, 255]);
    }

    #[test]
    fn a_picture_made_a_little_smaller_keeps_every_stroke_as_heavy() {
        // Five columns onto three: each output covers 5/3 columns, so a stroke's weight does not depend on where it stands.
        let ink = |stroke: usize| {
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, 5, 1);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.write_header().unwrap().write_image_data(&std::array::from_fn::<u8, 5, _>(|x| if x == stroke { 0 } else { 255 })).unwrap();
            let image = decode_bounded(&bytes, 100, [3, 100]).unwrap();
            image.rgba.chunks(4).map(|pixel| 255 - i32::from(pixel[0])).sum::<i32>()
        };
        for stroke in 0..5 { assert!((ink(stroke) - 153).abs() <= 1, "{stroke}: {}", ink(stroke)); }
    }

    #[test]
    fn images_large_jpeg_respects_requested_pixels() {
        let bytes = include_bytes!("../tests/fixtures/4000x3000.jpg");
        assert_eq!(dimensions(bytes, "image/jpeg"), Some((4000, 3000)));
        let preview = decode_bounded(bytes, 126 * 126, [126; 2]).unwrap();
        assert!(preview.width.max(preview.height) <= 126);
        let mut decoder = JpegDecoder::new(Cursor::new(bytes));
        decoder.decode_headers().unwrap();
        assert_eq!(decoder.dimensions(), Some((4000, 3000)));
        let image = decode(bytes, 100_000).unwrap();
        assert!(image.width * image.height <= 100_000);
        assert_eq!(image.rgba.len(), (image.width * image.height * 4) as usize);
        assert!(image.rgba.chunks_exact(4).all(|pixel| pixel[3] == 255));
    }

    #[test]
    fn images_refuse_twenty_one_mib_before_request() {
        let path = std::env::temp_dir().join(format!("ap-image-{}", std::process::id()));
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(21 * 1024 * 1024).unwrap();
        let mut client = Client::new(
            crate::gateway::Gateway::new("http://127.0.0.1:1", "", "fixture").unwrap(),
            crate::auth::TokenStorage {
                save: |_, _| Ok(()),
                load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
            },
        )
        .unwrap();
        assert!(matches!(
            client.upload_image("local", "session-fixture", &path),
            Err(UploadError::TooLarge(
                "Attach up to 32 files, 20 MiB in total."
            ))
        ));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn images_decode_png_alpha_and_reject_non_images() {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
        encoder.set_color(png::ColorType::GrayscaleAlpha);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[13, 42, 0, 255])
            .unwrap();
        assert_eq!(decode(&bytes, 2).unwrap().rgba, [13, 13, 13, 42, 0, 0, 0, 255]);
        assert_eq!(decode(&bytes, 1).unwrap().rgba, [2, 2, 2, 148]);
        assert!(decode(b"not an image", 1).is_none());
    }
}
