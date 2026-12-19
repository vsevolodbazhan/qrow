# Website

This directory contains the Qrow landing page at <https://qrow.dev>: one
static page with the download links and the installation steps. It has no
build step.

## Explore Qrow

Select **Workbench**, **dbt**, **Assistant**, or **Results** above the image.
Use the left and right arrow keys to change views. **Home** and **End** select
the first and last views. Without JavaScript, only **Workbench** is visible.

All four images use synthetic data. **dbt** shows the bookings model,
its column tests, and its lineage. **Assistant** shows how a join adds
840 rows. A local test harness used the dbt tools and ran two queries
on a local Postgres database.
**Results** shows a bar chart of departures by carrier.

## Downloads

The **Install** button scrolls to the Install section. The section selects
the system and the processor of the visitor and shows the download and the
installation steps for them. The visitor can select another system and
processor. Elements with a `data-arch` attribute show only for that
processor, for example the Homebrew command, which installs only the Apple
Silicon build. The package manager commands are in closed sections under the
download, because they are another way to install. [install.js](install.js) asks the GitHub API for the latest
stable release and links the download buttons to its files. Without the script, or if the request fails, the
page shows all systems, and the download buttons open the latest release
page.

The script finds the file of a button from its `data-asset` attribute: the
release file is `Qrow-VERSION-` followed by that value. If you change the
names of the release files, change these attributes in the same change. A
test compares them with the files that the release workflow uploads.

Limitations:

- Browsers hide the processor architecture. On a Mac, the page shows the
  Apple Silicon build, unless the browser shows an Intel or AMD graphics
  processor. Safari always shows Apple Silicon. The other build is one click
  away.
- The GitHub API accepts 60 requests in an hour from one IP address without
  sign-in. After that, the buttons open the latest release page.
- Phones and tablets get no system. The section shows macOS first.

## Install script

On Linux, the page shows `curl -fsSL https://qrow.dev/install.sh | sh`.
[install.sh](install.sh) installs the latest stable release into `~/.local`,
the same as the manual archive steps, so Qrow then updates itself. It reads
`SHA256SUMS` from the `releases/latest/download` folder of GitHub Releases and
does not use the GitHub API. It verifies the signature of `SHA256SUMS` with
`minisign`, or with OpenSSL 3 when `minisign` is not installed or
`minisign -v` fails (for example, a version manager shim), and checks
that the signed trusted comment names the release. Then it verifies the
checksum of the archive. If neither tool can verify the signature, the script
asks on the terminal before it continues with the checksum only. It has the
public release key. Change it when you change the release key.
[test_website_install.py](../scripts/tests/test_website_install.py) runs the
script against a synthetic release.

## Analytics

[index.html](index.html) loads the X conversion tracking pixel (`uwt.js`) for
pixel ID `ro0gv` before `</head>`. The site has no server-side code, so it does
not send Conversion API requests.

## Preview the page

```sh
python3 -m http.server 8765 --directory website
```

Then open <http://localhost:8765/>. Do not open `index.html` as a file:
some browsers do not load the fonts from `file://` URLs.

## Design

The page uses the look of the app:

- The colors come from the One Dark theme in
  [src/one-dark.json](../src/one-dark.json). The page has no light theme.
- The font is IBM Plex Sans, the default text font of the app. `fonts/` has
  WOFF2 subsets of the files in [assets/fonts](../assets/fonts), with the
  license.
- The screenshot has a soft shadow and no frame.
- The footer copies the status bar of the app.

## Update the fonts

Make the subsets again after a font update in `assets/fonts`:

```sh
for f in IBMPlexSans-Regular IBMPlexSans-Medium IBMPlexSans-SemiBold; do
    uv run --with fonttools --with brotli pyftsubset "assets/fonts/ibm-plex-sans/$f.ttf" \
        --unicodes="U+0000-00FF,U+0131,U+0152-0153,U+02C6,U+02DA,U+02DC,U+2000-206F,U+2190-21FF,U+2212,U+2215,U+2264-2265,U+2303,U+2318,U+2325,U+232B" \
        --layout-features='*' --flavor=woff2 \
        --output-file="website/fonts/$f.woff2"
done
```

## Update the showcase

Run this command with `cwebp` after you update the
[One Dark screenshots](../assets/screenshots/one-dark/README.md):

```sh
sh website/optimize-media.sh
```

The script converts the original windows to WebP images at 1920 × 1230 and
960 × 615 pixels. It uses `workbench.png`, `dbt-details.png`,
`assistant-dbt.png`, and `chart.png` in tab order. Keep each view as a single,
unmodified capture. The page preloads **Workbench** with high priority and loads
the other three views in the background with low priority so tab switches do not
wait for a download.

Run the [browser test](../scripts/e2e/website.py) from the repository root.
Install Chromium before the first run.

```sh
uv run --with playwright playwright install chromium
uv run --with playwright --with pillow python scripts/e2e/website.py
```

## Update the social preview

Messaging apps and social sites show `media/og.jpg` for links to the page.
The image shows the top of the page: the app icon, the name, and the
one-line description. Make it again after a change of the icon, the
description, or the page colors:

```sh
sh website/make-og.sh
```

The script draws the image from
[assets/app-icons/macos/qrow.png](../assets/app-icons/macos/qrow.png) and the
IBM Plex Sans fonts in [assets/fonts](../assets/fonts). The description and
the colors are in the script. Keep them the same as in `index.html` and
`styles.css`.

## Deployment

GitHub Pages hosts the page. The
[website workflow](../.github/workflows/website.yml) starts when a change
touches `website/` or the workflow:

- A pull request builds the site. It does not deploy it.
- A push to `main` builds the site and deploys it to <https://qrow.dev>.
- You can also start the workflow manually on `main`.

The site is a copy of `website/` without `README.md` and the maintenance
scripts. It includes `install.sh`. The deployment takes approximately one
minute after the push. The repository settings (**Settings** > **Pages**) set the source to
**GitHub Actions** and the custom domain to `qrow.dev`.

The domain uses these DNS records:

| Name | Type | Value |
| --- | --- | --- |
| `qrow.dev` | `A` | `185.199.108.153`, `185.199.109.153`, `185.199.110.153`, `185.199.111.153` |
| `www.qrow.dev` | `CNAME` | `vsevolodbazhan.github.io` |
| `_github-pages-challenge-vsevolodbazhan.qrow.dev` | `TXT` | The code from the GitHub account settings (**Pages** > **Verified domains**) |

The TXT record verifies the domain for the GitHub account. Do not remove it:
without it, other GitHub users can claim the domain.

## Limitations

- The page URLs in `og:url`, `og:image`, and the canonical link are
  `https://qrow.dev/`. Change them if the domain changes.
