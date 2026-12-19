# Use Qrow from a local MCP client

Use a saved connection from Claude Code, Claude Desktop, Codex, or another
local Model Context Protocol (MCP) client. Keep Qrow open. You can use MCP
with the built-in [assistant](assistant.md) off.

## Connect a client

1. Open the workspace.
2. Open **Settings → MCP** and turn on **Enable MCP**.
3. Turn on only the connections that the client can use.
4. Under **Clients**, copy the configuration for your client. If you already
   have other servers, add only the Qrow entry.
   - For [Claude Code](https://code.claude.com/docs/en/mcp), use **Copy JSON**
     for a local `.mcp.json` file in your project. Keep the file private.
   - For [Claude Desktop](https://modelcontextprotocol.io/docs/develop/connect-local-servers),
     use **Copy JSON** in the desktop configuration file.
   - For [Codex](https://developers.openai.com/codex/mcp/), use **Copy TOML**
     in your user `config.toml` file.
5. Restart the client or reconnect the server. Ask the client to list the
   available connections and run `SELECT 1` on one of them.

The configuration has the paths to the executable and the workspace's local
socket information. It has no database password or token. Copy it again if
you move the app or change workspaces. The demo cannot serve MCP requests.

## Browser sign-in

For OpenID Connect and Trino external authentication, a query can open
your browser. Complete the sign-in there. The query waits and then runs
automatically. You do not need to send it again. Qrow reuses valid tokens.
Listing connections and reading cached metadata do not start a sign-in.

Only complete a sign-in that you expect. Any local process under your OS
account can request one for an enabled connection. If you cancel the query,
it will not run after sign-in. A shared OpenID Connect sign-in can continue
for other requests. You can cancel it in **Sign-ins**. If you change accounts,
enable the affected connections again.

## Control access

MCP starts off. Turning it on gives no access until you select a connection.
**All local processes that run as your OS user can use the selected
connections.** Qrow does not approve each query. A client can send the data
it reads to a model provider. Check the connection notes and the contents of
shared catalogs and dbt projects before you allow access.

Turn off a connection to stop its queries and remove its cached results.
Saving or deleting the connection also removes access. If you save a
connection that has MCP access, a notification tells you that access is off.
To restore access, turn the connection on again in **Settings → MCP**.

Turning off MCP,
changing workspaces, or quitting closes all clients and clears all grants.
Enable access again when you return. The client configuration stays valid
for the same workspace.

Each query uses a separate session with the connection's credentials. It
cannot use a tab's transaction or change the editor. Qrow applies the
[assistant read-only checks](assistant.md) and the
[read-only connection settings](connections.md#make-a-connection-read-only)
to this session. Use a database account with read-only permissions. SQL
checks cannot detect all functions with side effects. A query can still
read sensitive data or use substantial server resources.

## Review queries in Activity

Open [Activity](activity.md) (**⇧⌘U** or the **Activity** button in the status
bar) and select the connection to see the queries that MCP clients ran. Entries
appear under **MCP** with:

- The submitted SQL, with **Copy query** and **Open query in new tab**.
- Blocked read-only statements (up to 4 KiB), with **Copy query**.
- The outcome, row count, and duration, without result rows.

While an MCP query runs, the connection and the **Activity** button show the
blue **In use** dot. A failed MCP query shows a red unread-error dot until you
open Activity. Activity stays in memory only and clears when you quit Qrow or
change workspaces.

## Tools and limits

The client starts `qrow mcp` with the path from the configuration. This
process forwards [stdio messages](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports)
through a local socket to the running app. It does not open the workspace
or read the credential store.

| Tool | Use |
| --- | --- |
| `list_connections` | Read connection IDs, names, dialects, notes and dbt availability. |
| `catalog_list_schemas`, `catalog_search`, `catalog_describe_table` | Read cached schemas, tables, views and columns. Refresh missing data in Qrow. |
| `dbt_search`, `dbt_describe`, `dbt_lineage` | Read the index of the attached manifest. |
| `run_query` | Send a connection ID and one read-only SQL statement of up to 64 KiB. |
| `read_results` | Send the connection ID, result ID and next offset to read another page from the same client session. |

Qrow accepts up to eight clients and four concurrent queries. After two
minutes, or if the client cancels or disconnects, Qrow requests cancellation.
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
