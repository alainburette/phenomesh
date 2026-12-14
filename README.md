# Phenomesh

Phenomesh compares two 3D shapes of the same body part, for example a brain from a wild-type mouse and one from a knockout mouse. It lines the second shape up with the first, shows where they differ, and measures by how much.

**Download the latest version for [Linux](https://github.com/alainburette/phenomesh/releases/latest/download/Phenomesh-x86_64.AppImage), [macOS](https://github.com/alainburette/phenomesh/releases/latest/download/Phenomesh-macos-universal.dmg) or [Windows](https://github.com/alainburette/phenomesh/releases/latest/download/Phenomesh-windows-x86_64.zip).** [Install](#install) says how to open it.

![Two mouse brains compared in the Nested view](docs/images/nested-wt-ko.png)

*The example pair, a wild-type (WT) and a knockout (KO) mouse brain, in the Nested view after a rigid fit. Blue marks where WT lies outside KO, orange where KO lies outside WT, and grey where the two meet.*

## What it is for

Segmentation tools turn a scan into a surface. Phenomesh takes two such surfaces and answers simple questions about them. Is one larger? Where do they differ in shape, and by how much?

- It reads STL files, for example from Voxide, and OBJ files, for example from Pleiad.
- It lines the two surfaces up in one of three ways. A rigid fit keeps size differences, a scaled fit removes them, and "as exported" moves nothing.
- It shows the result in four views: both surfaces overlaid, a distance map, which surface is on the outside, and wall thickness.
- It measures the gap between the surfaces and how much they overlap (mean surface distance, Hausdorff distance and Dice).
- It saves pictures, a figure panel, a turning movie, the numbers as a CSV file and the aligned meshes.
- It compares a whole folder of animals and tests whether two groups differ.

## Download

Click the file for your computer. The links always give the latest version. Older versions, and a `.sha256` checksum for each file, are on the [Releases page](https://github.com/alainburette/phenomesh/releases).

| System | File | Runs on |
|---|---|---|
| Linux | [Phenomesh-x86_64.AppImage](https://github.com/alainburette/phenomesh/releases/latest/download/Phenomesh-x86_64.AppImage) | Ubuntu 22.04 or newer, or another 64-bit Linux of the same age |
| macOS | [Phenomesh-macos-universal.dmg](https://github.com/alainburette/phenomesh/releases/latest/download/Phenomesh-macos-universal.dmg) | macOS 11 or newer, on Apple silicon and Intel Macs |
| Windows | [Phenomesh-windows-x86_64.zip](https://github.com/alainburette/phenomesh/releases/latest/download/Phenomesh-windows-x86_64.zip) | 64-bit Windows 10 or 11 |

Phenomesh draws its 3D view with the graphics card. On Linux, make sure the graphics driver is installed.

## Install

**Linux.** Make the file executable, then open it.

```sh
chmod +x Phenomesh-x86_64.AppImage
./Phenomesh-x86_64.AppImage
```

**macOS.** Open the disk image and drag Phenomesh into Applications. The app is not signed by Apple, so macOS blocks it the first time. Right-click the app and choose **Open**. On recent macOS, open **System Settings**, then **Privacy & Security**, and click **Open Anyway**. You can also run this once in a terminal.

```sh
xattr -dr com.apple.quarantine /Applications/Phenomesh.app
```

**Windows.** Unzip the file and double-click `Phenomesh.exe`. If Windows says it protected your PC, click **More info**, then **Run anyway**.

**From source.** Install [Rust](https://rustup.rs) and a C++ compiler: `build-essential` on Ubuntu, the Xcode command line tools on macOS, or the Visual Studio C++ build tools on Windows. Then run this in the repository folder. Rustup fetches the right Rust version by itself.

```sh
cargo run --release
```

## Use

1. Start Phenomesh and click **Try the example**. Two mouse brains open, named WT and KO, so you can try every step without your own files.
2. To use your own files, click **Open…** under **Surface 1** and choose the reference, for example the wild type. Then do the same under **Surface 2** for the shape to compare with it. You can also drag both files onto the window.
3. Pick a view above the picture (**Overlay**, **Distance**, **Nested** or **Thickness**) and a fit (**Rigid**, **Scaled** or **As exported**). Drag to turn the picture and scroll to zoom.
4. Read the **Numbers** panel on the right. It starts with a summary in plain words.
5. Save what you need with the buttons at the bottom left.

To compare many animals, click **Compare a folder…**, then put each animal in **Group 1** or **Group 2**.

The [user manual](docs/manual.md) explains every step. Phenomesh shows the same manual: press F1, or open **Help** and click **User manual…**. To see a short tour first, click **Watch a demo** on the start screen.

## Example data

The example brains come from Pleiad and are built into the app. [assets/example/README.md](assets/example/README.md) says where they come from.

## How to cite

If you use Phenomesh in published work, cite it by its Research Resource Identifier, [RRID:SCR_029455](https://scicrunch.org/resolver/RRID:SCR_029455), and give the version you used. Each CSV file Phenomesh saves begins with its version, for example `# phenomesh 0.3.0`.

## Licence

Phenomesh is free software. Copyright (C) 2026 Alain Burette.

You may share and change it under the terms of the GNU General Public License, version 3 or any later version. Phenomesh comes with no warranty. [LICENSE](LICENSE) has the full text.

The two example brains in [assets/example](assets/example) are in the public domain under CC0 1.0, as [their LICENSE](assets/example/LICENSE) says.

Phenomesh contains fonts and program libraries written by other people. [THIRD-PARTY-LICENSES.html](THIRD-PARTY-LICENSES.html) lists them with their licences, and the same file comes with each download.
