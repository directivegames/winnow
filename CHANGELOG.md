# Changelog

Each release's notes come from its section here (`## <version> (<date>)`).
The release workflow fails if the section is missing.

## Unreleased

- The status bar shows the version with a **Check for updates** button; on macOS the Winnow menu has **Check for Updates…** and **Quit Winnow** (⌘Q). The update offer reads the same as in grit and periscope, with **What's new** and **Try again**.
- After an update, Winnow scans the folder it showed before.
- The dark theme is GitHub Dark, the same colours as grit's and periscope's; the separate "GitHub dark" choice is now Dark.
- The update offer and the colour themes come from dg-app-kit's dg-ui.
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
