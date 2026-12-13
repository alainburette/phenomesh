# 5. A folder comparison lists every pair of animals, under one fixed method

Date: 2026-12-10. Status: accepted; the reference rule, the voxel and "no pooling" are superseded by ADR 0006.

## Context
A study has several animals per group, for example 4 WT and 4 KO brains. Comparing them one pair at a time in the main view is slow, and nothing records how each pair was compared. "Batch processing" was a non-goal, and the app has no command line. The user can already open any pair by hand, so a batch view only adds value if every pair in it is computed the same way.

## Decision
- **One animal per subfolder.** A subfolder with exactly one STL or OBJ file directly inside it is one animal, named after the subfolder. A loose mesh file in the chosen folder is one animal, named after the file. Other subfolders are left out with a reason, which the window lists; files that are not meshes are ignored. Multi-region OBJ files are refused, because choosing a region for each of many animals needs a per-file choice the batch cannot make.
- **Every unordered pair, sorted by name.** For n animals there are n(n−1)/2 pairs. The animal whose name sorts first is Surface 1 (the reference), so in a KO–WT pair KO is the reference, and the volume ratio and signed distance read WT relative to KO. Pairs within a group are listed as well, because they show how much animals differ anyway. The app does not guess groups from names and does not pool or average: pairs inside a group and pairs across groups are both left to the user's statistics.
- **One fixed method.** Rigid fit, Surface 2 aligned onto Surface 1, and Dice/Jaccard on Surface 1's default voxel (its mean wall thickness / 8). None of the main view's settings apply, so the table does not depend on what the main view happens to show. The CSV header states this method.
- **Inside the app.** "Compare a folder…" in Files, or dropping a single folder on the window, runs the pairs on a worker thread, with a Stop button. The window shows a sortable table, and each row has an Open button that loads that pair into the main view. "Save CSV…" writes one row per pair: `s1,s2,s1_file,s2_file`, then the metrics, then `error`.
- Largest differences and thickness are not computed per pair; they stay in the main view.

## Consequences
The batch-processing non-goal is narrowed: there is now one batch run, but no command-line use. A pair opened from the table matches its row under the Rigid fit (ADR 0006: opening sets the folder's voxel). It opens into the main view's named slots, so the names the user gave Surface 1 and 2 stay on screen and must be changed by hand to match the animals. A folder arranged differently (for example one subfolder per region holding WT/KO subfolders) has to be chosen one level down. A whole-brain pair takes about 0.3 s, so 45 pairs take about 15 s.
