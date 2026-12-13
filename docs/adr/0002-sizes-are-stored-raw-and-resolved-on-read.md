# 2. Sizes are stored raw, resolved when read, and kept relative to the object

Date: 2026-12-07. Status: accepted.

## Context
Slider ranges depend on the voxel size and the objects' size, which change after a value is set. Each use site clamped again, and they disagreed: glyph spacing had no upper bound when drawn but was capped at 40 voxels when a setup was applied. So halving the voxel drew glyphs at 80 voxels, and a saved setup brought them back at 40. Settings load before any mesh exists, and remembered cross sizes were absolute lengths, so they came out oversized on small regions.

## Decision
- The look stores the raw value the user set. One range table resolves it when read: its default if auto, then clamped to the range for the current bases. Sliders, setups and drawing all use that table.
- Glyph spacing is always capped at 40 voxels, whatever the voxel size.
- Cross size and spacing are remembered relative to the object, in settings as in setups, so crosses look the same on a small region and a large one.

## Consequences
A setup saved and applied again gives back the same picture. Halving the voxel can make glyphs denser than before. Settings written before this, with absolute cross sizes, must still load. They load with automatic crosses: a length cannot become a multiple before a pair is loaded, so the old keys are ignored and dropped at the next save.
