use std::path::PathBuf;

use super::{
    TimeRange,
    ffmpeg::{Ffmpeg, Run, Sink},
    job,
    probe::probe,
    video::video_of,
};
use crate::{Context, Destination, Error, FileKind, Job, OutputFile, Result, Task};

const PALETTE: &str = "palette.png";

/// Makes an animated GIF from a video.
#[derive(Clone, Copy, Debug)]
pub struct ToGif {
    pub range: TimeRange,
    /// In pixels. A smaller video keeps its size.
    pub width: u32,
    /// Frames per second, at most 50.
    pub fps: u32,
}

impl Default for ToGif {
    fn default() -> Self {
        Self {
            range: TimeRange::default(),
            width: 480,
            fps: 12,
        }
    }
}

impl ToGif {
    pub fn job(self, input: PathBuf, destination: Destination) -> Result<Job> {
        job(self, input, destination, &[FileKind::Video])
    }
}

impl Task for ToGif {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        // Viewers slow down a GIF that is faster than this.
        if !(1..=50).contains(&self.fps) {
            return Err(Error::InvalidOptions(
                "the frame rate must be from 1 to 50".into(),
            ));
        }
        if self.width == 0 {
            return Err(Error::InvalidOptions("the width must not be 0".into()));
        }
        let input = cx.input()?;
        let info = probe(cx, input)?;
        let video = video_of(&info)?;
        let part = self.range.within(info.duration)?;
        let ffmpeg = Ffmpeg::new(cx, input)?;
        let width = self.width.min(video.width);
        let deinterlace = video
            .deinterlace()
            .map_or(String::new(), |filter| format!("{filter},"));
        // Viewers show every pixel of a GIF as a square, but `dar` also knows wide pixels.
        let frames = format!(
            "[0:{}]{deinterlace}fps={},scale={width}:'max(1,round(ow/dar))':flags=lanczos,setsar=1",
            video.index, self.fps
        );

        // One pass could do both, but it would keep all frames in memory.
        let mut command = ffmpeg.command(Some(part));
        command.args([
            "-filter_complex",
            &format!("{frames},palettegen=stats_mode=diff"),
        ]);
        command.args(["-frames:v", "1", "-update", "1"]);
        ffmpeg.run(Run {
            command,
            length: part.1,
            progress: 0.0..0.5,
            output: Sink::Scratch(PALETTE),
        })?;

        let output = cx.create("", "gif")?;
        let mut command = ffmpeg.command(Some(part));
        command.args(["-i", PALETTE, "-filter_complex"]);
        command.arg(format!(
            "{frames}[frames];[frames][1:0]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle"
        ));
        command.args(["-loop", "0"]);
        ffmpeg.run(Run {
            command,
            length: part.1,
            progress: 0.5..1.0,
            output: Sink::File(&output, "gif"),
        })?;
        Ok(vec![output])
    }
}
