<p align="center">
  <img src="docs/icon/glint-256.png" width="128" height="128" alt="Glint icon">
</p>

<h1 align="center">Glint</h1>

<p align="center">
  A fast, native photo viewer for Windows, written in Rust.<br>
  One <code>.exe</code>, no installer, no runtime, no library to import.
</p>

<p align="center">
  <img src="docs/screenshots/main.png" alt="Glint showing a photo, with the filmstrip below" width="900">
</p>

## Download

Get `glint-windows.zip` from the [latest release](https://github.com/likeBloodMoon/glint/releases/latest),
unzip it anywhere and run `glint.exe`. There is nothing to install. On its first start Glint offers to
become your photo viewer (you confirm the choice in Windows); "Check for updates" in the command palette
(<kbd>Ctrl</kbd>+<kbd>K</kbd>) opens the page with the newest version. Glint itself never goes online.

<p align="center">
  <img src="docs/demo.gif" alt="A short tour: browsing, zoom, info panel, gallery, compare, crop" width="860">
</p>

Glint opens the picture you double-clicked and gets out of the way. The next picture is already decoded
when you press the arrow key, RAW files browse as fast as JPEGs, and everything a photo folder needs
(cull, compare, crop, rotate, rate, move) is one key away.

> Working title, version 0.7. See [What has and hasn't been tested](#what-has-and-hasnt-been-tested).

## Why it is fast

- **The picture is on screen before the user interface.** Starting a window with graphics-card drawing
  takes a few hundred milliseconds on any PC, most of it spent waiting for the graphics driver; decoding
  the picture takes a fraction of that. So Glint first draws the picture in a plain window that stands
  exactly where the real one is about to appear, with the same bars around the picture, and the real
  window takes its place once it has drawn the same picture itself. Measured on a Ryzen 5 3600X: the
  photo is on screen 70 to 99 ms after launch instead of about 340 to 350 ms. (Settings > Performance
  turns this off.)
- **Decoding starts before the window exists.** The file named on the command line is being decoded while
  Windows is still creating the window.
- **Something is on screen at once.** The camera's embedded preview is shown within a few milliseconds and
  replaced by the full picture when it is ready.
- **The next pictures are already decoded.** Up to five neighbours in the direction you are browsing (and
  two behind) sit in a cache sized from the PC's memory; files further along are read ahead so they are in
  the system's file cache. Stale work is cancelled the moment you move on.
- **JPEGs decode on every core.** An ordinary JPEG is one long bit stream with no markers to split it at,
  which is why most viewers decode it on a single core. Glint first runs a quick pass over the stream, on
  all cores, that finds where every row of blocks begins, and then decodes the rows in parallel bands. The
  result is checked to be bit-for-bit the same as the single-core decode; any file the fast path is not
  sure about (CMYK, damaged, unusual layouts) takes the ordinary path. Portrait photos are turned upright
  while the bands decode, not in a second pass afterwards.
- **Progressive JPEGs too.** A progressive JPEG stores the picture in several passes over the whole
  image, which no viewer's fast path likes. Glint reads all passes at once, each a few rows behind the
  one it refines, rewrites the finished rows without loss as an ordinary JPEG in memory, and hands that
  to the same parallel bands. The pixels are identical to the single-core decode.
- **Big photos open at screen size first.** A 50-megapixel photo is 200 MB of pixels, and a window shows
  two or three megapixels of it. Glint decodes a big JPEG straight down to about the size of the window,
  on every core and without ever building the full picture in memory, so it is on screen sooner and
  the photos decoded ahead cost a fraction of the memory. The full size follows as soon as you zoom in,
  or after the picture has rested on screen for a moment, under the same view.
- **The picture you are looking at goes first, alone.** A big photo is decoded on every core, so a
  second decode beside it only slows both down. While the picture on screen is decoding, nothing else
  starts; decoding ahead runs two pictures at a time, and one worker always stays free for the next
  picture you turn to.
- **Small first upload.** A big picture reaches the GPU as a display-sized copy (made on all cores); the
  full-resolution texture follows when you zoom in, or a quarter of a second later, for one picture at a time.
- **No copies.** The decoder's buffer is handed to the GPU as it is, and when a picture leaves the cache
  its buffer is reused for the next one instead of being returned to Windows and asked for again.
- **RAW without the wait.** Camera RAW files are shown through the full-size preview the camera stored
  inside them.
- **Lossless where possible.** Turning a JPEG and saving rewrites one tag in the file. Nothing is
  re-compressed and it takes no time.

### Measure it yourself

Glint has a built-in launch timer. Open a picture, press <kbd>I</kbd>, and the info panel shows how long
after launch it was on screen. For a proper run (20 warm launches, median, the same method other viewers
publish), use the script in [`tools/bench.ps1`](tools/bench.ps1):

```powershell
powershell -ExecutionPolicy Bypass -File tools\bench.ps1 -Image C:\Photos\IMG_0001.jpg -Exe .\glint.exe
```

It prints the time from the creation of the process to the photo on screen, and where that time went:
program loaded, first-frame window up, photo drawn, graphics ready, first frame of the real window. Add
`-NoFirstFrame` to measure without the plain first window, which is how Glint started up to 0.6.

## What it does

<p align="center">
  <img src="docs/screenshots/gallery.png" alt="Gallery view with star ratings and a multi-selection" width="900">
</p>

**Browse**

- Filmstrip, and a gallery grid (<kbd>G</kbd>) with multi-selection to delete, copy, move, rate or reject
  many files at once; both are virtualised for folders with tens of thousands of files
- Smooth zoom about the cursor, drag to pan, double-click for fit / 100 %, pixel grid when zoomed far in
- Zoom lock (<kbd>L</kbd>): keep zoom and position from picture to picture
- Slideshow with shuffle and crossfade; animated GIF / APNG / WebP with frame stepping
- Natural sort order, sort by name, date, size or type; the folder is watched for changes
- Comic and other archives (`.cbz`, `.zip`, `.cb7`, `.7z`) open like a folder: the first page shows at
  once while the rest unpack in the background. The archive itself is never changed
- Multi-page TIFFs (scans, faxes): <kbd>.</kbd> and <kbd>,</kbd> turn the pages, and each page is decoded
  only when it is asked for. Saving a changed page never overwrites the file, so the other pages are safe
- Side-by-side compare (<kbd>K</kbd>): two pictures under one camera, zoomed and panned together, to pick
  the sharper of two shots
- Star ratings (<kbd>Alt</kbd>+<kbd>1</kbd>…<kbd>5</kbd>) stored in standard XMP sidecar files
  (`IMG_0001.xmp`) next to the pictures, so the photos themselves are never modified; ratings that
  Windows Explorer or an editor embedded in a JPEG are shown too
- Reject (<kbd>X</kbd>) moves a picture into a `_Rejected` subfolder; <kbd>Ctrl</kbd>+<kbd>Z</kbd> brings it back
- Copy to folder (<kbd>F8</kbd>) and move to folder (<kbd>F7</kbd>), remembering the last folder
- Recycle Bin delete, rename, copy image / path, paste, show in Explorer, open with, set as wallpaper
- Print (<kbd>Ctrl</kbd>+<kbd>P</kbd>) through Windows' own print window, with your crop and
  adjustments applied
- Convert, resize and rename many pictures at once (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd>, from the
  gallery selection or the whole folder): JPEG, PNG, WebP, BMP or TIFF; long-side or percent sizing; name
  patterns such as `{name}_{n:3}`; into a subfolder, the same folder or one you choose. It runs in the
  background on all cores and can be stopped

<p align="center">
  <img src="docs/screenshots/crop.png" alt="Cropping a photo with aspect ratio presets" width="900">
</p>

**Edit**

- Crop (free or fixed ratio), resize with presets, rotate, flip
- Exposure, contrast, saturation, temperature, gamma, with a live histogram
- Undo and redo; unsaved edits stay with each picture while Glint is open
- Save over the original or save a copy; EXIF and colour profile are kept, orientation and the embedded
  thumbnail are fixed up; JPEG rotation is lossless

<p align="center">
  <img src="docs/screenshots/info.png" alt="Info panel with EXIF data and histogram" width="900">
</p>

<p align="center"><sub>Screenshots come from a 2-core test machine without a GPU, so the timings visible in them are far from what a real PC shows. The sample pictures are computer-generated.</sub></p>

**See what is in the file**

- Info panel: file details, EXIF summary, GPS, colour profile, RGB histogram, colour under the cursor
- Colour management: pictures with an embedded wide-gamut profile (Display P3, Adobe RGB, ProPhoto) are
  converted to sRGB instead of looking dull

**Google Photos exports**

Google Takeout hands your library back as a pile of zip parts, with every album as a separate copy,
file dates set to the day of the export, and the real details in small JSON files with unpredictable
names. Glint picks that up as it is:

- Open one of the `takeout-…-001.zip` files (drag it onto Glint, or <kbd>Ctrl</kbd>+<kbd>O</kbd>). Glint
  finds the other parts next to it and offers to unpack them all into one folder per album, with each
  file's date set to the day the photo was taken. The zip files are not changed, and running it again
  after an interruption carries on where it stopped
- Or open a folder you already extracted (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd>, or drag it):
  the `Takeout` folder, the `Google Photos` folder inside it, or a folder holding several extracted parts
- Either way you get the whole library in one grid, in the order the photos were taken, each photo once
  even when it sits in a year folder and three albums; an edited photo shows its edited version
- A filter bar above the grid narrows it down by album, year and month, person, favourites, or any
  words from the file name, description, people and album names
- Rename, delete, reject or crop a photo there and it holds: its album copies, the unedited original
  behind an edited photo and the small details file follow, so the photo does not come back, show
  twice, or lose its date the next time you open the library. Moving a photo to another folder leaves
  its album copies in the export, and Glint says so
- The info panel shows what Google knew: date taken (also for screenshots and chat pictures that carry no
  date of their own), description, people, albums, favourite, and the place on the map
- Videos are unpacked with everything else but not shown; Glint is a picture viewer

![Opening a Google Photos export](docs/screenshots/google-photos.png)

**Formats**

| | |
|---|---|
| Everyday | JPEG, PNG, GIF, WebP, BMP, TIFF (multi-page, fax-compressed, palette), ICO |
| Modern | JPEG XL, HEIC / HEIF and AVIF (through the codecs Windows has installed), SVG |
| Camera RAW | CR2, CR3, NEF, ARW, DNG, ORF, RW2, RAF, PEF, SRW (embedded preview; full development through Windows' Raw Image Extension when a file has only a tiny preview) |
| Graphics work | PSD (flattened, 8-bit), DDS (BC1–BC7, float and 16-bit), TGA, QOI, OpenEXR, Radiance HDR, PNM, farbfeld |

When Windows has no codec for a HEIC or AVIF file, Glint says which free Microsoft Store extension adds it.

**Fits in**

- Ctrl+K (or Ctrl+Shift+P) command palette, rebindable shortcuts, dark and light theme
- Optional per-user "Open with" registration, no admin rights: `glint --register` / `glint --unregister`
- Portable mode: put an empty file named `glint.portable` next to `glint.exe` and settings and thumbnails
  stay in a `GlintData` folder beside it

## Shortcuts

| | |
|---|---|
| Next / previous | <kbd>→</kbd> <kbd>Space</kbd> <kbd>PgDn</kbd> / <kbd>←</kbd> <kbd>Backspace</kbd> <kbd>PgUp</kbd> |
| Zoom | <kbd>+</kbd> <kbd>-</kbd>, <kbd>0</kbd> fit, <kbd>1</kbd> 100 %, <kbd>Shift</kbd>+<kbd>0</kbd> fill, or the wheel |
| Gallery | <kbd>G</kbd> (arrows move, Shift or Ctrl select, Enter opens, Esc closes) |
| Compare | <kbd>K</kbd> (arrows change the active pane, click a pane to make it active) |
| Rate / reject | <kbd>Alt</kbd>+<kbd>0</kbd>…<kbd>5</kbd> / <kbd>X</kbd> |
| Copy / move to folder | <kbd>F8</kbd> / <kbd>F7</kbd> |
| Convert / resize many | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> or <kbd>Ctrl</kbd>+<kbd>B</kbd> |
| Print | <kbd>Ctrl</kbd>+<kbd>P</kbd> |
| Open a folder or photo library | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd> |
| Next / previous page or frame | <kbd>.</kbd> / <kbd>,</kbd> |
| Rotate / flip | <kbd>R</kbd>, <kbd>Shift</kbd>+<kbd>R</kbd> / <kbd>H</kbd>, <kbd>V</kbd> |
| Crop / resize | <kbd>C</kbd> (Enter applies, Esc cancels) / <kbd>Ctrl</kbd>+<kbd>R</kbd> |
| Undo / redo | <kbd>Ctrl</kbd>+<kbd>Z</kbd> / <kbd>Ctrl</kbd>+<kbd>Y</kbd> |
| Save / save as | <kbd>Ctrl</kbd>+<kbd>S</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd> |
| Full screen | <kbd>F11</kbd>, <kbd>F</kbd>, <kbd>Enter</kbd> |
| Filmstrip / info / adjust | <kbd>T</kbd> / <kbd>I</kbd> / <kbd>A</kbd> |
| Zoom lock / pixel grid | <kbd>L</kbd> / <kbd>Shift</kbd>+<kbd>G</kbd> |
| Slideshow | <kbd>S</kbd> |
| Delete / rename | <kbd>Del</kbd> / <kbd>F2</kbd> |
| Copy image / path | <kbd>Ctrl</kbd>+<kbd>C</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>C</kbd> |
| Command palette | <kbd>Ctrl</kbd>+<kbd>K</kbd> |
| All shortcuts | <kbd>F1</kbd> |

## Build

```
cargo build --release -p glint                                   # on Windows
cargo build --release -p glint --target x86_64-pc-windows-gnu    # cross-compile from Linux (needs mingw-w64)
cargo test --workspace
```

All of it is Rust: no C or C++ is compiled. The only external tool is the resource compiler (`rc.exe` or
`windres`) that stamps the icon and version information into the exe.

## Layout

`app/` is the eframe binary. `crates/glint-core` holds the shared types (image buffer, pan/zoom camera,
settings, command list). Every other crate does one job and depends only on core:

| Engine | Windows integration | UI (egui) |
|---|---|---|
| decode, pjpeg (row index and progressive reader for multi-core JPEG), pages (multi-page TIFF), dds, raw, extra (JPEG XL, SVG, PSD), wic (Windows codecs), color, anim, meta, xmp, folder, archive, takeout (Google Photos exports), cache, loader, thumbs, resize, edit, adjust, batch | fileops, clipboard, shellreg, cli, settings, keymap, slideshow | ui-theme, ui-toolbar, ui-canvas, ui-compare, ui-crop, ui-gallery, ui-filmstrip, ui-infopanel, ui-adjust, ui-dialogs, ui-palette |

Dependencies: eframe/egui 0.31, image 0.25, zune-jpeg, bcdec_rs, jxl-oxide, resvg, psd, moxcms, kamadak-exif,
zip, sevenz-rust2, tiff, arboard, trash, rfd, winreg, windows, windows-sys, serde; embed-resource at build time for the icon,
version info and manifest.

## Roadmap

- A launch and browsing benchmark against other viewers that anyone can re-run, and a start that
  does not wait for the graphics driver at all
- HDR display and gain-map JPEGs, monitor colour profiles
- Fax Group 3 TIFF pages, RAR archives, a print layout of Glint's own
- Tiled display for pictures larger than the GPU's texture limit

## What has and hasn't been tested

Tested: the unit tests of every crate on Linux (the Windows-only crates' tests also run as Windows binaries
under Wine); a clean compile for `x86_64-pc-windows-gnu`; the app driven by keyboard and mouse on Linux
under a virtual display; and the real `glint.exe` under Wine.

Every push can be built and tested on a real Windows machine (Actions > Windows build); the whole test
suite passes there, including the tests that talk to Windows' own image codecs.

The multi-core JPEG decoder is compared byte for byte with the single-core one on every test picture, in
all eight orientations, at 2 to 16 threads, and fed thousands of deliberately damaged files. On a Ryzen 5
3600X (6 cores, 12 threads) a 50-megapixel phone photo opened in 98 ms at full size with it; that is one
measurement on one PC, read off the info panel, not a benchmark series. Rotated photos take the multi-core
path from 3 threads up; that threshold is an estimate.

Progressive JPEGs are checked the same way (every sampling layout, restart intervals, sizes from 1x1,
1 to 16 threads, 4,500 damaged files in every test run). Measured on a 2-core machine they decode 1.3 to
1.5 times faster than before (50 megapixels: 872 ms down to 604) with half the peak memory; on more cores
the gain should be larger, but the last pass of a progressive file cannot be split, so expect about twice
as fast, not six times. That is a projection until someone measures it.

Launching was measured on a Ryzen 5 3600X with the released 0.7.0 build (median of 20 warm launches,
counted from the creation of the process, with a browser, a chat app and a music player running):

| Photo | Fast start on | Fast start off | Decoding alone |
|---|---|---|---|
| 12 megapixels | 70 ms | 343 ms | 43 ms |
| 24 megapixels | 82 ms | 354 ms | 54 ms |
| 50 megapixels | 99 ms | 339 ms | 68 ms |

"Fast start off" is how Glint started up to 0.6: the photo waits for the window and the graphics. With
the fast start on, the program is loaded after 9 ms, the plain window is up after 59 to 85 ms and the photo
is in it 7 to 10 ms later; the real window follows at about 300 ms. The plain window itself is now the
slowest step.

How the swap between the two windows looks has been checked on film under Wine only (from a full folder,
from a folder with a single picture, maximized, with the window's place not remembered, with a rotated
photo): at 30 frames a second the real window lands within a pixel of the same place and no frame in
between is without the photo. On real Windows it has been timed but not yet looked at closely, with
several screens or display scaling least of all. Pictures the plain window cannot show the way the viewer
will (see-through ones, a start-up zoom that reaches past the picture area) are left to the viewer, and
the two windows scale the picture slightly differently, so its texture can change a little when they swap.

The tests themselves are tested: 55 deliberate defects were planted one at a time in the decoders, the
loading order, lossless saving, Google Photos matching, the app's own rules and the first-frame window.
The test suite caught 53 and an end-to-end check that crops and saves through the real window caught the
other 2. That says the checks notice those mistakes, not that no others exist. One check did stay green
with a defect in place (it saved after the full-size picture had arrived, so it never tested the reduced
one); it was rewritten until it failed. Two tests of the first-frame window each let one defect through
at first and were tightened until they did not.

Before 0.6 the app went through three separate end-to-end review passes, each starting from scratch
with no knowledge of how the code was written. The first found a crash when renaming a picture that had been on screen, which
had been there since 0.5, and a comparison pane that stayed blurred; the second found that renames and
deletes in a Google Photos library came undone at the next start; the third found that pressing X twice
in the grid could reject a photo nobody chose (also there since 0.5) and that deleting in a library could
take along a different file of the same name and size. A fourth pass found that the fix for album
copies could leave a copy half-written on a full disk; copies are now replaced whole or not at all.
Every one of these has a fix and a test. The fixes for the fourth pass were checked by repeating its
steps, not by a fifth pass.

Known limits of the Google Photos library: two different pictures with the same name, size and date in
different albums are shown as one photo (Glint compares the bytes before it deletes, moves or renames
anything as a copy, so the other is never touched); and a details file left behind by a photo deleted
with Glint 0.5 can attach itself to a photo that is later renamed to that name.

The screen-size-first decode produces exactly the picture you get by averaging the full decode (tested
byte for byte), and cuts peak memory for a 50-megapixel photo from about 258 MB to about 117 MB at a
quarter of the size. How much time it saves depends on the picture and the number of cores: on a 2-core
machine an upright 50-megapixel photo takes the same time as at full size (about 220 ms) and a rotated
one a third less (347 ms down to 213), because reading the compressed data dominates; on more cores it
has not been measured yet.

The app has been clicked through on one real Windows 11 PC (gallery, compare, crop, shortcuts, info
panel).

Printing hands the picture to Windows' print window and has not been tried on a real printer yet.

Google Photos exports are tested against exports built to the format as other tools document it (every
sidecar naming variant known, split albums, duplicates, edited copies), not yet against a real export
from a real account. If yours trips it up, an issue with the folder listing (names only) is enough to
fix it.

Not yet tested on real Windows hardware: how the first-frame window's swap looks, HEIC / AVIF / RAW
development through Windows codecs, the Recycle Bin, printing, the first-run offer to become the default
viewer, HiDPI scaling and multi-monitor window placement.

## Author and licence

Made by [likeBloodMoon](https://github.com/likeBloodMoon). MIT licence, see [LICENSE](LICENSE).
