#!/usr/bin/env bash
# Makes 15 short video and audio files in corpus/files/clips/ from the NASA recordings in the
# manifest. Run `bash scripts/fetch-corpus.sh` first.
#
# Git ignores the result, because it is large. It needs FFmpeg with x264, x265, SVT-AV1, libvpx,
# Opus, Vorbis, and LAME.
set -euo pipefail

cd "$(dirname "$0")/files"
out=clips
export SVT_LOG=1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"

make() { # output, then FFmpeg options
  ffmpeg -nostdin -v error -y "${@:2}" "$out/$1"
  echo "$1"
}
phone=video/phone-conveyor.mp4
nozzle=video/nozzle-test.mp4
screen=video/screen-conveyor.mp4

# Straight from the camera or the recorder: a portrait phone video with 120 frames per second and a
# rotation flag, four audio tracks, 1080p, a square-like animation without audio, and one frame per
# second.
make phone-portrait-120fps.mp4 -ss 20 -i $phone -t 12 -c copy
make four-audio-tracks.mp4 -i $screen -t 30 -map 0 -c copy
cp $nozzle "$out/h264-1080p.mp4"
cp video/turbulence-animation.mp4 "$out/no-audio-864x880.mp4"
cp video/drone-map.mp4 "$out/one-frame-per-second.mp4"

# 4K HDR with a rotation flag, as an iPhone records it
make rotated-hdr.mov -noautorotate -ss 30 -i $phone -t 5 \
  -vf "fps=30,scale=3840:2160,format=yuv420p10le" -c:v libx265 -preset veryfast -crf 22 -tag:v hvc1 \
  -x265-params "log-level=error:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc" \
  -color_primaries bt2020 -color_trc arib-std-b67 -colorspace bt2020nc -c:a aac -ac 2
# Interlaced standard definition with wide pixels and surround sound, as on a DVD
make interlaced-surround.mkv -i $nozzle -t 15 \
  -vf "fps=50,scale=720:576,interlace,setsar=64/45" -c:v mpeg2video -b:v 6M -flags +ildct+ilme \
  -c:a ac3 -ac 6 -b:a 384k
make vp9-720p.webm -ss 5 -i $screen -t 12 -c:v libvpx-vp9 -b:v 3M -row-mt 1 -cpu-used 5 -c:a libopus
printf '1\n00:00:01,000 --> 00:00:04,000\nHot-fire test\n\n' >"$work/text.srt"
make av1-10-bit-subtitles.mkv -i $nozzle -i "$work/text.srt" -t 12 -map 0:v -map 0:a -map 1 \
  -pix_fmt yuv420p10le -c:v libsvtav1 -preset 8 -crf 25 -c:a libopus -c:s srt
make prores-pcm.mov -ss 10 -i $nozzle -t 8 -r 24000/1001 -c:v prores_ks -profile:v 2 -c:a pcm_s16le
make full-chroma-odd-size.mp4 -ss 10 -i $screen -t 10 -vf "scale=641:481,format=yuv444p" \
  -c:v libx264 -crf 14 -c:a aac -ac 1 -ar 22050
make vp8-portrait.webm -ss 50 -i $phone -t 10 -vf "fps=30,scale=480:854" -c:v libvpx -b:v 2M \
  -cpu-used 5 -c:a libvorbis

# Audio
make hi-res.flac -i $nozzle -vn -t 30 -ar 96000 -sample_fmt s32 -bits_per_raw_sample 24
ffmpeg -nostdin -v error -ss 10 -i $nozzle -frames:v 1 -vf scale=600:-2 "$work/cover.jpg"
make cover.mp3 -ss 20 -i $screen -i "$work/cover.jpg" -t 60 -map 0:a:0 -map 1:v -c:a libmp3lame \
  -b:a 320k -c:v copy -disposition:v attached_pic -metadata title="Conveyor"
make mono-voice.opus -ss 20 -i $phone -vn -t 40 -ac 1 -ar 16000 -c:a libopus -b:a 64k
