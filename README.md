# Winnow

See what fills your drives, find the biggest folders and files, and free up space.

## What it does

- **Drives at a glance.** The sidebar lists every drive with its used and free space. Nearly full drives show red.
- **Fast scans.** Pick a drive, a recent location or any folder. Winnow lists it on many threads at once, at low priority so the rest of your computer stays responsive, and shows the folders as it goes: sizes grow and items appear while you browse. Pause it at any time and resume it later. Going back to a place you already scanned shows that scan again at once, as you left it; a scan still running keeps going while you look elsewhere.
- **Stays current.** While Winnow runs, a scan follows changes to its files: what was added, removed or grew shows up on its own, without scanning everything again. If the system misses changes, the header says **May be out of date**. Press **Rescan** for exact numbers, or right-click a folder and choose **Rescan this folder** to read just that folder again.
- **Folders, largest first.** A tree of the scanned folder with size, share of the total shown (with a bar), file count and last change. Open a folder (double-click or Enter) to see inside it; the breadcrumb takes you back. Click a column's name to sort by it (again to turn the order around), and drag the edge left of a column to make it wider or narrower. Winnow remembers both.
- **Largest files** under the folder shown, wherever they are.
- **Clean up.** Places that usually hold space you can win back: temporary files, caches, the Recycle Bin, `node_modules`, Rust `target` folders, Unreal Engine `Intermediate` and `DerivedDataCache`, crash dumps. Check before you remove anything.
- **Act on what you find.** The row under the pointer has buttons to show the item in Explorer or Finder or to move it to the Recycle Bin or Trash; right-click a row, or a folder in the path above the list, to open it, copy its path or open a terminal in it. Ctrl-click (Cmd-click on a Mac) or Shift-click to select several items and act on them all at once. Winnow asks before moving anything and only deletes for good when you ask for **Git clean…**.
- **Git clean.** Right-click the top folder of a git repository and choose **Git clean…** to run `git clean -fxd`: it deletes the files git does not track, ignored ones included, such as build output. Winnow lists them and asks first. They do not go to the bin.

Sizes are space on disk. Hard-linked files are counted once. Winnow does not follow links or junctions and stays on the drive it scans. Folders it may not read are skipped and counted.

Keys: arrows move and open folders in the tree (with Shift, they select a run of items), Enter opens, Backspace goes up, Ctrl+A selects the whole list, Escape selects just one again, Delete moves the selection to the bin (after asking). Ctrl + and Ctrl − (Cmd on a Mac) make the whole window bigger or smaller, and Ctrl 0 goes back to 100%. The status bar shows the size when it is not 100%; click it to go back.

Pick a theme from the palette button at the bottom right: match the system, or one of 20 light and dark themes such as GitHub, One Dark Pro, Dracula and Nord; the arrow keys show each one. Winnow remembers it, its window and the places you scanned. `winnow <folder>` opens it and scans that folder.

## Download

Get the latest version from the [releases page](https://github.com/directivegames/winnow/releases/latest):

- **Windows** (x64, Windows 10/11): `winnow-<version>-windows-x64-setup.exe`. Installs for you only (no administrator rights needed) or for all users.
- **macOS** (Apple silicon, macOS 11+): `winnow-<version>-macos-arm64.dmg`. Open it and drag `winnow.app` to Applications.

Winnow updates itself: when a new version is out, the status bar offers it, and **Check for updates** there looks now. After the update it scans the same folder again.

## Building

See [docs/development.md](docs/development.md).
