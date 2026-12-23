# Architecture

The application connects directly to Kyuubi through HiveServer2 Thrift, or to
Postgres through its native protocol, or Trino through HTTP or HTTPS. It does not need a local JVM, webview,
or separately installed database driver. Java in
the [end-to-end tests](testing.md#run-the-servers) belongs to the server fixture.

## Main components

| Component | Responsibility |
| --- | --- |
| [Application](../src/main.rs) | Select the user or demo environment and open the window. |
| [UI entry points](../src/ui.rs) | Initialize GPUI Kit, themes, the SQL language, key bindings, and menus. Wrap the root view. |
| [Shortcuts](../src/ui/shortcuts.rs) | List the commands that can have a shortcut and their defaults. Build the keymap from GPUI Kit's bindings and the user's changes, and set the menus again. The [Shortcuts page](../src/ui/shortcuts_page.rs) records and checks new shortcuts. |
| [Command Palette and Quick Jump](../src/ui/palette.rs) | Provide offline fuzzy search over commands, workspaces, connections, query tabs, and cached catalog schemas/tables/columns inside one modal. A table built by a loaded dbt resource opens its dbt details. |
| [Go to Definition](../src/ui/sql_definition.rs) | Follow a name of the SQL editor to its declaration in the SQL, its dbt details, or its row in the schema tree. Show in Schema Tree always selects the row. The [resolver](../crates/qrow-core/src/completion/definition.rs) uses the scope analysis of autocomplete. |
| [UI environment](../src/ui/environment.rs) | Select the data directory, workspace store, password and token stores, and trusted certificate authorities of a window. |
| [Window close](../src/ui/background.rs) | Hide the window and keep Qrow running, or quit. |
| [Workspace controller](../src/ui.rs) | Coordinate tabs, editor state, workspace switching, worker events, Logs history, and commands. |
| [Export](../crates/qrow-core/src/export.rs) | Keep shared preview snapshots, write CSV, and publish complete files. |
| [UI modules](../src/ui/) | Present workspace layout, workspace management, forms, settings, results, and Logs history. |
| [Logs model](../crates/qrow-core/src/logs.rs) | Group Logs entries, apply retention, and define panel transitions. |
| [Activity model](../crates/qrow-core/src/activity.rs) | Keep the Activity log of each connection, choose what goes to tab Logs, and count unseen errors. |
| [Worker](../crates/qrow-core/src/worker.rs) | Own a tab's session and coordinate execution, cancellation, and fetching. |
| [Catalog](../crates/qrow-core/src/catalog.rs) | Cache the schemas, relations, and columns of a connection or of a shared catalog, and refresh them in a [catalog worker](../crates/qrow-core/src/catalog/worker.rs). |
| [dbt index](../crates/qrow-core/src/dbt.rs) | Read a dbt `manifest.json` into a compact index of models, sources, tests, lineage, and metrics, and save the index in a [binary form](../crates/qrow-core/src/dbt/saved.rs). The index keeps the position of each SQL text in the manifest, not the SQL. |
| [Connector boundary](../crates/qrow-core/src/connector/mod.rs) | Define session operations independently of the UI. |
| [MCP service](../crates/qrow-core/src/mcp.rs) | Serve [local MCP clients](mcp.md): keep grants, run read-only queries, page results, and save the [history](mcp.md#mcp-history) that Activity shows. The `qrow mcp` bridge is a part of this module. The [window](../src/ui/mcp.rs) is its host. |
| [HiveServer2 connector](../crates/qrow-core/src/connector/hive.rs) | Implement authentication, session work, and result decoding for Kyuubi. |
| [Postgres connector](../crates/qrow-core/src/connector/postgres.rs) | Implement password authentication, TLS modes, cancellation, and text results for Postgres. |
| [External authentication](../crates/qrow-core/src/external_auth.rs) | Share in-memory tokens and cancellable browser work; let each connector implement its challenge protocol. |
| [Trino connector](../crates/qrow-core/src/connector/trino.rs) | Implement HTTP statements, session headers, cancellation, metadata, and bounded temporary results. |
| [SASL transport](../crates/qrow-core/src/connector/sasl.rs) | Open plain or TLS transports and send the SASL PLAIN password or access token. |
| [TLS](../crates/qrow-core/src/tls.rs) | Verify servers against the system trust store, with the Windows certificate verifier on Windows, or a synthetic authority in tests. |
| [Sign-ins](../crates/qrow-core/src/oidc/) | Run the OpenID Connect browser sign-in, validate ID tokens, and give access tokens to connections. |
| [Response protocol](../crates/qrow-core/src/connector/protocol.rs) | Bound response bytes and allocation before Thrift decoding. |
| [Build identity](../crates/qrow-build-info/) | Record the Git commit, release version, and update channel in a leaf crate, separate from the generated Thrift crate and the Windows resource script. |
| [Thrift bindings](../crates/qrow-thrift/) | Hold the generated HiveServer2 Thrift types in a separate crate so edits to Qrow do not recompile them. |
| [Storage](../crates/qrow-core/src/storage.rs) | Manage `settings.json`, `workspaces.json`, per-workspace locks and background savers, machine-local `window.json`, sequential [schema migrations](../crates/qrow-core/src/storage/migrations.rs), and password and token stores. |
| [Workspace export](../crates/qrow-core/src/model/workspace_export.rs) | Export and import portable `.qrow-workspace.json` bundles with an explicit field whitelist and fresh identifiers. |
| [Updates](../crates/qrow-core/src/update.rs) | Find a newer release of the build channel, verify its signed checksums and package, and install the Linux archive or the macOS DMG, or run the Windows installer. Detect installations that a package manager owns. |
| [Update UI](../src/ui/updates.rs) | Run the daily check, download in the background, show the update toasts and the About status, restart into the new version, and report an update that did not install. |

The [core library](../crates/qrow-core/src/lib.rs) lives in its own `qrow-core`
workspace crate with no GPUI dependency, and the [root crate](../src/lib.rs)
re-exports its modules alongside the UI modules behind the `ui` feature. The
application binary only opens the window. This separation lets `qrow-core`
compile in parallel with GPUI, avoids recompiling core on UI edits, permits
headless core tests, and keeps connector behavior independent of editor
controls. UI integration tests use the root library to open the real window with
a temporary workspace, synthetic passwords, and a mock sign-in provider.

## Query data flow

```mermaid
flowchart LR
    Editor[Editor and workspace] -->|Validated SQL| Worker[Per-tab worker]
    Worker -->|Session operations| Connector[Database connector]
    Connector --> Kyuubi[Kyuubi and Spark]
    Connector --> Postgres[Postgres]
    Connector --> Trino[Trino]
    Trino -->|Status and rows| Connector
    Postgres -->|Status and rows| Connector
    Kyuubi -->|Status and rows| Connector
    Connector --> Worker
    Worker -->|Events and bounded batches| Results[Results UI]
    Worker -->|Timestamped Logs events| Logs[Logs history]
    Worker -->|Timestamped Logs events| Activity[Connection Activity]
    Catalog[Catalog worker] -->|Refresh events| Activity
```

The UI reads the selection and validates statement boundaries. On a
[read-only connection](connections.md#make-a-connection-read-only), the worker
checks the SQL before it opens a session. The workspace
groups tabs by their owning connection while the worker keeps one session per
tab. The worker opens a session when needed, runs the SQL, and fetches a bounded
preview. Worker events wake the UI to update status and results. Selecting a
connection changes the visible tab group and does not stop hidden workers.

The worker sends Logs events through a separate channel. Logs events carry a
wall-clock timestamp, an execution ID, an event kind, and a measured duration
when available. The UI stores them in the tab's in-memory Logs history. It does not save them in the workspace.
Each event also goes to the in-memory [Activity](activity.md) of the
connection of the tab, without SQL. Events that change nothing for the tab,
like a completed keep-alive, go only to Activity. Catalog workers send their
refresh events only to Activity.

Each tab owns one session and can perform one active query. Tabs can work
concurrently. A catalog worker for each connection, or for each shared
catalog, reads schemas in its own session, so a refresh does not change the
session of a tab. The worker of a shared catalog runs one refresh at a time,
each with the profile of the connection that asked for it. See
[Browse schemas](connections.md#browse-schemas). [Connections](connections.md), [Queries](queries.md), and
[Results](results.md) describe the behavior and its constraints.

## Responsiveness and state

Network calls, browser sign-ins, token refreshes, and Keychain access run on
background threads. Workspace writes
use a background saver with exclusive workspace ownership. Quit and window
close wait for a save acknowledgement. [Workspace](workspace.md) describes
save recovery and the native termination limitation. Idle UI work waits for
notifications. Temporary timers
handle pending saves and forms; active server operations have their own status
checks. The caret of a focused text field blinks for 10 seconds after the last
input, focus, or window activation. Then the caret stays visible and does not
blink, because each blink repaints the window. There is no continuous idle
repaint loop.

A [transcript writer](../crates/qrow-core/src/assistant/transcripts.rs) thread saves the
[copies of assistant conversations](assistant.md#saved-conversations). It
writes each file atomically, and it writes only the last version when several
saves of one file wait. A conversation that you open reads its file on a
background thread.

The assistant worker thread owns the harness: the Codex process, or the
Claude Code processes. Codex runs all conversations in one process. Claude
Code runs one process for each active conversation, and one short control
process for the models, the account, and titles. Window commands and harness
output arrive on one channel. The worker sleeps until a command or a harness
message arrives, or until a title request or an idle conversation process
reaches its time limit. It does not poll while the assistant is idle. When
the channel is full, the Claude Code output readers wait, and Claude Code
waits for them. The window thread does not wait for the harness. **Reconnect**, the
**Enabled** setting, a harness switch, and the
[idle stop](assistant.md#pane-and-connection-state) stop the harness on a
separate thread. That thread kills the process groups of the harness if it
does not stop in 1.5 seconds.

The MCP service has no user interface dependency. Its host supplies the
connections, the sign-in state, the cached catalog and dbt metadata, and the
workers. The window is the only host, so MCP clients need a running window
process. The window calls the service after each wake. The service does not
poll. It checks grants before it asks the host for data, and it removes error
details from metadata before a client gets it. The service appends each event
to its audit log before it gives the event to the host. At the start, it gives
the saved events to the host again.

Claude Code calls the Qrow tools through an MCP server that Qrow declares in
the launch arguments. Claude Code sends the MCP messages to Qrow on the same
stream-json connection, so Qrow does not open a port or a socket. The
[Claude Code harness](../crates/qrow-core/src/assistant/claude.rs) keeps all Claude Code
message shapes in one module. Quit waits up to 2 seconds for these threads. The idle stop uses
one window timer, and it does not poll.

A window gets display refresh ticks only while GPUI requests frames. It stops
its display link 1 second after the last frame request, so an idle window does
not wake the main thread at the refresh rate of the display. When no window
has drawn for 5 seconds, a background thread tells the macOS allocator to
return its free pages one time. Thus memory that work freed, for example
the memory of long results, does not stay in the footprint that Activity
Monitor shows.
See the [macOS platform patch](../vendor/gpui-pre-macos/QROW-PATCH.md).

The assistant pane, the sidebar, the SQL editor, and the result table are
separate views. The workspace layout around them renders in each frame of
the window. A separate view renders again only when the workspace state or
its own state changes. Thus a keystroke in the editor renders the editor
again, but not the sidebar or the result table. Typing in the message field or
a streamed reply renders the pane again, but not the other views. The Logs
panel renders with the workspace layout. The transcript renders only the
messages on screen. GPUI does not keep the accessibility nodes of a view that
it does not render again. Thus, while an accessibility client such as
VoiceOver reads the window, all views render again in each frame.

The catalog worker sleeps until a command arrives. It does not poll while it
has no refresh. While a tab of one of its connections has a live session and
the catalog uses automatic refresh, the worker also wakes when the refresh
period passes. It checks the clock at least each minute, because its wait
does not count the time that the computer sleeps. The tree builds rows only for expanded nodes and renders only
the rows on screen. The worker sends a new catalog to the window at most four
times each second during a refresh.

Result rendering virtualizes both dimensions. Stored values remain separate
from shortened cell previews. Restoring the workspace does not restore sessions
or results. It does not restore Logs history, so database connections do not
delay startup.

The window shell owns overlays separately from workspace state. Table behavior
stays in the results module. Focused form modules keep presentation and validation
out of the root render method.

## Connector and framework boundaries

The connector interface covers session lifecycle, execution, catalog requests,
status, cancellation, and batched results. A catalog request returns a result
set with the JDBC `DatabaseMetaData` column names, so the catalog code does not
depend on HiveServer2. The database type selects the HiveServer2, Postgres, or Trino
connector. Another connector should use this boundary without changing editor
behavior. Qrow has no dynamic driver
plugin system.

HiveServer2 cancellation uses a separate authenticated transport. Postgres
uses a separate connection with the cancellation key of the session. Trino
sends an HTTP DELETE request to the current query cursor. SQL is never automatically retried after a transport
failure because the statement can already have changed data.

GPUI Kit supplies a compatible framework, component, asset, and platform set.
Upgrade these dependencies together. Runtime Metal shader compilation permits
builds with Xcode command-line tools. Initialize the framework, assets, SQL
language registry, and root view before using editor controls.

Generated Thrift bindings are checked in. Their maintenance and regeneration
procedure belongs in [Development](development.md#generated-bindings).
