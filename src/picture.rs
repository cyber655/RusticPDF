//! Reads pictures so that they can be put on a page.

use crate::document::Pdf;
use anyhow::{Context, Result};
use eframe::egui::ColorImage;
use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageFormat, ImageReader};
use lopdf::{Dictionary, Object, ObjectId, Stream, dictionary};
use std::io::Cursor;

/// File name endings of the pictures that can be read.
pub const ENDINGS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// Turned or converted photos are packed again with this quality (percent).
pub(crate) const QUALITY: u8 = 93;

#[derive(Clone)]
pub struct NewPicture {
    pub width: u32,
    pub height: u32,
    gray: bool,
    data: Vec<u8>,
    /// `data` is a JPEG file and not plain pixels.
    jpeg: bool,
    /// `data` has one bit for each pixel.
    bilevel: bool,
    alpha: Option<Vec<u8>>,
    /// Color profile; without it, colors of modern photos look pale.
    profile: Option<Vec<u8>>,
}

impl NewPicture {
    pub fn read(bytes: Vec<u8>) -> Result<NewPicture> {
        let unreadable = "This file is not a picture that can be read";
        let reader = ImageReader::new(Cursor::new(&bytes[..])).with_guessed_format()?;
        let is_jpeg = reader.format() == Some(ImageFormat::Jpeg);
        let mut decoder = reader.into_decoder().context(unreadable)?;
        let (width, height) = decoder.dimensions();
        let turned = decoder.orientation().unwrap_or(Orientation::NoTransforms);
        let profile = decoder.icc_profile().ok().flatten().filter(|p| p.get(16..20) == Some(b"RGB "));
        let original = decoder.original_color_type();
        let gray = original == ExtendedColorType::L8;
        // A photo that needs no change goes into the PDF as it is.
        if is_jpeg && turned == Orientation::NoTransforms && (gray || original == ExtendedColorType::Rgb8) {
            drop(decoder);
            return Ok(NewPicture { width, height, gray, data: bytes, jpeg: true, bilevel: false, alpha: None, profile });
        }
        let mut image = DynamicImage::from_decoder(decoder).context(unreadable)?;
        image.apply_orientation(turned);
        let (width, height) = (image.width(), image.height());
        if is_jpeg {
            let mut data = vec![];
            JpegEncoder::new_with_quality(&mut data, QUALITY).encode_image(&image.to_rgb8())?;
            return Ok(NewPicture { width, height, gray: false, data, jpeg: true, bilevel: false, alpha: None, profile });
        }
        Ok(NewPicture::from_pixels(&image, profile))
    }

    /// A picture from the clipboard, which only has its pixels.
    pub fn pasted(image: &ColorImage) -> Result<NewPicture> {
        let [width, height] = image.resolution().map(|v| v as u32);
        anyhow::ensure!(width > 0 && height > 0, "The picture in the clipboard is empty");
        let rgba = image.pixels().iter().flat_map(|p| p.to_srgba_unmultiplied()).collect();
        let image = image::RgbaImage::from_raw(width, height, rgba).context("The picture in the clipboard is damaged")?;
        Ok(NewPicture::from_pixels(&image.into(), None))
    }

    /// A picture that PDFium has drawn. Photos are packed as such.
    pub(crate) fn drawn(image: crate::pdfium::Image) -> Result<NewPicture> {
        let [width, height] = image.size;
        let rgb: Vec<u8> = image.rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let image = image::RgbImage::from_raw(width, height, rgb).context("The picture is damaged")?;
        Ok(NewPicture::from_pixels(&image.into(), None).packed(QUALITY))
    }

    /// As a photo, if that is much smaller. Text and drawings are not, and stay sharp.
    pub(crate) fn packed(self, quality: u8) -> NewPicture {
        if self.jpeg || self.bilevel {
            return self;
        }
        let mut exact = Stream::new(Dictionary::new(), self.data.clone());
        let _ = exact.compress();
        let mut data = vec![];
        let colors = if self.gray { ExtendedColorType::L8 } else { ExtendedColorType::Rgb8 };
        let packed = JpegEncoder::new_with_quality(&mut data, quality).encode(&self.data, self.width, self.height, colors);
        if packed.is_ok() && 2 * data.len() < exact.content.len() { NewPicture { data, jpeg: true, ..self } } else { self }
    }

    /// With only black and white pixels, if it has no colors. That is much smaller, but only
    /// looks good if there were no others before.
    pub(crate) fn in_black_and_white(self) -> NewPicture {
        if !self.gray || self.jpeg || self.bilevel {
            return self;
        }
        let byte = |bits: &[u8]| bits.iter().enumerate().fold(0, |byte, (i, v)| byte | (u8::from(*v > 127) << (7 - i)));
        let data = self.data.chunks(self.width as usize).flat_map(|row| row.chunks(8).map(byte)).collect();
        NewPicture { data, bilevel: true, ..self }
    }

    /// Its pixels, and which of them can be seen.
    pub(crate) fn to_pixels(&self) -> Option<image::RgbaImage> {
        let (width, height) = (self.width, self.height);
        let image: DynamicImage = match (self.jpeg, self.gray) {
            _ if self.bilevel => return None,
            (true, _) => image::load_from_memory_with_format(&self.data, ImageFormat::Jpeg).ok()?,
            (_, true) => image::GrayImage::from_raw(width, height, self.data.clone())?.into(),
            _ => image::RgbImage::from_raw(width, height, self.data.clone())?.into(),
        };
        let mut pixels = image.to_rgba8();
        if let Some(alpha) = &self.alpha {
            pixels.pixels_mut().zip(alpha).for_each(|(p, a)| p[3] = *a);
        }
        Some(pixels)
    }

    pub(crate) fn from_pixels(image: &DynamicImage, profile: Option<Vec<u8>>) -> NewPicture {
        let (width, height) = (image.width(), image.height());
        let alpha = image.color().has_alpha().then(|| image.to_rgba8().pixels().map(|p| p[3]).collect::<Vec<u8>>());
        let alpha = alpha.filter(|a| a.iter().any(|v| *v < 255));
        let gray = !image.color().has_color();
        let data = if gray { image.to_luma8().into_raw() } else { image.to_rgb8().into_raw() };
        NewPicture { width, height, gray, data, jpeg: false, bilevel: false, alpha, profile }
    }

    pub(crate) fn store(self, pdf: &mut Pdf) -> ObjectId {
        let (width, height) = (self.width as i64, self.height as i64);
        let dict = |space: Object, bits: i64| {
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => width, "Height" => height,
                "BitsPerComponent" => bits, "ColorSpace" => space,
            }
        };
        let pack = |dict: Dictionary, data: Vec<u8>| {
            let mut st = Stream::new(dict, data);
            let _ = st.compress();
            st
        };
        let space: Object = match self.profile {
            _ if self.gray => "DeviceGray".into(),
            Some(p) => {
                let id = pdf.add(pack(dictionary! { "N" => 3, "Alternate" => "DeviceRGB" }, p));
                vec!["ICCBased".into(), id.into()].into()
            }
            None => "DeviceRGB".into(),
        };
        let mut main = dict(space, if self.bilevel { 1 } else { 8 });
        if let Some(a) = self.alpha {
            main.set("SMask", pdf.add(pack(dict("DeviceGray".into(), 8), a)));
        }
        if self.jpeg {
            main.set("Filter", "DCTDecode");
            return pdf.add(Stream::new(main, self.data));
        }
        pdf.add(pack(main, self.data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg() -> Vec<u8> {
        let mut out = vec![];
        let image = image::RgbImage::from_fn(40, 20, |x, _| image::Rgb(if x < 20 { [255, 0, 0] } else { [0, 0, 255] }));
        JpegEncoder::new_with_quality(&mut out, 95).encode_image(&image).unwrap();
        out
    }

    #[test]
    fn photos_are_kept_as_they_are() {
        let file = jpeg();
        let p = NewPicture::read(file.clone()).unwrap();
        assert_eq!((p.width, p.height, p.jpeg, p.data == file), (40, 20, true, true));
    }

    #[test]
    fn photos_taken_sideways_are_turned_upright() {
        // Phones store the picture as the sensor saw it, and how to turn it.
        let mut file = jpeg();
        let mut exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
        let mut part = vec![0xFF, 0xE1, 0, exif.len() as u8 + 2];
        part.append(&mut exif);
        file.splice(2..2, part);
        let p = NewPicture::read(file).unwrap();
        assert_eq!((p.width, p.height), (20, 40));
        let image = image::load_from_memory(&p.data).unwrap().to_rgb8();
        assert!(image[(10, 5)][0] > 200 && image[(10, 35)][2] > 200, "red on top, blue below");
    }
}
