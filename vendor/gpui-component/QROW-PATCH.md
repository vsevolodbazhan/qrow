# GPUI Component patch

This directory contains the `gpui-component` 0.6.6 crate from crates.io. The
source has an Apache 2.0 license. See `LICENSE-APACHE`.

Qrow changes these files:

- `src/theme/registry.rs` reloads the active theme only when its configuration
  changes. This keeps the interface scale when Settings loads other themes.

- `src/input/input.rs` and `src/input/editor.rs`: `context_menu_with_capabilities`
  passes the current selection and edit state to a custom context menu.
  The input entity is borrowed during the callback, so the callback cannot
  read that entity. The editor uses this snapshot for Format SQL and the
  clipboard commands. The Qrow UI test checks the callback after a right-click.
- `src/form/form.rs`: forms apply caller styles after their default styles.
  The export form uses a 16-point gap between columns.

- `src/input/input.rs`: disabled inputs do not register a focusable frame.
  Before, clicking a disabled input moved keyboard focus to its frame.
  The sign-in UI and E2E tests check that the locked account field cannot
  receive keyboard focus.
- `src/input/clear_button.rs` and `locales/ui.yml`: the clear button of an
  input, a Select, and a Combobox has the accessibility label and the tooltip
  "Clear". Before, it was an icon without a name. The Connections search UI
  test clicks it by this label.
- `src/input/mod.rs`: exports `EMPHASIS_OPACITY` of the GPUI Base patch, so
  Qrow tests can find the tint of the SQL editor.
- `src/menu/popup_menu.rs` and `src/menu/menu_item.rs`: standard menu items
  accept a tooltip, including when disabled. Dismissing a menu hides the
  tooltip. This gives a disabled Delete action a reason without an extra row.
- `src/searchable_list/item.rs`: a row of a Select or Combobox list has 1 pixel
  of space above and below its highlight. Before, the highlights of two
  adjacent rows touched, for example a hovered row below the chosen row. Popup
  menu items have a 2-pixel gap between them. GPUI Component 0.7.0 does not
  have the fix. The row with the highlight keeps the element ID: GPUI stores
  the hover state of an element under its ID, so a row without one draws no
  hover highlight.
- `src/dialog/alert_dialog.rs`: an alert that `open_alert_dialog` opens calls
  its `on_close` handler. Before, the default button properties replaced the
  handler. After Escape closed the **Work is still running** alert, Qrow
  ignored each later quit. A UI test checks a quit after Escape.
- `src/root.rs`: Root hides the managed tooltip when a dialog or a sheet opens
  or closes. Before, a shortcut that closed a dialog under the pointer, for
  example ⌘Enter on a hovered Save button, left the tooltip of the button on
  the screen. The trigger was gone, so it did not get a hover-out.
- `src/root.rs`: an asynchronous owner can identify and close its dialog
  without closing a newer modal. Removing a dialog below another modal keeps
  the focus on that modal and repairs its focus restoration. Export completion
  uses this API to preserve an unanswered quit confirmation.
- `src/notification.rs`: the type icon of a notification is centered on the
  first line of text. The title and message lines are 1.25 rem high, as other
  small text. Before, the lines used the taller default line height of the
  window. The icon was 18 pixels from the top. At the default interface scale,
  it was 2 to 3 points below the center of the first line. Qrow toasts set the
  same line height in `src/ui/toast.rs`. Tests cannot read painted positions,
  so check them on screen.
- `src/tab/tab_bar.rs`: the first tab of a tab bar without a prefix has no
  left border. Before, the tab bar always assumed a prefix, so the border of
  the first tab and the divider of a sidebar beside the bar made a double line.
- `src/input/input.rs` and `src/input/textarea.rs`: `focus_ring(false)` turns
  off only the ring outside the border of an input or a textarea. The focused
  field keeps its tinted border, as a Select and an InputGroup do. Before, the
  input lost its focus border too, and a textarea had no way to turn off the
  ring. Qrow turns off the ring of its fields, because lists and panels that
  clip their content cut the ring off. The test of each file checks the
  setting. Run them in a copy of the crate in the GPUI Kit repository, as the
  tests read files outside the crate.
- `src/menu/context_menu.rs`: the dismiss handler of a context menu holds its
  shared state weakly and releases the dismissed menu. Before, the state owned
  the subscription and the subscription owned the state, so the last menu of
  each context menu area stayed alive until the application exited. The
  leak detector of the UI tests found this with the menu of the results table.
- `src/table/state.rs`: the header clamps the horizontal scroll offset to the
  content width before it selects the columns to render. Before, a fast
  trackpad swipe moved the shared offset past the right edge. The header then
  skipped columns, and the rows showed them at the clamped offset without a
  name. The Qrow UI test `results::fast_horizontal_scroll_keeps_the_column_headers`
  checks the fix.
- `src/tooltip.rs`: with the `test-support` feature, a tooltip is the observed
  element `tooltip`, so application tests can find an open tooltip.
- `src/tooltip.rs`: the content of a tooltip can shrink below its text width,
  so text wraps inside a tooltip with a maximum width. Before, a long column
  type in the Cell Value Inspector ran past the tooltip and the window. With
  the `test-support` feature, the content is the element `tooltip-content`.
- `Cargo.toml`: `cargo machete` ignores the `log` dependency, which the crate
  declares but does not use.
- `src/setting/page.rs`: selecting a group in the Settings sidebar scrolls the
  group heading as close to the top of the page as the content allows.
  Before, the page scrolled only until the group was visible, so its heading
  stopped in the middle of the page.
- `src/sheet.rs`, `src/root.rs`, and `src/window_ext.rs`: `Sheet::margin_bottom`
  keeps a band at the bottom of the window free. The dbt details sheet and Cell
  Value Inspector end above the status bar. When `Sheet::overlay(false)` is set,
  `Sheet` omits its full-window `.occlude()` backdrop so pointer clicks reach
  the workspace behind a non-modal side sheet (for example selecting another
  cell while the Cell Value Inspector is open). `Sheet::close_label` sets the
  accessibility label and tooltip of the sheet's close button (defaulting to
  `"Close"` so every sheet close button has an accessible name).
  `WindowExt::has_modal_sheet` reports whether an active sheet has an overlay
  so background drag selection keeps working while a non-modal sheet is open.
  Qrow's `cell_inspector` UI tests verify live cell selection, drag selection
  behind the open sheet, and accessible close button labeling.
- `src/table/state.rs`: when the rows overflow the body, each row and the
  header end with room for the vertical scrollbar after their cells, so it
  covers no text, while row backgrounds, stripes, the selection tint, and
  the row and header lines reach the right edge. When the columns overflow
  and the last row would sit under the horizontal scrollbar, the rows end
  with room for it. Before, the scrollbars covered the text of the bottom
  row and of the rightmost column, and later a padded body left an empty
  band beside and below the rows.
  `TableState::vertical_scrollbar_room` (new) returns the width of that
  room for the current rows and columns, so Qrow can scroll a cell into
  view right after a change of columns.
  Each row shows a line between two fixed columns, as the header does.
  Before, a row showed only the line after the last fixed column.
  When columns are hidden past an edge of the scrolled columns, the cut
  column fades into that edge, in the header and in each row, with a 28 px
  gradient in the color that the row shows there: the table, a stripe, a
  hover, the selected row, or the background of the cut cell from
  `TableDelegate::cell_background` (new, `None` by default). The fades stop
  above the header border, sit inside the scrollbar room, and do not take
  pointer input. The fades in rows cover the cells inside their column
  paddings and paint the cut cell's background again over the row color.
  The room after the cells, through the scrollbar room, shows the
  background of the cell at the edge, so a selection tint reaches the
  right edge like other row backgrounds. The Qrow UI test
  `results::cut_columns_fade_only_where_more_columns_are_hidden` checks
  which sides fade. A new table size
  renders the table again: the header picks its visible columns from the
  size of the last frame, so a wider pane left the header cells of the
  revealed columns blank.
- `src/tab/tab.rs`: a tab with a maximum width also shrinks when its bar is
  short of room, down to a least width of 10.5 rems, which fits a short label
  like "Query 12" in the large size. The selected tab does not shrink, so it
  shows its whole label up to the maximum width. `TabBar::fit_width` gives
  capped document tabs a shared smaller least width in both selection states,
  so that a bar that would scroll only a little fits all its tabs. `TabBar::grow_selected` lets the
  selected tab grow past the maximum width to the visible width of the bar,
  so it shows its whole label. A label that does not fit
  ends in an ellipsis, and the suffix, like a close button, keeps its size.
  Before, the bar scrolled and clipped the close button of the last tab under
  the bar suffix.
- `src/tab/tab.rs`: `Tab::focusable` (new, false by default) puts a tab in
  the Tab focus order. Its focus ring has the ring color of a button, but
  sits inside the edge of the tab, because the tab bar clips what is drawn
  outside it. Enter or Space then
  selects it, and a pointer press does not move the focus. The Cell Value
  Inspector uses it for its format and Raw switch.
- `src/tab/tab_bar.rs`: a vertical wheel also scrolls a tab bar, which has
  nothing to scroll vertically. Before, only a horizontal swipe scrolled it.
  A bar of the `Tab` variant that tracks its scroll shows a short gradient
  in the border color at each edge with hidden tabs past it. It snaps its
  scroll so that a tab starts exactly at the start edge: when a wheel or a
  swipe over it stops, and when the bar width, the selection, the tab count,
  or a tab width changes. After such a change, the selected tab also scrolls
  fully into view. At the end of the scroll range, the last tab aligns to
  the end edge instead. A tab that the end edge cuts fades into the bar. A
  tab that the start edge cuts has its title past the edge, so the bar
  paints the title from the edge on, cut with an ellipsis, or nothing when
  not even two characters and the ellipsis fit after the tab's left padding.
  Fades and cues stop above the bottom border of the bar. With `test-support`, `pinned_tab_titles`
  gives the titles that the last frame pinned. The
  Qrow UI tests in `tabs` check the wheel, the snap, the end of the range, a
  resize, an Assistant toggle, a rename, and new tabs.
- `src/tooltip.rs`: `ManagedTooltipExt` is public, and `managed_tooltip_when`
  shows its tooltip only while a condition holds when the pointer enters. A
  hover that the condition declines leaves the tooltip of another trigger,
  for example the close button of a query tab inside the tab, as it is.
  A result column header shows its full name only when its column cuts it.
  The Qrow UI test `results::a_column_name_that_fits_has_no_tooltip` checks
  the condition.
- `src/menu/popup_menu.rs`: `PopupMenu::set_trigger_focus` is public, so a
  context menu that the application opens shows the shortcuts of the view
  under the pointer.
- `src/setting/page.rs`: `SettingPage::on_reset_page` gives the reset button
  of a page a label and a handler of its own. The button shows while the
  handler reports a change, also on a page that is not resettable. Qrow asks
  for confirmation before it resets a Settings page. `SettingPage::header_content`
  renders an element below the title of a page; the Shortcuts page puts its
  filters there, so they stay in view while the list scrolls.
  The title row is as tall as the reset button, so the header keeps its height
  when the button shows or hides.
- `src/text/compat.rs`: `TextView::markdown_line_breaks` passes the option
  of the same name to the GPUI Base text view. See the GPUI Base patch.
- `src/text/compat.rs`: `TextView::state`, `TextView::document_order`, and
  `TextView::virtual_row` pass a caller-owned state, a selection order, and
  the virtual row mark to the GPUI Base text view. See the GPUI Base patch.

Remove the patch when a GPUI Kit release includes the fixes. Update the crate
with the other GPUI crates as one set.

- `Editor::smooth_caret(bool)` enables a 70 ms caret transition. The default is off. Text input stays immediate.

- `Editor::smooth_scrolling(bool)` opts into short transitions for discrete mouse-wheel steps. Pixel trackpad gestures stay direct. The default is off.

- Capped document tab labels start at the same leading padding in active and
  inactive states. Extra space from the minimum tab width follows the label.
  Other tab variants keep their existing alignment.

- Capped document tabs keep the same minimum width when selected. Short tabs
  do not shrink on selection. A selected long title can still grow. The minimum
  of the selected tab does not exceed the available tab width.

- `Textarea::smooth_caret(bool)` uses a 35 ms horizontal caret transition.
  The shorter duration keeps the caret close to newly typed text. `Textarea::smooth_resize(bool)` opts into auto-grow height
  transitions using the fast motion duration. Both default to off. Text input
  stays immediate and the system reduced-motion setting disables motion.

- `Input::smooth_caret(bool)` enables a 35 ms horizontal caret transition for
  search fields. The default is off. Text stays immediate, and reduced motion
  disables the animation.

- An input's Find and Replace fields follow its smooth-caret option, including
  changes while Find is open. The fields use the same 35 ms transition as
  other search inputs and honor reduced motion.

- Find and Replace buttons have accessible names and managed tooltips. Previous
  and next match, the replacement-field toggle, and Close show their bound
  shortcuts. The replacement-field tooltip follows the current state.
- `src/setting/settings.rs` and `src/setting/group.rs`:
  `Settings::item_dividers(true)` draws a line between the items of a group.
  The group content then has no padding and no gap. Each item gets its own
  padding, so the lines run the full width of the group, also with the fill
  and outline variants. A search that hides items puts no line above the first item that
  stays. Qrow uses it for the cards of Settings and the connection editor.
  Lines are painted, so check them on screen.
- `src/setting/settings.rs`: a click on the current page in the Settings
  sidebar shows or hides its sections. A click on another page selects it and
  opens its sections, as before. Before, a click on a page name only opened
  the sections, and only the chevron closed them. The Qrow UI test
  `a_click_on_the_current_settings_page_shows_or_hides_its_sections` checks it.
- `src/input/input.rs` and `src/styled.rs`: `Input::focus_color` draws the
  focus border and ring of an input in a given color instead of the theme's
  ring color. Before, the focus border replaced a border color that the
  caller set, so a connection field with an error was blue, not red, while
  it had the focus. Qrow sets the danger color on fields with an error. The
  test in `input.rs` checks the setting; painted colors need a check on
  screen.
- `src/command/command.rs` and `src/command/state.rs`: `Command::clear_on_cancel(false)`
  lets Escape propagate to the hosting dialog immediately instead of clearing a
  non-empty query on the first press. `Command::smooth_caret(bool)` passes the
  caret motion setting to the embedded search input. Each `ListBoxOption` row
  sets `aria_label` from its item label so assistive technology and UI tests
  can read option names. Qrow uses these for the Command Palette and Quick Jump
  dialog.
- `src/command/command.rs` and `src/command/state.rs`: `Command::smooth(true)`
  animates the list. One highlight layer glides to the selected row, and the
  list sets its own height, eased toward the height of its rows or of its
  empty slot. The height is a preferred height, so a short window can still
  shrink the list, and the scroll viewport matches what shows. The highlight
  uses the scroll offset clamped to the ends of the list, because the list
  clamps a scroll past its ends only when it lays out its rows.
  `Command::results_revision` marks new results, because the model
  reinstalls on every host render. New results and a first selection put the
  highlight in place without a glide. `Command::fade_new_results` fades in the
  next new results from 75% opacity; a fade on each key looks like a flicker.
  The system reduced-motion setting turns the motion off. Qrow's palette UI
  test checks the highlight bounds during and after a glide, and the list
  height during and after an ease.
- `src/dialog/dialog.rs`: `Dialog::animated(false)` draws the last frame of
  the open animation at once, and `Dialog::fade` sets the opacity of the
  dialog and its overlay. A zero-length animation would divide by zero, so the
  animation keeps its length and the dialog ignores its progress. Qrow's
  palette fades out with `fade` before it closes.
- `src/chart/line_chart.rs`: `LineChart::scales` adds `1` to the Y domain when
  every plotted value is `0` so `ScaleLinear::tick` does not return `None` for
  a `[0, 0]` domain and all-zero series still render their baseline line, dots,
  and hover tooltips.
- `src/chart/mod.rs`, `src/chart/bar_chart.rs`, and `src/chart/line_chart.rs`:
  a vertical `BarChart` and a `LineChart` measure their category labels and
  show only every n-th label, so adjacent labels have a gap of 8 pixels or
  more. `tick_margin` sets the minimum stride. A vertical `BarChart` also
  moves its first and last labels into the chart bounds, and skips a label
  that this move brings too near its neighbour. Before, long
  histogram bin labels overlapped in narrow panes and the last label was
  clipped at the right edge. The unit tests in `src/chart/mod.rs` check the
  stride and the edge clamp.
- `src/plot/axis.rs`, `src/plot/mod.rs`, `src/chart/mod.rs`,
  `src/chart/bar_chart.rs`, `src/chart/line_chart.rs`, and
  `src/chart/area_chart.rs`: X-axis labels start `X_LABEL_GAP` (6 px) from
  the axis line on both sides of the line. Before, the labels of a vertical
  `BarChart` started 2 px from the line and touched it. `PlotAxis` places
  labels above the line and Y-axis labels with the font size of each
  `AxisText`, not with `TEXT_SIZE`. `LineChart::label_font_size` and
  `BarChart::label_font_size` set the size of the category labels of a
  vertical chart. These charts reserve `x_axis_gap(font_size)` below the plot
  (the gap, the label, and a 4 px margin, at least `AXIS_GAP`), so the band is
  20 px at the default 10 px. Horizontal `BarChart` labels, the value axis,
  `AreaChart`, and `CandlestickChart` keep `TEXT_SIZE` and `AXIS_GAP`.
  `VALUE_END_PAD` (10 px) is the space above the highest value of a
  `LineChart` or vertical `BarChart`. `BarChart::value_end_padding` returns
  it, or `x_axis_gap` when a bar grows toward the far end, because the label
  of that bar goes there. Before, such labels were painted outside the
  chart bounds. That band does not open the tooltip. `value_tick_positions`
  moved to `src/chart/mod.rs` and is public. `LineChart` draws its grid at
  these positions, from `VALUE_END_PAD` to the X axis; before, its grid
  started at the top edge and did not match its value scale.
  `Dot::marker(false)` and `LineChart::hover_dot(false)` mark a hovered point
  with the halo only; Qrow uses them for its Line and Scatter charts. The
  dot is now centered on its point; before, it was 0.5 px to the right and
  below it. The halo and the dot have the test IDs `chart-hover-halo` and
  `chart-hover-dot`, inside a `chart-hover-point` scope for each series.
  The dashed crosshair is now centered on its point too; before, its 1 px
  line was 0.5 px to the right of (or below) it. Its lines have the test IDs
  `chart-cross-line-vertical` and `chart-cross-line-horizontal`. Qrow sets the size from its chart font setting and aligns
  its Y-axis labels with these values; its `result_chart` unit and UI tests
  check the band, the padding, and the label room.
