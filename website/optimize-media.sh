#!/bin/sh
# Convert the unmodified One Dark windows to responsive WebP images.
set -eu

site="$(cd "$(dirname "$0")" && pwd)"
gallery="$site/../assets/screenshots/one-dark"
mkdir -p "$site/media"

encode() {
  src="$gallery/$1.png"
  name="$2"
  cwebp -quiet -q 82 -m 6 -sharp_yuv -resize 1920 0 "$src" -o "$site/media/$name.webp"
  cwebp -quiet -q 82 -m 6 -sharp_yuv -resize 960 0 "$src" -o "$site/media/$name-960.webp"
}

encode workbench hero
encode dbt-details dbt
encode assistant-dbt assistant
encode chart results
