# Changelog

All notable changes to inkread are recorded here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). Versions are the workspace version in
`Cargo.toml`, which the release workflow keeps in step with the tag; each release also ships a signed
APK on the [Releases page](https://github.com/j-raghavan/inkread/releases).

Entries link the pull request that landed the change. Where a PR closed a reported issue, the issue
number is given in parentheses.

## [Unreleased]

### Added

- **Daily layout styles**: a daily issue can be read as **Papernews** (the default: two columns under
  a full-width headline band), **Standard** (one plain column, no band), or **Vintage** (two columns
  with a centred headline and an uppercased byline). Pick it in Settings under Daily. Changing the
  style re-styles today's issue in place, without going back to the network, and the reader shows the
  new layout the moment it is ready rather than the old one (#66).
- Hands-free **auto page-turn**: an Auto control in the reader's bottom bar turns the page by itself
  every 15, 30, 45, 60 or 90 seconds until you touch the screen or the book ends. The pace you pick
  is remembered for next time (#97).
- An estimated time left ("~12 min left") now shows under the page slider in the reader's bottom
  bar, hidden when the total page count is unknown or on the last page (#98).
- Links inside EPUBs are now followable: tapping an *In This Issue* entry, a contents entry, a
  footnote reference or any in-book cross-reference jumps to its target, a `#fragment` link lands on
  the page holding that anchor, and external `http(s)` links open in the browser. Fixed-layout PDF
  links already worked; the reflowable backend now reports them too (#270).
- `CHANGELOG.md` (this file), reconstructed from the tags, and an Unreleased line is now part of the
  PR checklist in `CONTRIBUTING.md`.
- Property-based tests (`proptest`) for `PinPosition` round-trip and ordering totality, the
  `device-eink` capability and command wire codecs, and the `.inkbin` stroke codec — the RR6-AC1 /
  RR17-FR3 acceptance criteria, and what `CONTRIBUTING.md` already claimed the suite had.
- `scripts/check-vendor-neutral.sh`, which enforces IR-7 ("the core names no vendor") in CI beside
  the existing check that `jni` stays out of the host dependency graph.
- Fifteen host tests for the zoom minimap's geometry and pan maths and the bookmark ribbon's, both
  of which had none — including a regression pin replaying the touch coordinates and resolved
  regions from a device session on a Manta, and a check that the drawn ribbon stays inside the tap
  zone that toggles it.
- `MinimapController` logs one line per touch-down while zoomed, naming the region hit and the card's
  bounds, so "this button does nothing" is answerable from a logcat.

### Changed

- **Zooming and panning a PDF on a Supernote now switches the panel to its fast (Speed) mode** while
  the page moves, so pans and pinches update much more fluidly; once you stop for a moment the panel
  returns to your normal display mode with one clean refresh. Page turns and reading at rest are
  unchanged.
- **Smooth gradients in photos and tinted backgrounds on grayscale e-ink.** The panel shows 16
  grays, so a photo's sky or a shaded background used to break into visible bands. PDF and comic
  pages are now dithered to the panel's grays, at fit and while zoomed, so they read as smooth
  tones; contrast, night mode and the style presets apply as before. Text-only (reflowed) views are
  unchanged.
- **Pinching or panning into a part of a zoomed PDF that is not rendered yet no longer stalls.**
  During the gesture the missing area is filled at once from the whole page, scaled up (briefly
  soft), and drawn sharp when you stop. The pinch preview is also drawn off the UI thread, so the
  gesture keeps up with your fingers.
- **Zoomed PDF reading is much faster on grayscale e-ink.** Zoomed views are drawn from cached
  gray tiles, so panning a zoomed page and turning a page while zoomed no longer re-render the
  page (a pan frame went from ~400 ms to ~50 ms on a Supernote Manta). A one-finger drag now shows
  the real page as you move, without blank bands, and stops at the page edge; zooming out with a
  pinch shows the whole page around the view instead of white margins; two fingers pan while they
  zoom; and zoom steps no longer flash the panel, with one clean-up refresh once you stop. After
  you have zoomed once, a page you stay on is prepared at that zoom in the background, so the next
  pinch or double-tap there opens instantly (a pinch close to that zoom snaps to it, and
  double-tap returns to it). Page turns at fit are faster too (~85 ms to ~25 ms).
- The memory zoomed reading keeps for its gray tiles is sized to the device's RAM: 1/64 of what the
  device reports, between 16 MiB and 48 MiB. Devices with 4 GB or more (Manta, Nomad) keep the full
  48 MiB; a 2 GB device uses about 29 MiB, so zooming leaves it more headroom.
- EPUB figures scale with the text instead of being drawn at their pixel size. A book draws its
  images for 16px text, so on the panel's much larger type a figure drawn at its pixel size came
  out a fraction of the size its author intended (a 394px diagram filled a fifth of the page width).
  Images are now drawn at `font size / 16` per image pixel, which is the same proportion to the text
  as in the book's own layout, still fitted to the page and never shrunk below their pixel size.
- The README states the plugin story as roadmap rather than as a shipped feature. `inkread-lua`
  embeds a working Lua 5.4 VM but ships only `inkread.log` and is not wired into `reader-core`, and
  no `.koplugin` shim exists, so the comparison table now points at a new **Roadmap** section
  listing the six things that are specified or partly built but not shipped.
- Cleartext HTTP is no longer allowed to arbitrary hosts. `HttpFetch` permits it only when the host
  is on the local network — a private/loopback/link-local IP literal, `localhost`, a reserved local
  suffix, or a single-label name — which is what a calibre or Calibre-Web server on the LAN needs,
  and refuses it everywhere else. A network security config additionally pins GitHub (the
  self-updater) and Wiktionary to HTTPS at the platform level.
- `device-eink` and `reader-core` no longer name a vendor.
  `DeviceCapabilities::supernote_baseline` / `supernote_full` are now `flashing_epd` /
  `controllable_epd`, and `ResourceBudget::default_supernote` is `default_tablet_epd` — the
  capability, not the manufacturer.
- `ReaderActivity`'s coordinate map and gesture rules are extracted as pure, fully-tested types:
  `ViewTransform` (the page↔view map, previously restated as four lambdas in five places, with the
  focal-anchor maths that pinch-end and double-tap-zoom had duplicated verbatim) and
  `ReaderGestures` (tap zones, swipe thresholds, page-turn coalescing, double-tap), `ZoomPolicy`
  (the clamp, the snap back to fit, the double-tap toggle) and `PrefetchPolicy` (read-ahead and every
  condition that suppresses it). All at 100% line coverage.
- Four oversized modules are split by domain, with no behaviour change:
  `reader-core/src/jni.rs` (1,927 lines) into a `jni/` module — all 79 exported symbols and their
  bodies byte-identical, so the ABI the Kotlin side links against is unchanged;
  `reader-core/src/session.rs` (1,630 lines, one `impl` with 102 methods) into a `session/` module;
  `reader-core/src/document/text_select.rs` (1,634 lines) into a `text_select/` module, with its
  public surface unchanged; and the zoom minimap and page overlays out of `ReaderActivity`
  (2,134 lines) into `MinimapController` and `PageOverlays`.

### Fixed

- A daily article whose page has no extractable prose (an interactive page, a link-only post) now
  shows the feed's own summary rather than a dead "no readable text" placeholder, and that message
  no longer uses an em dash (#66).
- EPUB images inside a paragraph or heading are drawn instead of printing their alt text (usually
  the word "image"). A paragraph or heading that holds only a picture, the way most converters wrap
  figures, display equations and chapter-number art, is laid out as a figure. A picture set among
  words, like a formula mid-sentence, sits in the line, which grows to fit it when it is taller
  than the text, and wraps together with any punctuation touching it (#314).
- Picking a file the reader cannot open no longer leaves it stuck on "Loading…". The system picker
  lists every file, so a Supernote `.epub.mark` annotation sidecar sitting beside its book looks just
  like the book; it used to be imported as a "PDF" that failed silently on every open and every
  relaunch. A picked file that is not a PDF, EPUB, CBZ or text file is now refused with a message, and
  a book that fails to open says why, returns to where it was opened from, and is no longer resumed
  on the next launch.
- In-document links are easier to follow: the tap target around each link is widened so small links
  (footnote markers, inline cross-references) no longer need pixel-perfect aim, and a centre tap now
  opens the bottom menu only from the lower band of the page, leaving the rest of the page for links
  and reading rather than competing with them (#299).
- The ink tool palette now reads clearly on the e-ink panel. The selected colour swatch is ringed
  with a gap between the ring and the swatch and its name is underlined, so the chosen colour is
  unmistakable instead of a black ring lost against a dark grey. The highlighter shades are deepened,
  and a darker colour (Pink) is now the default, so a highlight shows as a clear grey tint rather
  than a near-white one you can miss. The eraser marks its sweep with a thin dotted trail in place of
  the wide grey band, which no longer leaves heavy ghosting behind (#253).
- The bottom bar's control-row labels no longer wrap to a second line at a large Menu Size on a
  narrow panel: each label is held to one line and shrinks to fit its cell, so the row stays one
  height instead of going ragged (#247).
- The "Marks" control now uses a stacked-ribbon icon so it no longer looks like the "Contents" list
  icon beside it (#253).
- Production `unwrap`/`expect` removed from the PDF backend, `PinPosition` serialization, text
  selection, and the PDF text-block splitter — paths the JNI bridge reaches, where an unwind would
  have violated RR21-FR3. A missing symbol-fallback face or hyphenation pattern set now degrades
  (lost glyph coverage, whole-word wrapping) instead of taking the reader down.
- `SupernoteEinkAdapter`'s header described its refresh methods as "intentional no-ops" and
  handwriting as deferred, while the body calls `EinkManager.sendOneFullFrame()` on every page and
  the firmware pen path has shipped. It now describes what the adapter does, what the platform
  makes unreachable, and why live ink is the firmware's job by design.
- `DeviceCapabilities.supernoteBaseline`'s KDoc had been orphaned above `genericDisplay`'s own
  KDoc by #220, so it documented nothing and `supernoteBaseline` was undocumented. Reattached, and
  it no longer says the profile is provisional "until the RR19-FR4b spike" — that spike concluded.
- Comments that still described the code by milestone now describe what it does. The `Document`
  trait has four backends and defaulted `toc`/`search`/`hint_page` rather than "the PDF backend is
  the one implementation"; the render pipeline has a cache and prefetch; the refresh policy has
  scroll suppression and a night cadence; `ReadingPosition::resume_blob` carries the reflow-stable
  locator rather than being "always `None`"; and `ReaderActivity` is no longer marked
  `DEVICE-UNVERIFIED`. The settings registry's typesetting and pen keys are still genuinely
  unconsumed, and now say so in those terms instead of naming a milestone.
- The `Tool.phase2` flag and its two branches are removed: every tool declares `false`, so the
  "coming soon" veto in `onToolChosen` and the dimmed-icon alpha in `ToolPalette` were both
  unreachable, and the KDoc still described Highlighter and Lasso as unwired. Eight unused imports
  dropped across `ReaderActivity` and `SearchController`.
- Four orphaned KDoc blocks in `ReaderActivity` — a comment sitting above another comment, which
  Kotlin drops — are reattached to the functions they describe, including the tap-zone contract on
  `handleTap` and the palm-rejection note on `onFingerDown`, both of which had no doc at all.
- The PR template asks for the `CHANGELOG` line `CONTRIBUTING` requires, and names
  `check-vendor-neutral.sh` instead of restating IR-7 in prose.
- `ADR-INKREAD-0016` (the calibre/OPDS library) is cited from ten call sites and had no row in
  `docs/SPEC-INDEX.md`; the README now links that index too.
- `scripts/gate.sh` claimed to mirror CI but ran neither script gate. It now runs both, and warns
  when the pdfium render tests are skipping — a skip still passes, so a green suite could silently
  be missing a thousand-line file and read ~5 points below CI under `cargo llvm-cov`.
  `CONTRIBUTING.md` documents that, how to fetch the prebuilt CI pins, and that `cargo llvm-cov`
  builds into its own `target/llvm-cov-target` which `cargo clean -p` does not touch.

## [1.3.2] — 2026-08-29

### Added

- Imported font files are grouped into families, so a reader's own font keeps its real bold and
  italic faces instead of one entry per file with both synthesized
  ([#249](https://github.com/j-raghavan/inkread/pull/249), closes
  [#248](https://github.com/j-raghavan/inkread/issues/248)).

## [1.3.1] — 2026-08-29

### Added

- **Menu Size** scales the bottom bar and its panels, not just their text, and a touch-target floor
  keeps controls hittable at the smaller steps
  ([#246](https://github.com/j-raghavan/inkread/pull/246), closes
  [#245](https://github.com/j-raghavan/inkread/issues/245)).

### Fixed

- EPUB honours CSS `font-style`, so a stylesheet italic renders italic
  ([#244](https://github.com/j-raghavan/inkread/pull/244)).

## [1.3.0] — 2026-08-28

### Added

- Real bold and italic faces for the bundled families, and **import your own reading fonts**
  ([#239](https://github.com/j-raghavan/inkread/pull/239)).
- Configurable EPUB page margins ([#237](https://github.com/j-raghavan/inkread/pull/237), closes
  [#167](https://github.com/j-raghavan/inkread/issues/167)).
- A feed's URL can be edited in Daily ([#243](https://github.com/j-raghavan/inkread/pull/243)).
- An explicit **Quit** in settings ([#242](https://github.com/j-raghavan/inkread/pull/242)).
- After adding a selection to the Digest, the app offers to open the Digest app
  ([#241](https://github.com/j-raghavan/inkread/pull/241)).

### Fixed

- Paginations made stale by [#239](https://github.com/j-raghavan/inkread/pull/239) are invalidated,
  and the fallout is reported accurately ([#240](https://github.com/j-raghavan/inkread/pull/240)).
- Tool options open beside the toolbar, and Menu Size reaches the palette
  ([#238](https://github.com/j-raghavan/inkread/pull/238), closes
  [#200](https://github.com/j-raghavan/inkread/issues/200)).
- Refresh settings survive a rotation ([#236](https://github.com/j-raghavan/inkread/pull/236),
  closes [#206](https://github.com/j-raghavan/inkread/issues/206)).

## [1.2.8] — 2026-08-23

### Added

- Table rows, and a corner-docked horizontal tool palette
  ([#230](https://github.com/j-raghavan/inkread/pull/230), closes
  [#200](https://github.com/j-raghavan/inkread/issues/200)).

### Fixed

- Defining a word split across a line break no longer looks up `well--`
  ([#231](https://github.com/j-raghavan/inkread/pull/231)).

## [1.2.7] — 2026-08-22

### Changed

- Shelf and Home UX pass ([#229](https://github.com/j-raghavan/inkread/pull/229), closes
  [#227](https://github.com/j-raghavan/inkread/issues/227)).

### Fixed

- The tool palette remembers where it was parked
  ([#228](https://github.com/j-raghavan/inkread/pull/228), closes
  [#200](https://github.com/j-raghavan/inkread/issues/200)).

## [1.2.6] — 2026-08-22

### Added

- The display adapter is chosen by capability rather than by device string
  ([#224](https://github.com/j-raghavan/inkread/pull/224)).
- Daily opens each issue with an **In This Issue** contents page
  ([#218](https://github.com/j-raghavan/inkread/pull/218)) and a curated quotation
  ([#219](https://github.com/j-raghavan/inkread/pull/219)).

### Fixed

- Reflow keeps the reading position within the chapter across a layout change
  ([#226](https://github.com/j-raghavan/inkread/pull/226)).
- Pen strokes bake at the firmware nib width
  ([#225](https://github.com/j-raghavan/inkread/pull/225)).

## [1.2.5] — 2026-08-21

### Added

- Two-column newspaper layout ([#216](https://github.com/j-raghavan/inkread/pull/216), closes
  [#194](https://github.com/j-raghavan/inkread/issues/194)).

### Fixed

- Reflowable documents get a working size control
  ([#217](https://github.com/j-raghavan/inkread/pull/217)).

## [1.2.4] — 2026-08-21

### Added

- Selectable pen stroke thickness ([#205](https://github.com/j-raghavan/inkread/pull/205)).
- EPUB illustrations render instead of `[image]` placeholders
  ([#204](https://github.com/j-raghavan/inkread/pull/204), closes
  [#187](https://github.com/j-raghavan/inkread/issues/187)).
- Per-feed article limits in Daily ([#210](https://github.com/j-raghavan/inkread/pull/210), closes
  [#193](https://github.com/j-raghavan/inkread/issues/193)).

### Changed

- EPUB CSS selectors are matched with `simplecss` instead of by hand
  ([#203](https://github.com/j-raghavan/inkread/pull/203)).

### Performance

- About 2.6s removed from every book open
  ([#207](https://github.com/j-raghavan/inkread/pull/207), closes
  [#186](https://github.com/j-raghavan/inkread/issues/186)).

### Fixed

- The bottom bar stays open for zoom ([#211](https://github.com/j-raghavan/inkread/pull/211)).
- The expanded toolbar pill stays on screen with the grip under the finger
  ([#209](https://github.com/j-raghavan/inkread/pull/209)).
- EPUB honours the book's stylesheet, so title pages render as designed
  ([#202](https://github.com/j-raghavan/inkread/pull/202), closes
  [#188](https://github.com/j-raghavan/inkread/issues/188)).

## [1.2.3] — 2026-08-17

### Performance

- EPUB chapters parse on demand, and a book no longer opens on a black screen
  ([#189](https://github.com/j-raghavan/inkread/pull/189), closes
  [#186](https://github.com/j-raghavan/inkread/issues/186)).

### Fixed

- A paragraph's first line is indented, not every line
  ([#185](https://github.com/j-raghavan/inkread/pull/185), closes
  [#163](https://github.com/j-raghavan/inkread/issues/163)).
- The Calibre-Web path is complete: search, failure reporting, and sizes
  ([#184](https://github.com/j-raghavan/inkread/pull/184)).

## [1.2.2] — 2026-08-16

### Fixed

- The OPDS catalog client works against a real Calibre-Web
  ([#183](https://github.com/j-raghavan/inkread/pull/183), closes
  [#175](https://github.com/j-raghavan/inkread/issues/175)).

## [1.2.1] — 2026-08-16

### Added

- Browse a calibre / Calibre-Web library over OPDS and download onto the shelf
  ([#181](https://github.com/j-raghavan/inkread/pull/181), closes
  [#175](https://github.com/j-raghavan/inkread/issues/175)).
- See every book on the device, and remove one
  ([#182](https://github.com/j-raghavan/inkread/pull/182)).

### Fixed

- EPUBs whose text is a legacy encoding, not UTF-8, now open
  ([#180](https://github.com/j-raghavan/inkread/pull/180), closes
  [#159](https://github.com/j-raghavan/inkread/issues/159)).
- The eraser no longer corrupts the page
  ([#179](https://github.com/j-raghavan/inkread/pull/179), closes
  [#158](https://github.com/j-raghavan/inkread/issues/158)).

## [1.2.0] — 2026-08-15

### Performance

- A book is paginated once and cached, and the reader can cancel a reflow
  ([#178](https://github.com/j-raghavan/inkread/pull/178)).

### Fixed

- The firmware EMR ink claim is released on background via the working binder
  ([#172](https://github.com/j-raghavan/inkread/pull/172), closes
  [#157](https://github.com/j-raghavan/inkread/issues/157)).

## [1.1.0] — 2026-08-02

### Added

- Full refresh every N page-turns, plus a manual **Refresh now**
  ([#156](https://github.com/j-raghavan/inkread/pull/156), closes
  [#99](https://github.com/j-raghavan/inkread/issues/99)).
- A **Menu Size** setting that scales the reader chrome on large panels
  ([#155](https://github.com/j-raghavan/inkread/pull/155), closes
  [#133](https://github.com/j-raghavan/inkread/issues/133)).
- Kotlin coverage via Kover, reported to Codecov under its own flag
  ([#154](https://github.com/j-raghavan/inkread/pull/154)).

### Fixed

- CBZ and plain-text files appear in the picker, shelf, and import
  ([#153](https://github.com/j-raghavan/inkread/pull/153), closes
  [#125](https://github.com/j-raghavan/inkread/issues/125)).
- Editable-annotation PDF ink renders in Adobe and Preview
  ([#137](https://github.com/j-raghavan/inkread/pull/137), closes
  [#136](https://github.com/j-raghavan/inkread/issues/136)).

## [1.0.1] — 2026-07-12

### Fixed

- Lasso and drag text selection stay within the column they cover
  ([#134](https://github.com/j-raghavan/inkread/pull/134), closes
  [#128](https://github.com/j-raghavan/inkread/issues/128)).
- Cancelling the Open-Document picker returns to Home instead of stranding a blank page
  ([#127](https://github.com/j-raghavan/inkread/pull/127)).

## [1.0.0] — 2026-07-05

First stable release: a Supernote daily driver.

### Changed

- Stylus/eraser capture and ink commit extracted from `ReaderActivity`
  ([#121](https://github.com/j-raghavan/inkread/pull/121)); lasso and Define selection likewise
  ([#120](https://github.com/j-raghavan/inkread/pull/120)).
- Review Feedback R2 landed: a public spec index, a CI packaging check, `ReaderActivity`
  decomposition, a release smoke checklist, and `docs/EINK-LIMITS.md`
  ([#118](https://github.com/j-raghavan/inkread/pull/118)).

## [0.8.0] — 2026-07-03

### Fixed

- Daily interleaves articles round-robin across sources
  ([#111](https://github.com/j-raghavan/inkread/pull/111), closes
  [#107](https://github.com/j-raghavan/inkread/issues/107)).

## [0.7.0] — 2026-07-03

### Added

- Any-script text rendering: a system-font fallback chain and UAX #14 line breaking
  ([#108](https://github.com/j-raghavan/inkread/pull/108)).
- A **Compiling…** notice while a Daily issue builds
  ([#109](https://github.com/j-raghavan/inkread/pull/109)).

## [0.6.0] — 2026-06-28

### Added

- In-app GitHub self-updater, pinned to the release signing certificate
  ([#96](https://github.com/j-raghavan/inkread/pull/96)).

## [0.5.0] — 2026-06-27

The large feature release: **InkRead Daily**, reflow-stable positions, and the reading UX.

### Added

- **InkRead Daily** end to end — the `inkread-daily` crate and issue model
  ([#71](https://github.com/j-raghavan/inkread/pull/71)), the front-page screen and Home entry
  ([#72](https://github.com/j-raghavan/inkread/pull/72)), the fetch pipeline
  ([#73](https://github.com/j-raghavan/inkread/pull/73)), a fresh issue compiled each morning
  ([#74](https://github.com/j-raghavan/inkread/pull/74)), read/unread headlines
  ([#75](https://github.com/j-raghavan/inkread/pull/75)), and `feed-rs` as the feed parser
  ([#78](https://github.com/j-raghavan/inkread/pull/78)) — all closing
  [#66](https://github.com/j-raghavan/inkread/issues/66).
- Reflow-stable reading-position resume via `PinPosition`
  ([#65](https://github.com/j-raghavan/inkread/pull/65), closes
  [#46](https://github.com/j-raghavan/inkread/issues/46)), with a locator and EPUB source-anchor
  threading ([#47](https://github.com/j-raghavan/inkread/pull/47)) and a persisted anchor for EPUB
  digests ([#68](https://github.com/j-raghavan/inkread/pull/68)).
- A CBZ comic-archive backend ([#70](https://github.com/j-raghavan/inkread/pull/70), closes
  [#36](https://github.com/j-raghavan/inkread/issues/36)), a plain-text backend
  ([#45](https://github.com/j-raghavan/inkread/pull/45), closes
  [#35](https://github.com/j-raghavan/inkread/issues/35)), and format detection by magic bytes
  ([#43](https://github.com/j-raghavan/inkread/pull/43), closes
  [#34](https://github.com/j-raghavan/inkread/issues/34)).
- Font-family selection ([#93](https://github.com/j-raghavan/inkread/pull/93), closes
  [#92](https://github.com/j-raghavan/inkread/issues/92)), flexible line spacing and larger font
  sizes ([#90](https://github.com/j-raghavan/inkread/pull/90), closes
  [#89](https://github.com/j-raghavan/inkread/issues/89)), font-size presets
  ([#63](https://github.com/j-raghavan/inkread/pull/63), closes
  [#55](https://github.com/j-raghavan/inkread/issues/55)), reading-style presets and night mode
  ([#88](https://github.com/j-raghavan/inkread/pull/88), closes
  [#87](https://github.com/j-raghavan/inkread/issues/87)).
- The handwritten-notes annotations list
  ([#86](https://github.com/j-raghavan/inkread/pull/86), closes
  [#85](https://github.com/j-raghavan/inkread/issues/85)) and reading-bar chapter navigation with
  progress ([#83](https://github.com/j-raghavan/inkread/pull/83), closes
  [#82](https://github.com/j-raghavan/inkread/issues/82) and
  [#84](https://github.com/j-raghavan/inkread/issues/84)).
- Double-tap-to-zoom at the tap focal point
  ([#62](https://github.com/j-raghavan/inkread/pull/62), closes
  [#54](https://github.com/j-raghavan/inkread/issues/54)), swipe to turn pages and a translucent
  tool puck ([#76](https://github.com/j-raghavan/inkread/pull/76)), and a collapsed circular inkwell
  puck by default ([#91](https://github.com/j-raghavan/inkread/pull/91)).
- `scripts/gate.sh`, to run the CI gates locally with honest exit codes
  ([#77](https://github.com/j-raghavan/inkread/pull/77)).

### Performance

- Next-page read-ahead into the render cache
  ([#80](https://github.com/j-raghavan/inkread/pull/80)), a reused scratch buffer for fit/crop
  render with a real-PDF golden test ([#81](https://github.com/j-raghavan/inkread/pull/81)), and
  zoom preserved across page turns ([#60](https://github.com/j-raghavan/inkread/pull/60)).

### Fixed

- EPUB multi-line drag-selection ([#64](https://github.com/j-raghavan/inkread/pull/64)) and
  glyph-center containment for lasso/drag selection
  ([#59](https://github.com/j-raghavan/inkread/pull/59), closes
  [#51](https://github.com/j-raghavan/inkread/issues/51)).
- In-progress strokes and erases survive a page turn
  ([#58](https://github.com/j-raghavan/inkread/pull/58), closes
  [#50](https://github.com/j-raghavan/inkread/issues/50)).
- Palm rejection and colour-swatch ink persistence
  ([#56](https://github.com/j-raghavan/inkread/pull/56), closes
  [#49](https://github.com/j-raghavan/inkread/issues/49) and
  [#57](https://github.com/j-raghavan/inkread/issues/57)).
- Zoom entry points are gated on a magnifiable view
  ([#67](https://github.com/j-raghavan/inkread/pull/67), closes
  [#61](https://github.com/j-raghavan/inkread/issues/61)).
- Article HTML is parsed with `scraper`, not a hand-rolled scanner
  ([#94](https://github.com/j-raghavan/inkread/pull/94)).

## [0.4.0] — 2026-06-23

### Fixed

- Pinch-zoom is suppressed while the pen is active
  ([#33](https://github.com/j-raghavan/inkread/pull/33)).

## [0.3.0] — 2026-06-23

### Fixed

- First-palm rejection, with host tests
  ([#32](https://github.com/j-raghavan/inkread/pull/32)).

## [0.2.0] — 2026-06-22

### Added

- The inkread MVP on master ([#19](https://github.com/j-raghavan/inkread/pull/19)): the Rust
  workspace (parse · layout · render · refresh policy · ink model), the Kotlin shell, and the JNI
  bridge.

### Fixed

- An in-window colour palette, so changing ink no longer drops annotations
  ([#28](https://github.com/j-raghavan/inkread/pull/28)).

[Unreleased]: https://github.com/j-raghavan/inkread/compare/v1.3.2...HEAD
[1.3.2]: https://github.com/j-raghavan/inkread/compare/v1.3.1...v1.3.2
[1.3.1]: https://github.com/j-raghavan/inkread/compare/v1.3.0...v1.3.1
[1.3.0]: https://github.com/j-raghavan/inkread/compare/v1.2.8...v1.3.0
[1.2.8]: https://github.com/j-raghavan/inkread/compare/v1.2.7...v1.2.8
[1.2.7]: https://github.com/j-raghavan/inkread/compare/v1.2.6...v1.2.7
[1.2.6]: https://github.com/j-raghavan/inkread/compare/v1.2.5...v1.2.6
[1.2.5]: https://github.com/j-raghavan/inkread/compare/v1.2.4...v1.2.5
[1.2.4]: https://github.com/j-raghavan/inkread/compare/v1.2.3...v1.2.4
[1.2.3]: https://github.com/j-raghavan/inkread/compare/v1.2.2...v1.2.3
[1.2.2]: https://github.com/j-raghavan/inkread/compare/v1.2.1...v1.2.2
[1.2.1]: https://github.com/j-raghavan/inkread/compare/v1.2.0...v1.2.1
[1.2.0]: https://github.com/j-raghavan/inkread/compare/v1.1.0...v1.2.0
[1.1.0]: https://github.com/j-raghavan/inkread/compare/v1.0.1...v1.1.0
[1.0.1]: https://github.com/j-raghavan/inkread/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/j-raghavan/inkread/compare/v0.8.0...v1.0.0
[0.8.0]: https://github.com/j-raghavan/inkread/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/j-raghavan/inkread/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/j-raghavan/inkread/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/j-raghavan/inkread/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/j-raghavan/inkread/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/j-raghavan/inkread/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/j-raghavan/inkread/releases/tag/v0.2.0
