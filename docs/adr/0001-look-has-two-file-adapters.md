# 1. The look is one in-memory value with two file adapters

Date: 2026-12-07. Status: accepted.

## Context
The same look options are copied by hand between the app and the settings file, and between the app and setups. Both files have tests that pin the bytes a re-save writes, and they differ: key order, how "auto" is written, and how opacity is stored.

## Decision
The app holds one `Look` value. The settings file and the setups file stay two separate formats, and each converts to and from `Look`. Each adapter names every look option, so adding one does not compile until both files handle it. One shared serde type was rejected because it cannot reproduce the pinned bytes.

## Consequences
A new look option is defined once and handled in two adapters the compiler checks. Old files keep loading byte for byte.
