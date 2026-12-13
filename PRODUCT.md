# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

Phenomesh is a native Rust desktop app (eframe/egui 0.34 + wgpu 29), not a web page. `web` is the closest of Impeccable's values: egui draws its own widgets in one design language on every OS, with mouse and keyboard, and follows neither Apple's nor Google's platform conventions. Impeccable's detector reads web markup, so it does not apply here. Built and run on Linux and macOS (Metal instead of Vulkan). Windows is built too (Vulkan, else Direct3D 12); how it runs on a PC has yet to be confirmed.

## Users

- **Primary today:** the author, a neuroscience researcher, comparing the same anatomical structure from a wild-type (WT) and a knockout (KO) animal. The structures are segmented in Voxide from cleared-tissue light-sheet volumes (STL), or exported from Pleiad as atlas regions (OBJ plus `scene.json`).
- **Intended audience:** wider than the lab. Collaborators, and eventually public users, for example alongside a methods paper. They will run Phenomesh on their own WT/KO pairs without the author's context, so the app has to explain itself.
- **The job:** find out where, and by how much, the KO structure differs from WT. Often the phenotype isn't known in advance: overall size, local shape or sheet thickness are all candidates. Then turn what was found into figures and numbers.

## Product Purpose

Phenomesh aligns one surface (Surface 2, for example a KO) onto a reference (Surface 1, for example a WT) and shows every kind of difference without hiding any of them:

- an overlay of the two surfaces;
- a signed-distance heat map with contour lines;
- nested surfaces (intersection opaque, union translucent, coloured by which animal is on the outside, with glyphs);
- a sheet-thickness map;
- a numbers panel that is always visible.

Exploring on screen and exporting figures are equally important (confirmed). Success means the user finds the phenotype and can show it in an exported figure or CSV that a reader can trust.

## Positioning

General mesh tools (ParaView, MeshLab, CloudCompare) can compare two surfaces, but they leave the experimental logic to the user. Phenomesh is built around one reference surface and one surface aligned onto it:

- **Rigid by default.** The rigid fit keeps a size phenotype visible. A scaled fit is offered, and an "As exported" fit keeps atlas-registered coordinates.
- **Every number carries its conditions.** Each metric names its fit and voxel size, so its context can't be lost.
- **Built-in nested-surface view.** It follows Figure 6 of UNC tech report 04-029 (Taylor et al., ImageSurfer 2.0).
- **Reads the lab's own exports directly.** It opens Voxide and Pleiad files.

## Operating Context

- **Inputs:**
  - Two files, Surface 1 (the reference) and Surface 2, each one whole object covering the same anatomy. The user names each surface in the app (WT and KO, control and mutant, left and right); the names appear on screen, on figures and in the CSV header. CSV row names stay fixed (`s1_…`, `s2_…`) so scripts read every pair the same way. They are opened from in-app file dialogs, with no command-line loading.
  - STL from Voxide is made with surface nets. It may be open at the volume border, and may have small holes and non-manifold edges.
  - OBJ with `scene.json` from Pleiad, in atlas space, in micrometres.
- **Units:** the user chooses them (default µm). They only change labels.
- **Typical meshes:** about 170k triangles. The example is a thin sheet about 40–50 units thick inside a 2300 × 3300 × 2700 extent.
- **Several animals:** "Compare a folder…" (or dropping a folder) compares every pair of animals in it, one subfolder per animal, under the Rigid fit and on one voxel. The user puts animals in two groups. The window then gives within- and between-group averages, a PERMANOVA test, a sortable table, and a matrix (also as PNG). Any pair opens in the main view, and the pairs save as one CSV. See ADRs 0005 and 0006.
- **Outputs:** annotated PNG figures of the 3D view (dark or white background), CSV of metrics, STL of the aligned Surface 2, intersection and union, and the folder-comparison CSV.
- **Saved state:** named setups (`setups.json`) and settings (`~/.config/phenomesh/`, or `%APPDATA%\phenomesh\` on Windows) hold the look so a figure can be remade later.
- **Background work:** heavy steps run on worker threads, and the window never blocks: loading, alignment, voxel grids, nested surfaces, thickness.

## Capabilities and Constraints

- **Alignment:**
  - fits: Rigid (the default), Scaled (one uniform scale) and As exported;
  - manual nudges, plus "Refine from here" and "Reset".
- **Views:** Overlay, Distance, Nested and Thickness, with sliders for opacity, colour range, contour spacing, glyphs and grid resolution.
- **Memory:** every grid and buffer is sized and capped before it is allocated. A runaway allocation once killed a whole desktop session.
- **Out of scope (non-goals):**
  - group statistics beyond the folder comparison's one test: no pooled means with error bars and no group inferred from names; every view in the main window is one surface against one other;
  - deformable, mirrored or non-uniform registration;
  - editing meshes;
  - command-line processing (the folder comparison runs inside the app);
  - image volumes.
- **Terminology:** Surface 1, Surface 2 (named by the user), fit, nudge, overlay, distance, nested surfaces, intersection, union, ownership, glyphs, thickness, setup, voxel size, Dice, Jaccard.
- **Licence and distribution (decided 2026-12-12):**
  - free software under the GNU General Public License, version 3 or any later version, copyright Alain Burette;
  - the source goes on GitHub, and each release offers a Linux AppImage, a macOS disk image and a Windows zip, built by the scripts in `scripts/` and by `.github/workflows/release.yml`;
  - every download carries `LICENSE` and `THIRD-PARTY-LICENSES.html`;
  - the movie encoder (OpenH264) stays compiled in.
- **Undecided:**
  - signing: the Mac build is not notarized and the Windows build is not signed, so both systems warn on the first start.

## Brand Commitments

- **Name:** Phenomesh (renamed from "Compare Objects" on 2026-12-05). The binary and app ID are `phenomesh`.
- **Voice:** plain and factual. The app says what it computed, under which fit and at what resolution, and states the limits of a metric in one line rather than overselling it. For example, Dice falls toward zero for a thin sheet with a small offset.
- **Icon:** a faceted blue donut with white glaze on a dark tile (2026-12-09), drawn by `packaging/icon/icon.py`.

## Evidence on Hand

- The built-in example pair in `assets/example/`: two whole mouse brains from Pleiad.
- Lab meshes for the example tests, kept outside the repository: an STL of one object, a second STL to compare with it, and a multi-region Pleiad export. `scripts/run-example-tests.sh` says how to name them.
- Decisions in `docs/adr/`.
- There are no publications, users, testimonials or benchmarks yet. Future work must not invent any.

## Product Principles

1. **Never hide a phenotype.** Defaults keep differences visible: rigid fit, and the active fit named on screen and in every export. Any transform that removes a difference must say so.
2. **Numbers carry their conditions.** Every metric names its fit and grid resolution, and states its limits where they bite.
3. **What you see is what you export.** A figure reproduces the on-screen comparison, and setups let it be made again.
4. **Explain to a newcomer, stay fast for the expert.** Outside users arrive without the author's context, while the author's own workflow must not slow down.
5. **Never freeze, never run away.** Work happens in the background, and memory is bounded before allocation.

## Accessibility & Inclusion

The user set no specific requirement beyond good defaults. The app already uses colour-blind-safe defaults for the two surfaces (blue and orange) and perceptually uniform colour maps. Keep those as the floor.
