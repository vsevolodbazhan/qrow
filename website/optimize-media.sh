#!/bin/sh
# Convert the unmodified One Dark windows to lossless WebP.
set -eu

site="$(cd "$(dirname "$0")" && pwd)"
gallery="$site/../assets/screenshots/one-dark"
mkdir -p "$site/media"
cwebp -quiet -lossless -z 9 -exact "$gallery/workbench.png" -o "$site/media/hero.webp"
cwebp -quiet -lossless -z 9 -exact "$gallery/completion.png" -o "$site/media/dbt.webp"
