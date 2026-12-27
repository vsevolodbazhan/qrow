# Use Qrow from a local MCP client

Use a saved connection from Claude Code, Claude Desktop, Codex, or another
local Model Context Protocol (MCP) client. Qrow must run. It can
[keep running](workspace.md#close-the-window) after you close its window. You
can use MCP with the built-in [assistant](assistant.md) off.

## Connect a client

1. Open the workspace.
2. Open **Settings → MCP** and turn on **Enable MCP**.
3. Turn on only the connections that the client can use.
4. Under **Clients**, click **Copy prompt**. Paste the prompt into your agent,
   for example Claude Code or Codex. The agent adds Qrow to its MCP servers.
   To set up an app that cannot change its own settings, such as Claude
   Desktop, paste the prompt into another agent and name the app.
5. Restart the client or reconnect the server. Ask the client to list the
   available connections and run `SELECT 1` on one of them.

The prompt has the path to the executable and the argument `mcp`. If Qrow
runs with `QROW_DATA_DIR`, the prompt also names the endpoint file in that
directory. The prompt has no database password or token. The same setup
works in all workspaces. Copy the prompt again if you move the app. The demo
cannot serve MCP requests.

Configurations from Qrow 0.8.0 also name a workspace file. If that file is
missing, `qrow mcp` uses the current workspace.

If Qrow is closed or MCP is off when the client starts, the client connects
but each tool call returns an error that tells you to turn on MCP. After you
turn on MCP, the next request connects to Qrow. You do not have to restart
the client.

## Browser sign-in

For OpenID Connect and Trino external authentication, a query can open
your browser. Complete the sign-in there. The query waits and then runs
automatically. You do not need to send it again. Qrow reuses valid tokens.
Listing connections and reading metadata do not start a sign-in. If Qrow must
read missing metadata and the connection is not signed in, the client receives
an error that tells it to run a query first. If the server rejects a stored
Trino token during this read, the browser can open.

Only complete a sign-in that you expect. Any local process under your OS
account can request one for an enabled connection. If you cancel the query,
it will not run after sign-in. A shared OpenID Connect sign-in can continue
for other requests. You can cancel it in **Sign-ins**. If you change accounts,
enable the affected connections again.

## See connected clients

**Settings → MCP → Clients** lists the clients that connected in the last 30
days, with the name that each client reports:

- A connected client shows a dot and **Connected**, or its number of sessions.
  The dot is blue while the client runs a query.
- Other clients show when they last connected, for example **3 days ago**.
  A client that started while MCP was off shows as connected after its next
  request.

Qrow keeps this list on the computer, in `mcp-clients.json`, for all
workspaces. It removes a client 30 days after its last connection. A client
that you remove from your agent stays in the list until then. Clients choose
their own names, so the list does not prove which program connected.

## Control access

MCP starts off in each new workspace. Turning it on gives no access until you select a connection.
**All local processes that run as your OS user can use the selected
connections.** Qrow does not approve each query. A client can send the data
it reads to a model provider. Check the connection notes and the contents of
shared catalogs and dbt projects before you allow access.

Turn off a connection to stop its queries and remove its cached results.
Saving or deleting the connection also removes access. If you save a
connection that has MCP access, a notification tells you that access is off.
To restore access, turn the connection on again in **Settings → MCP**.

Qrow saves the MCP switch and selected connections for each workspace on
this computer. When you open the workspace again, even after an app update,
Qrow restores access to unchanged connections. If the saved connection
settings change on another computer, select the connection again.

Turn off MCP to clear all grants for this workspace. Turning off MCP,
changing workspaces, or quitting ends the current sessions. A query in
progress returns an error. Earlier result IDs no longer work. Clients can
connect again on their next request when MCP is on.

MCP access is always read-only, also when **Read-only** is off in the settings
of the connection. You cannot turn this off. Qrow applies the
[assistant read-only checks](assistant.md) and the
[read-only connection rules](connections.md#make-a-connection-read-only) to
each query.

If Qrow blocks a query, the client receives the reason, for example the keyword
that can change data. If the database reports an error in the statement, the
client receives the message of the database, for example the name of an unknown
column. Qrow removes stack traces and the credentials and parameters of URLs.
A message can still contain names and values from your data. The client can
then correct the SQL. For errors of the connection or the sign-in, the client
receives only general text, because the details can contain secrets.

Each query uses a separate session with the connection's credentials. It
cannot use a tab's transaction or change the SQL of a tab. Use a database account
with read-only permissions. SQL checks cannot detect all functions with side
effects. A query can still read sensitive data or use substantial server
resources.

## Profile a table or a view

A client can ask what the columns of a table contain: the number of NULLs, the
number of distinct values, the lowest and highest value, and frequent values.

By default, Qrow reads only the first rows, at most 1,000, and computes the
profile on this computer. The values describe these rows. They are not a random
sample. The result tells the client if these are all rows. This is cheap for
most tables. It can be expensive for a view, which runs its own query, and with
a filter that few rows match. The time limit is thus one minute.

A client can ask for a full scan. The database then reads all rows that match
the filter, which can be slow and expensive. The client must name the columns,
at most 20. The profile then has the exact number of rows and NULLs, but no
frequent values. Trino and Kyuubi estimate the number of distinct values;
Postgres counts them. Some types, for example arrays and JSON, have only the
number of NULLs. The time limit is two minutes. Both time limits include the
connection, and the client can change them.

Qrow does not estimate the cost before a scan. To limit the cost, set limits
for the database account. [Activity](#review-queries-in-activity) shows the SQL
of each profile.

## Get SQL from a client

A client can put SQL in a new query tab, for example a query that you asked it
to write. Ask it to open the query in Qrow. The tab opens under the
connection, behind the tab that you use. Your tab and the keyboard focus do not
change. A notification shows the client and the title of the tab. Select **Show
tab** to go to it.

Qrow does not run this SQL. You run it, with the rules of your connection. The
SQL can change data if the connection is not read-only, so read it first. A
client cannot read, change, or close your tabs. It cannot add a tab to a
connection that has 100 tabs.

## Review queries in Activity

Open [Activity](activity.md) (**⇧⌘U** or the **Activity** button in the status
bar) and select the connection to see the queries that MCP clients ran. Each
entry shows the client in its source, for example **MCP (Codex)**, or **MCP**
if the client sent no name. Entries have:

- The submitted SQL, with **Copy query** and **Open query in new tab**.
- Blocked read-only statements (up to 4 KiB), with **Copy query**.
- SQL that a client opened in a query tab.
- The outcome, row count, and duration, without result rows.

While an MCP query runs, the connection and the **Activity** button show the
blue **In use** dot. A failed MCP query shows a red unread-error dot until you
open Activity.

### MCP history

Qrow saves these entries on this computer, one file for each workspace. They
show in Activity again after a restart, also when MCP is off. The file,
`mcp-audit.jsonl` in the
[local data directory](workspace.md#saved-state), has one JSON object on each
line. It also has IDs that Activity does not show: `session` is the connection
of a client, and `query` joins a submitted query with its outcome.

The history has the SQL text, which can include private values. It has no
result rows. It does not include calls that only list connections, read cached
metadata, or read more result pages.

Qrow keeps records for 30 days, up to 4 MiB for each workspace. It removes the
oldest records first. It checks their age when a workspace opens, and each day
that clients send queries. **Clear activity** deletes the saved history of that
connection. Deleting a connection or a workspace deletes its history too.

If Qrow cannot save the history, the **Qrow** log in Activity shows an error,
and queries still run. If Qrow stops unexpectedly, a query that was running has
no outcome. The history helps you to review what your agents did. It is not
proof, because programs that run as your OS user can change the file and
clients choose their names.

## Tools and limits

The client starts `qrow mcp`. This process reads `mcp.json` in the local
data directory to find the socket of the running app. It forwards
[stdio messages](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports)
through that socket. It does not open the workspace
or read the credential store. If the app does not serve MCP, the process
answers the handshake and the tool list, and tool calls return an error. It
tries to connect again at each request and sends the client's handshake to
the app first.

| Tool | Use |
| --- | --- |
| `connection_list` | Read connection IDs, names, dialects, notes and dbt availability. |
| `catalog_list_schemas`, `catalog_list_relations`, `catalog_search`, `catalog_describe_relation` | Read schemas, tables, views and columns from the schema catalog. |
| `catalog_profile_relation` | Send a connection ID, a schema and a table or view, and optionally `columns`, `filter`, `full_scan` and `timeout_seconds`. See [Profile a table or a view](#profile-a-table-or-a-view). |
| `dbt_search_models`, `dbt_describe_model`, `dbt_read_lineage` | Read the index of the attached manifest. |
| `dbt_read_sql` | Read the compiled or raw SQL of a dbt model from the manifest. |
| `query_run` | Send a connection ID and one read-only SQL statement of up to 64 KiB. Optionally send `timeout_seconds`. |
| `tab_open` | Send a connection ID, SQL of up to 64 KiB, and optionally a title, to add a query tab. See [Get SQL from a client](#get-sql-from-a-client). |
| `query_read_results` | Send the connection ID, result ID and next offset to read another page from the same client session. |

The catalog tools read the cache of Qrow. If the cache does not have the data,
Qrow reads it from the database with the connection of the call, and saves it
in the cache. This opens a session, also when no tab is connected, and can
start a Spark engine. `catalog_search` does this only when Qrow never read the
schemas. Qrow does not refresh old data for a client: `stale` is true for it.
A call waits up to 45 seconds. The read continues after that, also if you turn
off the connection in MCP, and a later call gets the data. The refresh shows in
[Activity](activity.md), but not in the MCP history.

Qrow accepts up to eight clients and four concurrent queries. A query has two
minutes, which include the connection and the sign-in. The client can set
`timeout_seconds` from 1 to 600. After this time, the client receives an error
that tells what the query waited for: the connection, the sign-in, the database,
or the rows. The client can have its own, shorter limit. After the time limit,
or if the client cancels or disconnects, Qrow requests cancellation.
The database can take longer to stop. See [Review queries in
Activity](#review-queries-in-activity) to inspect the SQL, row count, and
duration of MCP queries.

If the request queue is full, the client waits for space. If a query worker
stops unexpectedly, the client receives an error. When you quit or change
workspaces, MCP shares the one-second shutdown limit with tab and catalog
workers. Catalog responses omit error messages from earlier refreshes.

A preview keeps up to 1,000 rows and 4 MiB of row data. Each page has up to
100 rows. Tool output is limited to 64 KiB. Follow `next_offset` until it is
null. Skip rows in `omitted_row_offsets` because they did not fit. If
`truncated` is true, narrow the query. Reading a page does not run the query
again. Qrow keeps up to eight previews in memory for up to five minutes.
