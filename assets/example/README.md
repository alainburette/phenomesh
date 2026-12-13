# Example pair

Two whole mouse brains exported from Pleiad (Anatomy 3D, micrometres, atlas `perens_lsfm_mouse_20um:1.2`, node 8 "grey — Basic cell groups and regions"): wild type 2 (`WT_2`) and knockout 7 (`KO_7`). They are built into the app so that a new user can try every view with "Try the example" on the start screen.

The OBJ files are the exports as they were. The `scene.json` files are the exports' own, without `sample_dirs`, which named the folders of the original image data on the lab's disks.

The app unpacks them to `$XDG_DATA_HOME/phenomesh/example` (else `~/.local/share/phenomesh/example`, or `%LOCALAPPDATA%\phenomesh\example` on Windows) and opens them from there as WT and KO, so file paths, recent pairs and exports work as for any other pair.

## Licence

The two example brains (the files in this folder) are dedicated to the public domain under CC0 1.0: anyone may copy, change and use them for any purpose without asking. [LICENSE](LICENSE) has the full text. This differs from the program itself, which is under the GPL.
