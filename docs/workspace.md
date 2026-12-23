# Workspace

Qrow saves your workspaces and settings automatically. Restored tabs do not
connect to a database until you run SQL.

## Workspaces

A workspace holds one set of connections, sign-ins, shared metadata, query
tabs, pane layout, and assistant conversations. Use separate workspaces for
different teams, projects, or environments.

On macOS, use the **Workspace** menu in the menu bar. On Linux and Windows,
open the application menu and select **Workspace**.

From the **Workspace** menu, you can:

- Select a workspace name to switch to that workspace in the current window.
- Select **New workspace…** to create a workspace and switch to it.
- Select **Manage workspaces…** to open the **Manage Workspaces** dialog.
- Select **Import workspace…** to import a `.qrow-workspace.json` file into a
  new workspace.
- Select **Export workspace…** to save a portable `.qrow-workspace.json` file
  of the active workspace.
- Select **Back up workspace…** to save a full JSON backup of the active
  workspace.
- Select **Reveal workspace folder** to open the folder of the active workspace
  in your file manager.

When you switch workspaces, Qrow saves the active workspace, closes its live
sessions and background workers, and loads the next workspace in the same
window. Qrow opens one workspace per window. If a query, an export, a browser
sign-in, a metadata refresh, or an assistant turn is running, Qrow asks you to
confirm before it switches.

**Manage Workspaces** lists each workspace with its connection count and tab
count. Select a workspace by clicking it or using the **Up** and **Down** arrow
keys, then click **Switch** or press **Enter** (or double-click an inactive
workspace) to open it in the current window. Open the actions menu (**⋯**) on a
workspace to:

- **Rename…** to change its name. Workspace names must be unique and are not
  case-sensitive.
- **Duplicate** to copy its connections, sign-in definitions, shared metadata,
  tabs, layout, and SQL into a new workspace with new identifiers. Passwords,
  sign-in tokens, account identities, and assistant transcripts are not copied.
  You must enter passwords or sign in again in the new workspace.
- **Export…** to review export options and save a portable
  `.qrow-workspace.json` file.
- **Reveal folder** to open its folder in your file manager.
- **Delete…** to remove the workspace after confirmation. You cannot delete the
  only workspace. After removing the workspace from the list, Qrow attempts to
  delete its workspace folder, its local cache folder, and its saved passwords
  and sign-in tokens from the system secret store. If any cleanup step fails,
  Qrow records the failure in [Activity](activity.md).

### Share and back up workspaces

Use **Export workspace…** to share a workspace with a colleague. The **Export
Workspace** dialog lets you review what to include before saving a portable
`.qrow-workspace.json` file (up to 16 MiB). The bundle always includes
connection settings, sign-in definitions, shared metadata, tabs, and pane
layout. It always omits passwords, sign-in tokens, account identities, local dbt manifest paths, custom keep-alive SQL, app-wide settings,
and assistant transcripts. **Include saved SQL**, **Include session
parameters**, and **Include assistant notes** are unchecked by default because
they can contain secrets or local paths. Check any included SQL, session
parameters, and assistant notes for secrets before you share the file.

Use **Import workspace…** to import a `.qrow-workspace.json` file (up to
16 MiB). Qrow creates a new workspace with a unique name and new identifiers,
so the import does not overwrite existing workspaces or share secret-store
entries. Imported connections disable automatic keep-alive queries until you
enable them. You must enter passwords or sign in again for imported
connections. **Workspace → Import workspace…** requests a switch to the new
workspace; **Manage Workspaces → Import…** adds the workspace and keeps the
dialog open.

Use **Back up workspace…** to write a snapshot of one workspace's
`workspace.json` file, including its local dbt manifest paths, assistant
conversation metadata, and any fields from newer Qrow versions, to a file that
you choose. A backup does not include app-wide settings, local caches, saved
conversation transcripts, or credentials. **Import workspace…** does not open a
backup file because it requires the portable `.qrow-workspace.json` format.

## Appearance and layout

Press **⌘,** or select **Qrow → Settings…** to open the Settings window. If
the window is open, ⌘, brings it to the front. Press **⌘W** or **Escape**, or
click the close button, to close it. Changes apply immediately. Qrow saves
them for all workspaces except [MCP access](mcp.md), which it saves for each
workspace on this computer. A number that you type applies when it is complete.
The window has a fixed size. You can
minimize it, but you cannot zoom it or use it in full screen.

The Appearance page shows the **Interface**, **Conversations**, **Editor**,
**Logs**, and **Charts** sections. Interface has **Theme**, **Scale**, and
**Font Family**. **Scale** applies to both the workspace and Settings.
Conversations, Editor, and Logs have **Font Family**, **Font
Size**, and **Line Height**. Charts has **Font Family** and **Font Size**. The
interface font applies to controls and results. Editor also has
**Tab Size**, the number of spaces for each indent level. The default is 2. The
Tab key and SQL that Qrow formats for the assistant and **Format** use this
size. The editor indents with spaces. **Autocomplete** is on by default. When
it is off, the Tab key only indents and the editor does not
[complete names](queries.md#complete-names). **Autocomplete on Pause** is off
by default. Enable it to open the suggestion list automatically after a short
pause while you type. This setting is unavailable while **Autocomplete** is
off. **SQL Keyword Case** is the last Editor
setting. It applies to **Format**, autocomplete SQL keywords and built-in
functions, and SQL that the [assistant](assistant.md) writes.
Find and Replace buttons show tooltips with their available shortcuts.

**Smooth Caret** is off by default. Enable it in the Editor section to animate
short horizontal caret movements in the editor, its Find and Replace fields,
and the connection and conversation search fields. Text appears immediately. Mouse clicks,
line changes, selections, scrolling, and large jumps keep immediate caret
movement. The system reduced-motion setting disables the animation.

**Smooth Scrolling** is also off by default. Enable it in the Editor section
to smooth discrete mouse-wheel steps. Trackpad gestures, caret navigation,
and scrollbar dragging keep their immediate response. Typing, a mouse click,
or a direct scroll change stops pending wheel movement.

**Smooth Transitions** is in the Interface section and is off by default.
Enable it for short transitions when query tabs, result tabs, and sidebar
panels change. Collapsing and expanding results also uses this option. The
previous split returns on expansion, and a second toggle reverses the motion.
Assistant maximize and restore also use this option. Sidebars expand and
collapse without changing the width of
their contents during the transition. Controls leave the sidebar when it
starts to close. A second toggle reverses the motion.
Content changes keep text visible. Editor text stays in position when tabs
change. Typing stops the editor fade at once.
Your messages fade in as a whole, without sliding. Each new part of an
assistant reply fades as it arrives.
New tool-call cards also fade in. Their status and result updates stay immediate.
Quick Jump and the Command Palette fade in when they open, and fade out when
Escape, a click outside, or their shortcut closes them. A selected row closes
the palette at once. The highlight glides to the selected row, and the list
height eases when the number of results changes. While the list is full, its
height stays the same. Results fade in when the palette changes between Quick
Jump and Commands. Results that follow typing change at once.
Window and splitter resizing stay immediate. Activity slides in from the right
and closes toward the right. Its contents keep their full width during motion.
These options follow the system reduced-motion setting.

**Smooth Composer Caret** and **Smooth Composer Resize** are in the
Conversations section. Both are off by default. The caret option animates
short horizontal movements while text appears immediately. The resize option
animates message-field growth and shrinkage, including after Send. Window and
splitter resizing stay immediate. Both options follow reduced motion.

**Buffered Replies** is also in Conversations and is off by default. Enable
it to wait for complete assistant messages and then fade them in at their
full height. Reduced motion removes this fade. See
[assistant replies](assistant.md#work-with-sql) for the wait and interruption behavior.

Editor settings apply to SQL. Logs settings apply to log entries.
Conversations settings apply to assistant messages. Code in messages keeps
its code font. Charts settings apply to the axis labels of
[result charts](results.md#chart-a-result). Line height is relative to the
font size. Scale multiplies the Editor, Logs, Conversations, and Charts font
sizes.

Qrow includes two fonts. **IBM Plex Sans** is the default font of the interface
and of conversations. **JetBrains Mono** is the default font of the editor, the
Logs, and code in assistant messages. JetBrains Mono shows its ligatures, for
example `>=` shows as one sign. Each font picker also has a **System Font**
option. This option uses the macOS interface font.

The theme defaults to **System**. System follows the macOS appearance and uses
GPUI Kit's default light or dark theme. The selector also includes One Dark,
CM Twilight, and the themes bundled from GPUI Kit. CM Twilight is darker than
One Dark. It uses the navy and orange colors of twilight in Chiang Mai. One
Dark draws charts in its blue. A
selected theme takes effect immediately. The title bar of each Qrow window
follows the theme.

The Export page has the **Copy** and **Replay** sections. See
[Select and copy cells](results.md#select-and-copy-cells) for Copy Format and
[Export all rows](results.md#export-all-rows-and-reuse-a-download) for Replay Limit.

The Assistant page has the **General**, **Codex**, and **Claude Code** sections. See
[AI assistant](assistant.md#set-up-the-assistant) for these settings.

The Shortcuts page sets the keyboard shortcuts. See
[Keyboard shortcuts](#keyboard-shortcuts).

Select a page or section in the list at the left. A selected section scrolls to
the top of the page, as far as the content allows. Click the name of the
current page to show or hide its sections. Use the search box above the
list to show only settings that match a word in their name or description.
Each section is a card with a border, and a line separates the settings in a card. Each
setting shows a description below its name. A long description wraps, and the
controls stay aligned at the right. A message about a setting shows below its
description. The control stays at the vertical center of the row.

The Appearance, Export, and Shortcuts pages each have a reset button at the
right of the page title. The button shows only when a setting of the page is
different from its default. Click it, then click **Reset** in the confirmation
to restore the defaults of that page. The reset of Appearance includes the
System theme, the default fonts, and SQL Keyword Case. Other pages do not
change. The Assistant and Updates pages do not have a reset button. If a saved
font or theme is unavailable, Qrow uses a default and reports the
substitution.

The sidebar at the left of the window shows
[Connections](connections.md) or [Sign-Ins](connections.md#sign-in-with-openid-connect).
The two buttons at the left end of the status bar choose the sidebar. Click the
button of the visible sidebar to hide it. After these buttons, the status bar
shows the connection of the active tab, which **Run** uses. The toolbar of the
editor does not show the connection. The right end of the status bar shows the
save state of the workspace. Press **⌘B** to show or hide the
Connections sidebar. **View → Toggle sidebar** hides or shows the sidebar that
was visible last. The **View** menu has the commands of both buttons. A workspace without a saved
layout opens with the Connections sidebar. When the focused part of
the workspace closes, for example the result table after a failed query, the
SQL editor gets the focus. Thus shortcuts like **⌘B** continue to operate. Drag the sidebar divider
to change its width. In a narrow window, the sidebar gets narrower only when the
work area would be narrower than 560 points. Drag the divider above Results or Logs to change the
editor height.
Qrow saves the left sidebar visibility, selected sidebar panel, sidebar width,
and editor height ratio in each workspace. Qrow saves the optional
[assistant pane](assistant.md) width in app-wide `settings.json`. Qrow saves
the main window's normal or maximized state, position, size, and display in
`window.json` on each computer; full-screen state is not saved. If the saved
display is not connected or the saved bounds cannot be restored safely, Qrow
centers the window at its default size. On Wayland, the compositor controls
window placement.

## Keyboard shortcuts

The shortcuts in this documentation are the defaults. On Linux and Windows,
Ctrl replaces ⌘. To change a shortcut, open **Settings → Shortcuts**. The page lists the
commands in groups: Query, Tabs, Results, Result Grid, Editor, Connections,
Assistant, Dialogs, and Application. Each command has one shortcut or none.
Some commands do not have a default shortcut, for example **Cancel Query**,
**Export Results**, **Inspect Cell**, **Toggle Chart**, **Next Tab**, **Pin Result**, **Refresh
Metadata**, **Focus Editor**, **New Workspace**, **Manage Workspaces**,
**Import Workspace**, **Export Workspace**, and **Back Up Workspace**. Give them
a shortcut on this page.

To set a shortcut:

1. Click the keys of the command, or **None** if it has no shortcut. A field
   shows **Press keys…**.
2. Press the new keys. A letter, a number, or a symbol must have ⌘, ⌃, or ⌥.
   Arrows, Enter, Tab, Home, End, Page Up, Page Down, and function keys can be
   alone.
3. The shortcut applies immediately. Menus and tooltips show it.

You can also move to a field with Tab and press Enter or Space. While a
field records, Escape cancels and Delete removes the shortcut. Other keys, for
example ⌘W, do not operate their commands. A click in another control, or
another page, ends the recording. To remove a shortcut
later, move the pointer over its field and click the **Remove shortcut**
button. A changed shortcut has a **Reset** button that shows its default.

A message below the command name shows a problem. While the field records, a
red or amber message also gives the field a border in the same color:

- Red: the keys cannot be a shortcut, or a fixed key of the same place uses
  them, for example Up in the result grid. The field continues to record.
- Amber: another command in the same place uses the keys. Click **Replace** to
  move the keys to this command. The other command then has no shortcut.
  Press other keys or Escape to keep the other shortcut.
- Blue: the keys also operate a command in a place inside the window, for
  example in the SQL editor. The message tells which command operates there.
  Run Query also operates in the SQL editor, so it cannot share keys with an
  editor command.

Use **All**, **Customized**, and **No shortcut** to filter the list. Click
**Find by keys** and press keys to show the commands that use them. The
Settings search also finds commands by name.

The editor commands (Find, Replace, Indent, Outdent, Undo, Redo, and Select
All) apply to text fields. The other editor keys, for example the arrow keys,
do not change. Escape always closes Activity, Settings, and dialogs.

Qrow saves only the shortcuts that you change. Other commands get new default
shortcuts from later versions.

Known limitations:

- Without a shortcut for the editor's Select All, **Edit → Select all** in
  the macOS menu bar still shows ⌘A. Read-only text keeps ⌘A.
- On Linux and Windows, Ctrl is the primary modifier. Shortcuts that a
  workspace from macOS saved with ⌃ and with ⌘ can then use the same keys.
- A Settings search can hide the Shortcuts page and its filters. Clear the
  search to show them again.

## Command Palette and Quick Jump

Press **⌘K** (**Ctrl+K** on Linux and Windows) or select **View → Quick jump…**
to open Quick Jump. Quick Jump searches in-memory data offline without network
requests:

- Schemas, tables, views, and columns from cached connection catalogs. Enter a
  dotted name such as `table.column` or `schema.table.column` to match columns
  and relations directly. Enter `table.` with a trailing dot to list columns of
  a matching table.
- Open query tabs across all connections in the active workspace.
- Connections and workspaces.

Each result shows its name on the first line, with the column type for a
column. The second line shows where the item is, for example
`connection / schema / table`. The connection shows only when the workspace
has more than one connection. The parts of the path that match the search are
bold. A tag, such as **Active** or **Read-only**, shows the state of a tab,
connection, or workspace. Hover over a cut name to see the full name.

A table or view that a dbt model, seed, snapshot, or source builds shows its
dbt kind, for example `dbt table`, in place of **Table**. Selecting it opens
the **Show dbt details** sheet. Selecting a column of such a table opens the
sheet at the column: the **Columns** part opens, and the column shows with a
highlight. A dbt resource without a table in the cached catalog does not show
in Quick Jump.

Selecting a schema, table, view, or column opens the Connections sidebar if it
is hidden, expands the parent nodes, selects the row, and scrolls it into view.
A schema also expands to show its tables, and a table or view expands to show
its columns. Selecting a tab, connection, or workspace switches to it.

Press **⇧⌘P** (**Ctrl+Shift+P** on Linux and Windows) or select **View →
Command palette…** to open the Command Palette. It searches available Qrow
commands and shows each command's current shortcut from **Settings →
Shortcuts**.

A command that cannot act on the current state shows a notice that tells why
and what to do, for example **Export Results** without results, **Cancel
Query** without a running query, or **Copy Name** without a selected item in
Connections. A shortcut of the command shows the same notice. The Command
Palette hides such a command from its full list. A search that finds it shows
it after the other commands, muted, with the reason in the place of its
shortcut. The palette checks the state when it opens. A command whose
target is under a dialog, Activity, or the maximized assistant does nothing.

Both modes share one modal. Type `>` at the start of the search field to switch
from Quick Jump to Commands. Delete `>` or click the mode button in the footer
to switch back. Use **↑** and **↓** to move selection, **Enter** to open or run
the selected row, and **Escape** to close the modal. Both shortcuts work also
while the **Show dbt details** sheet is open: the modal opens on top of the
sheet. You can change the
shortcuts of **Quick Jump** and **Command Palette** in **Settings →
Shortcuts**.

Known limitations:

- Quick Jump searches cached metadata and loaded dbt manifests only. Schemas,
  relations, or columns that Qrow has not cached yet do not appear until a
  metadata refresh loads them.

## Saved state

Qrow stores application settings and workspaces in the data directory. Its
default path on macOS is:

```text
~/Library/Application Support/Qrow
```

On Linux, the path is `$XDG_DATA_HOME/qrow`. If `XDG_DATA_HOME` is not set to
an absolute path, Qrow uses `~/.local/share/qrow`.

On Windows, the path is `%APPDATA%\Qrow`, in the roaming profile. If `APPDATA`
is not set to an absolute path, Qrow uses `AppData\Roaming\Qrow` in the home
directory. Home directory lookups use `HOME`, then `USERPROFILE` if `HOME` is
empty or absent.

`QROW_DATA_DIR` changes the data directory on all platforms.

The data directory contains:

- `settings.json`: application-wide settings (appearance, shortcuts, export
  options, assistant preferences, and update channel).
- `workspaces.json`: the list of workspaces and the active workspace
  identifier.
- `workspaces/<id>/workspace.json`: one workspace's connection profiles, shared
  metadata, sign-ins, connection-owned tabs, tab names, SQL, selected
  connection, last active tab for each connection, pane layout, and assistant
  conversation metadata. It does not contain assistant messages, tool
  arguments, tool results, result rows, Logs history, or harness credentials.
- `backups/`: automatic pre-migration backups and the default folder for manual
  workspace backups.

Qrow keeps machine-local files and caches in the local data directory. On macOS
and Linux, and with `QROW_DATA_DIR`, the local data directory is the data
directory. On Windows, it is `%LOCALAPPDATA%\Qrow`, in the local profile, so
these files do not roam. If `LOCALAPPDATA` is not set to an absolute path, Qrow
uses `AppData\Local\Qrow` in the home directory. The workspace lock also
protects the workspace's local directory.

The local data directory contains:

- `window.json`: the saved normal or maximized state, position, size, and
  display identifier of the main window on this computer. Full-screen state is
  not saved.
- `mcp.json`: the location of the local socket while [MCP](mcp.md) is on.
  `qrow mcp` reads it.
- `mcp-clients.json`: the [MCP clients](mcp.md#see-connected-clients) that
  connected in the last 30 days.
- `workspaces/<id>/mcp-access.json`: the MCP switch and the IDs and settings
  fingerprints of the selected connections.
- `workspaces/<id>/mcp-audit.jsonl`: the [MCP history](mcp.md#mcp-history) of
  the last 30 days, with the SQL of MCP clients.
- `workspaces/<id>/catalog/`: the [schema copies](connections.md#browse-schemas)
  of the workspace.
- `workspaces/<id>/dbt/`: the compact copies of attached
  [dbt manifests](connections.md#attach-a-dbt-project) of the workspace.
- `workspaces/<id>/assistant/transcripts/`: the saved
  [assistant conversations](assistant.md#saved-conversations) of the workspace.

When a Windows workspace roams to another computer, that computer has no schema
copies and no dbt copies until a refresh or a manifest load makes them. The
assistant conversations show in the list, but their saved copies stay on the
first computer.

Qrow keeps the [schema copy](connections.md#browse-schemas) of each connection
in a separate file in `workspaces/<id>/catalog/`. The file name is the profile
identifier. [Shared metadata](connections.md#share-metadata) has one file, with
the identifier of the shared metadata as its name. A schema copy contains
schema, table, view, and column names, their types, and their comments. It does
not contain refresh errors. Qrow deletes the file when you delete the
connection, when the connection starts to share metadata, or when no connection
uses the shared metadata any more. Qrow ignores the file of a connection that
belongs to another host, port, username, or set of session parameters, and makes
a new copy. A change to one of these settings does not clear shared metadata. If
Qrow cannot open the workspace, it does not write schema copies.

Qrow keeps a compact copy of each [dbt manifest](connections.md#attach-a-dbt-project)
in `workspaces/<id>/dbt/`. The copy has the names, descriptions, tests, and
lineage of the manifest, and the positions of its SQL texts, but not the SQL.
Qrow deletes a copy when no connection uses its manifest. If Qrow cannot open
the workspace, it keeps the copies only in memory.

Qrow keeps a [copy of each assistant conversation](assistant.md#saved-conversations)
in `workspaces/<id>/assistant/transcripts/`. A copy has the messages, replies,
errors, and tool call cards of the conversation, including tool arguments and
results. Qrow deletes a copy when you delete its conversation. If Qrow cannot
open the workspace, it does not save copies.

Passwords and sign-in tokens remain in the [system secret store](connections.md#authentication-and-connection-failures).
Passwords, tokens, and result sets are not written to the workspace file. Each
workspace keeps its own [sign-in](connections.md#sign-in-with-openid-connect)
configurations and the issuer, subject, name, and email of each signed-in
account. SQL text is stored as plain text. Do not put passwords into saved SQL
or session parameters.

Workspace version 3 adds the optional assistant state. Qrow gives version 1
and version 2 workspaces safe assistant defaults during load. The assistant is
off by default. The migration preserves connections, tabs, SQL, active-tab
state, and appearance settings.
Workspace version 4 links each assistant conversation to a query tab. When
Qrow loads an earlier workspace, the conversation that was open gets the active
tab. The other conversations load without a query tab, under the connection
that was active. An earlier version of Qrow cannot open a version 4
workspace.
Workspace version 5 adds shared metadata. Earlier workspaces load
without shared metadata. An earlier version of Qrow cannot open a version 5
workspace.
Qrow ignores the removed **Schema refresh logs** option of a connection, because
[Activity](activity.md) always records refreshes. The next save removes the
option from the file.

Workspace version 7 adds the database type of each connection. Profiles from
older workspaces use Kyuubi. Earlier versions of Qrow cannot open a version 7
workspace. Trino external authentication is stored on the connection, without
an issuer or sign-in reference. Earlier Trino sign-in references load as
external authentication. The next save removes their obsolete sign-in records.
Direct OIDC sign-ins and their references remain unchanged. The connection
host now determines where Qrow can send its OIDC token. The removed database
host lists are ignored during loading and omitted from the next save.

Workspace version 8 adds the assistant harness: the selected harness, the
model choices of Claude Code, and the harness of each conversation.
Conversations from older workspaces use Codex. Earlier versions of Qrow cannot
open a version 8 workspace, so they cannot remove the harness of a Claude Code
conversation.

Workspace version 6 adds sign-ins, and the TLS and authentication choices of
each connection. Earlier connections load with password authentication and
without TLS. They keep their identifiers and stored passwords. An earlier
version of Qrow cannot open a version 6 workspace.

Workspace version 9 separates application settings into `settings.json`, moves
workspace files into `workspaces/<id>/workspace.json`, adds `workspaces.json`,
and adds saved pane layout. On the first launch with a legacy `workspace.json` (version 8 or earlier), Qrow saves
a verbatim copy as `backups/workspace.v<version>.backup.json` before it creates
`settings.json`, `workspaces.json`, and the default workspace, and moves local
cache folders into the workspace's local directory. Once the migrated workspace
opens cleanly, Qrow removes the legacy root `workspace.json`. Earlier Qrow
builds that expect a root `workspace.json` cannot open the migrated layout
through their normal startup path.

From version 9 onward, managed files (`settings.json`, `workspaces.json`, and
`workspace.json`) record `version` and `min_reader_version`. Future schema
upgrades run one step at a time and save a pre-migration copy in `backups/`
before they write the upgraded file. If a file has a `min_reader_version`
higher than this version of Qrow supports, Qrow leaves the file untouched and
disables saving.

Postgres profiles store an optional TLS mode. A profile without this field uses
its earlier TLS checkbox. An enabled checkbox still verifies the certificate
and hostname. See [Postgres connections](connections.md#use-postgres).

## Close the window

On macOS, Qrow can keep running after you close its window. The first time that
you close the window, select **Keep running** or **Quit**. Qrow remembers the
choice. To change it, use **Settings → General → Keep Running**.

While the window is hidden, queries, exports, Assistant turns, and
[MCP access](mcp.md) continue. Tabs keep their results. Sessions follow their
[idle behavior](connections.md#sessions-and-idle-behavior), so a session with
**Keep connected** stays open until you quit. Click the Dock icon to show the
window again. A full-screen window leaves full screen before it hides. To stop
Qrow, use **⌘Q**.

On Linux and Windows, the window close button quits Qrow until you turn on
**Settings → General → Keep Running**. Then the close button minimizes the
window, and the same work continues. To show the window again, use the taskbar,
the dock, or the window switcher of your desktop. A maximized or full-screen
window returns in the same state. To stop Qrow, use **Ctrl+Q** or
**Application menu → Quit Qrow**.

Linux and Windows have these limitations:

- Some Linux window managers do not minimize windows, for example Sway and i3.
  There, the close button has no effect while **Keep Running** is on. The window
  stays open, and **Ctrl+Q** quits Qrow.
- If your Linux window manager minimizes windows but cannot show them again,
  keep **Keep Running** off.
- If you start Qrow again, it does not show the minimized window. A second
  window opens. It reports that the first process uses the data, and it does
  not save.

The window close button quits Qrow in these cases:

- **Keep Running** is off.
- The window shows the demo.
- Saving is off, for example in the second window of the same data. Qrow then
  shows **Could not save workspace** and stays open until you select an action.

## Quit and save

Qrow saves after a short editing delay. **Qrow → Quit Qrow**, **⌘Q**, and a
window close button that quits wait for confirmation that the latest workspace
is saved. You can continue to edit while a save is in progress. Qrow saves those
new edits before it exits.

If an Assistant turn or query is active when you quit, Qrow
shows **Work is still running**. Select **Keep working** to leave Qrow open.
Select **Quit anyway** to stop the active work. Qrow still saves the workspace
before it exits.

## Newer and older versions

Stable and nightly builds on the version 9 layout can share the same data
directory and workspaces. Earlier builds that expect a single root
`workspace.json` cannot open a migrated version 9 data directory through their
normal startup path. A newer version can save settings that an older version
does not know. When an older version opens such a file, it keeps those
settings when it saves. It also saves a copy of the file as
`workspace.backup.json` next to the workspace, and shows a notice that names
the version that saved the file. Each save records the version of Qrow that
wrote the file.

A setting of an item that you delete, such as a connection or a tab, goes
with the item. New settings inside the sign-in method or the metadata refresh
mode of a connection are not kept; the backup copy has them. Versions before
this behavior do not keep unknown settings and do not make a backup.

A version that does not know a kind of value, such as a new connection type,
cannot read the workspace. It then disables saving, as
[Load and save failures](#load-and-save-failures) describes.

## Load and save failures

If the workspace is corrupt, unreadable, or uses an unsupported version, Qrow
reports the failure. It leaves the file untouched and disables saving for that
run. New edits from that run will not be saved. Preserve the original file before
attempting recovery. Qrow does not provide an automatic repair tool.

Only one Qrow process can write to a data directory (`app.lock`) or to a
workspace file (`workspace.lock`). If another process has the same data
directory open, the new process reports the conflict and disables saving even
if you intend to use a different workspace. Use the original process. The
operating system releases each lock when that process exits or crashes. Do not
delete `app.lock` or `workspace.lock` to remove a lock.

A save failure is reported in the application. Do not assume changes reached
disk after a save error. If a save fails during Quit or window close, Qrow keeps
the window open. Select **Keep editing** to retain access to your SQL. Correct
the file access problem, then select **Retry save and quit**. **Quit Without
Saving** exits without confirmation that the latest edits reached disk.

The current framework cannot cancel termination requested through the macOS
Dock or system shutdown. Qrow attempts a final save for those requests, but a
failure cannot keep the window open. Use **Qrow → Quit Qrow** or **⌘Q** for
save confirmation. A force quit or system crash can lose edits that are not yet
saved.

For isolated development, see [Development](development.md#check-the-native-ui).
`QROW_DATA_DIR` changes the workspace directory, but does not isolate the secret store.
Passwords and sign-in tokens are keyed by profile and sign-in identifiers, so
a copy of a workspace shares them with the original.
The [demo](../README.md#preview) uses an in-memory workspace and does not access
databases or the secret store. The demo writes its synthetic dbt manifest to a temporary
file. It removes this file when the window closes.

## Design

The [workspace model](../crates/qrow-core/src/model.rs) holds saved data separately from live
sessions, results, and Logs history.
[Workspace export](../crates/qrow-core/src/model/workspace_export.rs) serializes and validates
portable `.qrow-workspace.json` files with an explicit field whitelist and
assigns new identifiers on import. [Storage](../crates/qrow-core/src/storage.rs) manages
`settings.json`, `workspaces.json`, machine-local `window.json`, and each
workspace's lock and background saver through [DataStore](../crates/qrow-core/src/storage/store.rs)
and the sequential [migration pipeline](../crates/qrow-core/src/storage/migrations.rs). Storage
claims an operating-system lock before it loads a writable workspace and holds
that lock until the saver stops or the window switches to another workspace.
Storage records the paths of fields that the model does not know, and puts them
back into each save; list items are matched by `id`. Each save uses a unique
temporary file. Storage flushes the file and replaces the target file on all
platforms, and flushes the parent directory on Unix before it confirms success.
This avoids a partially written file after a normal write failure.

The [UI](../src/ui.rs) schedules saves after edits and flushes the latest state
before confirmed quit. Existing workspace versions, profile UUIDs, and secret-store service
identifiers must remain compatible.

Native focus, window dragging, double-click behavior, appearance changes, and
workspace restoration need direct UI verification when changed. The existing
end-to-end suite does not establish every layout and window interaction.
