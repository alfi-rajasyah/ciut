//! Changes to EXIF data (a small TIFF file) that keep everything else in place.

use image::metadata::Orientation;

const ORIENTATION: u16 = 0x0112;
const THUMBNAIL_START: u16 = 0x0201;
const THUMBNAIL_LENGTH: u16 = 0x0202;

/// EXIF data with nothing but the orientation.
pub(super) fn only_orientation(orientation: Orientation) -> Vec<u8> {
    let mut exif = b"MM\0*\0\0\0\x08\0\x01".to_vec();
    exif.extend(ORIENTATION.to_be_bytes());
    // One 16-bit number, and no next directory.
    exif.extend(b"\0\x03\0\0\0\x01\0");
    exif.push(orientation.to_exif());
    exif.extend([0; 6]);
    exif
}

/// Makes the data fit pixels that were rotated, cropped, or resized: they are upright, and the
/// embedded thumbnail no longer shows the same picture.
pub(super) fn after_edit(exif: &mut [u8]) {
    let _ = Orientation::remove_from_exif_chunk(exif);
    let _ = remove_thumbnail(exif);
}

fn remove_thumbnail(exif: &mut [u8]) -> Option<()> {
    let big_endian = match exif.get(..4)? {
        b"MM\0*" => true,
        b"II*\0" => false,
        _ => return None,
    };
    let short = |data: &[u8], at: usize| {
        let bytes = *data.get(at..)?.first_chunk()?;
        Some(match big_endian {
            true => u16::from_be_bytes(bytes),
            false => u16::from_le_bytes(bytes),
        })
    };
    let long = |data: &[u8], at: usize| {
        let bytes = *data.get(at..)?.first_chunk()?;
        Some(match big_endian {
            true => u32::from_be_bytes(bytes),
            false => u32::from_le_bytes(bytes),
        } as usize)
    };

    // The first directory describes the image, and the next one its thumbnail.
    let first = long(exif, 4)?;
    let link = first + 2 + usize::from(short(exif, first)?) * 12;
    let thumbnail = long(exif, link)?;
    if thumbnail == 0 {
        return None;
    }
    exif.get_mut(link..link + 4)?.fill(0);
    let entries = usize::from(short(exif, thumbnail)?);
    let value = |tag: u16| {
        (0..entries)
            .map(|i| thumbnail + 2 + i * 12)
            .find(|entry| short(exif, *entry) == Some(tag))
            .and_then(|entry| long(exif, entry + 8))
    };
    let start = value(THUMBNAIL_START)?;
    let end = start.checked_add(value(THUMBNAIL_LENGTH)?)?;
    exif.get_mut(start..end)?.fill(0);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_an_orientation_that_can_be_read() {
        for orientation in [Orientation::Rotate90, Orientation::FlipHorizontal] {
            let exif = only_orientation(orientation);
            assert_eq!(Orientation::from_exif_chunk(&exif), Some(orientation));
        }
    }

    #[test]
    fn removes_the_thumbnail() {
        // The directory of the image is empty. The one of the thumbnail has two entries.
        let mut exif = b"II*\0\x08\0\0\0\0\0\x0e\0\0\0".to_vec();
        exif.extend(b"\x02\0");
        exif.extend(b"\x01\x02\x04\0\x01\0\0\0\x2c\0\0\0");
        exif.extend(b"\x02\x02\x04\0\x01\0\0\0\x05\0\0\0");
        exif.extend([0; 4]);
        exif.extend(b"thumbend");
        after_edit(&mut exif);
        assert_eq!(exif[10..14], [0; 4]);
        assert_eq!(&exif[44..], b"\0\0\0\0\0end");
    }

    #[test]
    fn ignores_damaged_data() {
        let whole = [&b"II*\0\x08\0\0\0\xff\xff"[..], &[0xff; 40]].concat();
        for length in 0..whole.len() {
            after_edit(&mut whole[..length].to_vec());
        }
    }
}
