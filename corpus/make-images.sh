#!/usr/bin/env bash
# Makes the small images in corpus/images/ with tools that do not share code with Ciut.
#
# The result is in Git, so this is only needed to add a file. It needs ImageMagick 6, libavif,
# libwebp, ExifTool, jpegtran, and curl. Other versions of these tools make files with other
# checksums.
set -euo pipefail

cd "$(dirname "$0")"
out=$PWD/images
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"
cd "$work"

# Small color profiles, CC0.
for profile in DisplayP3-v2-micro CGATS001Compat-v2-micro; do
  curl -fsSLO "https://raw.githubusercontent.com/saucecontrol/Compact-ICC-Profiles/master/profiles/$profile.icc"
done
p3=DisplayP3-v2-micro.icc
cmyk=CGATS001Compat-v2-micro.icc

# A picture without symmetry, so that a wrong rotation shows: red is top left, blue is top right,
# green is bottom left.
convert -size 160x120 gradient:'#f4e8d0-#35506b' \
  -fill '#d02020' -draw 'rectangle 0,0 39,29' \
  -fill '#2040d0' -draw 'rectangle 120,0 159,29' \
  -fill '#20a040' -draw 'rectangle 0,90 39,119' \
  -fill '#f0c020' -draw 'circle 90,65 90,40' \
  -seed 7 -attenuate 0.15 +noise Gaussian -depth 8 -strip PNG24:base.png
convert -size 160x120 xc:none \
  -fill '#d02020' -draw 'rectangle 0,0 39,29' \
  -fill '#2040d080' -draw 'rectangle 120,0 159,29' \
  -fill '#20a040' -draw 'circle 80,65 80,30' -strip PNG32:alpha.png
convert -size 160x120 gradient:'#102030-#f0e0c0' -depth 16 -strip PNG48:deep.png
convert deep.png alpha.png -compose CopyOpacity -composite -depth 16 -strip PNG64:deep-alpha.png
convert base.png -colorspace Gray -strip gray.png

tag() { # file, then ExifTool options
  exiftool -q -overwrite_original "${@:2}" "$1"
}
gps=(-GPSLatitude=6.2 -GPSLatitudeRef=S -GPSLongitude=106.8 -GPSLongitudeRef=E
  -Make=Test -Model=Camera -XMP:Creator=Somebody)

# JPG
convert base.png -quality 95 "$out/baseline.jpg"
convert base.png -quality 95 -interlace JPEG "$out/progressive.jpg"
convert base.png -quality 95 -sampling-factor 4:4:4 "$out/full-chroma.jpg"
convert gray.png -quality 95 "$out/gray.jpg"
convert base.png -profile $p3 -quality 95 "$out/profile-p3.jpg"
convert base.png -colorspace CMYK -profile $cmyk -quality 95 "$out/cmyk-profile.jpg"
convert base.png -colorspace CMYK -quality 95 "$out/cmyk.jpg"
jpegtran -copy all -restart 1 -outfile "$out/restart.jpg" "$out/baseline.jpg"
for orientation in 3 5 6; do
  cp "$out/baseline.jpg" "$out/orientation-$orientation.jpg"
  tag "$out/orientation-$orientation.jpg" -n -Orientation=$orientation
done
cp "$out/profile-p3.jpg" "$out/gps.jpg"
tag "$out/gps.jpg" "${gps[@]}" -Orientation#=6 -Comment=private

# PNG
png=(-define png:exclude-chunks=date,time -define png:compression-level=1)
convert base.png "${png[@]}" "PNG24:$out/rgb.png"
convert alpha.png "${png[@]}" "PNG32:$out/rgba.png"
convert gray.png "${png[@]}" -define png:color-type=0 "$out/gray.png"
convert alpha.png "${png[@]}" -colorspace Gray -define png:color-type=4 "$out/gray-alpha.png"
convert base.png "${png[@]}" -colors 64 "PNG8:$out/palette.png"
convert alpha.png "${png[@]}" -channel A -threshold 50% +channel -colors 32 "PNG8:$out/palette-transparent.png"
convert gray.png "${png[@]}" -threshold 50% -define png:bit-depth=1 -define png:color-type=0 "$out/black-white.png"
convert deep.png "${png[@]}" "PNG48:$out/rgb16.png"
convert deep-alpha.png "${png[@]}" "PNG64:$out/rgba16.png"
convert base.png "${png[@]}" -interlace PNG "PNG24:$out/interlaced.png"
convert base.png "${png[@]}" -profile $p3 "PNG24:$out/profile-p3.png"
cp "$out/rgb.png" "$out/gps.png"
tag "$out/gps.png" "${gps[@]}" -Orientation#=6 -PNG:Comment=private
convert base.png "${png[@]}" -crop 1x1+0+0 +repage "PNG24:$out/one-pixel.png"

# WebP
cwebp -quiet -q 90 base.png -o "$out/lossy.webp"
cwebp -quiet -lossless base.png -o "$out/lossless.webp"
cwebp -quiet -q 90 alpha.png -o "$out/lossy-alpha.webp"
cwebp -quiet -lossless -exact alpha.png -o "$out/lossless-alpha.webp"
cwebp -quiet -q 90 -metadata all "$out/profile-p3.jpg" -o "$out/profile-p3.webp"
cwebp -quiet -q 90 -metadata all "$out/orientation-6.jpg" -o "$out/orientation-6.webp"
cwebp -quiet -q 90 -metadata all "$out/gps.jpg" -o "$out/gps.webp"
img2webp -loop 0 -d 100 base.png -d 100 gray.png -o "$out/animated.webp" >/dev/null

# AVIF
avif() { # output, input, then avifenc options
  avifenc -s 6 -j 1 "${@:3}" "$2" "$out/$1" >/dev/null
}
avif rgb.avif base.png -q 85 -y 420 -d 8
avif full-chroma-10-bit.avif base.png -q 85 -y 444 -d 10
avif 12-bit.avif deep.png -q 85 -y 422 -d 12
avif gray.avif gray.png -q 85 -y 400
avif limited-range.avif base.png -q 85 -y 420 -d 8 -r limited
avif alpha.avif alpha.png -q 85 -y 444
avif premultiplied.avif alpha.png -q 85 -y 444 --premultiply
avif rotated.avif base.png -q 85 --irot 1
avif mirrored.avif base.png -q 85 --imir 1
avif grid.avif base.png -q 85 -y 444 --grid 2x1
avif profile-p3.avif "$out/profile-p3.jpg" -q 85
avif gps.avif "$out/gps.jpg" -q 85
avif hdr.avif deep.png -q 85 -d 10 --cicp 9/16/9

# BMP and TIFF, which are only input for a conversion
convert base.png "BMP3:$out/rgb.bmp"
convert "$out/palette.png" "BMP3:$out/palette.bmp"
convert base.png -compress LZW "$out/rgb.tif"
convert deep-alpha.png -compress Zip "$out/rgba16.tif"

# Files that end too early
for file in baseline.jpg rgb.png lossy.webp rgb.avif; do
  size=$(wc -c <"$out/$file")
  head -c $((size * 2 / 3)) "$out/$file" >"$out/damaged-${file%.*}.${file##*.}"
done
