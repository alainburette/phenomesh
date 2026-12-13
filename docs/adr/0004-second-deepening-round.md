# 4. Second deepening round: voxel rules, readiness, the shown scene, setups, the union surface

Date: 2026-12-09. Status: accepted.

## Context
After ADR 0003's three refactors, a second architecture review found five more deepening opportunities: the voxel and grid rules (written in both `grid.rs` and the app), readiness predicates rewritten at each use, the shown scene assembled by hand for the view and for the PNG, the setups library living on `CompareApp`, and the nested pipeline's parallel position, normal and owner arrays.

## Decision
Do them in that order, each on its own branch stacked on the last, with all checks passing after every commit and the example tests after the voxel and nested ones. The voxel rules go first because they are closest to the published numbers. Readiness comes before the shown scene, which uses it.

No refactor may change a number. Where two copies of a rule differ slightly, the difference is kept as a named case unless a test shows it is dead. The grid a comparison uses stays the one `compare_fit` builds today; the pre-check moves onto it, not the reverse.

## Consequences
Each refactor lands with tests rewritten against its new interface, not deleted.
