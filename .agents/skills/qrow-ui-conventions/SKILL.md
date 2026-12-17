---
name: qrow-ui-conventions
description: Qrow's own UI decisions, consistency rules, known UI bug classes, and the verification steps for UI changes. Read before designing, changing, or reviewing any Qrow screen, toolbar, tab strip, grid, tooltip, empty state, or default (fonts, alignment, density), and before acting on a screenshot note from the owner. Use together with gpui-kit-design-guides; where they conflict, this skill wins for Qrow.
---

# Qrow UI Conventions

These rules come from the owner's decisions and from bugs that came back more
than once. They add Qrow-specific choices to the GPUI Kit Design Guides
(`gpui-kit-design-guides`). When the two disagree, follow this skill.

## One Dark reference

Read [brand.json](../../../assets/brand.json) for One Dark colors, default
fonts, sizes, and grid alignment. Compare the result with the
[native screenshots](../../../assets/screenshots/one-dark/README.md).
Use semantic roles from `cx.theme()` in the app so that other themes work.
When a default changes, check the source files listed in the JSON and update
the reference in the same change.

## Owner decisions

Do not propose changes that undo these. Ask the owner first if a task seems to
need it.

- **Roomy, not dense.** Keep result grid rows tall. Do not reduce row height
  or padding to fit more data.
- **Minimal empty states.** A short title and one line of description. No
  suggested prompts, examples, or filler.
- **Say it once.** Show a fact in one place. The tab's connection lives in the
  status bar, so it does not repeat next to **Run**.
- **Icons, not a second row.** When controls do not fit, collapse them to
  icon-only buttons with a tooltip that names the control and its current
  value. Never wrap a toolbar or composer onto a second row.
- **Default fonts.** IBM Plex Sans for the interface and assistant
  conversations. JetBrains Mono, with ligatures, for the editor, Logs, and code.
- **Grid alignment.** All column headers are left-aligned. In the standard
  result layout, only numeric cell values are right-aligned, with tabular
  digits. In the transposed layout, all values are left-aligned, next to
  their column names.
- **Selected tab.** The selected query tab grows to show its full title.
- **No dot separators.** Do not join parts of a line with a middle dot (·),
  a bullet, or a similar character. There is almost always a better
  structure:
  - Counts and short facts in a bar: one neutral tag (chip) for each fact,
    as in the Result toolbar and the chart controls bar.
  - A name and its detail: text hierarchy and a gap. Show the name in the
    foreground color or in medium weight, and the detail in muted text, as
    on the query reference chips in the assistant.
  - Different kinds of information: separate lines, for example a title
    with status and details below it in a tooltip.
  - A qualified name: its own syntax in the code font (`schema.table`), or
    object icons.
  - A part that repeats what the user typed or sees near it: remove it.

  An accessible label that joins parts can use a comma. Known gap: some
  sign-in status text, the assistant tool previews, and the mention labels
  still use dots.
- **Settings controls end at the right.** In Settings and the connection
  editor, every control ends at the right edge of its row, so switches line
  up with dropdowns and steppers.

## Consistency rules

Peer surfaces must look and behave the same.

- **Toolbars.** The Logs, Result, and Activity toolbars have the same height.
  Counts are tags (chips), also in the chart controls bar. Use
  `ResultSummary::neutral_tag`. Actions are icon buttons with tooltips.
- **Tooltips.** All tooltips have one look. The title has regular weight.
  The title has medium weight only when secondary lines (status, detail, or
  metadata) are below it. Status and details always go below the title. The
  right side of the title is only for the keyboard shortcut. A command with a
  shortcut shows it there. Use `StatusTooltip` for a shortcut or for
  secondary lines, and the plain GPUI Kit tooltip for other tooltips.
- **Tooltip names.** The tooltip of an icon-only button is equal to its
  accessible name. An accessible name can add the item name when many
  buttons are the same, for example "Close Query 1" for "Close tab". Use
  sentence case. Name the action and its object, for example "Copy code" and
  "Maximize assistant", not only "Copy". Do not put an ellipsis in a tooltip.
- **Cut text.** Text cut with an ellipsis shows its full text in a tooltip on
  hover. Use the same tooltip, delay, and "only when cut" check everywhere, and
  measure in the font weight that is drawn. Tooltips that also show state (for
  example a tab's connection status) show on every item, including the
  selected one.
- **Cut content at a scroll edge.** Fade the content into the background of
  each row (stripes, hover, and selection included), not into one flat color.
  Show an edge cue on each side that has hidden content, and only there.
  Lines and borders stay unbroken under the fade.
- **Selection stays visible.** After any change that is not a manual scroll
  (resize, panel toggle, rename, add, close, select), scroll the selected item
  fully into view.
- **Backgrounds reach the edge.** Row backgrounds, tints, and separators run
  the full width of their container. Only content keeps clear of a scrollbar.
- **Toasts.** Build every toast with `src/ui/toast.rs`. Each toast has a type
  icon (success, info, warning, or error) and a bold title that names the
  event, for example "Could not save SQL file". Details go on the lines
  below the title. Actions go on a row below the text, aligned left with
  it. A toast shows only text that Qrow writes: the error of a database,
  the system, or a library goes to Activity, and the toast has **Show
  activity**. The space below the buttons equals the space above the
  title. Toasts hide after 5 seconds. Only toasts
  about a background export stay until the user closes them. Toasts start
  below the query tabs.
- **Buttons, not links.** An action is a button, also in a status line or a
  footer. Do not use link buttons. A button in a bar has the same space
  above, below, and at its outer edge.
- **Footers line up with their rows.** The icon and the text of a footer or
  status line start at the same x as the icons and the text of the rows
  above it. A name in such a line uses the code font without a chip, so
  the text does not move to the right.
- **Status dots, not spinners.** A status line shows its state with a dot
  from `src/ui/status_dot.rs`, with the colors of the connection dots: blue
  for work in progress, yellow for attention, red for an error. Do not mix
  a spinner or an icon with these dots. Known gap: the catalog tree still
  shows a spinner while a schema or table loads.

## Known UI bug classes

Check each one when you change a layout, a strip, a grid, or a tooltip.

1. **Empty bands from reserved space.** Space reserved for a scrollbar, for
   snapping, or for a cover shows as an empty band when nothing fills it.
   Reserve space only when it is in use.
2. **Orphan controls.** A cut item must not leave a lone control (a close
   button or a status dot) or a blank block. Hide its controls, and pin its
   label to the visible edge.
3. **Stale layout after a size change.** Anything that measures its bounds
   (visible columns, fit checks, badges) must recompute and redraw when the
   size changes, not only on hover.
4. **Stuck tooltips.** Tooltips hide on mouse-out, scroll, resize, key press,
   and when their owner is hidden or removed.
5. **Scroll past the end.** A scroll area stops at its last content. Do not add
   a spacer so the last section can reach the top.
6. **Different path for the active item.** The selected or active state often
   renders through a separate branch. Test the selected item for every hover,
   tooltip, and focus behavior.
7. **Fragments at edges.** No title fragment or partial control at a scroll
   edge. Snap to item boundaries, or fade the partial item.

## Verify a UI change

Follow [Check the native UI](../../../docs/development.md#check-the-native-ui)
in the development docs. In addition:

- Check in the release demo, in the dark and the light theme, at 1280 and 900
  points wide, with the Assistant open and closed.
- For strips and grids, sweep at least five widths, and check the start, the
  middle, and the end of the scroll range.
- Capture the states a static screenshot misses: hover, keyboard focus,
  selection, validation errors, and long non-Latin text (for example
  Cyrillic titles).
- Write a UI test that fails without the fix for each UI regression. Painted
  pixels cannot be read in tests, so check colors and fades on screen and say
  so in the report.
- Before you call a test failure unrelated, compare with the CI history of
  `main`.

## Act on a screenshot note

- Change only what the note names. Plural words in the note cover the whole
  group, not only the item the arrow points to.
- Keep every earlier owner decision intact. Check the list above first.
- Record each change to vendored GPUI Kit code in its `QROW-PATCH.md`.
