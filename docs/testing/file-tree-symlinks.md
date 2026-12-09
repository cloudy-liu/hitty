# Symbolic links in the Files panel

The Files panel now keeps each entry's link identity from host listings and
search results. An original 8 px curved-arrow badge sits at the lower-left
corner of the existing 16 px file or folder icon. Its shape follows the
familiar Finder alias convention; its size and theme colors suit Hitty's
compact file rows. The filename, indentation, row height, unsaved indicator
and Git decoration retain their existing roles.

Ignored entries dim their type icon while the link badge stays legible.
Hovering a link row shows a localized "Symbolic link" tooltip in English,
Chinese or Japanese. An optimistic rename preserves the link flag until the
host listing refreshes. File links and directory links share the indicator.

Search results carry an additive `is_symlink` field with a false default for
older hosts that omit it. No dependency versions or protocol feature versions
change. This identifies filesystem links; Windows `.lnk` shortcuts and Finder
alias files are separate object types.

## Actual application evidence

Both versions use the production document fixture with isolated user data,
the same project, a 1000 x 640 logical viewport, 200% display scale and a
260 px Files panel. Before is the main-branch baseline without a link badge;
After is the final 8 px curved-arrow implementation. The metadata records
scene options and binary hashes. `scripts/capture-native-window.ps1` uses
PrintWindow without moving the real pointer. Panel crops retain native pixels.

| Before | After |
| --- | --- |
| <a href="images/file-tree-symlinks/final-before/light-tree.png"><img src="images/file-tree-symlinks/final-before/light-tree-panel.png" width="360" alt="Light Files panel before"></a> | <a href="images/file-tree-symlinks/final-after/light-tree.png"><img src="images/file-tree-symlinks/final-after/light-tree-panel.png" width="360" alt="Light Files panel after"></a> |
| <a href="images/file-tree-symlinks/final-before/dark-tree.png"><img src="images/file-tree-symlinks/final-before/dark-tree-panel.png" width="360" alt="Dark Files panel before"></a> | <a href="images/file-tree-symlinks/final-after/dark-tree.png"><img src="images/file-tree-symlinks/final-after/dark-tree-panel.png" width="360" alt="Dark Files panel after"></a> |

This Windows account cannot create ordinary symbolic links (WinError 1314).
The native scene therefore uses a real directory junction, which Rust and
Hitty identify through the same `is_symlink` path. It contains a physical
`shared` folder and a `shared-link` junction to it, alongside ordinary files.
Native ordinary file-symlink and macOS visual acceptance remain unverified.
Keep the PR draft until that limitation is resolved or explicitly accepted.

## Reproduction

Build the baseline and final implementation separately, and use the same
fixture directory for each capture:

```powershell
cargo build --locked --features markdown-visual-tests --bin hitty-app
python scripts/file-tree-symlink-native.py target/debug/hitty-app.exe --stage before --fixture D:/tmp/hitty-file-tree-links --output docs/testing/images/file-tree-symlinks/final-before
# Build the final implementation with the same Cargo command, then:
python scripts/file-tree-symlink-native.py target/debug/hitty-app.exe --stage after --fixture D:/tmp/hitty-file-tree-links --output docs/testing/images/file-tree-symlinks/final-after
```

The script captures the After tooltip in both themes. It uses throwaway
profiles and leaves live sessions and user configuration alone.

## Validation

Commands, results, source baseline and image hashes are recorded in
`images/file-tree-symlinks/final-verification.json`.

The regression check creates a real directory link and exercises the
production listing, file search and optimistic rename. On Unix it also
creates a real file symbolic link. Search-hit tests cover a link round trip
through JSON and deserialization from older hosts. The workspace suite
includes the updater tests. On Windows, append the existing Git `usr/bin`
directory to PATH for the suite's `cat` and `sleep` subprocesses.

Initial local validation: 3402 passed, 0 failed, 14 ignored.
Locked baseline/final builds, Rust formatting, the Host boundary guard and
the staged whitespace check passed.

CI follow-up: the Apple Silicon job exposed a commit-detail idle-test race.
The detail harness now uses the same setup quiescence as the panel and graph
harnesses, and its existing tests also run on Windows. A deterministic
regression schedules one setup repaint after the old warmup; without the
quiescence guard it reports 1 frame instead of 0. All six detail cases pass
20 iterations each with the guard. Current workspace/updater validation:
3408 passed, 0 failed, 14 ignored. Run IDs and reproduction evidence are in
the verification record's `ci_followup` section.
