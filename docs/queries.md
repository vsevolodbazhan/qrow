# Queries

Each query tab contains SQL, a selected connection, one or more
[result tabs](results.md#result-tabs), and a Logs panel. A tab can run one query at a time. Other tabs can run
concurrently.

## SQL files

Select a connection, then use **File → Import SQL file…** (**⌘O**) to open
a UTF-8 SQL file. The file opens in a new query tab under that
connection. The tab uses the file name without its extension. Duplicate
names get a copy suffix. Import does not run SQL. If Qrow cannot read the
file, a notification shows the file name, and Qrow does not add a tab.
Select **Show activity** in the notification to see the error in the
**Qrow** log of [Activity](activity.md).

Right-click a tab and select **Save as SQL file…** to save its full SQL text.
Press **⇧⌘S** to save the active tab.
Choose a path in the save panel. The suggested name has a `.sql` extension.
On Linux and Windows, use Ctrl in place of ⌘. Shortcuts on this page are the
defaults; see [Keyboard shortcuts](workspace.md#keyboard-shortcuts) to change
them.

After a save, a notification shows the file name. Use **Reveal in Finder**
to locate the file. On Windows, the action is **Reveal in File Explorer**. On
Linux, it is **Open Containing Folder**. The notification closes after 5 seconds. Point to it to
keep it open. If the save fails, a notification shows the file name. Select
**Show activity** to see the error in the **Qrow** log.

Tabs and files are separate copies. Workspace autosave does not change an
imported or saved file. Use **Save as SQL file…** again to write later edits.
Files contain SQL only; they do not contain results or connection settings.

## Run SQL

1. Select a [connection profile](connections.md). Qrow shows that connection's tabs.
2. Select or create a tab under that connection.
3. Enter SQL in the editor.
4. Put the cursor in the statement to run, or select SQL text.
5. Click **Run** or press **⌘Enter**.

Without a selection, Qrow runs the full SQL statement at the cursor.
The statement can extend across several lines. Semicolons in quoted text
or comments do not end a statement. Spaces before or after a statement on
the same line belong to that statement.

If the cursor is on a blank line or a comment between statements, Qrow does
not run SQL. Move the cursor into a statement, or select SQL text.
Blank lines and comments inside a statement belong to that statement.

If you select text, Qrow runs that text. If the selection contains several
statements, Qrow splits them at SQL statement boundaries and runs them in
sequence, from top to bottom, on the tab's session. Session changes from
earlier statements remain active for later statements.

During a multi-statement run, statements that do not return a result set (for
example `BEGIN`, `COMMIT`, `SET`, `CREATE`, or `DROP`) do not replace an
earlier result set from the same run. When several statements return a result
set, the result tab shows the last one. When no statement returns a result set,
the result tab shows a completion message. Logs show the row count of each
statement that reports one. Only the final statement in the
selection can keep a live cursor for **Next page** or cursor export. An earlier
result set keeps its first preview page and shows a **Partial** tag if more
rows existed.

Qrow stops a multi-statement run on the first error and does not run the
remaining statements. **Cancel** cancels the active statement and stops the
remaining statements from starting. Neither action rolls back completed
statements. Logs show each statement that Qrow submitted, with its outcome and
duration, in one execution group.

The editor shows the statement that **Run** uses with a light tint. On a line
that contains only that statement, the tint goes across the full width. When
the cursor is on a blank line or a comment between statements, there is no
tint. When you select text, the selection shows the SQL to run, and there is
no tint.

After a query finishes, use **Export results** in Results to save all rows.
If the result cursor is unavailable, review the original SQL before an export
rerun. See [Rerun for export](results.md#rerun-for-export) for session checks
and cancellation limits.

The dot of a tab shows the state of its work. Point to the dot to read the
tab name and a short status. The tooltip has no query detail line. The bar
above Results shows neutral tags for the visible rows, loaded rows, columns,
and duration of the last query. At small widths, **Result Details** shows
the values in a popover. See [Results](results.md#browse-and-copy) for the
controls and keyboard use. Action tooltips show
the command name and its keyboard shortcut on one line. The name and shortcut
share a vertical center.

A new accepted execution clears the unpinned result tab and the unread outcome
of that tab. Pinned result tabs keep their rows. See
[Result tabs](results.md#result-tabs). The blue dot shows that the execution continues. Results appear
as Qrow fetches them. Switching connections does not clear the preview or
close the tab's session.
The Logs panel remains across executions in the tab. A successful execution
also clears the unread error, even if you selected Logs after the failure. See
[Results](results.md) for paging and storage limits.

## Logs

Select the **Logs** tab before the result tabs to inspect the work of the tab. The history shows
connection and session events, the exact SQL submitted to the tab's owning
connection, execution completion, preview page fetches, cancellation, and
errors. Selecting a connection or query tab does not add a log entry.

Each entry is a row. The wall-clock time is at the left, then an error icon
for an error, the message, and the actions of the entry. The copied text has
the date and the time in brackets. Errors use the error color. SQL shows in a
code block below its message. Messages use the interface font. Times and SQL
use the Logs font. Durations are client measurements, for example
`Query finished on the server (842 ms)` or `Fetched rows 1–2,250 (all rows)`.
Numbers group their digits.

Use **Font Family**, **Font Size**, and **Line Height** in the Logs section of
Settings to change the times and the SQL. The default font is JetBrains Mono,
and the default line-height multiplier is 1.2.

A code block of more than 5 lines shows its first 5 lines, which fade out at
the bottom. Query buttons are inside the top-right corner of the code block.
A separate lane keeps SQL clear of the buttons. Click **Expand query** to show all lines,
and **Collapse query** to show 5 lines again. **Copy query** on a submitted
query copies all of its SQL, also the lines that a collapsed block does not
show.

Logs show only the rows on the screen and near it, so a long history scrolls
and selects text without delay. While you are at the end of Logs, the list
follows new entries. When you scroll up, it keeps its place. Drag in the text
to select it, or double-click a word. A selection can continue across
entries.

Logs show only the work that changes something for the tab. A failed
keep-alive shows with its SQL and the error, because it closed the session.
Select **Show activity** on that line to see the other work of the connection.
Successful keep-alives and metadata refreshes show only in
[Activity](activity.md). Qrow does not retrieve Kyuubi or Spark logs. It does not show individual row
batches.

Qrow keeps Logs history in memory. Closing the query tab or quitting Qrow
deletes that history. The Logs toolbar shows the number of entries in a chip,
and its commands as icon buttons with tooltips. **Copy all logs** copies all
stored entries with their dates and times. **Copy latest error** copies the
latest error with its date and time. It shows only when the history has an
error. **Clear logs** deletes the current history. Text selection and the copy
commands preserve multiline text and Unicode error details.

Qrow selects Logs when a query fails. It selects the result tab of the query
when the query succeeds, after the first preview fetch or completion without a
result set. This applies even if you selected Logs before completion. You can
select Logs or any result tab again after completion. Background queries update their own panel without changing
the active query tab. A failed background query shows a red dot on its tab.
A successful background query shows a green dot until its Results show.

## Query tab state

Each query tab has one status dot before its close button:

| Dot | State |
| --- | --- |
| Dim blue | The session is connected and idle. The dot uses 40% opacity. |
| Faint blue | The session is connecting. The dot uses 20% opacity. |
| Blue | Query or session work continues. |
| Green | A query result is ready and unread. |
| Red | A query or keep-alive error is unread. |
| No dot | No live session, work, or unread result. |

Point to the dot to see the tab name and a short status beside it. The status
uses secondary text. The name and status share a vertical center. If the name
wraps, the status stays beside its first line. The accessible name also gives
the states in words.
The dot shows SQL execution and session state. The priority is error, running
work, connecting, unread success, then connected and idle. Assistant turns and
approval requests use the
[conversation indicators](assistant.md#conversation-state). SQL that the
assistant runs uses the same query dot.

Results and errors that finish behind [Activity](activity.md) stay unread.
Show the Results to read a successful query. Show Logs to read an error.
A new execution clears the unread outcome of that tab. Reading one tab does
not read the other tabs of its connection. When you read the outcome, the
dot returns to dim blue if the session stays open. Otherwise, it disappears.

## Logs history

Qrow puts Logs entries into history groups. One group holds all entries of
one query execution. An entry without an execution has its own group. Examples
are a failed keep-alive, a disconnect, and rejected SQL.

Qrow limits the history of each query tab to 100 execution groups, 50 other
groups, and 8 MiB of text. When one type of group is more than its limit, Qrow
removes the oldest complete groups of that type. Thus disconnects and rejected
SQL do not remove query history. When the text is more than 8 MiB, Qrow removes the oldest
complete groups of any type. Qrow keeps the latest execution and the group
of the latest error. A single latest execution can be more than 8 MiB. Qrow
adds an `Older log entries were removed` line at the start of Logs history when it
removes old groups. The line marks the boundary before the retained entries.
It has no timestamp because it does not describe a timed event. The line
appears in the entry count and **Copy all** output.

## Manage tabs

Press **⌘T** or click **+** in the tab strip to create a tab. The new tab belongs
to the active connection and has its own session.

Press **⌘1** through **⌘9** (**Ctrl+1** through **Ctrl+9** on Linux and
Windows) to select a query tab by its position from the left under the active
connection. If that position has no tab, the selection does not change. These
shortcuts do not switch tabs while a dialog is open. When the assistant is maximized, these
shortcuts and **⌘T** operate on conversations. See
[Work with SQL](assistant.md#work-with-sql).

A tab that is not selected is at most 240 points wide. A long name ends in an
ellipsis. The selected tab grows to show its full name. Only a name that is
wider than the visible strip ends in an ellipsis. When you select another tab,
the previous tab shrinks back. When the strip is short of room, the tabs that
are not selected shrink, down to a width that shows a short name like
`Query 12` in full. When only a little room is missing, they shrink a little
more, so a few tabs fit without a scroll. Below these widths, the strip
scrolls:

- Scroll it with a trackpad swipe or the mouse wheel. When the scroll stops,
  a tab starts exactly at the left edge. At the end of the strip, the last tab
  ends at the right edge.
- An edge with more tabs past it shows a short shade. A tab that an edge cuts
  fades into the strip, and it hides its status dot and close button. A tab
  cut by the left edge shows the start of its name at the edge.
- Click a cut tab to select it. The selected tab always shows in full. The
  strip scrolls to it after you select it, add or close a tab, rename a tab,
  or change the width of the window, the sidebar, or the assistant pane.
- Point to a tab to see its full name and its status in a tooltip, for example
  `Query 5` and `Not connected`. Each tab shows this tooltip, also the selected
  tab and a tab with a status dot. Tab tooltips close when the pointer moves
  away, when the strip scrolls, and when the window changes size.

After you close a tab, the remaining tabs keep their widths until the content,
selection, or available space changes. Pointer movement does not change tab widths.

Each connection always has at least one tab. Closing or moving the last tab
creates a blank replacement. See [Connections](connections.md#manage-tabs-under-a-connection)
for copy and move actions.

Right-click a tab and choose **Rename…**. The **Rename Tab** dialog opens with
the current name selected, so you can type a new name at once. Enter a unique
name, or leave the field empty to keep the current name. Renaming preserves
the SQL, connection, and downloaded results.

A busy tab cannot close. A tab also cannot close while its [assistant
conversation](assistant.md#conversations-and-query-tabs) works or waits for
approval. Switching connections or tabs does not stop work in another tab. See [Connections](connections.md) for session behavior.

## Cancel work

Click **Cancel** to request cancellation. A request does not prove that the
server has stopped the query. Cancellation cannot roll back completed SQL.

During connection setup and query submission, Qrow interrupts active Trino and
Postgres transports, and interrupts Kyuubi after TCP connection. Qrow then
closes the session so the next **Run** reconnects. It cannot stop a system DNS
lookup or a Kyuubi TCP connection attempt that has already started in the OS;
for Trino and Postgres, Qrow stops waiting for that lookup immediately. During
result fetching, cancellation releases the cursor and keeps rows that Qrow has
already downloaded.

For Kyuubi, each network read waits up to the
[response timeout](connections.md#authentication-and-connection-failures) of
the connection, 300 seconds by default. This is not a limit on the total query
duration. A read that times out fails with `Kyuubi did not answer within 300
seconds`, with the timeout of the connection. A failed cancellation request is reported as an error.

For Postgres, see [Postgres limits](connections.md#postgres-limits) for timeout
and transaction behavior. For Trino, see [Trino limits](connections.md#trino-limits).

On application exit, Qrow uses the [workspace close
confirmation](workspace.md#quit-and-save) if a query is active, then requests
cancellation and session cleanup. It waits up to one second for worker
shutdown. If the server cannot be reached, server idle and session timeouts
remain responsible for abandoned resources.

## Errors and limitations

SQL, Logs history, and downloaded rows remain available after a query or
fetch failure. Reconnection requires an explicit Run and does not restore
session settings from earlier SQL statements.

## Comment SQL

Select code and press **⌘/** on macOS or **Ctrl+/** on Linux and Windows to
toggle line comments. You can also right-click in the editor and select **Toggle line comment**.
With no selection, the command changes the current line.

The command adds `-- ` after the indentation of each selected line that is not
blank. If all these lines already start with `--`, it removes one comment
prefix and one space after it, if present. A selection that ends at the start
of a line does not change that line. Blank lines stay the same.
Press **⌘Z** on macOS or **Ctrl+Z** on Linux and Windows once to undo the command.

## Format SQL

Right-click in the SQL editor and choose **Format**, or press **⌥⌘L**.
If you select text, the command formats each statement in that selection.
Otherwise, it formats the statement at the cursor. Text between statements
stays the same. Press **⌘Z** once to undo the command.

The command uses **Tab Size** and **SQL Keyword Case** from
[Editor settings](workspace.md#appearance-and-layout). It does not run SQL
or open a connection. Formatting runs only when you request it.

The formatter checks that SQL tokens stay the same. If the check fails,
the command keeps that statement and shows a warning. Unsupported statements
also stay the same. The command uses the quoting rules of the connection
type: Spark SQL, Postgres, or Trino. Quoted text keeps its exact content.

## Complete names

Press **Tab** after a name, a dot, or `FROM` and a space to show the
common table expressions, schemas, tables, views, columns, SQL keywords, and
built-in functions that can go at the cursor. Press
**Tab** after `SELECT`, `WHERE`, `AND`, `ON`, `BY`, a comma, or a comparison
and a space to show the columns of the tables, common table expressions, and
subqueries in the statement. In other
places, and when no item fits, **Tab** indents. **Tab** also indents when
only spaces are before the cursor on its line, and when a name starts at the
cursor. To stop suggestions, turn
off **Autocomplete** in the Editor section of
[Settings](workspace.md#appearance-and-layout).

Turn on **Autocomplete on Pause** in the Editor section of
[Settings](workspace.md#appearance-and-layout) to open the list automatically
after a short pause while you type. The list opens after a dot, after one or
more characters following a dot, or after two or more characters of a name,
SQL keyword, or built-in function. It does not open after spaces, when the
typed text already matches the only suggestion, or when you move the cursor
without typing. Pause suggestions use only cached metadata and the current
statement. They do not read metadata from the server or show notices. **Tab**
still opens the list immediately.

The list uses the SQL statement around the cursor and the
[metadata copy](connections.md#browse-schemas) of the
connection. It does not run SQL while you type. While **Autocomplete** is
on, the editor loads the copy from this computer when it gets focus. While
**Autocomplete** is off, the editor does not load the copy. The list shows:

- After `FROM`, `JOIN`, `INTO`, `UPDATE`, or `TABLE`: the visible common table
  expressions, then the schemas, then the tables and views of the default
  schema. For Kyuubi, the default schema is the initial database. For Trino,
  it is the initial schema. For Postgres, it is `public`.
- After `schema.`: the tables and views of that schema.
- After `alias.`, `table.`, or a common table expression or subquery alias and
  a dot: the columns of that table, view, common table expression, or subquery.
- In expression positions: the columns of the tables, views, common table
  expressions, and subqueries in the current query scope. Correlated
  subqueries also include outer aliases. When you type characters, built-in
  functions for the connection type and SQL keywords for the current clause
  also appear after matching columns.
- In other clause positions after you type characters: SQL keywords for that
  clause, or SQL data types inside `CAST(... AS ...)` and after Postgres `::`.

SQL keywords and built-in functions use the **SQL Keyword Case** setting in
[Editor settings](workspace.md#appearance-and-layout). Common table
expressions, subqueries, SQL keywords, and built-in functions work without
cached metadata, including when metadata refresh is disabled.

Type to filter the list. Names that start with the typed text come first,
then names that contain it, then names that contain its letters in order.
SQL keywords and built-in functions match only from their start.
Letter case does not matter. While you type, the list stays under the start
of the name and does not become narrower, so the box beside it stays in
place. Use **↑** and **↓** to select an item, and
**Enter** or **Tab** to insert it. **Escape** closes the list. The list also
closes when you type past the name or click outside the list.

Qrow puts a name in quotes only when the name needs them, with the quotes of
the connection type. A column name that more than one table of the statement
has goes in with its alias, for example `b.status`. A tag at the right of the
other columns shows their alias. When the selected name has a comment, a box
beside the list shows it. If the connection has a
[dbt project](connections.md#attach-a-dbt-project), the box shows the dbt
description of the table or column instead, when it has one. The box shows
Markdown, and only the start of the first paragraph, up to about 140
characters. The box also shows a name or a type that the list cuts or hides.

Each row shows the kind or the type of its name at the right. When a row is
too narrow, the list cuts the type first. If the name leaves almost no space,
the row does not show the type. Point to a row to see a cut name or type in
full.

When the list needs data that the copy does not have, Qrow reads it, like
**Refresh metadata** on that table or schema in the tree. This read can open a
session. If the read fails and the list has no names, the list closes and
a toast shows **Could not load metadata for** and the name of the table or
schema. Select **Retry** in the toast, or press **Tab** again, to read
again. Select **Show activity** to see the error in
[Activity](activity.md). If the list has other names, the message,
**Retry**, and **Show activity** show below them. For a connection that
Qrow never read, a toast shows **No cached metadata**. Select **Refresh** in
the toast to read the connection. The list then opens at the cursor again.
For a connection with **Refresh** set to **Disabled** on its
[Metadata page](connections.md#browse-schemas), the toast tells you to turn
on metadata refresh. Qrow does not read metadata for that connection.

When the metadata of a schema in the list is older than the
[Refresh Period](connections.md#refresh-metadata-automatically) of the
connection, the list shows `schema is stale` below the names. Select
**Refresh** to read the schema again.

A schema that Qrow read and that has no tables or views is dimmed in the
list and says **empty schema**. You can still insert it. After the name of
such a schema and a dot, **Tab** shows **No tables or views in** and the
schema name in place of names, with the same status line as other lists.

The status line of the list has a dot, with the same colors as the dots of
connections: blue while Qrow reads metadata, yellow for stale metadata, and
red for a failed read.

Limitations:

- The list does not know columns of table functions or infer types of computed
  expressions in common table expressions and subqueries.
- The list shows at most 200 items. Type more characters to find others.

## Go to definition

Go to Definition shows where a name in the SQL editor is defined. Do one of
these:

- Put the cursor on a name and press **F12**.
- Hold **⌘** (**Ctrl** on Linux and Windows) and click a name. While you hold
  the key, the name under the pointer is underlined when it has a definition.
- Right-click a name and select **Go to definition**.

Each part of a dotted name has its own definition. In
`avia.bookings.amount`, `avia` goes to the schema, `bookings` goes to the
table, and `amount` goes to the column. An alias goes to its table.

The definition is the first of these that applies to the name:

- A common table expression, a subquery alias, or one of their columns: the
  editor selects the name where the statement declares it. A column that
  comes from `*` goes to the column of its table.
- A table or view that a dbt model, seed, snapshot, or source builds, or a
  column of it: the **Show dbt details** sheet opens, as from Quick Jump. For
  a column, the **Columns** part opens, scrolls to the column, and shows it
  with a highlight.
- Another schema, table, view, or column of the
  [metadata copy](connections.md#browse-schemas): the Connections sidebar
  opens if it is hidden. The tree expands to the row, selects it, and scrolls
  it into view.
- A column without a table name that more than one table of the statement
  has: a list of these tables opens below the name. Select a table, or press
  **Escape** to close the list.

If the metadata copy does not have the columns of the table, the tree selects
the table and reads its columns. If the copy does not have the tables of the
schema, the tree selects the schema and reads its tables. For a name that the
copy does not have, a notice tells you to refresh the metadata. Go to
Definition does not read metadata while you hold ⌘.

If the connection has a [dbt project](connections.md#attach-a-dbt-project),
a faint dashed line in the text color marks each table that a dbt resource
builds, and each column of such a table. A click with ⌘ on such a name opens
its dbt details. The editor marks names in SQL up to 64 KB.

Point to a table or column that a dbt resource builds. After a short pause, a
box below the name shows the start of its dbt description, as the details box
of the suggestions does. A name without a dbt description shows no box. The box
shows only while the pointer is on the characters of the name. Empty space
after the end of a line or below the last line shows no box. The box closes
when the pointer moves off the name, and on a key, a click, or a scroll.

To find a schema, table, view, or column in the schema tree, right-click its
name and select **Show in schema tree**, or run it from the
[Command Palette](workspace.md#command-palette-and-quick-jump). The tree selects the row as Go to
Definition does, also for a table that a dbt resource builds. A name that the
statement declares, for example a common table expression, has no row.

Show in Schema Tree has no shortcut by default. To set one, or to change the
shortcut of Go to Definition, open **Settings → Shortcuts** and find them in
the Editor group.

Limitations:

- Go to Definition does not go to functions, to columns of table functions,
  or to a `SELECT` alias from `ORDER BY`.
- After the tree reads the columns of a table, it selects the table, not the
  column. Press **F12** again to select the column.
- When the editor does not have the keyboard focus, the underline shows only
  after you move the pointer.

## Syntax

The editor highlights SQL syntax and the full width of the active line. SQL
keywords such as `DESC` share one keyword color. In light themes with a
saturated comment color, comments use the muted text color. An empty editor
shows the hint `Write SQL, then press ⌘↩ to run`. In a narrow editor, the hint
wraps.
Language server features are not available.

## Design

The [UI](../src/ui.rs) reads selected text through the native input handler.
Native selection ranges use UTF-16 offsets. Rust string offsets use bytes.
Using the input handler preserves selections that contain emoji or non-Latin
text. The [SQL validator](../crates/qrow-core/src/sql.rs) checks statement boundaries locally.
The tint and **Run** use the same statement search, so the tint shows the SQL
that **Run** sends. In SQL larger than 64 KB, the search for the tint runs on a
background thread after each edit. The tint moves when the search ends.

The [worker](../crates/qrow-core/src/worker.rs) runs connection, execution, and fetch work outside
the UI thread. The [connector](../crates/qrow-core/src/connector/hive.rs) sends cancellation over
a separate authenticated transport. This prevents cancellation from waiting
behind a blocked fetch on the query transport.

Cancellation depends on the server accepting the operation handle on that
transport. The [E2E tests](testing.md#suites) check server-side
cancellation in its reference configuration. This evidence does not prove
transaction rollback or cancellation compatibility with every Kyuubi deployment.
