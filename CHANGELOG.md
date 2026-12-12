# Changelog

Each release's notes come from its section here (`## <version> (<date>)`).
The release workflow fails if the section is missing.

## 0.3.0 (2026-12-12)

- The folder view shows up a moment after a scan starts and fills in as the scan goes: sizes grow and new items appear, keeping the folder shown, the selection and the open folders. Browse, sort, and use the other tabs while it runs. The header shows the scan's progress and **Cancel**, which goes back to what was shown before. Until the scan ends, hard-linked files count every time and folders not read yet show as empty.

## 0.2.1 (2026-12-12)

- The status bar is laid out the same as in grit, periscope and model-viewer: the version and the update offer at the left, the UI size and the theme button at the right.

## 0.2.0 (2026-12-12)

- A scan follows changes to its files while Winnow runs: when files are added, removed or grow, the folders that changed are read again in the background and the numbers update on their own, keeping the folder shown, the selection and the open folders. Only the scan on screen does this; one you go back to catches up when it is shown. On a busy drive the updates are spaced out so Winnow stays light.
- If the system misses some changes, the header says **May be out of date**; **Rescan** gets exact numbers.
- Right-click a folder and choose **Rescan this folder** to read just that folder again from the disk.
- Sort the folder list by name, size, files or date: click a column's name, and click again to turn the order around. Names sort as you read them, folders first, with "2" before "10".
- Drag the edge left of a column to resize it. The widths and the sort order are kept for next time.

## 0.1.1 (2026-12-12)

- The status bar shows the version with a **Check for updates** button; on macOS the Winnow menu has **Check for Updates…** and **Quit Winnow** (⌘Q). The update offer reads the same as in grit and periscope, with **What's new** and **Try again**.
- After an update, Winnow scans the folder it showed before.
- The theme button opens the list of themes grit and periscope have: **Match the system**, then 20 light and dark themes such as GitHub, One Dark Pro, Dracula and Nord. The arrow keys show each one, and Enter keeps it. The dark theme is GitHub Dark unless you pick another.
- The theme is kept in `theme.json` beside `settings.json`; the light, dark or system choice from 0.1 is carried over, and "GitHub dark" becomes GitHub Dark.
- Going back to a drive or folder scanned before shows that scan again at once, as you left it, instead of scanning again. **Rescan** gets fresh numbers.

## 0.1.0 (2026-12-11)

The first version of Winnow.

- See every drive's used and free space.
- Scan a drive or a folder quickly on many threads, with live counts and a Cancel button.
- Browse the folder tree, largest first, with size, share, file count and last change; open folders and go back with the breadcrumb.
- Find the largest files and places worth cleaning up (temporary files, caches, the bin, node_modules, Rust target, Unreal Engine build folders, crash dumps).
- Show an item in Explorer or Finder, copy its path, or move it to the Recycle Bin or Trash after a question, from buttons on the row or its right-click menu. Winnow never deletes for good.
- `winnow <folder>` scans the folder at once.
- Choose a theme from the status bar: the system's, light, dark or GitHub dark.
- Make the whole window bigger or smaller with Ctrl + and Ctrl − (Cmd on a Mac); Ctrl 0 resets it.
- Hard links are counted once; links, junctions and other volumes are not followed; unreadable folders are skipped and counted.
- Winnow remembers its window and recent locations.
