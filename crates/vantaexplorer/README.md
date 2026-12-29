<p align="center">
  <img src="assets/vantaexplorer.svg" width="160" alt="Vanta Explorer">
</p>

<h1 align="center">Vanta Explorer</h1>

<p align="center">
  A file manager for Hyprland, in Rust, with true HDR previews.
</p>

---

## Why

Every file manager I tried shows HDR images and video as washed-out gray. They decode the
pixels and hand them to a toolkit that assumes 8-bit sRGB, so a PQ photo's highlights are
simply clipped away. If your wallpapers and footage are HDR, the previews are lying to you.

Vanta Explorer renders HDR content in a scRGB half-float swapchain, underneath the UI rather than
through it, so a Rec.2020 PQ image looks in the preview the way it looks in a real HDR viewer.

The second reason is theming. Vanta Explorer reloads its colors, font **and folder icons** live when
the desktop theme changes, without restarting and without losing your open tabs.

## What it does

### Previews that tell the truth

- **HDR stills, shown as HDR.** AVIF, JXL, HEIC/HEIF, 16-bit PNG with cICP, EXR, Radiance
  and more. Transfer function and primaries come from the file, and from the ICC profile
  when the container says nothing, which is what Lightroom exports do. A PQ highlight stays
  a highlight.
- **HDR you can see at a glance.** In the grid an HDR picture or video has a small "HDR" label
  on its thumbnail; the Color column says PQ, HLG, Linear, SDR or Gain map, the primaries
  (BT.709, P3, BT.2020) and the peak in nits when the file says it, read from the header
  without decoding a pixel; and the filter's HDR button shows only HDR files, adding them as
  their headers are read. In the preview, `H` (click the picture first) switches between HDR
  and the tone mapped SDR an SDR screen would show, to compare; the corner says which.
- **Video, with a seek slider.** Any container ffmpeg reads: mp4, mkv, webm, mov and the
  rest. Drag the slider under the preview to scrub through the file in 1% steps; each stop
  is decoded on demand, in the video's own color space.
- **Documents.** PDF pages with previous/next; Word and Writer documents (.docx, .odt) read
  by Explorer itself and shown as their pages, at the document's own page size and margins
  (each section its own, so a landscape table in a portrait report is on a landscape page),
  with headings, formatting, lists, tables, pictures, headers and footers with page numbers;
  Excel and Calc sheets (.xlsx, .ods) as a grid, a sheet at a time, numbers in their own
  formats, with the pictures on them (a logo on an invoice; charts are not drawn); PowerPoint and Impress presentations (.pptx, .odp) as their slides, with their
  backgrounds, shapes, text, pictures and tables. No office suite is needed. On a dark theme, `darkPages` shows pages dark with
  light text. SVG is drawn
  on a checkerboard so both dark and light artwork read, and source in some fifty text
  formats is syntax-highlighted.
- **Quick edits in the preview.** Edit (Ctrl+E) turns a text file or a small config into
  editable text with line numbers and highlighting; Ctrl+S saves. It writes through a symlink
  to the file behind it, keeps its permissions and line endings, and asks before unsaved
  changes are left or a file changed on disk is overwritten.
- **A `file(1)` line under the image**, so you see what a file actually is rather than what
  its extension claims.
- **Folder sizes on demand**, and selection totals that include folder contents, computed
  in the background while the number you can see is marked as still counting.
- **A folder's contents in the preview**: mark a folder and the preview says how many folders
  and files it holds, shows its first nine pictures as a mosaic and lists its first names with
  their icons, read in the background so a huge folder does not hold up the window.

### Rendering

The whole window is drawn through Vulkan into a half-float scRGB swapchain. HDR content is
rendered beneath the UI and composited by our own shaders, which is what lets it exceed
SDR white instead of being clipped by a toolkit. The UI's own brightness tracks Hyprland's
`sdrbrightness`, so the chrome sits level with the windows beside it on an HDR screen.
Present mode is MAILBOX, which is not a preference: FIFO on Wayland froze the window for
half a second at every idle-to-input transition. Video decoding itself is CPU-side.

### Thumbnails

- Grid view with **ctrl+scroll zoom**, real thumbnails for images, video first frames and
  documents, through a worker pool with a disk cache.
- **A view per folder**: list, tree or grid, and its size, is remembered for each folder, so
  Pictures stays a grid while the rest are lists. A folder can lend its view to its
  subfolders or be the default for all (right-click, Folder view); `"viewPer": "pane"` keeps
  one view per pane instead.
- **Folder previews**: folders show up to four of their own images laid on the front of the
  folder icon, as large as fits inside its outline.
- Decoding waits until you stop scrolling, so a flick through a folder starts no work at
  all, and finished thumbnails upload a few per frame rather than in one hitch.

### Panes and tabs

- **Unlimited splits** in a binary tree, tabs per pane, draggable dividers. Splitting across
  a pure row or column of panes escalates to the root, so the new pane spans the window.
- `F3` splits the pane you are in side by side and `Shift+F3` one above the other, and
  `Ctrl+Shift+W` closes it. `F9` hides the sidebar, as does the button in front of Back.
- `Ctrl+T` / `Ctrl+W` for tabs, `Ctrl+PgUp` / `Ctrl+PgDn` between them, `Ctrl+Shift+PgUp` /
  `Ctrl+Shift+PgDn` to move a tab along the strip, `Ctrl+Enter` or middle-click a folder to
  open it in a new tab, `Ctrl+Tab` to cycle panes.
- **Drag a tab** along the strip to move it, onto another pane to move it there, onto a
  pane's edge to split it with the tab in the new half, onto another Vanta Explorer window to
  move it there (its strip, or a pane's edge, as in this one), or out of the window to open its
  folder in a new window. "Move tab to..." in the palette lists the other windows too. Ctrl copies instead. Middle-click closes a tab, and a pane's last
  tab closes the pane, as `Ctrl+W` does.
- **Ctrl+Alt+arrows** go to the pane that lies that way on screen, and left of the leftmost into
  the sidebar. `F6` goes into the sidebar and back: the arrows move through it, Enter opens
  a place and goes back to the pane, and F10 opens an entry's menu. Ctrl+Alt+Right from the
  rightmost pane goes into the preview, where the arrows and Page Up/Down scroll and
  Ctrl+Page Up/Down turn the pages of a PDF and the sheets of a workbook.
- A breadcrumb that **drops leading components** when the path is long, so the tail stays
  readable; click past it to edit the path as text (`~` and `$VAR` such as `$XDG_CONFIG_HOME` expand).
  Each arrow between its parts lists the folders in the part before it, to go sideways in one click.
- **The session** (panes, tabs, history) is kept by the first window started without a
  folder. A window opened on a folder, by Show in folder or another program, is one tab on that
  folder, and it and any second window save nothing, so they never overwrite your tabs.
- **Columns** that fit the folder: each as narrow as what it shows lets it be, the others
  right after Name so a row is easy to follow (`nameFills` lets Name take the rest; `freezeName` keeps Name in place when the list scrolls sideways, the other columns passing under it). Drag
  one to a width of its own for that folder, double-click its edge to make it automatic
  again, drag a title to move its column. Type is there by default; Created,
  Accessed, Permissions, Owner, Group, Link target, Items, Dimensions, Duration, Color, Pages,
  Git state, a Usage bar and the Comment can be added (`columns`), and with `folderSizes` the Size column adds
  up what is in each folder (last time's number, with a `~`, until it has). Right-click a title to tick columns on and off; every second row is
  lightly tinted (`alternatingRows: false` turns it off). Wider than the pane, the list scrolls sideways (Shift and the
  wheel). In the trash, where each item came from and when it was trashed. A click on a
  title sorts by it, dates newest first and sizes biggest first; again, the other way. Every
  column sorts but Color. The ones read in the background (Items, Dimensions, Duration, Pages,
  Git) sort as their values come in, what is not read yet or has none at the end. Git puts
  conflicts first, then changes, untracked last.
- **Show in groups** (right-click the folder or the column titles, or the palette): the list or
  the grid in sections by the column it is sorted by, as in Dolphin and Finder. By Modified:
  Today, Yesterday, Earlier this week, Last week, Earlier this month, the months of this year,
  then the years; by Size: Empty to Huge, folders apart; by Name: first letters; by Type, Owner
  and the like: their values. Folders come first within each group when `foldersFirst` is on.
  A click on a title, or Left, Right and Enter on it, folds and unfolds the group. Off until it
  is turned on, and remembered as the view is (`viewPer`); not in the tree.
- **A tree** (Ctrl+3): the list with its folders opened in place, as in Finder's list view,
  Dolphin's Details view and Windows Explorer. A click on the triangle before a folder's name
  opens it and shows what it holds right under it, a step further in; Right and Left open and
  close the marked folder and walk the levels, and Shift+click or `*` opens every level under a
  folder (up to 200 folders and 5000 rows, so `/` stays usable). It is the list in every other
  way: the same columns and sorting in each level, the filter finds what is deep inside open
  folders and keeps the folders on the way to it, and what is marked can be anywhere, copied,
  moved, renamed or trashed together. Open folders are read in the background and follow
  changes on disk. Which ones are open is kept for the tab, so Back finds a folder as you left it.
- **Buttons for the views** at the right of the path: list, grid, tree and disk map, the one in
  use marked. A pane too narrow for them keeps the room for its path.
- **A disk map** (Ctrl+4) shows what takes the room: the folder as rings, each folder as wide
  as its share and its subfolders in the ring outside it. The idea comes from KDE's
  [Filelight](https://apps.kde.org/filelight/). Click a folder to go into it and the middle to
  go up. Right-click to open, trash or delete. It counts the space used on the folder's own
  drive, shows how much the trash holds with a button to empty it, and reads again what
  changes. It takes its colors from the theme's band (`rainbow.stops`), or every hue when
  there is none. "Disk map" in a folder's or a drive's menu opens it there.
- **Motion that shows what happened**: folders slide in, a folder opened in the tree unfolds
  as its triangle turns, the sidebar and the preview slide out, panes grow from their divider, tabs and menus grow in, the preview fades from one file
  to the next, thumbnails fade in over their icons, and a folder that changes lights up what
  came and lets what went fade. `animations: false` turns it all off.

### Selecting and finding

- Type to filter the current folder; tick **Search subfolders** to walk the tree. Results
  carry their path relative to the folder, so two files with the same name stay distinct.
  The filter also finds names by the letters their words begin with ("vet" finds "Vanta
  Explorer Test"), and its buttons narrow the list to folders, images, videos, audio,
  documents, archives, code or HDR.
- **Contents** in the search bar (or Search in files in the palette) looks inside the files
  instead: every text file under the folder that holds the words, each with the line they are on
  after its name, and that line marked in the preview. No index; it reads as it goes, on several
  threads, and leaves out other filesystems mounted inside, hidden folders, build output and
  caches, and files that are binary or over 8 MB.
- **Save search** beside the search field keeps the folder, the words and the conditions under
  Saved Searches in the sidebar; a click there runs it again. Right-click one to move or remove
  it. Its name can be changed in `explorer-sidebar.jsonc` (`name`).
- The filter and the search take conditions among the words: `ext:pdf` (or `ext:jpg,png`),
  `size:>10m` and `mod:<7d` (changed in the last seven days; `>` for longer ago), with sizes in
  b, k, m, g or t and ages in h, d, w, mo or y. `invoice ext:pdf mod:<30d` finds this month's
  PDF invoices.
- Rubber-band selection from empty space, `Ctrl+A` for everything visible, `Ctrl+arrows` (or
  `Ctrl+Home`/`Ctrl+End`), `Ctrl+Shift+arrows` and `Ctrl+Space` to pick non-contiguous items
  and ranges from the keyboard, and click-to-rename on an already selected name, held long
  enough that a double-click still opens the file.
- In the palette, **Select matching** marks what is shown whose name fits a pattern (`*.jpg`,
  `IMG_2026*`, upper and lower case alike; a pattern without `*` or `?` finds the names
  containing it), **Select the same type** marks everything with the marked entry's extension
  (or every folder), and **Invert selection** swaps marked and unmarked.

### Working with files

- Copy, cut, paste, trash, rename and new folder, with progress, cancel and conflict prompts.
  Copies and moves queue per drive they write to (another drive runs beside them, quick work
  never waits), and show their speed and time left, with Pause and Resume.
  Small files go several at a time between solid-state drives.
  A folder that lands on one of the same name can be merged into it, and only what the
  merge added is undone. Copied and cut files go on the system clipboard the way Nautilus and Dolphin put them
  there, so they paste between Explorer windows and to and from those file managers. Cut
  files are drawn faded until they are pasted. A picture or text on the clipboard (and no
  files) pastes as "Pasted image.png" or "Pasted text.txt", ready to rename.
- **New file from a template**: with files in the Templates folder (`XDG_TEMPLATES_DIR`, else
  `~/Templates`), New File in the folder's menu and the palette offers each of them besides an
  empty file. The copy gets the template's name and permissions, and starts out being renamed.
- **Links**: `Ctrl+Shift+V` (Paste as link) makes a symbolic link to each copied file in the
  folder, and a right-button drag offers Link here. A name that is taken gets a number, as a
  copy does, and undo takes the links away again.
- **Undo and redo**, `Ctrl+Z` / `Ctrl+Y`, for moves, copies, links, renames, permission changes
  and trashing. Undo of a
  copy trashes the copies rather than deleting them, and an overwrite trashes the displaced
  file first, so undo can put it back. Permanent deletion is the one thing undo cannot
  reverse, so it is the one thing that asks first.
- **Drag and drop** between panes, between Explorer windows, and to and from other
  applications over `wl_data_device` (`text/uri-list` and plain text). A drag moves, Ctrl+drag
  copies, and a right-button drag asks whether to copy, move or link, also from one window to
  another. In the list, a drop on a folder's name goes into it and a drop in the Size or
  Modified column goes into the folder shown (the pane is outlined to say so); every folder in
  the path bar takes drops too. The note by the pointer names where the drop will land.
- **Rename many at once** (`F2` with several selected): replace text in their names, give
  them one name with a running number, add text before or after, or change the case. Every
  new name is shown before anything changes, a name that would clash is marked and stops the
  rename, and `Ctrl+Z` undoes the whole batch.
- **Archives** open as folders: zip, tar (gz, xz, zst, bz2), 7z, rar, iso and more, browsed,
  previewed, and copied or dragged out of, read-only. Extract here, extract to a folder, or
  compress a selection to tar.zst, tar.gz, zip or 7z, through libarchive. Extraction never
  overwrites, and undo trashes exactly what the archive added.
- **Convert to...** (right-click or the palette) writes the marked pictures again as AVIF,
  JPEG XL, PNG, JPEG or WebP, at a quality, and no larger than a longest side when one is given.
  The new files go beside the originals, which are left alone, with what the camera wrote, the
  tags and the comment; `Ctrl+Z` takes them away again. An HDR picture stays HDR in AVIF, JPEG XL
  and PNG, and is tone mapped for JPEG and WebP. The dialog works with the arrows and Enter, and
  remembers what was chosen last.
- **Copy path** as text (`Ctrl+Alt+C`), or as: with `~`, a `file://` URI, from the git root, a
  Markdown link, or an Obsidian `[[link]]` inside a vault; and **Open with**, including "always open with".
- **Show in folder** from browsers and other programs opens Vanta Explorer at the file, once its
  D-Bus entry is copied into place (`docs/install.md`).
- **Open where the terminal is**: `vantaexplorer --here` asks Hyprland for the window in front
  and opens the folder the shell in it is in (the deepest shell under the terminal, the newest
  of several), or the home folder when the window is no terminal. On a key in `hyprland.lua`:

  ```lua
  hl.bind(mainMod .. " + SHIFT + E", hl.dsp.exec_cmd("vantaexplorer --here"))
  ```
- **With Vanta Viewer and Vanta Paper installed**, a picture has Open in Vanta Viewer (several
  open as a set) and a picture or video has Set as wallpaper, in the right-click menu, the
  preview and the palette. The file that is the wallpaper now has a small screen on its icon.
- **From scripts and other programs**: `vantaexplorer ctl` speaks to the window used last and
  brings it forward.
  `ctl reveal <path>` shows a file or folder in its own folder, marked (in the tab that has the
  folder already, otherwise in a new one); `ctl open <folder>` goes to a folder, with `--tab` in
  a new tab; `ctl select <path>...` marks these in the folder shown. The first two start Explorer
  when no window is open. It exits with 0 when done and says why on stderr when not.
- **Properties** (Alt+Enter): type, size (folders counted as you watch), owner, permissions
  and what you may do with it, dates, the drive it is on, and the application that opens it.
  On something of your own, boxes for who may read, write and run it, and "Allow running as a
  program" for a file; Ctrl+Z gives the old permissions back. A file's SHA-256, on request,
  checked against one on the clipboard: a check mark when they match, a cross when they do not.
  A **video** has its tracks listed: the picture with its HDR format (HDR10, HLG, Dolby Vision
  and which profile), the audio and the subtitles with language, codec, channels and title, which
  are the default, forced or for the hard of hearing, and the chapters.
  A script or AppImage has Make executable in its right-click menu too. A **comment** can be
  written there, kept with the file where Dolphin keeps it (`user.xdg.comment`), shown in the
  preview and in the Comment column; Enter saves it, Shift+Enter is a new line. A drive that
  keeps no such attributes (FAT, most network mounts) says so. With the keyboard: Tab or the
  arrows go to the comment and along the buttons and boxes, Space or Enter presses the one with
  the ring, Page Down scrolls, and Escape closes.
- **Tags**, the ones Dolphin uses too (`user.xdg.tags`): Tags... in the right-click menu, in
  Properties and in the palette puts them on what is marked, one file or many. The sidebar then
  has a Tags section, where each tag is a place listing everything that carries it, whatever
  folder it is in. Right-click a tag there (or F10) to take it off every file; Ctrl+Z puts it back. There
  is no index of the whole disk: Explorer knows the tags it has set and those on files it has
  shown. Copies, and files moved to another drive, keep their tags and comment.
- **Command palette** (`Ctrl+Shift+P`): every command by name, with its key beside it. A few
  letters find it ("spl" for the splits), and what cannot run right now is grayed out.
  Start with `/`, `~` or `$` to go to a folder instead: the one typed, its subfolders as you type
  them (Tab fills one in), directory-valued environment variables, and the open tabs, the sidebar's places and the folders visited.
  The commands used most come first. Settings show a check mark when they are on. The
  right-click menu's actions are here too (Extract here, Compress to, New file, Add to the
  sidebar, Restore), and a few open a second list: Sort by, Open with, Compress to, and
  Reopen a closed tab for any tab closed in the pane. Backspace goes back from one.
  Your own actions are among the commands. Ctrl+Enter, or a right-click, on a command sets a key
  for it.
- **Keys of your own**: any command in the palette, or action of your own, on a key combination,
  in Settings under Keys or as `"keys"` in `explorer.local.jsonc`, by its name in the palette:
  `"Close tab": ["Ctrl+W", "Ctrl+F4"]`, `"Shrink to 1920 px": "Alt+S"`, `"Split side by side": ""`.
  They take the place of the command's own keys, so two commands can swap theirs. A key goes
  with Ctrl or Alt, or is F1 to F12, Delete or Insert; a letter alone is typing, which filters
  the list. Setting a key another command has takes it from that one, and says so.
- **Dialogs from the keyboard**: Left, Right or Tab choose a button, Enter picks it and Escape
  cancels, in every question Explorer asks. In Open with, Up and Down choose the application
  and Ctrl+D makes it the default.
- **F10**, or the Menu key, opens the right-click menu where the keyboard is: the marked
  entry's, or the folder's with nothing marked. The arrows move through it and into its
  submenus, Enter picks and Escape closes.
- **F1** lists every keyboard shortcut, and shows which commit this build is and when it was
  built.

### Acting as administrator

As in Dolphin, a tab can act as administrator: Ctrl+Alt+T, a right-click on the new-tab button,
Open as Administrator in a folder's right-click menu or the palette, or the button that comes with a "Permission denied", when a folder cannot be
read or a copy, move or deletion is refused. polkit asks for the password once, and from then on
everything in that tab is done as root: reading folders, copying and moving in, deleting,
renaming, new folders and files, permissions, and saving in the editor.

- The tab says so in red: its name, a band with Leave, and a frame round the pane.
- It ends when the tab is closed, on Leave, and on going into one's own home, where files made as
  root would be root's.
- Deleting is for good there, with no trash and no undo. Nothing is overwritten: a name that is
  taken gets a number.
- There are no other guards. Like a root shell, it can break the system.

Explorer never runs as root itself. A small helper does, started by `pkexec` and fed by Explorer
alone through a pipe, and it goes with the last administrator tab. The polkit file in
`packaging/` names Vanta Explorer in the password dialog; without it pkexec asks in its own words.

### Actions of your own

As Dolphin's service menus and Thunar's custom actions: Actions in Settings, or `"actions"` in
`explorer.local.jsonc`, puts commands of your own under Actions in the right-click menu. In
Settings a command is one line, run by `sh -c`.

```jsonc
"actions": [
  { "name": "Shrink to 1920 px", "command": ["magick", "{file}", "-resize", "1920x1920>", "{dir}/{stem}-1920.{ext}"], "on": ["jpg", "jpeg", "png", "webp"] },
  { "name": "Compare in Meld", "command": ["meld", "{files}"] },
  { "name": "Write checksums", "command": "sha256sum -- {files} > SHA256SUMS", "on": ["file"] },
  { "name": "Open in Neovim", "command": ["kitty", "--directory", "{dir}", "nvim", "."], "on": ["here"] },
]
```

- `{file}`, `{name}`, `{stem}`, `{ext}` and `{dir}` are the item, its name, its name without the
  extension, the extension and the folder it is in. The command runs once for each marked item.
- With `{files}` it runs once with all of them; an argument that is `{files}` alone becomes one
  argument for each.
- A command written as one string is run by `sh -c`, the paths quoted, so pipes and `&&` work.
- `"on"` offers it only when every marked item is one of these: extensions, `"file"` or
  `"folder"`. `"here"` puts it in the folder's own menu instead, the folder being `{file}` and
  `{dir}`. Left out, it is offered on anything.
- It runs in the background, in the item's folder, without a terminal. A line says when it is
  done; when it fails, the line is the last thing it wrote on stderr.

### Sidebar

- **Mounted disks** with capacity bars and drive-type icons, and an **eject button on
  removable USB media only**: it requires the device to sit under a USB controller, be
  hot-pluggable, and be absent from `/etc/fstab`, so an internal drive never gets one.
- **Drives that are not mounted** are listed under them, dimmed, with their size and file
  system under the name, the moment they are there: a USB stick shows up as it is plugged in
  and goes when it is pulled out. **One click mounts it and opens it** in the tab you are in,
  through udisks2, which asks for the administrator's password for an internal drive (through
  the desktop's polkit agent). Nothing is mounted on its own.
  What the other file managers leave out is left out here too: EFI, BIOS boot, Microsoft reserved
  and Windows recovery partitions, swap, loop and zram devices, what udisks is told to ignore, and
  partitions under 1 GB on a drive built into the machine.
- **Encrypted drives** (LUKS) show a padlock, and a click asks for the passphrase in a dialog of
  its own; once unlocked, what it holds takes its place. A wrong passphrase leaves the dialog
  open to try again. Nothing is remembered.
- **An NTFS drive Windows left in use** (hibernated, or shut down with Fast Startup) is not
  simply refused: a dialog says why and offers to mount it read-only.
- **Disk images**: a double-click on an `.iso` or `.img` (or Mount in its menu, or "Mount disk
  image" in the palette) mounts it read-only and opens it, and it is listed here with a button to
  unmount it. An image with partitions, as for a Raspberry Pi, has each of them mounted and the
  largest opened. udisks asks for the administrator's password on most systems; when it is not
  given, an `.iso` opens as an archive instead, which "Open in new tab" always does.
- **Right-click a drive** to unmount it (one you mounted, not one in `/etc/fstab` or the system's
  own), safely remove a removable one, or hide it. Hidden drives are remembered by the
  filesystem's UUID, and "Show hidden drives" in the section's menu lists them again so one can
  be shown again. Move up and Move down put the drives in the order you like; the order is
  kept the same way, so a drive keeps its place whether it is mounted or not, and one that is
  new turns up after the drive it comes after by default. Before unmounting, Explorer moves its own tabs on the drive to the home folder
  and lets go of what it was reading there; if something else still holds the drive, it says
  what: "Held by fish (in /run/media/you/Stick/Photos), mpv". The palette's "Mount drive..."
  lists the drives that are not mounted, too.
- **Remote** for FUSE and cloud mounts, **Special Folders** from XDG with **Recent Files**
  and the **Trash** among them, and your own **Places** sections. Recent Files is what you
  opened, here and in other programs (`recently-used.xbel`, which Vanta Explorer also writes
  to), and what came into Downloads the last 30 days, newest first with the folder each file
  is in. The Trash holds what was trashed on
  every drive (each has a trash of its own) in one place. It can empty itself of what has been
  in it longer than a week, a month or so (`trashMaxAge`, Files in Settings); off by default.
- **Right-click to arrange it**: move a section or an entry up or down, rename or remove a
  section of your own, and remove any entry, special folders included. Right-click a folder in
  the file view and choose **Add to sidebar** to put it in Special Folders or one of your own
  sections, which is also how a removed special folder comes back.

### As a file chooser

- **The file chooser other programs get.** `vantaportal` answers xdg-desktop-portal, and the
  window a program's "open" or "save as" brings up is this file manager: the same places, theme,
  thumbnails and preview, in one pane, with a bar along the bottom.
- **The bar says what will be chosen**, as a whole path, and the button names the folder when it
  is a folder being chosen: a marked folder, or the one you are in when nothing is marked.
- **Saving** has a name field with the name up to its extension selected, takes the name of a
  file you mark, and asks before replacing one.
- **Drag a file onto a folder** to move it there while you choose, as in the file manager
  (Ctrl copies), or out of the window into another program.
- It keeps its own window size and the folder each program last chose from, and never touches
  the file manager's session, recents or places. Setting it up is in `docs/install.md`.

### Theming

Colors, font **and folder icons** reload live when the config changes, without restarting
and without losing your tabs. Explorer comes with icons of its own, drawn as outlines in
two styles: **Vanta Round** (the default) and **Vanta Sharp**, which a theme with square corners
(`shape.cornerRadius` 0) gets instead, switching with the theme. Either can be chosen for good
among the other icon themes in Settings under Icons. Folders and drives are painted in the theme's accent (or
`color.folder`) as they are drawn, a symbol on a folder too, and the sidebar
shows the same symbols without the folder. A git repository, a folder you may not open, and one
named for games or projects (`Games`, `Steam`, `Projects`, `src` and the like) have a symbol of
their own, and so do an encrypted drive, a memory card and a mounted disk image. A file type is drawn in one color for its kind:
documents, text and code as a sheet with a symbol on it, and pictures, video, music, fonts,
archives, disc images, programs and the like as a shape of their own (a frame, a film strip,
notes, a box, a disc), so they tell apart at list size. One they have no icon of its own for
gets their generic one (a .docx their document, a .zip their archive), so a folder never mixes
styles. What they do not draw comes from **Vanta Breeze** (`vanta-breeze`), KDE's Breeze
as Explorer ships it, which is a choice of its own too: Breeze's full folders in the accent, with
Breeze's file types and drives. `["desktop"]` gives the desktop's icon theme.
Appearance lives in its own file so a theme switcher can overwrite it wholesale; your
sidebar and settings are kept apart and survive.

## Requirements

Wayland only, and it will refuse to start on X11. Developed against Hyprland, where it runs
without a titlebar; anything else implementing `xdg-shell` should work and gets its decorations,
though HDR needs a compositor that does color management. HDR has been verified on NVIDIA only.

Rust 2021, and these system libraries:

```
libavif libjxl libheif lcms2 ffmpeg poppler-glib shared-mime-info vulkan-icd-loader libarchive
```

`libavif` is linked from the system rather than built from source; see
`crates/vanta-hdr/build.rs` for why. Building also needs `glslc` (shaderc).

At run time it calls a few programs, and each feature quietly goes missing without its one:
`hyprctl` (HDR state and matching the desktop's SDR brightness), `fc-match` (fontconfig, the
theme font), `file` (the line under the preview), `xdg-open` and `xdg-mime` (xdg-utils),
`bsdtar` (archives; `libarchive-tools` on Debian and Ubuntu). Mounting, unmounting and ejecting
drives go to udisks2 over D-Bus, with a polkit agent running to ask for passwords.

## Building

```
cargo build --release
```

The binary lands in `target/release/vantaexplorer`.

Three flags help when something looks wrong, and none of them open a window:

```
vantaexplorer --probe        # Vulkan surface formats and which one was chosen
vantaexplorer --doc-probe F  # how a document or SVG decodes, and how long it takes
vantaexplorer --apps-probe F # which applications are offered for a file
```

The chooser can be tried without the portal: `--choose` reads a request as JSON on standard input
and prints the answer (exit 0 chosen, 1 cancelled).

```
echo '{"mode":"save","title":"Save as","name":"notes.txt"}' | vantaexplorer --choose
```

The modes are `open`, `open-many`, `folder`, `save` and `save-many`. `vantaexplorer --help`
lists every way to start it.

## Configuration

**Settings** (the gear at the right end of the status bar, Ctrl+, or the palette) has everything in
`explorer.local.jsonc`, the actions and keys included, in a panel over the window. A change is saved at
once and shows behind the panel as it is made; a setting not at its default has a button that
puts it back. Only that setting's line in the file changes: it takes the `//` away and writes
the value, or puts the `//` back for the default, so the rest of the file, comments included,
stays as it was. The file as it was before the first change of a session is kept as
`explorer.local.jsonc.bak`.

It is made for the keyboard as much as the pointer. Up and Down choose a section, Right or
Enter goes into it, and there the arrows go to the setting that lies that way on screen (across
two columns too) and Tab to the next in order, outlined in the accent: Space or Enter turns one
on or off or presses it, Left and Right choose among options before they move on, and a field
takes the typing while the keyboard is on it. Ctrl+PageUp and Ctrl+PageDown change
section from anywhere, Escape goes back to the sections and then closes. In Icons, Delete
takes a theme out and Ctrl+Up and Ctrl+Down move it, as they move an action in Actions; in
Keys, Left and Right choose one of a command's keys or its +, Enter sets it, Delete takes it
away, and Backspace gives the command its own keys back.

Explorer reads the layered files every Vanta app shares (every key is in `docs/config.md`):

```
~/.config/vanta/colors.jsonc            the shared palette: colors and font
~/.config/vanta/explorer.jsonc          Explorer's own overrides; a theme links this
~/.config/vanta/explorer.local.jsonc    behavior: date format, terminal, icon themes
~/.config/vanta/explorer-sidebar.jsonc  your Places sections; never touched by a theme switch
```

The split is deliberate. Appearance is expected to be swapped wholesale by a theme switch, so
anything you would hate to lose lives in a different file.

Reloading works by polling the files rather than by watching them. That sounds lazy and is not:
theme scripts switch themes by moving a symlink, which kills an inotify watch silently, while a
look at the file through the link simply reports that it changed.

## Status

In daily use by its author since August 2026. Packaged for Arch Linux as a PKGBUILD.

## License

GPL-3.0. See [LICENSE](../../LICENSE). The icons in `assets/icon-theme` are from KDE's
[Breeze](https://invent.kde.org/frameworks/breeze-icons), LGPL-3.0-or-later.
