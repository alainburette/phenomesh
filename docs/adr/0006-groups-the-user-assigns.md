# 6. Groups the user assigns, one test on fixed distances, and a matrix

Date: 2026-12-10. Status: accepted. Supersedes part of ADR 0005: the reference rule, the voxel, and "no pooling".

## Context
The folder comparison (ADR 0005) listed every pair, but the question it serves is whether KO brains differ from WT brains more than WT brains differ from each other. That needed groups, and "groups or averages" was a non-goal. Three problems in ADR 0005 came out on real data:
- The name that sorted first was the reference, so KO was Surface 1 in every KO–WT pair.
- Each pair used its own Surface 1's default voxel, so Dice was counted on a different grid from pair to pair.
- Open kept the user's typed surface names, so an opened pair could be labelled "Control" and "Knockout" when it was KO and KO_5.

## Decision
- **The user assigns the groups; the app never guesses them.** One button per animal moves it to group 1, group 2 or neither. Group names start as "Group 1" and "Group 2" and can be typed; they last for the session and are written into the CSV.
- **Across groups, the group 1 animal is Surface 1.** Within a group, or for an ungrouped animal, name order decides as before.
- **One voxel per folder:** the finest of the animals' default voxels. Dice is then comparable across the table. Turning a pair round changes little: on the real brains ASSD moved by 0.2 µm and Hausdorff 95 % by under 1 %.
- **The test reads distances that do not depend on the groups.** Every pair is first compared in name order, and those numbers are kept. A pair that grouping turns round is compared again for the table, the CSV and Open, but pooled numbers always read the name-order comparison. A permutation test is only valid if the distances stay fixed while the labels move.
- **PERMANOVA** (Anderson 2001, Austral Ecology 26:32–46; the two-group pseudo-F with unbalanced-design sums of squares) is run on ASSD, Hausdorff 95 % or 1 − Dice.
  - **Computing p:** p counts every relabelling that keeps the group sizes, when there are at most 10 000. Otherwise it counts 9 999 random ones from a fixed seed, so a table always gives the same p.
  - **Ties:** pseudo-F values within 1e-9 (relative) count as ties, so the mirror labelling of equal groups is counted.
  - **Floor:** the window states the smallest p the group sizes allow, which is 2/70 ≈ 0.029 for 4 and 4.
  - **Correctness:** a unit test checks the pseudo-F against the textbook one-way ANOVA F on numbers along a line.
  - **Citation:** BobCo holds the paper's abstract only (paper 796), so the formula was checked by that test, not against the paper's text.
- **Averages are given without error bars.** Within each group and between them, the mean distance and the number of pairs are shown. Pairs share animals, so a standard error would be wrong.
- **No test** is given when a group has fewer than two animals, or while a grouped pair has no number. The window says which.
- **The matrix** shows every animal against every other, coloured by the test's distance. Animals are ordered by group, each group is outlined on the diagonal, and a missing pair is drawn as a cross, off the colour scale.
  - **Interaction:** clicking a cell opens that pair.
  - **PNG:** it saves as a PNG on the export background, capped at the export pixel limit before anything is drawn.
- **Open names the surfaces after the animals and sets the folder's voxel**, so the opened pair's Dice matches its row. The names are saved like typed ones and replace what was there.

## Consequences
- **Non-goal narrowed:** "groups or averages" is narrowed to: no pooled means with error bars, and no tests beyond this one. The test treats each animal as one observation.
- **Spread:** a group whose animals vary more than the other's can give a small p too. The window says so in one line.
- **Table and test can differ:** a turned pair's table numbers can differ slightly from the matrix and the test, which read name order. The window and the CSV header say so; p cannot be recomputed exactly from a CSV whose rows across groups were turned.
- **Repeated work:** the worker reads each animal again when it restarts after Stop.
- **Names after Open:** the names typed for two-file use are lost after an Open from the folder, and must be typed again.
