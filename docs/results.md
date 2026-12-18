# Results

Qrow displays a bounded preview of query results. Rows appear as they arrive.
The preview does not change the SQL sent to the server. Postgres can show the
first page while SQL runs. The tab stays busy until the server finishes.
Trino shows the first page while it reads the result stream.
See [Postgres limits](connections.md#postgres-limits) and
[Trino limits](connections.md#trino-limits).

Each query tab has a tab strip below the editor. The strip starts with
**Logs**, followed by one or more result tabs. Select a result tab to view
its preview. The [Queries](queries.md) page describes the Logs panel.

## Result tabs

A new execution fills an unpinned result tab and shows it. Qrow uses the shown
result tab if it is not pinned. Otherwise, it uses the last unpinned result
tab. If all result tabs are pinned, Qrow opens a new result tab. New result
tabs get the names **Result 1**, **Result 2**, and so on.

To keep a result, click **Pin result** in the result toolbar, or right-click
the result tab and choose **Pin**. A pinned result tab shows a pin icon. A
query tab can pin up to 10 result tabs. Each one can hold a full preview, so
the limit bounds memory use. Click **Unpin result** or choose **Unpin** to let
the next execution replace the result.

Right-click a result tab for these commands:

- **Rename…** opens the **Rename Result** dialog with the current name
  selected, and gives the result tab a name. The name must be unique in the
  query tab. Renaming also pins the result tab, if the pin limit allows it.
- **Pin** or **Unpin** changes whether the next execution can replace it.
- **Copy query** copies the SQL statement that made the result.
- **Close** removes the result tab and its downloaded rows.

**Copy query** in the result toolbar also copies the statement. It copies the
statement that Qrow sent, not the current editor text. Point to a result tab
to see its name and the first lines of its statement in a code block. The code
block uses the Logs font, like the SQL in Logs. If the statement has more
lines, the code block fades out at the end.

A query tab always has at least one result tab. Closing the last result tab
creates an empty replacement. The result tab of a running query cannot close.

If a result has no columns, the panel shows a status message without a table
header and without the result toolbar. Column headers and the toolbar remain
visible when a query returns columns but no rows.

On Postgres and Trino, a statement such as `INSERT`, `UPDATE`, `DELETE`, or
`MERGE` shows the number of rows that it changed, for example
**50,000 rows affected**. Logs show the same number. Statements without a row
count, such as `CREATE TABLE`, show **Statement completed without a result
set**. Kyuubi does not send row counts. On Spark, Delta Lake and Iceberg
commands show their `num_affected_rows` result as a table.

## Minimize the panel

Press **⌘J**, select **View → Toggle results**, or use **Collapse results**
at the right end of the result tabs. The editor fills the available height.
The Logs tab and the result tabs remain visible. Selecting a tab restores the
panel. Use **Expand results** or **⌘J** to restore the previous panel height.

The minimized state applies to all query tabs and is saved after restart.
Running a query restores the panel. Minimizing the panel keeps its results
and logs and does not stop a running query.

## Transpose a result

A transposed result shows each result column as a row and each result row
as a column. Use it to read a result with few rows and many columns.

Click **Transpose result** in the result toolbar, press **⌥⌘T**, or select
**View → Transpose result**. On Windows and Linux, the shortcut is
**Ctrl+Alt+T**. Click **Show standard layout** or press the shortcut again
to go back. Some Linux desktops use Ctrl+Alt+T to open a terminal. On those
desktops, use the button or the menu.

As in the standard layout, the first column numbers the rows. The next
column shows the name and the type of each result column. The other columns
show the rows of the current page. Their headings are the row
numbers of the full result. All values start at the left, next to the
column names, also numbers. The tags in the result toolbar do not change.

Each result tab keeps its layout. A new execution in the same result tab
keeps the layout. A new result tab starts in the standard layout. A change
of layout keeps the selection and scrolls it into view.

A change of layout resets the column widths that you changed. In the
transposed layout, a page change resets the widths. New rows on the
current page keep the widths that you set.

Selection and copy follow the layout on the screen. See
[Select and copy cells](#select-and-copy-cells). Exports always use the
standard layout.

## Inspect a cell

The Cell Value Inspector shows the full value of one cell in a side sheet. Use
it to read long text, JSON, and nested values such as Spark structs, maps, and
arrays without leaving Qrow.

To open the inspector:

- Double-click a cell in the result table.
- Right-click a cell and select **Inspect cell…**.
- Select a cell and click **Inspect cell** in the result toolbar, or select
  **View → Inspect cell**.

The sheet header shows the column name, the column type in a tag, and the row
number, for example **Row 3 of 2,250**. When a long name or type does not fit,
point to it to see it in full in a tooltip. Use **Previous row** and **Next row**
next to the row number, or press Up and Down while the sheet has focus, to
step through rows in the same column. The footer shows these keys. To change
them, set **Previous Inspected Row** and **Next Inspected Row** in
**Settings → Shortcuts**. While the sheet stays open, selecting another cell
in the result table updates the inspector automatically. Press **Escape** or
click the close button to close the sheet and return focus to the table.

Qrow detects JSON values and formats them with 2-space indentation and syntax
highlighting. For Spark, Trino, and Postgres nested values that are not JSON
(for example structs, maps, arrays, and records), Qrow formats the structure
with indentation. To switch views, click the detected format (for example
**JSON** or **Array**) or **Raw** in the footer. Plain text has no other view.
Line numbers show where each line starts. The footer also shows the size of
the value and its number of lines, or of characters for a value of one line.

**Copy value** (or **Copy formatted value**) is in the top-right corner of
the value. It copies the displayed text to the clipboard. Lines wrap by
default. When a line does not fit, **Disable line wrap** shows next to it.
Click it to scroll long lines sideways. Wrapped text keeps clear of these
buttons. A NULL or an empty string shows only a short message.

Limitations:

- Automatic formatting skips values larger than 1 MB and shows the raw text.
- JSON syntax highlighting skips formatted text larger than 256 KB.
- The inspector reads only downloaded rows in the result tab.
- A wrapped line continues at the left edge, not under its indentation.
- With line wrap off, a long first line scrolls under **Copy value** and
  **Disable line wrap**.
- The sheet can cover the inspected cell when the cell is on the right side of
  the result table.

## Chart a result

Each result tab can switch between the result table and a lightweight chart.
Click **Show chart** in the result toolbar, select **View → Toggle chart**, or
run **Toggle Chart** from the Command Palette. Click **Show table** to go back
to the table.

Qrow chooses a default chart type and default columns from the result schema:

- A temporal column and a numeric column open a **Line** chart.
- A categorical column and a numeric column open a **Bar** chart.
- Two or more numeric columns open a **Scatter** plot.
- One numeric column opens a **Histogram**.
- A result with no numeric columns opens a **Bar** chart of row counts.

Use the chart controls bar to change the chart type (**Line**, **Bar**,
**Scatter**, or **Histogram**), select the columns, choose an aggregation
(**Sum**, **Average**, **Count**, **Min**, or **Max**), or choose the histogram
bin count (**Auto**, **10 bins**, **20 bins**, or **30 bins**). Point to the
chart to see values in a tooltip. When the chart is narrow or short, or the
labels are large, charts show fewer axis labels, so the labels do not
overlap. The tooltip shows the label of each point or bar.

The axis labels use **IBM Plex Sans** at 10 px by default. To change the font
or its size, use **Settings… → Appearance → Charts**. Open charts change
immediately. The space for the X-axis labels increases with the font size.
The space for the Y-axis labels is as wide as the longest Y-axis label.

Each result tab keeps its own chart state. Pinned result tabs keep separate
charts. When a query runs again in the same result tab, Qrow updates the chart
from the new rows.

Limitations:

- Charts plot only downloaded rows in the result preview. They do not run SQL
  or fetch remaining pages from the server.
- **Line** charts space points equally. Gaps in time are not shown to scale.
- **Line** charts sort ISO dates and timestamps in time order. Other date styles
  sort as text.
- **Line** charts downsample to at most 500 points. **Bar** charts show at most
  the top 30 categories (largest by absolute value). **Scatter** plots sample at
  most 4,000 points. Neutral tags at the right of the controls bar show the
  chart scope: rows, points, or values, sampling, category caps, histogram
  bins, and rows skipped because of `NULL` or non-numeric values. At narrow
  widths, click **Show chart details** to read the same counts in
  **Chart Details**.
- The chart type, column, aggregation, and bin choices stay in memory and do
  not save to the workspace.

## Browse and copy

Each page contains up to 1,000 rows. **Next page** fetches another page when needed.
The bar above the table shows neutral tags for the visible row range,
downloaded row count, column count, and query duration. In Chart view, the bar
hides the table page range and page buttons and shows the downloaded row count,
column count, and query duration. **Loaded** counts the
rows in the preview. It does not give the total number of rows on the server.
The tag tooltips use the same names as the rows in **Result Details**:
**Visible Rows**, **Loaded Rows**, **Columns**, and **Query Duration**.
When the tags do not fit, the bar keeps the row range and shows an information
button. Click **Show result details** to read all four values as neutral tags.
The heading uses semibold text. At the smallest widths, the row range also
moves into **Result Details**. The page buttons show arrows at all widths.
Their tooltips show **Previous page** and **Next page**.
At large UI scales, a wide sidebar can leave too little space for the page
buttons. Reduce the sidebar width if the buttons do not fit.

With focus in the toolbar, use Tab to focus **Show result details**.
Press Enter or Space to open it.
Press Escape or click outside to close it. Escape returns focus to the button.
The values update as rows arrive. The query duration is absent before the
first query.
**Previous page** and **Next page** reuse downloaded pages without
executing SQL again.
You can browse downloaded pages while a fetch runs.

Row numbers refer to the full result. If **Next page** finds no more rows,
the last populated page stays visible. Changing pages clears the selection and resets
the scroll position. New batches preserve the current scroll position.

Scroll vertically to see more rows and horizontally to see more columns.
The scrollbars overlay the right and bottom edges of the table. When rows are
hidden below, the cells keep room for the vertical scrollbar, so it does not
cover text. Row stripes, the selection, and the row lines continue to the edge.
When columns are hidden past an edge, the cut column fades into that edge, in
the header and in each row. The fade uses the color of the row: a stripe, the
hover color, or the selection. An edge without hidden columns has no fade.

Qrow fits each column to its name, data type, and up to 32 values from the
first batch of rows. Later rows do not move the columns. In the transposed
layout, Qrow uses the first 32 fields of each row. At 100% scale, values
can increase the initial width to 320 points. A longer header can make
the column wider. Drag a boundary to make a column wider or reduce it
to a minimum of 48 points.

Column names start at
the left of the header, with the type after the name. Numbers align at the
right of their cells and use digits of equal width. A header shows a hover
color. If a column is too narrow for its name, the name ends in an ellipsis.
Point to the header to see the full name in a tooltip.
Drag the divider above Results
to change the editor height.

### Select and copy cells

Select a rectangle of cells on the current page, then press ⌘C to copy it.

| Action | Selects |
| --- | --- |
| Click a cell | That cell. |
| Drag from a cell | The rectangle from that cell to the pointer. |
| Shift-click a cell | The rectangle from the first selected cell to the clicked cell. |
| Click a column header | That column on the current page. Shift-click another header to add the columns between. |
| Click a row number | That row. Shift-click another row number to add the rows between. |
| Click the `#` header, or press ⌘A in the table | All cells of the current page. |
| Arrow keys | The next cell. Shift with an arrow key extends the rectangle. |
| Home, End | The first or last cell of the row. |
| ⌘↑, ⌘↓ | The cell in the first or last row of the page. |
| Page Up, Page Down | The cell one screen up or down. |

In the [transposed layout](#transpose-a-result), the headings and the keys
follow the screen:

| Action | Selects |
| --- | --- |
| Click a row number heading | That result row: all its columns. Shift-click another heading to add the rows between. |
| Click a column name or its row number | That result column on the current page. Shift-click another name to add the columns between. |
| Click the **#** or the **Column** heading, or press ⌘A in the table | All cells of the current page. |
| Arrow keys | The next cell on the screen. Down goes to the next result column, and right goes to the next result row. |

The selected cells use the selection color. The cell that the keys move has a
focus outline, also when it is the only selected cell. The other cells of its
rows get a light tint. Escape clears the selection. A click
outside the results area or a page change also clears it.

During a drag, keep the pointer at an edge to scroll rows or columns.
Release the mouse button to finish the selection, including outside the table.
The rectangle stays on the current page and excludes the row numbers.

⌘C copies the selected cells in the copy format. Right-click a cell for
**Copy cell**, **Copy selection**, or **Copy row**. These commands also use
the copy format. A right-click inside the selection keeps it. A right-click
outside selects that cell. **Copy row** copies the whole row, even when the
selection is narrower.

In the transposed layout, copy writes the selection as the screen shows it.
The first column has the name `column` and holds the column names. The
names of the other columns are the row numbers. **Plain text** writes the
values in the same order. JSON writes one object for each result column,
and each value keeps the type of its result column. Markdown aligns a column
on the right only when all selected result columns are numeric. A Markdown
code block has no row numbers. The menu names the result row of the cell,
for example **Copy row 3**, and copies that row in the transposed layout.
A right-click on a column name or its row number does not show **Copy row**.

Select the copy format in **Settings → Export → Copy Format**:

| Copy format | Copies |
| --- | --- |
| Markdown (default) | A Markdown table with column names. It aligns the columns and escapes Markdown characters in cell values. |
| Plain text | Tab-separated values without column names. One cell copies its value. Values with a tab, a line break, or a quote are quoted. |
| CSV, TSV, JSON | The same text as the **Copy as** command of that format. |

Plain text copies immediately. The other formats copy in the background.
For Markdown over 40,000 characters, confirm the copy. Text above 10 MiB
must be saved to a file.

Copy actions use full stored values from the displayed page. Long cells show
a shortened preview, but their stored and copied values are not shortened.
Use **Copy as → Plain text** to copy the selected values without column names.
One cell copies its full value. A range copies tab-separated values.
This command copies immediately and does not change the saved copy format.
Use **Copy as → CSV** to copy the selection with column names and the saved
CSV options. A saved tab separator changes to a comma for this action.
Use **Copy as → TSV** to copy it with tab separators and column names.
Use **Copy as → Markdown** or **Copy as → JSON** for the other text formats.
**Copy as → Markdown** uses the saved Markdown options of the export. The copy
format does not change **Copy as**. CSV, TSV, Markdown, and JSON copy in the
background. Text above 10 MiB must be saved to a file.

## Export results

Click **Export results** in the Results toolbar. The button is available
when the result has columns. Choose a format, then **Save**. The export
includes all rows and columns. Grid selection does not limit the export.
Exports use the standard layout, also when the result is transposed.
Use the [copy commands](#browse-and-copy) to copy selected cells.

A complete result needs no server work. For an incomplete result, the export
uses a retained download or reads the remaining cursor. If the cursor is
unavailable, the export runs the original result query again. See
[all-row exports](#export-all-rows-and-reuse-a-download) and
[reruns](#rerun-for-export).

For CSV or TSV, choose a preset, then adjust the separator, line ending, null marker,
column names, quoting, byte-order mark, and formula escaping. A change to
these options selects **Custom**. The dialog does not show a text preview.

| Preset | Separator | Line ending | UTF-8 byte-order mark | Formula escaping |
| --- | --- | --- | --- | --- |
| Standard | Comma | CRLF | No | No |
| Excel | Comma | CRLF | Yes | Yes |
| Excel (semicolon) | Semicolon | CRLF | Yes | Yes |
| Tab-separated | Tab | LF | No | No |

**Copy** puts up to 10 MiB of text on the clipboard. It includes all rows
and columns, and downloads or reruns the query when needed. If the text exceeds
the limit, the clipboard does not change. If a copy fails, a notification
shows **Could not copy results**. Select **Show activity** to see the cause
in the **Qrow** log of [Activity](activity.md). You can save the downloaded result
to a file. Parquet is available only as a file. **Save** opens the native save
panel. Tab separators use the `.tsv` extension. Other separators
use `.csv`. After a save, a notification shows the row count and the file
name. Use **Reveal in Finder** to locate the file. On Windows, the action is
**Reveal in File Explorer**. On Linux, it is **Open Containing Folder**. The
notification stays open until you close it, because an export can finish
while you do other work.
A successful copy or save stores the options for the next export. A save
also stores the last output directory.

**Cancel**, Escape, and the dialog close button stop an active export.
Quit asks for confirmation while an export runs. **Keep working** continues
the export. **Quit anyway** cancels it and waits for cleanup within a deadline.
Qrow writes a temporary file next to the destination. It replaces the
destination only after the write completes. A write error or cancellation
leaves the destination unchanged. Failed writes keep the dialog open.
An application crash can leave a `.qrow-export-*.tmp` file next to the
destination. You can delete that temporary file.

Save checks free disk space before each write. Exports on the same volume
share disk reservations. An export stops if the reserved writes would leave
less than 1 GiB free. Other programs can still use that space. A disk error
names the affected volume and leaves the destination unchanged.

Export stops if a cell exceeds 8 MiB or a row exceeds 16 MiB. These limits
apply to each format. They do not limit a server message before Qrow receives
the message.
Export also stops if the column headers exceed 16 MiB.

### CSV values and limits

CSV uses double quotes and doubles each quote inside a quoted value.
Separators are comma, semicolon, tab, or pipe. Null markers are an empty
field, `NULL`, `\N`, or custom text. Choose **Custom** in **Null Values** to
enter a marker. Exclude the selected separator, double quotes, and line breaks.
Invalid markers disable Copy and Save. A null marker is never quoted. An empty string
is always quoted. A literal value that equals a non-empty null marker is
also quoted. Set the CSV reader to treat only unquoted markers as null.
Some readers ignore quotes when they detect null values.

With one column and the empty null marker, a null row is an empty line.
Some CSV readers skip that line. Choose a non-empty marker to preserve the
row count.

Formula escaping adds an apostrophe before text that starts with `=`, `+`,
`-`, `@`, a tab, or a carriage return. It also applies to column names.
Numeric and Boolean values keep their server text. CSV does not change
decimal values to floating-point numbers.

Exports share immutable preview batches. Concurrent exports can retain up
to 1 GiB across retained sources and reserved writer and spool working memory.
Shared batches count once. Encoding writes
cell slices directly for text formats; it does not copy a wide cell into an escape buffer.
The clipboard limit applies while text is written.

For Kyuubi, [exports](#export-all-rows-and-reuse-a-download) can read the
remaining cursor without the preview limits.

### Markdown

Choose **Table** for a Markdown table. Numeric columns align to the right. The `:` in a separator such as `---:`
sets that alignment in Markdown.
The writer escapes pipes and backslashes. It changes line breaks to `<br>`.
Null values use `NULL`. Empty strings stay empty.

**Pretty output** aligns the pipes in the Markdown source.
Each column uses the widest escaped value from the complete result.
The writer adds spaces without shortening values. Tabs use `&#9;` so their
source width is fixed. This option is on by default and stays saved after
a successful export. A workspace that was saved before this default keeps
its saved value. It does not apply to **Code block**, which is always padded.

Choose **Code block** for a padded text table in a fence. Set **Maximum Cell
Width** from 1 to 1000 display columns. Longer cells end with an ellipsis. Line
breaks and other control characters become spaces. This changes only the
exported text. **Include row numbers** adds the result row numbers.

Markdown above 40,000 characters can exceed message limits. Copy asks you
to choose **Copy anyway** before it changes the clipboard. Save keeps the
text in a `.md` file.

### JSON

Choose **JSON**, then choose **Array** for an array of row objects or **Lines**
for one compact object on each line. **Pretty output** adds indentation to
an array and is available only for **Array**.
Files use `.json` or `.jsonl` respectively.

**Typed values** writes Boolean, integer, and finite floating-point values
as JSON values. Null stays `null`. Non-finite floating-point values stay
strings. Decimal values stay exact strings by default. **Decimals as numbers**
writes their exact digits as JSON numbers. Some readers change those numbers
to floating-point values. Keep decimals as strings for those readers.

Dates and timestamps keep the server text. Binary values use base64.
Nested values become JSON when their server text is valid JSON. Other nested
values stay strings. Turn off **Typed values** to keep all non-null values
as server text strings.

Repeated column names get numeric suffixes, such as `id_2`. Existing names
keep their names. Suffixes do not overwrite an existing column.

## Parquet

Select **Parquet** to save a binary file. **Copy** is disabled for this format.
Choose **Snappy**, **Gzip**, or **None** for compression. Snappy is the default.

**Typed** column types preserve booleans, integers, floating-point values,
exact decimals, dates, timestamps, and binary values. Nested values remain
text. Repeated column names follow the JSON naming rules. **Text** column
types keep every non-null value as server text.

**Numeric As** defaults to **Decimal (exact)**. For Postgres `numeric`, the
writer checks all downloaded values before it chooses one common precision
and scale. For example, `9999` and `1.2345` use `DECIMAL(8,4)`.
A numeric column remains text if its common precision exceeds 38, its scale
is outside the declared precision, all values are null, or a special value
such as `NaN` occurs. **Double (approximate)** can change numeric values.
Use **Text** to keep their exact server representation.

Timestamps with up to 6 fractional digits use microseconds. Timestamps with
7 to 9 digits use nanoseconds. Wall-clock timestamps keep their local date
and time. Timestamps with a time zone represent UTC instants. Named zones
use their time-zone rules. Hive `TIMESTAMP LOCAL TZ` also needs an offset
or zone in the result text. A missing or unexpected zone stops the export.
An unresolved daylight-saving gap or overlap
stops the export. Precision above 9, an unsupported date, or a timestamp
outside the selected integer range also stops the export. Choose **Text**
column types to keep such values without rounding.

For Postgres results, the connector records DateStyle, IntervalStyle, and
TimeZone before execution. It does not change those settings. When the result
uses a non-ISO DateStyle, dates and timestamps remain text. The export form
shows a warning for this condition.

The writer uses Parquet 1.0 data pages, dictionaries, and statistics. It
limits each row group to approximately 64 MiB of source values. A group can
close earlier to stay within the writer memory allowance. The writer prepares
one column at a time. Row-group metadata stays in memory
until the file closes and grows with the number of row groups. These
limits do not cap total application memory. File metadata contains the
application version and no query text. A failed or cancelled save preserves
an existing destination file.

## Export all rows and reuse a download

Choose **Save** to export the complete result. A complete
preview needs no server work. For an incomplete Kyuubi result, the tab worker
reads the remaining cursor into a temporary spool. It includes the preview
and any batch held at the preview limit, in their original order. It does
not submit the SQL again. A page fetched after the dialog opened can make
its snapshot stale. Reopen Export in that case.

The tab is busy during the download. **Run** and **Next page** are disabled.
The form closes when saving starts. A progress notification shows the filename,
downloaded rows, bytes, average speed, and elapsed time. The format
writer reads committed spool batches. Parquet exact decimals, pretty Markdown tables, and Markdown
code blocks need a complete first pass. After the download, you can run
another query or close the tab while the file writer continues.

**Cancel** in the notification stops the writer and the download.
Closing the notification hides it while the job runs.
An error shows the notification again. When multiple exports are active,
**All exports…** opens a list of their controls. The worker sends cancellation
to the operation that owns the download and completes protocol cleanup
before the session can accept another query. Cleanup has a 2-second deadline.
If cleanup fails or times out, the transport is interrupted and the session
is discarded. The deadline starts when protocol cancellation begins.
It does not limit credential lookup, token refresh, DNS lookup, or a TCP
connection that has not yet returned a socket on every connector. See the
[connection limits](connections.md) for each connector. Export jobs stay active
until the producer and writer return. A stopped drain consumes its cursor. To
get all rows after that, reopen Export and choose **Copy** or **Save**.

After download completion, writer cancellation and errors affect only that
file. They cannot cancel a later query. A writer error stays in a notification
and keeps the completed spool. **Retry…** opens the form, which shows the
error, and uses that spool without running SQL. You can change the format or destination.
**Dismiss** releases this job's handle.

A new export automatically uses the tab's retained spool. You can choose
another format without server work. **Settings → Export → Replay Limit** controls
the maximum retained size. The default is 2048 MiB. Zero disables retention.
A larger spool remains available to its running writer and failed job.
A new query or tab close releases only the tab's replay handle. The
anonymous spool disappears when its last handle closes, including after a
crash. Disconnecting keeps a completed replay spool but releases a live
cursor.

## Rerun for export

For an incomplete result with no retained spool or available cursor, **Copy**
or **Save** runs the original result query again. The rerun uses the captured
query and connection. Changes to the editor text do not change that query.
Cancelling the save panel submits no SQL. A completed spool can be copied or
saved without a new execution.

The rerun uses the tab's session. Session settings, temporary views,
and an open transaction still apply. The new execution replaces the result.
The grid keeps up to 100,000 rows and 64 MiB. You can navigate between its
pages after the download. The spool and file receive all rows from the same
fetch sequence. The preview is complete only when the whole result fits in it.

If the original session ended or its connection changed, the export uses the
current session. The original settings, temporary tables, and open transaction
do not apply. The form checks the session again after the save panel and
browser sign-in. A change during that time stops submission. Choose **Copy**
or **Save** again.

For Trino transfer modes and storage limits, see [Trino export spooling](connections.md#trino-export-spooling).

The tab stays busy until the download ends. **Cancel** in the tab stops the
download. **Cancel** in the export notification also stops its file writer.
Cancellation can interrupt
an established socket before the operation handle or schema arrives.
If SQL reached the server before its handle arrived, the server can still
continue that statement after the socket closes. Qrow does not submit it
again automatically. See [cleanup limits](#export-all-rows-and-reuse-a-download).

A result with columns and no rows produces a valid empty file. A successful
statement with no result set shows a message and writes no file. It is not
submitted again to obtain columns. A failed download requires an explicit
rerun. A failed file write with a complete spool uses **Retry…** without SQL.
Postgres exports keep exact numeric text and the session's date settings.
For typed Parquet, non-ISO dates and timestamps remain text. The form shows
the result's DateStyle warning when that setting is known.

Trino exports keep exact decimal text and the full server type. A separate
heartbeat keeps an active query alive while the download pauses. The progress notification and export details show downloaded rows, spool bytes, rows per second,
and elapsed time. They also show Trino query progress when the server sends
it. Query progress is separate from download and file completion. See
[Trino limits](connections.md#trino-limits) for heartbeat and transfer limits.

## Value representation

| Value | Display |
| --- | --- |
| Null | `NULL` |
| Empty string | An empty cell |
| Decimal or textual timestamp | The server's text representation |
| Binary | Kyuubi hexadecimal text, Postgres server text, or Trino base64 text |
| Nested value | The text returned by the server |

Qrow preserves the distinction between null and an empty string. It does not
convert exact decimal text to floating-point values for display.

## Export transfer limits

The connection's [transfer policy](connections.md#export-transfer-policy)
sets the export count, Kyuubi fetch estimate and speed limit, and Trino
spooling mode.
A busy connection rejects another export before sign-in or SQL submission.
Snapshot exports, retained-result exports, and **Copy as** use the same count.
A file export holds its slot until publication or temporary-file cleanup ends.
The count uses the connection captured when the export form opens. Retry
keeps that connection after you close the result tab.

Exports use the connection's transfer settings. A live Kyuubi cursor keeps
the collection mode of the original query. A retained spool needs no server
transfer.

An oversized Kyuubi response stops the export. Qrow does not retry an
advancing fetch. The target file is not published, and the cursor becomes
**Consumed**. Choose **Copy** or **Save** to start a new execution. Normal
preview requests keep their 1000-row limit.

## Preview limits

Each result tab can store up to 100,000 rows or approximately 64 MiB.
For Kyuubi, if an incoming batch would exceed either limit, Qrow keeps that
batch outside the preview and keeps the cursor open for export. The
grid cannot fetch more pages at the preview limit. The memory
limit measures retained row storage, not the total application memory.

For Kyuubi, Qrow asks for each page of 1,000 rows in one request. When the server sends
fewer rows, Qrow asks for the remaining rows of the page. It does not add a
SQL `LIMIT` clause.
Client preview limits do not guarantee less server work. For Kyuubi, each server response
has a 64 MiB byte limit across all transport frames. Each frame also has a
64 MiB limit. Before the decoder allocates strings or containers, it checks
the declared sizes against a separate 64 MiB allocation budget. Container
estimates are conservative and can reject a response below the byte limit.

Before it builds display rows, the connector checks the requested row count,
column lengths, and expanded storage size. This includes binary values that
expand to hexadecimal text. A rejected response leaves downloaded rows
available and requires reconnection. These limits do not cap total application
memory. Encoded values, display rows, and other tabs can occupy memory at the
same time.

Cancellation and fetch failures retain downloaded rows. Disconnecting releases
unfetched rows, but the downloaded rows remain visible. Selecting another
connection keeps the preview and its session. **Next page** can fetch remaining
rows from that session, even when another connection is selected. The next
accepted query fills the unpinned result tab, regardless of the selected
connection.

The session of a query tab keeps one open cursor. Only the result tab of the
last execution can fetch more rows. The next execution closes the cursor of the
earlier result, so a pinned result keeps only its downloaded rows. When a
cursor closes before the server sends all rows, or a result reaches the preview
limit, the result toolbar shows a **Partial** tag. To get the remaining rows,
run the query again or export the result. An export of an earlier result
cannot read a cursor, so it saves the downloaded rows or runs the query again.

Result tabs and their rows are not restored after application restart. Logs
history is separate and is also not restored after application restart.

## Design

The [worker](../crates/qrow-core/src/worker.rs) bounds fetching and storage. The
[HiveServer2 connector](../crates/qrow-core/src/connector/hive.rs) uses an empty fetch to confirm
the end of results. Some servers report `hasMoreRows` incorrectly, so that field
alone cannot safely determine whether fetching is complete.

[Pagination](../crates/qrow-core/src/pagination.rs) selects a range of downloaded rows. The
[results UI](../src/ui/results.rs) owns rendering, selection, scrolling, and
clipboard behavior. It virtualizes both rows and columns to keep wide result
sets responsive. Table overlays and scrollbars stay inside the table container.

The UI includes explicit horizontal-wheel and splitter-release handlers.
Changing these handlers requires pointer checks. Verify dragging, release, the
next click, both scroll axes, and modal overlays. Earlier automation could not
establish horizontal trackpad behavior or column resizing. A passing native
build does not close those verification gaps.

On Windows, export disk reservations conservatively share one counter across
all volumes. Free-space checks use the volume of each output directory.
