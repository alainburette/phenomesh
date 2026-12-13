# Phenomesh user manual

Phenomesh compares two 3D shapes of the same body part, for example a brain region from a normal mouse and from a mutant mouse. It lines the second shape up with the first and shows where they differ. You can save the result as pictures and numbers.

Phenomesh calls each shape a surface. The first one, **Surface 1**, is the reference. The second one, **Surface 2**, is lined up with it.

## Try the example first

1. Start Phenomesh.
2. Click **Try the example**.

Two mouse brains open, named WT and KO. You can try every step in this manual on them. When your own surfaces are open, the example is under **Other files**, and Phenomesh asks before it takes their place.

To see a tour of about a minute and a half first, click **Watch a demo** on the start screen, or open **Help** and click **Watch a demo…**. On the example, a pointer shows the views, the fits, the camera, the numbers and the saving buttons, with a line of text for each.

Under that text, **Back**, **Pause**, **Next** and **Stop** steer the tour. The left and right arrow keys go back and forward, and Space pauses. A click anywhere else, or any other key, stops it.

If your own surfaces are open, the tour sets them aside and brings them back when it ends, with their names, fit and settings as they were.

## Open your own two files

Phenomesh reads STL files and OBJ files. If an OBJ file holds several regions, Phenomesh asks which one to open.

1. Under **Surface 1**, click **Open…** and choose your reference file, for example the normal animal.
2. Under **Surface 2**, click **Open…** and choose the file to compare with it.

On most systems you can also drag both files onto the window. Phenomesh then tells you which file became Surface 1. If the wrong file is the reference, click **Swap 1 and 2**.

To rename a surface, type in its name box. The names appear on your pictures and in your saved numbers.

Open **Units** and choose the unit of your files. The unit only changes the labels.

## Look at the differences

The buttons above the picture choose what you see.

- **Overlay** shows both surfaces together, each in its own colour.
- **Distance** colours one surface by how far it lies from the other. The colour bar says which colour means outside and which means inside.
- **Nested** shows which surface is on the outside at each place. Small crosses mark those places too, so the picture reads without its colours. Under **Style**, **See-through** makes the outside clear, so you can see where one surface lies inside the other.
- **Thickness** colours a surface by how thick its wall is.

Drag to turn the picture. Drag with the right mouse button to move it. Scroll to zoom. The keyboard does the same: the arrow keys turn the picture, and + and - zoom.

When two surfaces open, they fill the picture. After you turn or move them, open **Camera** and click **Fit to view** to fill the picture again from where you are looking. **Reset view** also turns the picture back to where it started.

The controls on the left change how the current view looks. Point at any control to read what it does.

## Choose how the surfaces are lined up

Three buttons beside the view buttons choose the fit.

- **Rigid** turns and moves Surface 2 onto Surface 1 and keeps its size. Start here, because a difference in size stays visible.
- **Scaled** also resizes Surface 2 to match Surface 1. What remains is a difference in shape.
- **As exported** moves nothing. Use it when your files are already lined up, for example files from the same atlas.

Every picture and every number says which fit it used. Under **Alignment**, on the left, Phenomesh says which fit is shown and by how much the Scaled fit resizes Surface 2.

## Read the numbers

The **Numbers** panel on the right starts with a summary in plain words. The table under it has one column for each fit. These three rows tell you the most.

- **Mean surface distance (ASSD)** is the average gap between the two surfaces.
- **Hausdorff** is the largest gap anywhere.
- **Dice** is how much the two shapes overlap. A value of 1 means they match, and 0 means they share nothing.

Point at the name of any row to read what the number means.

**Largest differences** lists the five places where the surfaces lie farthest apart, measured on the surface that the Distance view colours. Click a row to turn the picture to that place.

## Save pictures and numbers

The save buttons are at the bottom left.

- **Save 3D view…** saves the picture as a PNG image.
- **Save figure panel…** saves a larger picture. Panels A and B show each surface alone, and panel C shows the comparison.
- **Save movie…** saves a video of the two surfaces turning once all the way round. The surfaces turn about their own middle and stay in view, however you have moved or zoomed the 3D view. The video is an MP4 file, which plays on a phone, in a web browser, in an email or on a slide. It is no larger than 1280 pixels, so the file stays small.
- **Save numbers…** saves every number as a CSV file, which opens in a spreadsheet.
- **Save meshes…** saves three STL files: Surface 2 as lined up, the part that both surfaces share, and the two joined together.

Under **Export** you choose the size and the background of the pictures and the movie. **Movie turn** sets how long the movie takes to turn once: 3, 6 or 12 seconds. A slow turn gives a room time to read the colours.

When you choose a fixed size, click **Frame** to see what the picture will include. In a very small picture the labels may cover the surfaces. The line above the save buttons tells you when.

To make the same picture again later, save a setup. Open **Setups**, type a name, and click **Save as new**. Later, pick the setup and click **Apply**.

## Compare several animals

One pair tells you about two animals. To learn about a group, compare several animals.

1. Put all the files in one folder, or give each animal a subfolder with one file in it.
2. Click **Compare a folder…** and choose that folder. When two surfaces are open, the button is under **Other files**.
3. Wait while Phenomesh compares every animal with every other animal.
4. Open **Groups** and click each animal to put it in **Group 1** or **Group 2**.

The window now tests whether animals from different groups differ more than animals from the same group. It shows the result as a p value. A small p value means that a difference this large would be unusual if the groups were the same. Each group needs at least two animals.

**Table** lists every pair, and **Matrix** shows all pairs as a coloured grid. Click **Open** on a row to see that pair in the main window. Click **Save CSV…** to save the pairs.

## Keys

<!-- app: hidden -->
On a Mac, press Cmd where this table says Ctrl, and Option where it says Alt.

<!-- app: mac only -->
On a Mac laptop, hold Fn while you press F1.

| Key | What it does |
|---|---|
| 1, 2, 3, 4 | Show Overlay, Distance, Nested, or Thickness |
| Alt+1, Alt+2, Alt+3 | Choose Rigid, Scaled, or As exported |
| R | Reset the camera |
| F | Show or hide the picture frame |
| N | Show or hide Numbers |
| C | Show or hide the controls |
| Shift+S | Swap the two surfaces |
| Ctrl+O | Open Surface 1 |
| Ctrl+Shift+O | Open Surface 2 |
| Ctrl+E | Save the 3D view |
| Ctrl+Shift+E | Save the figure panel |
| Ctrl+Shift+G | Save the movie |
| Ctrl+Shift+C | Save the numbers |
| Ctrl+Shift+M | Save the meshes |
| F1 | Show or hide this manual |

The arrow keys turn the 3D view. Hold Shift to turn it by less. Hold Alt, or Option on a Mac, and the arrow keys move it. The + and - keys zoom in and out.

## More help

To read this manual in Phenomesh, open **Help** and click **User manual…**, or press F1. Before any surface is open, click **User manual** on the start screen. The manual opens in a panel on the right and stays open while you work. Click **Contents** to go to a section, and drag the panel's left edge to make it wider or narrower. In a small window, Numbers makes way for the manual and comes back when you close it.

In **Help**, click **How Phenomesh compares…** to read how Phenomesh prepares, lines up, and measures the surfaces. **Help** also lists the mouse actions and the keys.

## Licence

Phenomesh is free software. Copyright (C) 2026 Alain Burette. You may share and change it under the terms of the GNU General Public License, version 3 or any later version. Phenomesh comes with no warranty.

The two example brains that "Try the example" opens are in the public domain under CC0 1.0: you may use them for any purpose.

Phenomesh contains fonts and program libraries written by other people. The file THIRD-PARTY-LICENSES.html lists them with their licences. It comes with each download and with the source code.
