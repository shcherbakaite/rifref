# RifRef

A reference board in the spirit of [PureRef](https://www.pureref.com/), written in Rust with
[egui](https://github.com/emilk/egui). Drop images and PDF pages onto an infinite canvas, arrange
them, sketch over them, and connect them with titled cards and links like an investigation board.

It runs in the browser first: host it with the small server in `server/` and a team shares its
boards, with everyone's changes merged live. The same code also builds as a desktop app.

![A RifRef board with titled, colour-labelled cards, pinned links between spots on them, pen annotations and a grid-snapped sketch](docs/screenshots/board.png)

## In the browser

RifRef is drawn with egui's WebGL backend. Where a board can live depends on how the page is
hosted:

- **Shared boards on your own server** (`server/rifref_server.py`, below): the page opens on a
  list of the team's boards. A shared board saves itself a moment after each change, and
  changes other people make show up within a few seconds, merged into yours (see
  [Editing together](#editing-together)). The address bar shows `#board=<id>`, so a board's
  link can be sent to someone.
- **Google Drive**, on any host (including free GitHub Pages): each person's own boards.
- **Files**: download a `.rifref` file, which the desktop app opens too (and the other way round).

How the browser build differs from the desktop app:

- **Open / Save** (Ctrl+O / Ctrl+S) offer the server's shared boards (when there is a server),
  Google Drive or a file on your computer. Boards saved
  to Drive go into a "RifRef" folder. RifRef only asks for access to the files it creates itself
  (the `drive.file` scope), so a board that got into Drive some other way (say, synced from the
  desktop) is opened with "Open a file from this computer" instead.
- After a reload, the last Drive board is offered on the empty board. Leaving the page with
  unsaved changes asks first.
- **New board** is in the right-click menu (File → New): browsers keep Ctrl+N for themselves.
- **Clipboard:** Ctrl+V pastes images, Ctrl+C copies the selected image as a PNG. The menu's
  Paste reads the clipboard, which the browser may ask permission for.
- **Attachments** can't be opened by a web page, so opening one downloads it instead.
- **PDF export** downloads the file; "Export all sets…" downloads one PDF per set (the browser
  may ask once to allow several downloads).
- No always-on-top. The browser build runs on a single thread, so large PDFs and boards load more
  slowly than on the desktop.

### Running it locally

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked trunk
trunk serve                 # http://127.0.0.1:8080
```

### Editing together

Several people can have a shared board open at once. The status line shows
`live · saved · 2 others here`.

- Each item, link and group has a stable id (saved in the board), so the app can tell what
  each person changed. When someone else's version arrives, it is merged with the last version
  you both had: changes to different items all survive, and so do changes to *different
  parts* of the same item (one person moves a card while another retitles it or edits its
  text). When two people change the same part, the later save wins.
- Something deleted on one side and changed on the other is kept, so nobody's work vanishes.
- Their changes wait while you're dragging or typing, and arrive when you let go.
- Undo only takes back your own changes: your undo history is updated with theirs too.
- Pan and zoom are your own.

On the server, each picture, attachment and 3D model is stored once and the board refers to it, so
a save sends only the board itself plus anything newly added. A board opens with grey placeholders
where its pictures go; they fill in shortly after, nearest the middle of the view first, decoded by the
browser in the background. PDF export, "Download file" and Google Drive wait until all pictures are in.

### Hosting it with shared boards on your own server

`server/rifref_server.py` (Python 3.8+, standard library only) serves `dist/` and stores the
shared boards. Saves carry the revision they were based on, and the server refuses a stale one
(HTTP 409), so the app merges and tries again instead of overwriting.

```sh
trunk build --release
RIFREF_BIND=127.0.0.1:8081 RIFREF_DATA=/var/lib/rifref/boards python3 server/rifref_server.py
```

Each board is a `<id>.rifref` file plus a `<id>.json` with its name and revision; the version
before the last save is kept as `<id>.rifref.prev`. `deploy.sh` installs it as a systemd
service behind Caddy (HTTPS).

### Publishing on GitHub Pages

1. In the repository's **Settings → Pages**, set **Source** to **GitHub Actions**.
2. Push to `main` (or `master`). The workflow in `.github/workflows/pages.yml` builds the app with
   Trunk and publishes it at `https://<user>.github.io/<repo>/`.

### Setting up Google Drive saving

Google Drive saving needs an OAuth client ID, which is free. The ID identifies the site to Google
and is not a secret; no server or client secret is involved.

1. In the [Google Cloud console](https://console.cloud.google.com/), create a project.
2. **APIs & Services → Library**: enable the **Google Drive API**.
3. **Google Auth Platform** (the OAuth consent screen): give the app a name and support email and
   choose the **External** audience. Under **Data access**, add the scope
   `https://www.googleapis.com/auth/drive.file`. While the app is in *Testing*, only the Google
   accounts listed as test users can sign in; `drive.file` is a non-sensitive scope, so you can
   publish the app to *Production* without Google's sensitive-scope review.
4. **Clients → Create client**, type **Web application**. Under **Authorized JavaScript origins**
   add `https://<user>.github.io` (and `http://localhost:8080` / `http://127.0.0.1:8080` for
   `trunk serve`). No redirect URIs are needed.
5. Copy the client ID (`….apps.googleusercontent.com`) and give it to the site, either:
   - as a repository variable named `GOOGLE_CLIENT_ID` (**Settings → Secrets and variables →
     Actions → Variables**), which the workflow writes into `index.html`; or
   - directly in `index.html`, in the `rifref-google-client-id` meta tag.

   If neither is set, the app's Open and Save dialogs let you paste a client ID; it's then kept in
   that browser only.

## Features

- **Infinite canvas.** Pan, zoom towards the cursor, and fit everything or just the selection.
- **Images from anywhere.** Drag and drop files, paste from the clipboard (image data or copied
  files), or import with Ctrl+I. Supported formats are PNG, JPEG, GIF, WebP, BMP, TIFF, ICO and
  TGA. Photos honour their EXIF orientation.
- **PDF pages.** Opening a PDF shows a page picker with thumbnails. Choose pages by clicking,
  Shift+clicking a range, or typing ranges like `1-3, 7, 10-`, and pick a render resolution
  (72–300 dpi). Rendering uses [hayro](https://github.com/LaurenzV/hayro), a pure-Rust renderer, so
  there are no system libraries to install.
- **Transform.** Move, scale and rotate (Shift snaps to 15°, R turns by 90°), flip, reset, bring to
  front or send to back. Ctrl+P packs the selection into a tidy block, and "normalize" gives the
  selected images the same height.
- **Groups.** Select images and drawings and press Ctrl+G to put a border around them.
  - Drag the border to move the whole group. Clicking it selects the group, with handles to scale
    and rotate it.
  - Drag an item inside to move just that item. The border grows when the item is pushed past it,
    and only shrinks again with "Fit group border" in the right-click menu.
  - Ctrl+Shift+G dissolves a group, and "Remove from group" takes out just the selected items.
  - Anything you paste, drop or draw inside a group, or move into it, joins it. Strokes and
    moved items count as inside when at least half of them is; a single moved item also joins
    when the pointer is inside.
  - Copies of a group are groups too, and Ctrl+P keeps groups together.
- **Crop like Word.** Press C, then drag the edge or corner handles, or drag inside the frame to
  slide the picture. Enter applies the crop and Esc cancels. Crops are non-destructive.
- **Sketching.**
  - The pen draws strokes that always sit above images.
  - When you lift the pen, the stroke is fitted with smooth curves, which fills the gaps left by
    sparse mouse sampling. Smoothing strength is adjustable.
  - Stroke width is in board pixels, so strokes stay in proportion to the images at any zoom.
  - The eraser splits strokes where it passes.
- **Free text.** Press Shift+T (or pick the Text tool), click anywhere and type. Select
  words and press Ctrl+B for bold or Ctrl+I for italic (or use the B and I buttons); A− / A+
  change the size and the colour chips the colour. Ctrl+K (or the Link button) makes the
  selection a link, written `[text](https://address)`; Ctrl+click a link to open it (only web
  and mail links open). Lines starting with `#`, `##` or `###` are
  bigger headings. Formatting is kept as light markup (`**bold**`, `*italic*`, `\*` for a
  star), shown styled while you type. Text boxes fit their text, move, scale and rotate like
  any item, and print with real bold and italic in PDF exports.
- **3D models (STL).** Drop or import `.stl` files (binary or ASCII) to show them on the board.
  Alt+drag a model to turn it and Alt+scroll to zoom in; the properties panel has standard views (front, top, isometric…), perspective or orthographic projection, shaded, edges or wireframe display, lighting and colour, and Reset view.
  A model is drawn as a picture that is only rendered again when its camera moves (a quick
  one while you turn it, a sharp one once you stop), so large boards stay fast. Each copy
  keeps its own view, the file is saved inside the board, and PDF exports and Ctrl+C get a
  sharp picture.
- **Text on a background.** Any text can have a coloured background (right-click →
  Background), which turns it into a sticky note; None takes it away again. M (or right-click →
  Add text with background) starts one under the cursor that wraps at a fixed width, and its
  height follows the text. While editing, drag the right edge to change where it wraps (the
  text size stays); outside editing the corners scale it as before. Pasting plain text makes a wrapped text box, and Ctrl+C copies the
  selected text. Notes from older boards open as text on their paper colour.
- **File attachments.** Attach any file to the board with U (or right-click → Attach files…).
  Files that aren't pictures, PDFs or boards are attached when dropped or pasted as well. Each
  one shows as a card with its type, name and size, and can be titled, labelled, grouped and
  linked. Double-click a card (or press Enter) to open the file with its usual program, or use
  right-click → Save attachment as…. Attachments are stored inside the board file byte for byte,
  so large files make large boards.
- **Titles and labels.** Give an image a caption bar (T, F2, or double-click the bar) and a label
  colour to group related cards; the colour square on the bar opens the palette. The bar goes on whichever edge is on top when you first add the
  title, then stays on that edge through rotation and flips, with the text never mirrored.
- **Pinned links.** With the Link tool (L), drag from a spot on one item to a spot on another to
  stretch a string between two pins.
  - Pins stick to that spot of the picture through moving, scaling, rotating, flipping and
    cropping.
  - Drag a pin to re-pin it somewhere else, including onto a different item.
  - Links can have an arrowhead, and can be recoloured, reversed or deleted.
- **Grid and snapping, KiCad style.**
  - The dot grid's spacing is adjustable from presets (2–500 px) or a custom value; N / Shift+N
    step through the presets.
  - Holding Shift snaps moves, scale handles and crop edges to the grid.
  - With Shift, the pen draws 0°/45°/90° segments between grid points. The last segment stays
    "live", so you can change direction mid-stroke.
- **PDF export by region.** Press Ctrl+E (or the PDF button), then drag rectangles on the board;
  each region becomes one page. "Add selection" and "Add whole board" add a region for you.
  - Pages are grouped into named **sets**, each exported as its own PDF with its own paper,
    margin and image options. Create, duplicate, rename and delete sets from the export panel;
    "Export all sets…" writes one PDF per set into a folder. Sets are saved with the board.
  - Click a page to select it, drag it to move it, or drag its edges and corners to resize it
    (Shift snaps to the grid; Alt+drag draws a new page on top of an existing one). Arrow keys
    nudge the selected page (Shift: a grid step), and Del removes it. The panel lists the pages
    in order, with buttons to reorder or remove them, exact X/Y/width/height fields, "Fit to
    selection" and "Snap to grid".
  - Pages either fit their region (a board pixel prints at 1/96 inch) or use A4, A3 or US Letter,
    turned to match the region, with an optional margin.
  - Strokes, links, pins, card outlines and titles are vectors, so they stay sharp at any zoom.
    Titles are drawn as glyph outlines, so no fonts are embedded.
  - Images keep their crop and are capped at 150, 300 or 600 dpi on the page (or kept at full
    resolution). Photos are stored as JPEG and other images losslessly.
  - The background colour can be left out for printing, and links (with their pins) can be
    left out too, and so can group borders.
- **Boards.**
  - Everything is saved in a single `.rifref` file, a JSON document with the images and
    attached files embedded.
  - The last board reopens on start, and unsaved changes are guarded.
  - Undo and redo cover every edit.
- Always-on-top mode, a hideable toolbar, and four background colours.

![The PDF import dialog with page thumbnails, range selection and resolution choice](docs/screenshots/pdf-import.png)

## Building

You need a recent stable Rust toolchain (edition 2021).

```sh
cargo build --release
./target/release/rifref                 # reopens the last board
./target/release/rifref board.rifref    # open a board
./target/release/rifref photo.jpg       # or start with an image or PDF
```

On Linux, the window needs the usual X11/Wayland libraries that eframe uses. The open/save dialogs
go through the XDG desktop portal.

Running the tests:

```sh
cargo test
```

## Shortcuts

Press **F1** in the app to see the same list.

| Action | Keys |
| --- | --- |
| Pan | Middle or right drag, or Space + drag |
| Zoom | Scroll wheel, Ctrl + / −, Ctrl+0 for 100% |
| Fit all / selection | F, or double-click empty space |
| Select tool | S or V |
| Pen / Eraser | B / E (`[` and `]` change the size) |
| Link tool | L, then drag from a spot on one item to a spot on another |
| Move a pin | Drag it to another spot or onto another item |
| Select | Click, Shift+click, or drag a box |
| Scale | Drag a corner handle |
| Rotate | Drag just outside a corner (Shift snaps to 15°) |
| Rotate by 90° | R right, Shift+R left |
| Paste / Copy / Cut | Ctrl+V / Ctrl+C / Ctrl+X |
| Duplicate / Delete | Ctrl+D / Del |
| Crop image | C, drag the handles; Enter applies, Esc cancels |
| Title an image | T or F2, or double-click its title bar |
| Label colour | Click the colour square on a selected or hovered title bar |
| Link direction and arrowheads | Right-click menu |
| Flip | H horizontal, Shift+H vertical |
| Reset transform | Ctrl+T |
| Arrange | Ctrl+P |
| Group / Ungroup | Ctrl+G / Ctrl+Shift+G |
| Select / move a group | Click / drag its border |
| Add to a group | Move, paste or draw inside its border |
| Move an item within its group | Drag the item; the border grows to fit |
| Bring to front / send to back | PgUp / PgDn |
| Grid | G to show, N / Shift+N to change spacing, hold Shift while dragging to snap |
| Undo / Redo | Ctrl+Z / Ctrl+Shift+Z (or Ctrl+Y) |
| New / Open / Save / Save as | Ctrl+N / Ctrl+O / Ctrl+S / Ctrl+Shift+S |
| Import images or PDF pages | Ctrl+I, or drag and drop |
| Export regions as PDF | Ctrl+E, drag regions (Shift snaps); Enter saves, Esc leaves |
| Edit export pages | Click to select, drag to move, drag edges/corners to resize, Alt+drag for a new page on top, arrows nudge, Del removes the selected (or last) page |
| Always on top | Ctrl+Shift+T |
| Toolbar | Tab |

## File format

A `.rifref` board is a JSON file with the following contents:

- the background colour, grid settings and camera position;
- every image, stored once as base64 in its original encoded format (crops don't re-encode it);
- the items, which are images or strokes, each with its position, scale, rotation, flips, crop,
  title, label colour and group;
- the groups, each with its border;
- the links, which refer to items by their index and store each pin's position (in source pixels
  for images, so crops don't move it);
- the PDF export sets, each with its name, page regions and page options;
- a stable `id` on every item, group and link, so copies of a board edited by different people
  can be merged (boards from before ids get them from their position).

Fields added in newer versions are optional, so older boards keep opening, including `.refb`
files from before the rename.

## Project layout

| File | Contents |
| --- | --- |
| `src/app.rs` | Application state, input, tools, drawing and UI |
| `src/item.rs` | Board items, links, groups and their geometry (hit testing, crop maths, link endpoints) |
| `src/smooth.rs` | Stroke smoothing (curve fitting) and the grid pen (45° snapping) |
| `src/pdf.rs` | PDF rendering and the page-picker dialog |
| `src/export.rs` | PDF export of board regions (a small vector PDF writer) |
| `src/loader.rs` | Background decoding of images, clipboard data and boards |
| `src/scene.rs` | The `.rifref` file format |
| `src/task.rs` | Background work: threads on the desktop, cooperative tasks in the browser |
| `src/merge.rs` | Three-way merge of a board's items, links and groups (shared boards) |
| `src/app_web.rs` | Web build: shared boards (live sync), Google Drive, browser files, clipboard and downloads |
| `src/web.rs` | Web build: bindings to the browser glue |
| `web/bridge.js` | Browser glue: file picker, downloads, clipboard, board links, server and Drive APIs |
| `server/rifref_server.py` | Serves the web build and stores shared boards (revisions, who's here) |
| `deploy.sh` | Builds and installs the web build and server on a Linux host behind Caddy |
| `index.html` | Web page for Trunk; holds the Google client ID |

The images in the board screenshot are generated procedurally. The PDF in the import screenshot is
the fig2dev manual.
