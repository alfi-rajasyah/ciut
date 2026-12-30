//! What a media file contains, as `ffprobe` reports it.

use std::path::Path;

use serde_json::Value;

use super::ffmpeg::{self, Program};
use crate::{Context, Error, Result};

#[derive(Debug, Default, PartialEq)]
pub(super) struct Info {
    /// The names of the container format, such as `mov,mp4,m4a,3gp,3g2,mj2`.
    pub format: String,
    /// Seconds. Always known after [`probe`].
    pub duration: f64,
    pub video: Option<Video>,
    /// Number of video tracks without cover images.
    pub video_tracks: usize,
    pub audio: Vec<Audio>,
    pub subtitles: Vec<Subtitle>,
    pub cover: Option<Cover>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Video {
    pub index: u64,
    pub codec: String,
    /// Size as shown, after the rotation that phones store.
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub more_than_8_bit: bool,
    pub hdr: bool,
    /// Every frame holds two moments, as on DVDs and tapes.
    pub interlaced: bool,
}

impl Video {
    /// The filter that makes whole frames of an interlaced video. Modern codecs store whole
    /// frames, so without it, moving things get stripes.
    pub(super) fn deinterlace(&self) -> Option<&'static str> {
        self.interlaced
            .then_some("bwdif=mode=send_frame:deint=interlaced")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Audio {
    pub index: u64,
    pub codec: String,
    pub channels: u32,
    /// Bits per second. Many MKV files do not store it.
    pub bitrate: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Subtitle {
    pub index: u64,
    pub codec: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Cover {
    pub index: u64,
    pub codec: String,
}

pub(super) fn probe(cx: &Context<'_>, input: &Path) -> Result<Info> {
    let mut command = Program::Ffprobe.command();
    command.args(["-v", "error", "-show_format", "-show_streams"]);
    command.args(["-of", "json"]);
    ffmpeg::add_input(&mut command, input);
    let mut json = String::new();
    let exit = ffmpeg::start(cx, command, |line| {
        json.push_str(line);
        json.push('\n');
    })?;
    if !exit.status.success() {
        return Err(Error::InvalidInput(ffmpeg::reason(&exit.stderr)));
    }
    let json = serde_json::from_str(&json)
        .map_err(|_| Error::Failed("ffprobe gave an unexpected answer".into()))?;
    let (mut info, duration) = parse(&json);
    // For these formats ffprobe only guesses the duration from the bitrate.
    let guessed = matches!(info.format.as_str(), "mp3" | "aac");
    info.duration = match duration {
        Some(duration) if !guessed => duration,
        _ => ffmpeg::measure(cx, input)?,
    };
    if info.duration <= 0.0 {
        return Err(Error::InvalidInput("it has no content".into()));
    }
    Ok(info)
}

fn parse(json: &Value) -> (Info, Option<f64>) {
    let format = &json["format"];
    let mut info = Info {
        format: text(&format["format_name"]),
        ..Info::default()
    };
    let mut longest: Option<f64> = None;
    for stream in json["streams"].as_array().into_iter().flatten() {
        let Some(index) = stream["index"].as_u64() else {
            continue;
        };
        let codec = text(&stream["codec_name"]);
        match stream["codec_type"].as_str() {
            Some("video") if stream["disposition"]["attached_pic"] == 1 => {
                info.cover.get_or_insert(Cover { index, codec });
                continue;
            }
            Some("video") => {
                info.video_tracks += 1;
                if info.video.is_some() {
                    continue;
                }
                info.video = Some(video(stream, index, codec));
            }
            Some("audio") => info.audio.push(Audio {
                index,
                codec,
                channels: integer(&stream["channels"]).unwrap_or(2).max(1),
                bitrate: integer(&stream["bit_rate"]).or_else(|| integer(&stream["tags"]["BPS"])),
            }),
            Some("subtitle") => {
                info.subtitles.push(Subtitle { index, codec });
                continue;
            }
            _ => continue,
        }
        let duration = number(&stream["duration"]).or_else(|| clock(&stream["tags"]["DURATION"]));
        longest = match (longest, duration) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }
    // The format also counts tracks that Ciut leaves out, such as late subtitles.
    let duration = longest.or_else(|| number(&format["duration"]));
    (info, duration)
}

fn video(stream: &Value, index: u64, codec: String) -> Video {
    let width = integer(&stream["width"]).unwrap_or(0);
    let height = integer(&stream["height"]).unwrap_or(0);
    let turned = stream["side_data_list"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|data| data["rotation"].as_f64())
        .or_else(|| number(&stream["tags"]["rotate"]))
        .is_some_and(|degrees| (degrees.abs() / 90.0).round() as i64 % 2 == 1);
    let (width, height) = if turned {
        (height, width)
    } else {
        (width, height)
    };
    let pixels = text(&stream["pix_fmt"]);
    Video {
        index,
        codec,
        width,
        height,
        fps: ratio(&stream["avg_frame_rate"])
            .or_else(|| ratio(&stream["r_frame_rate"]))
            .unwrap_or(30.0),
        more_than_8_bit: ["10", "12", "14", "16"].iter().any(|bits| {
            pixels
                .trim_end_matches("le")
                .trim_end_matches("be")
                .ends_with(bits)
        }) && !matches!(pixels.as_str(), "nv12" | "nv16" | "yuv410p"),
        hdr: matches!(
            stream["color_transfer"].as_str(),
            Some("smpte2084" | "arib-std-b67")
        ),
        interlaced: matches!(
            stream["field_order"].as_str(),
            Some("tt" | "bb" | "tb" | "bt")
        ),
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// ffprobe writes most numbers as text.
fn number(value: &Value) -> Option<f64> {
    let number = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.parse().ok()?,
        _ => return None,
    };
    (number.is_finite() && number > 0.0).then_some(number)
}

fn integer(value: &Value) -> Option<u32> {
    number(value).map(|number| number as u32)
}

/// A fraction such as `30000/1001`.
fn ratio(value: &Value) -> Option<f64> {
    let (top, bottom) = value.as_str()?.split_once('/')?;
    let ratio = top.parse::<f64>().ok()? / bottom.parse::<f64>().ok()?;
    (ratio.is_finite() && ratio > 0.0).then_some(ratio)
}

/// A duration such as `00:01:02.500000000`, which MKV files store as a tag.
fn clock(value: &Value) -> Option<f64> {
    let time = super::parse_time(value.as_str()?).ok()?;
    (!time.is_zero()).then_some(time.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_a_phone_video() {
        let (info, duration) = parse(&json!({
            "streams": [
                {
                    "index": 0, "codec_type": "video", "codec_name": "hevc",
                    "width": 1920, "height": 1080, "pix_fmt": "yuv420p10le",
                    "avg_frame_rate": "30000/1001", "color_transfer": "arib-std-b67",
                    "duration": "4.5", "side_data_list": [{ "rotation": -90 }],
                },
                {
                    "index": 1, "codec_type": "audio", "codec_name": "aac",
                    "channels": 2, "bit_rate": "128000", "duration": "4.6",
                },
                { "index": 2, "codec_type": "data" },
            ],
            "format": { "format_name": "mov,mp4,m4a,3gp,3g2,mj2", "duration": "9" },
        }));
        let video = info.video.unwrap();
        assert_eq!((video.width, video.height), (1080, 1920));
        assert!(video.hdr && video.more_than_8_bit);
        assert_eq!(video.fps.round(), 30.0);
        assert_eq!(info.audio[0].bitrate, Some(128_000));
        assert_eq!(duration, Some(4.6));
    }

    #[test]
    fn separates_a_cover_from_a_video() {
        let (info, duration) = parse(&json!({
            "streams": [
                { "index": 0, "codec_type": "audio", "codec_name": "mp3" },
                {
                    "index": 1, "codec_type": "video", "codec_name": "mjpeg",
                    "disposition": { "attached_pic": 1 },
                },
            ],
            "format": { "format_name": "mp3" },
        }));
        assert_eq!(info.video, None);
        assert_eq!(info.cover.unwrap().index, 1);
        assert_eq!(duration, None);
    }

    #[test]
    fn survives_an_empty_answer() {
        assert_eq!(parse(&json!({})), (Info::default(), None));
    }
}
