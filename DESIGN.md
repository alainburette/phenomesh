---
name: Phenomesh
description: Compare two 3D surfaces of the same structure and export the figures and numbers.
colors:
  panel: "#FFFFFF"
  stripe: "#F6F7F9"
  widget: "#D9DDE3"
  widget-hover: "#C9CED6"
  face-hover: "#EEF0F4"
  hair: "#E3E5EA"
  border: "#838A96"
  border-hover: "#5E6572"
  window-edge: "#D5D8DE"
  text: "#1F2329"
  text-strong: "#0E1014"
  text-weak: "#5C6370"
  indigo: "#5442D6"
  on-indigo: "#FFFFFF"
  lavender: "#ECE9FD"
  indigo-ink: "#3A2BB0"
  link: "#4636C4"
  warn: "#94560A"
  error: "#C0271F"
  view: "#1C1C1C"
  view-widget: "#2C2C2C"
  view-border: "#707070"
  view-text: "#DCDCDC"
  view-text-weak: "#A8A8A8"
  view-selected: "#34306A"
  view-selected-ink: "#C9C2FF"
  view-warn: "#F0B450"
  view-error: "#F06969"
  tour-mark: "#FFD65A"
typography:
  title:
    fontFamily: "IBM Plex Sans SemiBold"
    fontSize: "19px"
    fontWeight: 600
  subheading:
    fontFamily: "IBM Plex Sans SemiBold"
    fontSize: "14px"
    fontWeight: 600
  body:
    fontFamily: "IBM Plex Sans"
    fontSize: "14px"
    fontWeight: 400
  caption:
    fontFamily: "IBM Plex Sans"
    fontSize: "12px"
    fontWeight: 400
  value:
    fontFamily: "IBM Plex Mono"
    fontSize: "14px"
    fontWeight: 400
rounded:
  widget: "4px"
  track: "5px"
spacing:
  segment-gap: "2px"
  inset: "8px"
  item: "8px"
  group-gap: "12px"
  window: "16px"
components:
  button:
    backgroundColor: "{colors.panel}"
    textColor: "{colors.text}"
    rounded: "{rounded.widget}"
    padding: "4px 8px"
    height: "24px"
  button-hover:
    backgroundColor: "{colors.face-hover}"
    textColor: "{colors.text-strong}"
  button-primary:
    backgroundColor: "{colors.indigo}"
    textColor: "{colors.on-indigo}"
    typography: "{typography.subheading}"
    rounded: "{rounded.widget}"
    height: "30px"
  segment-selected:
    backgroundColor: "{colors.lavender}"
    textColor: "{colors.indigo-ink}"
    rounded: "{rounded.widget}"
  view-segment-selected:
    backgroundColor: "{colors.view-selected}"
    textColor: "{colors.view-selected-ink}"
    rounded: "{rounded.widget}"
  table-row-striped:
    backgroundColor: "{colors.stripe}"
    padding: "2px 4px"
---

# Design System: Phenomesh

## Overview

**Creative North Star: "The Lightbox on the Bench"**

A researcher lays two specimens side by side and judges where they differ. Phenomesh is a white bench with a dark lightbox in the middle. The bench (the side panels, menus and dialogs) is light, quiet and dense: labels, values, switches. The lightbox (the 3D view) is dark grey. The surfaces, their colour maps and the figure annotations sit there, and the PNGs, movies and figure panels are made from it.

The look follows Pleiad, the lab's atlas-registration app, so the two read as one family. That means white chrome with hairline rules, IBM Plex Sans for words and IBM Plex Mono for numbers, one solid indigo action, and pale lavender choices outlined in indigo. Phenomesh keeps its dark view where Pleiad shows black, because the view is the figure. Changing it would change every export.

Nothing decorates. Colour on the bench means state: what is chosen, what has focus, what went wrong. Colour in the lightbox means data.

**Key Characteristics:**
- Light chrome around a dark view that never changes.
- One solid indigo element per surface, and none when nothing is primary.
- State shown by outline and brightness, never by hue alone.
- Numbers in a monospaced face, so the three fits' columns line up.

## Colors

A cool neutral bench with a single indigo, and a dark grey view with its own lighter state colours.

### Primary
- **Indigo** (#5442D6): the one primary action on a surface ("Try the example", "Open the example"). White on it is 6.7:1.
- **Indigo Ink** (#3A2BB0): the text and the outline of a selected choice on the bench. It is 4.5:1 or more on lavender and on every bench background.
- **Lavender** (#ECE9FD): the fill of a selected choice on the bench. It is too pale to mark a choice alone; Indigo Ink's outline does that.

### Neutral
- **Panel** (#FFFFFF): side panels, menus, dialogs and button faces.
- **Stripe** (#F6F7F9): every other table row, and code spans.
- **Hair** (#E3E5EA): separators and the outline of a segmented track.
- **Border** (#838A96) and **Border Hover** (#5E6572): control outlines, 3:1 or more on every bench background.
- **Widget** (#D9DDE3) and **Widget Hover** (#C9CED6): slider rails and checkbox boxes. They darken on hover.
- **Text** (#1F2329), **Text Strong** (#0E1014) and **Text Weak** (#5C6370): body, headings and hovered labels, and notes. Weak text is 4.5:1 or more on every bench background. Text Strong also draws the 2 px keyboard-focus ring on the bench; the view's ring is #F5F5F5.
- **Link** (#4636C4), **Warn** (#94560A) and **Error** (#C0271F): on the bench only.

### The view
- **View** (#1C1C1C): the 3D view's background. The exports read it, so it is fixed.
- **View Text** (#DCDCDC) and **View Text Weak** (#A8A8A8): captions and notes painted on the view.
- **View Selected** (#34306A) with **View Selected Ink** (#C9C2FF): the selected view and fit. The outline in View Selected Ink is what sets them apart from the track.
- **View Warn** (#F0B450) and **View Error** (#F06969): messages painted on the view. The bench's Warn and Error are too dark there.
- **Tour Mark** (#FFD65A): the tour's pointer, key chips and ring. On the bench the ring carries a Text Strong edge so it reads on white.

### Named Rules
**The Lightbox Rule.** The view's colours and the figure font never change for the sake of the chrome. Exports must stay byte-identical; the export probe checks this.

**The One Indigo Rule.** At most one solid indigo element per surface. Indigo Ink also outlines a selected segment, but indigo never fills a second button.

**The Not By Hue Alone Rule.** A selected segment, a keyboard focus and the tour's ring differ from what is around them by 3:1 or more in brightness, through an outline. The contrast tests in `src/app/theme.rs` and the selected-segment, focus and tour-ring tests in `src/app/mod.rs` hold this. Known exceptions, still marked mainly by colour: the chosen item in menus and lists (lavender with Indigo Ink text, 1.19:1 on white) and the slider rail (1.36:1 on white, with the exact value in the field beside it).

## Typography

**Body Font:** IBM Plex Sans, with egui's default proportional fonts as fallback for missing glyphs. It is plain and technical, and it matches Pleiad.
**Value Font:** IBM Plex Mono, for every value cell in the Numbers and Fit details tables.
**Figure Font:** egui's default proportional font, for the annotations painted into the view and the exports. It stays, under the Lightbox Rule.

### Hierarchy
- **Title** (Plex Sans SemiBold, 19 px): panel and section titles ("Numbers", "Export").
- **Subheading** (Plex Sans SemiBold, 14 px): groups inside a section ("Look", "Display", "Comparison").
- **Body** (Plex Sans, 14 px): labels, buttons and prose.
- **Caption** (Plex Sans, 12 px): notes under a control and the fit headers.
- **Value** (Plex Mono, 14 px): numbers in tables. Words in a table ("as imaged") stay in Plex Sans.

Plex Sans has taller ascenders and descenders than the Liberation Sans it replaced: its 14 px line is 18.19 px. Any change of face or size moves the pinned panel widths in `src/app/mod.rs` and can make the narrowest controls panel scroll sideways; the tests catch both.

## Layout

The layout is fixed: controls on the left (308 to 480 px, 320 by default), the view in the middle, Numbers on the right (220 to 640 px, 270 by default), and the user manual beside Numbers when open. The panels together take at most 40 % of the window.

- **Spacing:** 8 px between items and 6 px between rows; buttons are 24 px tall with 4 by 8 px padding.
- **Toolbar over the view:** the view and fit switches sit 8 px in from the view's edge, 12 px apart as groups, with 2 px between segments. They wrap to a second row when the view is narrow.
- **Fit headers:** the three headers over a table are 8 px apart, the tables' column gap, so each stays over its column.
- **Tables:** three equal columns, one per fit, with a 2 by 4 px cell margin and striped rows.
- **Dialogs and windows:** 16 px of padding; menus 8 by 6 px.

## Elevation & Depth

Flat. The bench has no shadows except where a surface floats above another.

**Shadow Vocabulary:**
- **Window** (0 8 px 24 px, rgba(16, 20, 32, 0.15)): dialogs and windows.
- **Popup** (0 4 px 14 px, rgba(16, 20, 32, 0.13)): menus and combo lists.

A modal dims everything behind it.

## Shapes

Gently rounded controls (4 px) everywhere, and 5 px around a segmented track, so the track encloses its segments. Separators and track outlines are 1 px hairlines. The tour ring is 5 px round, 3 px outside its target.

## Components

### Buttons
Plain and bordered. A white face with a Border outline and Text label; hover tints the face to Face Hover and darkens the outline. A pressed or focused button gets a 2 px Text Strong outline. On the view, buttons are dark (#2C2C2C) with a grey outline, and focus is a 2 px #F5F5F5 outline.

**Primary button:** solid Indigo with no outline, white Plex Sans SemiBold, 30 px tall. One per surface: "Try the example" on the start screen, "Open the example" in its dialog. Hover draws a 1 px ring just outside it and focus a 2 px ring, in the surface's focus colour, because a ring on the indigo itself would not show.

### Segmented controls
The view switch (Overlay, Distance, Nested, Thickness), the fit switch (Rigid, Scaled, As exported) and the folder window's Table/Matrix switch. A 5 px track outlined in Hair holds frameless segments 2 px apart. The selected segment is filled with the selection colour and outlined in its ink: lavender and Indigo Ink on the bench, View Selected and View Selected Ink on the view. While it has focus or is pressed, the focus outline replaces the ink outline.

### Fit headers
The three column headers over the Numbers and Fit details tables choose the fit too. They are one segmented track: captions right-aligned over their columns, and the chosen one lavender with an Indigo Ink outline. A fit that cannot be shown has a weak caption and no hover.

### Tables
Label on its own line, then one value per fit in Plex Mono, right-aligned, with every other row striped. Columns other than the active fit's are in Text Weak.

### Inputs
Text and number fields are white wells with a Border outline. Focus outlines them in Indigo Ink. Sliders are a Widget rail with a round handle and no trailing fill; the number field beside each slider carries the exact value.

### The tour
A dark caption card at the bottom of the view with dark Back, Pause, Next and Stop buttons, a yellow pointer, and a yellow ring with a dark edge around the control it is teaching.

## Do's and Don'ts

### Do:
- **Do** keep at most one solid Indigo (#5442D6) element on a surface.
- **Do** outline a selected segment or fit header in its ink (Indigo Ink #3A2BB0 on the bench, #C9C2FF on the view) as well as filling it.
- **Do** set numbers in IBM Plex Mono at 14 px, and words in IBM Plex Sans.
- **Do** give text painted on the view the View colours (#DCDCDC, #A8A8A8, #F0B450, #F06969), never the bench's.
- **Do** add a contrast test in `src/app/theme.rs` for any new colour pair.
- **Do** run the export probe after touching anything the view paints, and keep its output byte-identical.

### Don't:
- **Don't** change the view's background (#1C1C1C) or the figure font to match the chrome.
- **Don't** add a new state marked by hue alone; lavender on white is 1.19:1.
- **Don't** fill a second button with Indigo to make it stand out.
- **Don't** add shadows to panels or table rows; only windows and popups float.
- **Don't** use `ui.set_visuals` inside a panel: it sets the whole app's visuals. Use `*ui.visuals_mut() =` for a scoped style, as the view and the tour do.
