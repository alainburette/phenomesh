# Phenomesh: domain and architecture vocabulary

Words used in the code, commits and reviews. Product principles are in `PRODUCT.md`; decisions in `docs/adr/`.

## Domain

- **Surface 1 / Surface 2**: the two objects compared. Surface 1 is the reference; Surface 2 is aligned onto it, and signs and ratios read from 1 to 2. Each is a mesh loaded from STL or OBJ, optionally a region of a Pleiad scene. In code and in the settings and setups files they are still `wt` and `ko` (the lab's first use, wild type and knockout); in this file WT means Surface 1 and KO means Surface 2.
- **Surface names**: what the user calls the two surfaces (default "Surface 1" and "Surface 2"), kept in the settings file. Labels, figure tiles, captions and the CSV header use them; CSV row names stay `s1_…` and `s2_…`. Owned by `app/names.rs`.
- **Role**: which of the two an object is (Surface 1 or Surface 2; `Role::Wt` or `Role::Ko`).
- **Fit**: how KO is placed on WT before comparing. *Rigid* keeps size differences; *Scaled* also matches size, so it compares shape only; *As exported* keeps the files' own coordinates.
- **Nudge**: a hand-made rotation and shift added on top of a fit.
- **Voxel size**: the grid spacing used for Dice, Jaccard and the nested surfaces.
- **Voxel rule**: the default voxel (an eighth of WT's mean wall thickness), its range (half to four default voxels), and when it is too coarse (over a fifth of the wall). Owned by `grid.rs`.
- **Comparison grid**: the grid a comparison voxelizes on, covering WT and KO as the pose moves it. The voxel pre-check and the comparison take it from the same function.
- **View**: what the 3D view shows: Overlay, Distance, Nested or Thickness.

## Derived results

- **Chain**: the module that owns the inputs and the results derived from them, and decides what runs next.
- **Stage**: one link of the chain (load, align, compare, nested, strands, crosses, smoothing), run as one job kind.
- **Stage key**: the inputs a stage's result was computed from. A result is current only while its key matches the current inputs.
- **Live / settled input**: an edit as shown at once, versus the same edit after its debounce. Stage keys read settled inputs.
- **Demand**: whether the current view needs a stage at all (Nested view shown, crosses shown, smoothing on).
- **Compared pair**: WT and KO on screen with the active fit and the comparisons of them. The views other than Overlay, the exports and the setups need it.
- **Stale**: why the results shown are not current: an edit settling, a stage running (and whether the numbers wait on it), or the last compare failed.
- **Failed key**: a stage key whose job failed. It is not retried until the key changes.
- **Runner**: the seam that runs stage work. Its adapters are the thread runner (production) and the stepped runner (tests).
- **Source token**: the identity of what a GPU layer was uploaded from. The renderer uses it to decide whether to upload again.
- **Shown scene**: what the 3D view draws for the chain's results and the look: the layers, strands, background and colour bar of a frame, and what the scene renderer must hold to draw them. The view and the PNG exports take their frame from it, and it alone makes the source tokens. Owned by `shown.rs`.
- **Union surface**: the union of WT and KO as measured: its mesh, the vertex normals and each vertex's owner (WT, KO or shared), always one of each per vertex. Glyph seeds and owner cleaning take only this. Its **smoothed union** (smoothed positions and normals, with the same owners) is for drawing and the cross marks, and never reaches a measurement. Owned by `nested.rs`, which also owns the max trace arc that the look's max gap range is capped to match.
- **Scalar selection**: which scalar field the Distance or Thickness view paints, on which object. Its default colour range is worked out when first read and kept while the selection and the compared pair hold.

## Look

- **Look**: every display option that a setup or the settings file brings back. It excludes the fit and the camera, which are scene state.
- **Look option**: one field of the look.
- **Base**: a scene measurement that a size is a multiple of (voxel, WT wall thickness, WT extent, distance extent).
- **Raw value**: what the user last set, before it is resolved.
- **Resolve**: turn a raw value into the length in use: its default if auto, then clamped to its range.
- **Range**: the allowed span of a look option for the current bases. The slider shows exactly this span.
- **Setup library**: the named setups kept in `setups.json` and their bookkeeping: the picked setup (always one in the list), the new-name and rename drafts, the question awaiting an answer, the status line, and writing the file with a backup. It needs no scene; capturing and applying a setup stay on the app and hand it values. Owned by `setup_library.rs`.

## Export

- **Export kind**: 3D view PNG, figure panel PNG, numbers CSV, or meshes STL.
- **Readiness**: whether an export kind can be saved now. Not ready always comes with a refusal.
- **Refusal**: the one-line reason an export is greyed out.
- **Figure plan**: everything a PNG export is drawn from apart from the renderer's state: the 3D view, plus the WT and KO tiles for the figure panel. The same plan at the same renderer version gives the same pixels.
- **Viewfinder**: the frame on the 3D view that shows exactly what a fixed-size PNG will contain.
- **Settle**: how long a change must hold still before the figure preview is redrawn.

## Architecture words

As in the improve-codebase-architecture skill: **module**, **interface**, **implementation**, **depth**, **seam**, **adapter**, **leverage**, **locality**. Say "seam", not "boundary".
