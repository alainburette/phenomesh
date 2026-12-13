# 3. Deepen the look first, exporting second, the derived-results chain last

Date: 2026-12-07. Status: accepted.

## Context
An architecture review found three deepening opportunities in `src/app/mod.rs`: the look and slider ranges, exporting, and the chain of derived results (with the GPU record and the `jobs.rs` split).

## Decision
Do them in that order, each on its own branch, with all checks passing after every commit. The chain is the largest and riskiest, and it is easier once the other two have moved code out of `mod.rs`.
