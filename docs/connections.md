# Connections

A connection profile stores the settings for a Kyuubi, Postgres, or Trino server. Each connection
owns one or more query tabs. Select a profile in the Connections sidebar to show
its tabs. Qrow restores the last tab selected for that connection. To show the
Connections sidebar, click the plug button at the left end of the status
bar, press **⌘B**, or select **View → Connections**.

The connection icon identifies the connection type. Kyuubi connections use the
Spark icon. Postgres connections use the elephant icon. Trino connections use the rabbit icon.

Drag a connection name to change the order of the connections. Drop above or
below the center of another connection row. A line shows the new position.
Qrow saves the order and restores it at the next start. Reordering keeps the
current connection, query tabs, sessions, and expanded schemas.

You can also select **Move up** or **Move down** in the connection context
menu. With a connection row selected in the tree, press **⌥↑** or **⌥↓**.
Schema, table, and column rows cannot be reordered.

Each tab has its own session. Switching connections keeps sessions, SQL, results,
and Logs history in hidden tabs. A hidden tab can continue to run a query.

## Connection state

Each connection row has one status dot. Dim blue means that at least one query
tab has a live idle session. Faint blue at 20% opacity means that a query tab
is connecting. Blue means that query, assistant, or schema work
continues. Green means that a result or reply is unread. Red means that an
error is unread. Yellow means that an assistant query needs approval.

The priority is approval, error, running work, connecting, unread success,
then connected and idle.
The tooltip shows the connection name, with a short status below it. The status
uses secondary text.
Host and User show on compact labeled rows below the status. **Unread error**
identifies an unread error. No dot means that no session, work, or
unread outcome needs an indicator. A metadata refresh uses its own temporary
session. That session does not give the connection a dim blue dot.

Click the dot to open [Activity](activity.md). Viewing Activity reads refresh
errors. It does not read query results or tab errors. Show the Results or Logs
of the affected tab to read those outcomes. Selecting a connection shows its
last selected tab. The other tabs keep their unread outcomes.

## Create a profile

Connection Settings has pages in a sidebar: **General**, **Metadata**, **dbt**,
and **Assistant**. The **Assistant** page shows only while the
[assistant](assistant.md) is on. Click a page to show its fields. Type in the
search field above the pages to find a field.

1. Click **+** beside Connections.
2. On the **General** page, select **Connection Type**.
3. Enter a name, the server hostname or IP address, and the port.
4. For Kyuubi or Trino, turn on **TLS** if the server accepts TLS on this port.
   For Postgres, select a [TLS Mode](#use-postgres).
5. For Kyuubi, select the authentication:
   - **Password**: enter your LDAP username and password.
   - **Sign-in**: select a
     [sign-in](#sign-in-with-openid-connect) and enter the database username.

   For Postgres, enter the role name and password. For Trino, see [Use Trino](#use-trino).
6. Enter the initial database. For Trino, enter the initial catalog and optional schema.
7. Optional: Turn on **Read-only** to block SQL that can change data. See
   [Make a connection read-only](#make-a-connection-read-only).
8. Enter session parameters as a JSON object with string values.
9. Optional: To [browse the schemas](#browse-schemas) of the connection, go
   to the **Metadata** page and set **Refresh** to **Manual** or **While
   connected**. Then you can enter [schema patterns](#show-or-hide-schemas).
10. Optional: On the **dbt** page, attach a
    [dbt project](#attach-a-dbt-project).
11. Optional: On the **Assistant** page, enter **Assistant Notes**. See
    [Give the assistant facts about a
    connection](#give-the-assistant-facts-about-a-connection).
12. Click **Save**.

Connection names must be unique. **Save** checks **Name**, **Host**, **Port**,
**Username**, and **Initial Database** together. If a field has an error, Qrow
keeps the form open, shows the error below the description of that field,
gives the field a red border, and moves the focus to the first field with an
error. All field errors show at
the same time. An error that applies to no single field shows above the form
actions. A new connection opens as **New Connection**.

For example, a session parameter can select an engine-sharing subdomain:

```json
{"kyuubi.engine.share.level.subdomain": "your-subdomain"}
```

macOS can request Keychain access when you save the password.

## Make a connection read-only

Turn on **Read-only** on the **General** page of Connection Settings to
protect a connection from changes, for example a production database. On a
read-only connection, Qrow runs only statements that read data. Qrow blocks
other statements before it sends them to the server, and a blocked statement
does not open a session. The error shows in the Results and Logs of the tab.
When you run several selected statements, Qrow checks all of them first. If
one statement is blocked, Qrow runs none of them. To run a blocked statement, turn off **Read-only**. There is no override for
one statement.

The check applies to:

- SQL that you run in a query tab.
- Assistant queries, in **Ask before running** and in **Run automatically**.
  A blocked query does not ask for approval. The assistant receives the error.
- Queries from [MCP clients](mcp.md#control-access), also when **Read-only** is
  off.
- Exports and **Copy as** that run the SQL again, also a retry of an export
  that started before you turned on **Read-only**.
- The keep-alive query. **Save** rejects a keep-alive query that the check
  blocks.

Qrow allows a statement that starts with `SELECT`, `WITH`, `VALUES`, `TABLE`,
`FROM`, `SHOW`, `DESCRIBE`, `DESC`, `EXPLAIN`, `USE`, `SET`, `RESET`, or a
transaction command: `BEGIN`, `START TRANSACTION`, `COMMIT`, `ROLLBACK`, `END`,
`ABORT`, `SAVEPOINT`, or `RELEASE`. Qrow blocks all other statements. The
statement after `EXPLAIN` and its options must also be allowed, because
`EXPLAIN ANALYZE` runs it. It also
blocks an allowed statement that contains one of these keywords: `INSERT`,
`UPDATE`, `DELETE`, `MERGE`, `UPSERT`, `INTO`, `CREATE`, `DROP`, `ALTER`,
`TRUNCATE`, `RENAME`, `GRANT`, `REVOKE`, `COPY`, `CALL`, `EXECUTE`, or
`set_config`. For example, Qrow blocks `EXPLAIN ANALYZE DELETE` and a `DELETE`
in a `WITH` clause. `SHOW`, `DESCRIBE`, `DESC`, and `USE` statements can
contain these keywords, for example `SHOW CREATE TABLE`. Keywords in strings,
quoted names, and comments do not count, but a quoted `set_config` does. Qrow
blocks names with Unicode escapes, for example `U&"name"`, because it cannot
confirm what they mean.

Qrow also blocks SQL when the server can find the end of a string or comment
at a different place than Qrow does:

- On Kyuubi, SQL with `${...}` substitution.
- A string right after a name or number without a space, for example
  `X'0f'` or `name'x'`. Postgres `E'...'` strings are allowed.
- On Trino, a comment inside a `/* */` comment.
- A carriage return inside a `--` comment that more text follows on the same
  line. Line ends with a carriage return and a line feed are allowed.

For Postgres, Qrow also sets `default_transaction_read_only` and
`standard_conforming_strings` to `on` in each session of the connection, after
the session parameters. Postgres then rejects writes, also from functions.
SQL cannot change these settings: Qrow blocks `READ WRITE`, `RESET ALL`, and
statements that name `transaction_read_only` or `standard_conforming_strings`.
A session parameter cannot name them either. When you turn
**Read-only** on or off, the open Postgres sessions reconnect before the next
query.

Kyuubi and Trino have no session setting for this. Only the Qrow check
protects these connections. A change of **Read-only** applies to the next
statement and keeps the session.

The tooltip of the connection in the sidebar shows **Access: Read-only**. The
assistant receives `read_only` in its connection context. Shared connection
settings and exported workspaces keep the setting.

### Read-only limits

- The check reads keywords. It does not parse SQL. It can block a statement
  that only reads, for example a query of a column with the name `update`
  without quotes. Put such names in quotes.
- You can write a date with or without a space, for example `DATE '2026-11-01'`
  or `DATE'2026-11-01'`. If Qrow cannot identify the end of a string after
  another SQL type, add a space before the opening quote.
- The check cannot see what a function does. On Kyuubi and Trino, a function
  with side effects can change data. On Postgres, the session setting rejects
  most writes. Some functions, for example `pg_terminate_backend` or
  `dblink_exec`, do actions that the setting does not stop.
- **Read-only** does not replace server permissions. For strong protection,
  use a database account that can only read.
- Through a connection pooler in transaction mode, for example PgBouncer, the
  Postgres session setting can apply to a different server connection. The
  Qrow check still applies.
- Earlier versions of Qrow keep the setting in the workspace, but they do not
  apply it.

## Export transfer policy

Open **Connection Settings → Export** to choose a transfer preset for Kyuubi
or Trino. Existing profiles use **Balanced**. For Postgres, choose the number
of exports that can run at the same time.
Preset values stay visible in read-only fields. Choose **Custom** to edit
the values. A preset change keeps unsaved Custom values in the open form.
Transfer-policy changes do not reconnect an otherwise unchanged session.

| Setting | Conservative | Balanced | Fast |
| --- | --- | --- | --- |
| Kyuubi incremental collect | On | Inherit | Inherit |
| Estimated Kyuubi data per request | 4 MiB | 16 MiB | 32 MiB |
| Kyuubi speed limit | 20 MB/s | Off | Off |
| Trino spooled results | Off | Serial | Parallel |
| Exports at the same time per connection | 1 | 1 | 2 |

**Custom** can select incremental collect as **Inherit**, **On**, or **Off**.
Its Kyuubi request estimate is from 1 to 32 MiB. Its speed limit is from 0 to
1000 MB/s. The fields show the units as you edit the values. Zero disables the
speed limit. For Trino, select **Spooled Results**
as **Off**, **Serial**, or **Parallel**. Set the export count from 0 to 255
for each connection. Zero disables the count limit. The shared memory budget
can admit fewer exports than this count. The count covers downloads, snapshot exports, retained-result
exports, and **Copy as**. A file export holds its slot until publication or
temporary-file cleanup ends. Admission occurs after you choose a file and
before sign-in or SQL submission.

Kyuubi export requests use the widest owned row seen so far and a 25 percent
margin. Later rows can be wider. The 64 MiB response and allocation limits
still apply. Normal preview requests remain limited to 1000 rows.
The speed limit measures newly committed spool bytes in decimal MB per
second. It excludes query execution time and rows already in the preview.
A request can exceed the rate briefly. Cancellation interrupts the wait.

An explicit incremental-collect choice changes the setting in the current
session for one new export. Qrow restores and checks the previous setting
after it submits the statement. If restoration fails, the export stops and
the session reconnects on the next explicit Run. SQL does not run again
automatically. The override supports up to 4096 explicit session settings
and 1 MiB of decoded configuration text.
**Inherit** makes no configuration requests. SET, RESET, and SQL with
`${...}` substitution also inherit, to preserve their session behavior.
An **All rows** export of a live cursor keeps the execution strategy that
was selected when the original query started. The download uses the
connection's transfer settings.

Incremental collect can reduce Spark driver result memory. It can also
increase execution time. Server policy can override profile settings.
`kyuubi.engine.spark.operation.incremental.collect` takes precedence over
`kyuubi.operation.incremental.collect`. The administrator's
`kyuubi.operation.result.saveToFile.enabled` option conflicts with
incremental collect. It needs shared staging storage and server cleanup.
Qrow does not configure result staging or Arrow results.

## Use Postgres

Select **Postgres** in **Connection Type**. The default port is 5432. The initial
database is the database that Postgres opens for the session. Existing profiles
without a connection type continue to use Kyuubi.

Enter session settings as a JSON object with string values. For example:

```json
{"search_path": "public", "TimeZone": "UTC"}
```

Postgres checks each setting when the session opens. If a setting is invalid,
the connection fails and names the setting. Passwords use the system secret store.
Postgres connections do not use OpenID Connect sign-ins.

Select a **TLS Mode**:

- **Require TLS** encrypts the connection without a certificate or hostname
  check. New Postgres connections use this mode. It does not check the server
  identity. You do not need to add a certificate authority to Keychain.
- **Verify certificate** encrypts the connection and checks the certificate
  and hostname against the system trust store.
- **Disabled** connects without encryption. A server that requires TLS rejects
  this mode.

Both TLS Modes fail if the server does not accept encryption. They do not
retry without TLS. Existing Postgres profiles keep their earlier choice.
Profiles with the old TLS checkbox enabled use **Verify certificate**.

Each tab has a separate Postgres session. Temporary tables and transaction
state stay with that tab until the session closes. Cancel stops a query before
submission, or sends a Postgres cancellation request for active work. Qrow waits
for the cancellation socket to close and for the server to report that it is
ready for the next command before it reuses the session. If that
request fails or times out, reconnect before you run another query.
SQL errors usually keep the session connected. After an
error in an explicit transaction, run `ROLLBACK` before other work.

Each Postgres server message has a 128 MiB transport limit. Qrow checks its
declared length before the driver reads the body. A message above this limit
closes the session. Reconnect before you run another query. The preview limits
in [results](results.md) still apply to rows that Qrow keeps.

The schema browser shows user schemas, tables, partitioned tables, views,
materialized views, and foreign tables. It reads column types and comments.
Names that need quotes in SQL get double quotes. The assistant receives `postgres`
as the connector type in its connection context.
For automatic relation context, the assistant uses `public` for unqualified
names. Use qualified names when a different `search_path` applies.

Result column types keep numeric precision, numeric scale, and timestamp
precision from the server. Before a query with result columns executes,
Qrow reads DateStyle, IntervalStyle, and TimeZone for [Parquet export](results.md#parquet).
These read requests do not change the session settings. Commands without
result columns do not need these requests.

### Postgres limits

- Query results use the server's text format, including arrays, JSON, and dates.
- Qrow shows the first page while it reads the result stream. The tab stays
  busy until the server finishes. It keeps up to the result limits in a
  temporary file and checks row sizes before retention. Later pages read that
  file. It reads and discards rows beyond the limits without cancelling SQL.
- The client library can buffer one row before Qrow checks the row's cell
  sizes. The transport ceiling applies before this allocation. The preview
  retention limit does not limit the memory for one accepted server message.
- Direct exports limit SQL text to 1 MiB. Schema descriptions have at most
  4,096 columns and 1,024 bytes for each name. Qrow reads custom type names
  without collecting enum labels or composite members. It clears retained
  protocol buffers before the export starts. This keeps the same session
  and transaction.
  Export data frames have a 16 MiB ceiling. Diagnostic, authentication,
  notification, and session-status frames have a 1 MiB ceiling before decoding.
- **Response Timeout** bounds connection setup, session settings, and cancellation.
  It does not set a query execution timeout. Use the `statement_timeout` session
  setting when you need one.
- A SQL error in an explicit transaction keeps that transaction in the failed
  state. Qrow does not run `ROLLBACK` automatically.

## Use Trino

Select **Trino** in **Connection Type**. Enter the hostname and port of the
coordinator. The default port is 8080. **TLS** selects HTTPS and checks the
server certificate and hostname against the system trust store.

Enter **Initial Catalog**, for example `tpch`. Enter **Initial Schema** if you
want to use unqualified table names, for example `tiny`. The schema is optional.
The schema browser reads the initial catalog. **Copy qualified name** and
**Insert into editor** give the catalog, schema, and table, for example
`tpch.tiny.nation`, so the name stays correct after `USE` changes the catalog of
a tab. **Run preview query** leaves out the catalog, because its new tab starts
in the initial catalog.

For **Password** authentication, enter the username. Leave the password blank
if the server accepts a username without a password. Turn on **TLS** when you
enter a password. Passwords use the system secret store.

For **External** authentication, enter the Trino username and turn on **TLS**.
The connection's host is the coordinator. You do not need a saved sign-in or
an allowed-host list. This uses the coordinator's existing OAuth2 configuration,
like DBeaver or DataGrip. See [Trino browser sign-in](#trino-browser-sign-in).

Existing Trino connections that use direct OpenID Connect keep their saved
**Sign-in** option. The coordinator must accept that provider's access token.
New Trino connections offer **Password** and **External**.

Enter session properties as a JSON object with string values. For example:

```json
{"query_max_run_time": "10m", "join_distribution_type": "AUTOMATIC"}
```

Each tab has separate session settings. `USE`, `SET SESSION`, `RESET SESSION`,
prepared statements, roles, and transaction commands update that tab. A
keep-alive does not replace its result cursor. Disconnect cancels an active
query and sends `ROLLBACK` for an open transaction. The assistant receives
`trino` as the connector type and the initial catalog and schema as context.

Trino result text keeps the server's timestamp precision. Qrow declares
support for variable-precision date and time types in the client protocol.
For Parquet timestamp limits, see [Parquet](results.md#parquet).

### Trino export spooling

For an export rerun, Trino can send encoded result segments from storage.
Set **Transfer Preset** on the connection. Conservative uses classic results.
Balanced downloads one segment at a time. Fast can download the next segment
while Qrow reads the current segment. Normal Run and schema queries keep
classic results. If the server returns classic rows, the same export continues.
Qrow does not submit the SQL again.

Qrow supports `json` and `json+lz4`. Each segment has a 32 MiB limit for both
received and decoded bytes. Parallel transfer keeps at most two segments.
Qrow checks row offsets, row counts and the result schema. It acknowledges a
segment only after the local spool accepts all its rows. Failed acknowledgements
add a warning to the query log. They do not fail an export whose rows are safe.

Storage requests use a separate HTTPS client. It has no coordinator password,
sign-in token or session headers. Qrow permits at most two storage redirects.
It removes storage headers when a redirect changes origin. HTTP downgrade,
user information in URLs and credential headers are rejected. A failed segment
GET can have three attempts. Trino 483 sends expiry without a time-zone
offset. For those values, Qrow uses storage or coordinator rejection to detect
expiry. It checks expiry with an explicit offset before a request. Invalid metadata, JSON,
LZ4 or byte sizes stop the export. Qrow never retries the SQL submission.

Spooling reserves 512 MiB of transport memory before SQL starts. Classic
transfer reserves 192 MiB. The producer reserves another 128 MiB. The shared
1 GiB export memory limit can reject another export even when the profile
permits two. Cancellation closes storage requests and joins the segment
threads within the same cleanup deadline. A thread that ends later keeps its
memory reservation until it stops. Failed cleanup closes the session.

### Trino limits

- The schema browser reads one catalog. It shows schemas, tables, views, and
  column types. It does not read table or column comments.
- Qrow shows the first page before the query ends. Normal Run keeps up to
  100,000 rows or approximately 64 MiB in a temporary file. It reads later rows
  without keeping them before the tab becomes ready. The result limits do not
  reduce server work. Direct export reads all rows into the export spool.
- Each coordinator HTTP response has a 16 MiB limit before JSON decoding. The HTTP/1 read
  buffer has a 1 MiB limit. Qrow keeps a raw JSON page and decodes one row at a
  time. Decoding and one response page use memory in addition to the retained
  result limits. Direct fetches contain at most 1,000 rows and 48 MiB, with one
  pending row of up to 16 MiB. See [Export all rows](results.md#export-all-rows-and-reuse-a-download).
- A schema can have 4,096 columns. Column names have a 1 KiB limit, type names
  have a 4 KiB limit, and their combined text has a 1 MiB limit. Session state
  can have 1,024 settings and 256 KiB of text. Each setting or encoded prepared
  statement has a 64 KiB limit. Catalog, schema and transaction names have a
  1 KiB limit. Expanded request session headers have a 512 KiB limit. Rejected
  session updates do not change the saved client state.
- Direct-export SQL has a 1 MiB limit. User names have a 1 KiB limit and
  credentials have a 64 KiB limit.
- Nested values use JSON text. Binary and temporal values use the server's
  JSON representation. Nulls remain distinct from empty strings.
- **Response Timeout** bounds each HTTP request. It does not bound total query
  time. Use the `query_max_run_time` session property for that limit.
- After the first executing GET, a separate task sends `HEAD` heartbeats while
  result reads or spool writes pause. It does not fetch rows or apply session
  updates from HEAD. The task stops before the session runs another statement.
  Heartbeats use cached credentials. Unsupported HEAD requests or an expired
  credential can let the server's client timeout expire during a pause.
- Qrow retries a coordinator request only after an explicit authentication rejection. It
  does not retry an uncertain network failure or follow HTTP redirects. A result URL
  must use the same scheme, hostname, and port as the coordinator. Configure
  reverse proxies to return URLs for that origin.
- Cancellation sends HTTP `DELETE` to the captured query cursor. Cleanup uses
  the established coordinator address and cached credentials. It does not
  refresh tokens or start browser sign-in. Cleanup waits for the current
  response read to stop, even when `DELETE` succeeds. Repeated cancellation
  uses the same cleanup result and deadline. A response read interrupted by
  cancellation reports cancellation. Qrow keeps the session only after cleanup
  succeeds. If cleanup cannot finish within two seconds, Qrow closes the session
  and the next Run reconnects.
- Cancellation closes raw sockets during TLS or a stalled response. It cannot
  stop a system DNS lookup that has already started. A late connection is
  rejected before TLS or authentication.
- If submission succeeds but no query URL arrives, Qrow cannot send the server
  cancel. The statement can continue until its server timeout. Run does not
  repeat the SQL automatically. Cancellation cannot undo completed SQL.
- Client certificates and Kerberos are not supported. Trino spooling supports
  JSON and LZ4 only. Zstandard is not supported.
- Automatic assistant relation context uses the initial schema. It does not
  track `USE` commands. Use qualified names after a schema change.

### Trino browser sign-in

Use **External** when the Trino coordinator already has OAuth2 authentication.
The coordinator sends the browser to the identity provider, handles its
callback, and exchanges the authorization code. The coordinator keeps its
client secret. You do not need a new identity-provider client, issuer URL,
client ID, client secret, local callback listener, or saved sign-in.

1. In a Trino connection, select **External** in **Authentication**.
2. Enter the coordinator hostname, HTTPS port, and database username. Turn on
   **TLS**, then save.
3. Select the connection in **Connections**. Selection does not start sign-in.
4. Run a query. If Trino requires authentication, complete sign-in in the browser.
   A metadata refresh also starts sign-in when necessary.

Other connection types cannot use **External**.

The query toolbar shows **Waiting for Trino authentication…** while a query
or metadata refresh waits for sign-in. Queries show **Waiting for browser sign-in…**.
Click **Cancel** to stop the active query's wait, even before a query cursor exists;
other requests for the connection can continue their shared authentication.
An idle query tab shows **Run** while another request waits for sign-in.
When the last request stops, the authentication indicator clears. You can retry
before the previous browser launcher returns.
A red connection dot opens Activity for that connection when authentication fails.

Trino tokens are opaque. Qrow keeps them only in memory. Sessions of the same
connection and username share tokens. Different connection IDs, endpoints,
usernames, and authentication settings use separate caches. A change to these
settings discards the affected tokens. Restarting Qrow also clears this cache.
Trino external authentication does not add an entry to **Sign-Ins**.
Saved connections from the earlier Trino sign-in setup keep external authentication;
the next save removes the obsolete shared Trino sign-in records.

Trino can renew authentication without opening the browser. The sign-in has
a two-minute deadline, separate from **Response Timeout**. Temporary polling
failures can retry within this deadline. Rejected replacement tokens have a
bounded retry count. Query cancellation, disconnection, and transaction
cleanup do not start browser sign-in.

Challenge and polling URLs must use the configured coordinator's HTTPS
scheme, hostname, and port. URLs with credentials or fragments are rejected.
Each polling continuation has the same checks. Configure a gateway to return
URLs for that origin. Browser navigation can continue to the identity
provider; the database HTTP client sends no credentials to it.

## Sign in with OpenID Connect

A sign-in lets connections in the active workspace authenticate with an access
token from an OpenID Connect provider, for example a Keycloak realm. Sign-ins
belong to their workspace and are not shared across workspaces. You sign in
once in the browser. Several connections in the same workspace can use the same
sign-in. Each connection keeps its own host, database username, and session
settings. Kyuubi checks that the signed-in identity can use the database
username of the connection.

The **Sign-Ins** sidebar shows each saved sign-in with its type, **OIDC**.
Select a connection to start its sign-in when necessary. A query also starts
sign-in when it needs authentication. The sidebar has no **Sign in…** button.
Click a sign-in row to see its account and settings. Its status dot is part
of the row. In **Connections**, click a red error dot to open **Activity**
for the connection whose sign-in failed. To open the sidebar,
click the key button at the left end of the status bar, or select
**View → Sign-Ins**. Click the button again to hide the sidebar. The button
shows a yellow dot when sign-ins need attention: a connection uses a sign-in
that is not signed in, a sign-in has expired, Qrow cannot reach the provider,
or the last sign-in action failed. Point to the button to read how many
sign-ins need attention.

### Add a sign-in

1. Open the **Sign-Ins** sidebar and click **+**. In Connection Settings, you
   can also click **New sign-in…** at the bottom of the **Sign-In** list. The
   connection then uses the new sign-in.
2. Select **OpenID Connect** in **Provider**. Enter a name, the issuer URL,
   and the client ID.
3. Enter other scopes if the server requires them. Qrow always requests
   `openid`, `profile`, and `email`.
4. Click **Save**, or press **Enter** or **⌘Enter**.

The provider must register Qrow as a public client without a client secret.
The client must accept the redirect URI `http://127.0.0.1:PORT/callback`. By
default, Qrow uses an available port. If the provider accepts only some ports,
enter them in **Callback Ports**, separated by commas, for example `8765, 8766`.
Qrow also accepts spaces. It tries the ports in order and uses the first
port that no other program uses. The provider must support the
authorization-code flow with PKCE (`S256`). Add the `offline_access` scope if
the provider issues refresh tokens only with it. Use **Resource** only if the
provider requires an RFC 8707 resource indicator.

### Share a sign-in

To give a sign-in to a colleague, for example in a Slack message:

1. Right-click the sign-in and select **Copy settings**.
2. Paste the text into the message.

The text contains the name, the issuer, the client ID, the scopes, the
resource, and the callback ports. It does not contain
your account or your tokens.

To add a sign-in that a colleague sent to you:

1. Copy the text of the message.
2. Open the **Sign-Ins** sidebar and click the paste button beside **+**.
3. Sign-in Settings opens with the values. Make sure that you trust the
   issuer. Qrow sends access tokens only to connections where you select this
   sign-in.
4. Click **Save**.

Qrow ignores other text of the message around the settings. If a sign-in
with the same name exists, Qrow adds `copy` to the name. If the clipboard
does not contain sign-in settings, Qrow tells you and adds nothing. Each
user signs in with their own account. To give a connection together with its
sign-in, see [Share connections](#share-connections).

### Sign in and use a sign-in

Select a connection that uses the sign-in. Qrow opens the default browser
when authentication is necessary. Finish the sign-in there. Qrow waits up
to five minutes. Click **Cancel** to stop. The sidebar keeps the type **OIDC**.

Click a row, including its status dot, to open **Sign-In Settings**.
The dot has no separate action. The disabled **Account** field shows
the account value or the sign-in status, such as **Not signed in**.
You cannot edit or focus the field. Waiting and error details appear below it.
Click **Sign out** beside the field to unlock the authentication settings.
When signed out, click **Sign in…** beside the field to open the browser.
Right-click a row for **Sign in…**,
**Cancel sign-in**, **Sign out**, or **Retry**, and for **Edit**,
**Copy settings**, and **Delete**.

The **Connections** field shows the number of connections that use the
sign-in. Neutral tags show the names below the heading. The tags wrap when
they do not fit on one line.

To use a sign-in, edit a connection, select **Sign-in** in
**Authentication**, and select the sign-in in the **Sign-In** list. The list
shows the type beside each name in smaller, muted text.
Selecting the sign-in authorizes the connection host to receive its access
tokens. Qrow rejects requests from an unconfigured connection or old connection
settings after a host change. Turn on **TLS** when the server accepts it. Without TLS, anyone
on the network path can read the access token and use it until it expires, so
use a trusted network or VPN. Qrow never sends the refresh token to Kyuubi.

Sign-In Settings shows these account states:

| State | Recovery |
| --- | --- |
| **Not signed in** | Select the connection or run a query. |
| **Waiting for the browser…** | Finish the sign-in in the browser, or click **Cancel**. |
| The account email or name | No action. |
| **Expired · Sign in again** | Select the connection or run a query. |
| **Cannot reach the provider** | Select **Retry**. Qrow keeps the account. |
| **The last action failed** | Click the red dot to read the connection error in Activity, then try again. |

When you run a query and its connection needs a new sign-in, Qrow opens the
browser sign-in. This occurs when the sign-in is not signed in, when it has
expired, or when the provider does not accept the refresh token. The status
of the tab is **Waiting for sign-in**, and Logs names the sign-in. After the sign-in,
the query runs. The query did not reach the server before, so this is not a
second run. If the sign-in fails, the query ends with
**Error: Sign-in required**. If you cancel it in the browser, the query ends
with **Cancelled: Sign-in not finished**. Click **Cancel** to stop the query
while it waits. The browser sign-in then continues in the Sign-Ins sidebar.
If you run a query for that sign-in again, Qrow opens the page of that sign-in
again and extends the wait. Other queries that wait for the same sign-in continue to wait.
To start a new sign-in attempt, cancel the sign-in in the Sign-Ins sidebar.
Then run the query again.
Qrow opens the browser only once for each query. An open session continues
without a new token, so a query in it does not open the browser. While a
browser sign-in or a sign-out of the sign-in runs, each new query of its
connections waits, also in an open session, because the account can change.
After a change of account, Qrow closes the sessions of the old account before
their next query.

If Kyuubi does not accept the token, the error names the database username. SASL PLAIN does not tell why the server
rejected a token, so Qrow cannot show if the token expired or if the account
is not available to the identity.

To edit a sign-in, click its row. While you are signed in, you cannot change
the issuer, client ID, scopes, or resource. Sign out first.

### Tokens and sessions

Qrow keeps the access token and the refresh token in macOS Keychain, the
Linux desktop secret store, or Windows Credential Manager. Tokens
are not in the workspace file, Logs, error messages, or assistant context.
Before Qrow opens a transport, it gets an access token that stays valid for
at least 60 seconds. If necessary, it uses the refresh token. When the provider
replaces the refresh token, Qrow saves the new token in the secret store before it uses
the new access token. All tabs of a Qrow process share one refresh. If the
provider gives no refresh token, a new browser sign-in is necessary when the
access token expires.

An open session continues after its access token expires, if the server
permits it. Cancellation opens a second transport, so it gets a new access
token for the account that opened the session. All-row export cancellation
has a cleanup deadline. It uses the credential that authenticated the
session, so it does not wait for a token refresh. If that token has expired
and cancellation fails, the worker interrupts the transport and discards
the session. The server can continue work that it did not cancel.

**Sign out** deletes the tokens from the secret store. It does not end the session at
the provider, and it does not revoke the tokens. Sign out is disabled while a
query that uses the sign-in runs. Sign out releases the idle sessions of the
sign-in. Their SQL and downloaded results remain available. A sign-in as
another account also releases these sessions. If Qrow cannot delete the
tokens, it shows the error and the sign-in stays signed in.

**Delete** is available only when no connection uses the sign-in. The
**Connections** field of Sign-in Settings names the connections that use it.
When **Delete** is disabled, hover over the command to see the reason in a tooltip.
Change authentication in these connections before you delete the sign-in.
Qrow asks before it deletes the sign-in. Delete also deletes the tokens of the
sign-in. If token removal fails, the sign-in remains available and its row
shows the error. When no primary action button is shown, a red dot marks a
failed action and a yellow dot marks a sign-in that needs attention.

If Keychain rejects token removal with "Invalid attempt to change the owner
of this item", Qrow tries to delete the exact token item by its reference.
Qrow confirms that the item is absent before it removes the sign-in. If this
also fails, Qrow keeps the sign-in and shows the Keychain error.

### Server requirements

Kyuubi must accept the access token in the SASL PLAIN password field of the
binary transport. Kyuubi does not do this by default. A custom
`PasswdAuthenticationProvider` must validate the token and check that the
identity can use the database username. The HTTP bearer authenticator of
Kyuubi does not apply to the binary transport. To protect the token, the port
must accept TLS, for example through the TLS settings of the Kyuubi binary
frontend or a TLS proxy.

Limitations:

- Each sign-in has one set of scopes and one resource indicator. Qrow does not
  examine the access token. The server must check its audience and scopes.
- Only one Qrow process coordinates the refresh of a sign-in. `qrow-probe`
  supports only connections with password authentication.

## Give the assistant facts about a connection

Use **Assistant Notes** to tell the assistant facts about the data of a
connection, for example "Dates in `avia` are in UTC" or "`bookings.status = 3`
means cancelled". The field is on the **Assistant** page of Connection
Settings. The page shows only while the assistant is on.

The notes can have up to 16 KB. Near the limit, the help text below the field
shows the number of bytes. Qrow saves the notes as plain text in the
workspace and sends them to the assistant harness. Do not put passwords, tokens, or other
secrets in them. [Assistant](assistant.md#connection-notes) tells when Qrow
sends the notes.

A duplicate keeps the notes of the source.

## Attach a dbt project

A connection can have one dbt project. Qrow reads the `manifest.json` file
that dbt writes, with the descriptions, tests, lineage, and SQL of the models.
Qrow does not run dbt, and it does not read the other files of the project.

1. In Connection Settings, go to the **dbt** page.
2. In **Manifest**, enter the path of `manifest.json`, or click **Choose…**.
   The file is usually in the `target` folder of the project. Any manifest
   works, for example one from CI.
3. Select **Manifest Refresh**:
   - **Automatic**: Qrow reads the manifest again when dbt writes it.
   - **Manual**: Qrow reads the manifest again only when you select
     **Refresh**, and at launch when its saved copy does not agree with the
     file.
4. Optional: Enter the [schema mapping](#map-dbt-schemas-to-catalog-schemas).
5. Click **Save**.

Qrow reads manifests of schema v12. dbt-core 1.8 and later, and dbt Fusion,
write this schema. Run a dbt command, for example `dbt parse`, to make the
file.

When the path is too long for the field, the field shows the end of the
path. Point to it to see the full path in a tooltip.

Below the path, the form shows the state of the manifest: the time that dbt
wrote it, the dbt version, and the number of models. It shows an error when
the file is missing, has another schema version, or is not a valid manifest.
When a refresh fails, Qrow keeps the data of the last manifest that it read.
To read the manifest again now, click **Refresh** in the form, or right-click
the connection and select **Refresh manifest** in the **dbt** section. Each
refresh is in the [Activity](activity.md) of the connection, with its
duration and result.

To remove the project, clear **Manifest** and save.

Qrow saves a compact copy of each manifest in the
[local data directory](workspace.md#saved-state), and loads it
at launch. Connections with the same manifest path share one copy. Qrow
removes a copy when no connection uses its manifest.

### Map dbt schemas to catalog schemas

dbt can write to other schemas than the catalog shows, for example
`dbt_dev_core` during development and `core` in production. A schema mapping
changes the dbt schema of each model into a catalog schema. Enter one rule on
each line:

- `dbt_dev_* = *` replaces the start `dbt_dev_` with nothing.
- `staging_* = stg_*` replaces the start `staging_` with `stg_`.
- `analytics = prod_analytics` replaces one schema.

The first rule that matches applies. Without a match, the schema stays. Letter
case does not matter.

### Match models with tables

When the connection [shows schemas](#browse-schemas), the form shows below
the schema mapping how many dbt models, seeds, snapshots, and sources match
tables in the catalog. A bar shows the percentage, so that rules that find
almost no tables are easy to see. A match has the mapped schema and the alias
or identifier of the model. Qrow does not use the database of a model. Ephemeral models do not count. The
summary follows the rules as you type them. An incorrect rule shows its error
in the place of the summary.

Qrow can match only the schemas and tables that it has read. Refresh the
schemas of the connection first.

### See dbt models in the schema tree

In the schema tree, a table or view that a dbt model, seed, snapshot, or
source builds shows its kind after its name, for example `dbt incremental` or
`dbt source`. Its tooltip shows the name in bold, then the first paragraph
of the dbt description, cut to a few lines. The tooltip shows the Markdown of
the description, for example code and bold text. A cut description has a
small note below it that tells you to open the dbt details.

Column tooltips show the column name and then the muted data type.
Below the heading, the tooltip shows the dbt column
description with the same Markdown format and length limit. A database
comment comes before the dbt description. If both have the same text, the
tooltip shows the text once. Column names use the same letter case rules as
relation names. Ambiguous matches show no dbt description.

To read the full description, right-click the table and select **Show dbt
details**. A panel opens at the right side of the window. It shows:

- The kind, the materialization, the relation, the unique ID, and the tags of
  the resource.
- The full description.
- Parts that you open with a click. All parts are closed when the panel
  opens, so you can go to a part without a scroll through the others. The
  titles of **Tests**, **Columns**, **Parents**, and **Children** show the
  count of their items:
  - **Compiled SQL** has the SQL that dbt compiled, without Jinja, and
    **Raw SQL** has the SQL of the model file, with Jinja. Click the copy
    button of a part to copy the SQL. Both parts show the SQL with syntax
    highlighting, without the empty lines at the start and at the end. A
    manifest from `dbt parse` has no compiled SQL, so the **Compiled SQL**
    part tells why it is empty. When the manifest changed after Qrow read
    it, Qrow reads the manifest again first, then shows the SQL. When dbt
    writes the manifest again while the panel is open, the panel keeps its
    place, and an open part shows its old SQL until Qrow has read the new
    SQL.
  - **Tests** has the tests of the table. A test with arguments shows each
    argument under its name.
  - **Columns** has the documented columns. Each column is in a card with its
    name and type, its description, and its tests. Type in **Filter
    columns** to find columns by name or description. Columns whose name
    matches come first.
  - **Parents** and **Children** have the lineage, with the materialization
    of each model or the kind of each other resource. Click a parent or a
    child to show its details in the panel. **Tests**, **Columns**,
    **Parents**, and **Children** stay open or closed, so you can follow the
    lineage further. The SQL parts close. To go back, click the back
    button next to the close button of the panel. The tooltip of the back
    button shows the name of the resource that you came from. The panel
    then shows that resource, with its column filter, its open parts, and
    the row that you clicked. The close button and **Escape** close the
    panel at once, also after you followed the lineage.

Qrow reads the SQL and prepares the column descriptions when you move the
pointer onto the title of a closed part, so the part opens quickly. A part
that you close releases them.

The panel takes almost half of the window width, so make the window wider to
read long text more easily. The panel ends above the status bar. It does not
dim or block the window behind it, so you can use the window while the panel
is open. When the panel closes, the focus goes back to the tree row that
opened it. Drag in the SQL to select it, or double-click a word. The selection
shows while you drag.

### dbt limitations

- A connection can have only one dbt project.
- Catalog matching ignores letter case. Ambiguous matches with names that differ
  only by letter case are omitted. Postgres SQL context keeps the case of quoted names
  and converts unquoted names to lowercase. Its default schema is `public`;
  use qualified names when another `search_path` applies.
- Qrow reads only the manifest. It does not resolve Jinja, run dbt, or read
  the YAML or SQL files of the project.
- Two paths to the same manifest, for example through a symbolic link to its
  folder, do not share one copy.
- Automatic refresh waits until the file has not changed for 2 seconds.

## Edit, duplicate, or delete a profile

Right-click a profile and use the **Connection** section of the menu: **Edit**,
**Duplicate**, or **Delete**.
An empty password field during an edit keeps the stored password. When you
change a connection from a sign-in to a password, enter the password. A
duplicate has a new profile identifier and a unique name based on the source
name. A duplicate with password authentication requires a password. A
duplicate keeps the sign-in, the dbt project, and the assistant notes of the
source.

Saving an edit keeps live sessions that use the profile when you change only the
name, **Response Timeout**, **Idle Behavior**, the idle and keep-alive fields, the
fields of the **Metadata** page, the dbt project, or the assistant notes. The worker applies the new lifecycle
policy after active query, fetch, or keep-alive work finishes. The idle timer
and the keep-alive interval of these sessions then start again from the policy
update.

Changing the host, port, username, database, session parameters, TLS,
authentication, sign-in, or password releases the matching sessions. Their SQL and downloaded results remain
available. The next Run opens a session with the updated connection settings.
Editing and deletion are disabled while a session using the profile is busy.
Deletion requires confirmation. Qrow closes sessions that use the deleted
profile, even when another profile is selected. Qrow removes the profile and requests deletion
of its stored password. Secret store deletion failures are not reported in the UI,
so a failed deletion can leave the password in the secret store.

## Share connections

To give a connection to a colleague, for example in a Slack message:

1. Right-click the connection and select **Copy settings**.
2. Paste the text into the message.

To add a connection that a colleague sent to you:

1. Copy the text of the message.
2. In the **Connections** sidebar, click the paste button beside **+**, or
   select **File → Paste connection**.
3. **New Connection** opens with the values. Make sure that you trust the
   host. Change the username to your username, and enter your password.
4. Click **Save**.

If the clipboard does not contain connection settings, a notification tells
you what to copy. If the settings are not valid, select **Show activity** in
the notification to see the cause in the **Qrow** log of
[Activity](activity.md).

The text contains the settings of all pages of **Connection Settings**,
including the username, the session parameters, and the assistant notes.
Remove secrets from the session parameters before you share a connection.
The text does not contain the password, the identifier, the dbt project, or
the shared metadata. A connection that shares metadata gives the settings of
the shared metadata as its own settings. A connection with a sign-in
includes the sign-in settings, but not your account or your tokens.

The pasted settings can be partial. For example, remove the `username` line
from the text so that each colleague enters their own username. **New
Connection** shows the fields that you must complete when you click **Save**.
Without a port, Qrow uses the default port of the database type.

Qrow ignores other text of the message around the settings. If a connection
with the same name exists, Qrow adds `copy` to the name. If the clipboard does
not contain connection settings, an error message tells you why and Qrow adds
nothing.

A pasted sign-in uses a sign-in that you have with the same issuer, client ID,
scopes, and resource. If you do not have one, **Save** also adds the sign-in.
The note at the bottom of **New Connection** gives the name and the issuer of
the sign-in that Qrow adds. Make sure that you trust the issuer.

## Browse schemas

The Connections sidebar is a tree. Each connection is a root row. Under a
connection that browses schemas, the tree shows its schemas, then the tables
and views of each schema, then the columns of each table or view. A column
row shows a minus icon under the icon of its table or view, the column name,
and its type in lowercase. A schema row shows the number of its tables and
views. The type of a column, and the dbt kind of a table, show only when they
fit beside the full name. The columns of one table show their types all
together or not at all.

Schema browsing is off for a new connection. To turn it on, open the
connection settings and set **Refresh**, the first field of the
**Metadata** page:

- **Disabled**: Qrow does not read or show the schemas of the connection. The
  connection row has no arrow, and its menu has no **Schemas** section. The
  other fields of the **Metadata** page do not show, and they keep their
  values. Qrow keeps
  the copy of the schemas on your computer, so the tree shows it again when
  you turn browsing on.
- **Manual**: Qrow reads the schemas when you select **Refresh metadata**,
  or when you expand an unread row while a tab of the connection is connected.
- **While connected**: as **Manual**, and Qrow also
  [refreshes the schemas automatically](#refresh-metadata-automatically).

To use the tree:

- Click a connection to show its query tabs. The tree selects the row
  and keeps the focus. This does not expand the connection. An accent fill
  shows the connection of the current query.
- Click the arrow before a connection to expand or collapse it.
  This does not change the connection of the query.
- Click a schema, a table, or a view to expand or collapse it.
- A context menu of a row opens below the row, so the row stays visible. The
  menu shows the keyboard shortcuts of its commands. When the menu closes,
  the focus goes back to the tree.
- To collapse all rows below a connection or a schema, right-click it and
  select **Collapse**. The connection or the schema stays expanded. During
  a search, **Collapse** on a connection also collapses the schemas that
  the search expanded.
- After you click a row or an arrow, use the arrow keys to move through the
  tree, expand rows, and collapse rows. The arrow keys do not change the
  connection of the query. An outline shows the selected row only while the
  tree has the focus. Click the SQL editor to type.
  If you collapse a connection, the previous row outline disappears.
  If you hide the Connections panel, the tree clears its row selection.
- Point to a row to see its full name when the sidebar cuts it. A tooltip
  also shows the comment of a table, a view, or a column, and the first line
  of the error of a failed refresh. A row whose name fits and that has no comment or error
  shows no tooltip. The tree shows no tooltips while a context menu is open.

Qrow keeps a copy of the schemas of each connection on your computer. The tree
shows this copy, also when the connection has no session. Connections that
read the same metastore can [share one copy](#share-metadata). The [assistant](assistant.md#look-up-tables-and-columns)
can read this copy to find table and column names. The SQL editor uses it to
[complete names](queries.md#complete-names). Qrow reads the copy
when you first expand the connection, search the tree, connect a tab of the
connection, or type in a tab of the connection. Reading the copy does not open
a session. Qrow does not read the copy or open a session at startup.

### Refresh metadata

A refresh reads the schemas from the server again. Qrow opens a separate
session for the refresh and closes it when the refresh ends. This session does
not change the idle timer, the keep-alive, or the results of a tab.

- To refresh all schemas, with the tables and the columns of each schema,
  right-click the connection and select **Refresh metadata** in the
  **Schemas** section.
- To refresh one schema and the columns of all its tables, right-click the
  schema and select **Refresh metadata**.
- To refresh one table or view and its columns, right-click it and select
  **Refresh metadata**.
- To stop a connection refresh, right-click the connection and select **Stop
  Refresh**. The tree keeps the schemas that it had before the refresh.

A connection refresh reads one schema at a time: first its tables, then their
columns. By default, **Column Reads** is **One table at a time**. Qrow reads
the columns of each table or view in a separate request. Each request ends
before the next starts. This reduces the column result that the Spark driver
holds in memory.

For fewer requests, set **Column Reads** to **Whole schema** on the
**Metadata** page of the connection settings. This reads all columns of a schema in one
request. Large schemas can exhaust the memory of a small driver. If a request
fails and the session stays available, Qrow reads each table separately.
Per-relation reads can take longer because they send more requests. The same
**Refresh Timeout** applies to both choices. Connections saved before this
setting was added also use **One table at a time**.

A connection refresh starts with the schemas that Qrow read longest ago.
The progress row shows the number of schemas that are done. The row is removed
when the refresh ends, before the session closes. An expanded schema without
a table list shows **Loading relations…** while Qrow reads its tables and
views. A schema's loading spinner replaces its relation count. A connection
with many schemas or tables can need many minutes. To make it faster, hide
the schemas that you do not use.

Each refresh stops when it takes longer than **Refresh Timeout** in the
connection settings. The default is 30 minutes. The tree keeps what the
refresh read before it stopped. The error **Refresh stopped after 30
minutes** shows like other [refresh errors](#refresh-errors).

When a connection refresh stops before its end, for example at its timeout,
when you stop it, or when the session fails, the next connection refresh in
the **Refresh Period** continues it. It does not read again the schemas that
the stopped refresh read without an error, and its progress starts at their
number. A schema with a failed read is read again. A schema that you hide
and show again is read again because its cached data was removed. After the
refresh period, the next connection refresh reads all schemas again. With
**Manual** refresh, the period is the last saved **Refresh Period**, 60
minutes by default.

Qrow does not start a session to read schemas when no tab of the connection
has a live session. When a tab of the connection has a live session, Qrow
reads the missing data when you expand a row:

- A connection that Qrow never read.
- A schema without its list of tables.
- A table or a view without its columns.

When the connection has no live session, an unread row shows **Not loaded**.
Click **Refresh** in that row to read it. This opens a session.

#### Refresh errors

If a refresh fails or stops at its timeout, the tree keeps the data that it
had before the refresh. The error shows on the row of the refreshed part:

- A connection: the connection row shows a red dot, also when the
  connection is collapsed. Point to the row to see **Unread error** beside
  the connection name. Click the dot to open Activity and read the error.
  The expanded connection keeps its schemas and has no error or progress row
  after the refresh ends. The dot goes away when you view Activity.
  Select **Refresh metadata** from the connection menu to try again.
- A schema, a table, or a view: the row shows a red status dot. Point to
  the dot to read the first line of the error. Click it to open Activity for
  that connection. The dot replaces the schema's relation count while the
  error is unread. When you view Activity, the dot goes away and the count
  returns. A later failure shows a new dot. The expanded row
  keeps its cached data and has no error row. Select **Refresh metadata**
  from the schema, table, or view menu to try again.

[Activity](activity.md) shows the full error. Click the status dot or select
**Show activity** from the connection menu to open it. The connection row uses
the same red dot for an unread query error. If Qrow cannot connect, it stops the
refreshes that wait for that connection.

### Refresh metadata automatically

When **Refresh** is **While connected**, Qrow refreshes the schemas of
the connection after each refresh period, but only while a tab of the
connection has a live session. The refresh then uses
the engine that the tab already started. Qrow never opens a session for an
automatic refresh on a connection without one.

- When a tab of a connection gets a live session and the last connection
  refresh is older than the period, Qrow refreshes the connection at once. A
  connection that Qrow never read is always older than the period. Thus, the
  first query of a connection fills its tree.
- If the last connection refresh stopped before its end, Qrow starts a
  refresh when the connection gets a live session again. This also applies
  after an application restart. Within the refresh period, the refresh
  continues the unfinished schemas. After the period, it reads all schemas.
- While a tab of the connection stays connected, Qrow refreshes the connection
  each time the period passes. The period starts at the start of the last
  connection refresh, also a manual refresh, or a refresh that failed or
  stopped.
- When no tab of the connection has a live session any more, Qrow stops an
  automatic refresh in progress. The tree keeps what the refresh read.
  An idle disconnection waits for an active refresh to finish. An explicit
  disconnection does not wait.

For [shared metadata](#share-metadata), the period and the timeout belong to
the shared metadata. An unfinished refresh starts again when the first
connection that shares it connects after all of them disconnected. Another
connection that connects while one stays connected does not start a new
attempt.

Set these fields on the **Metadata** page of the connection settings:

- **Refresh Period**: the minutes between automatic refreshes, from 5 to
  10,080 (7 days). The default is 60. This field shows only for **While
  connected**.
- **Refresh Timeout**: the longest time of one refresh, manual or automatic,
  from 1 to 1,440 minutes (1 day). The default is 30.

### Share metadata

Connections that read the same database, for example through different
users, can share their metadata. Qrow then keeps one
copy of the schemas for all of them, and a refresh of one connection fills the
tree of each connection.

To share metadata:

1. Open the settings of a connection that browses schemas.
2. Open the **Shared Metadata** list, then select **New shared metadata…**
   below the list. The connection brings its copy of the schemas to the new
   shared metadata before an automatic refresh can start.
3. Enter a **Shared Metadata Name**, then select **Save**.
4. Open the settings of each other connection, select the shared metadata in
   **Shared Metadata**, then select **Save**.

The connections that share metadata must use the same connection type and read
the same schemas with the same permissions. Kyuubi connections must also use
the same metastore and Spark catalog. Qrow cannot check this.

For a connection that shares metadata:

- **Refresh**, **Refresh Period**, **Visible Schemas**, **Hidden Schemas**,
  and **Refresh Timeout** belong to the shared metadata. A change in the
  settings of one connection applies to all connections that share it. When
  you select shared metadata in **Shared Metadata**, the fields show its
  settings.
- **Refresh** set to **Disabled** turns schema browsing off only for
  this connection. The connection continues to share the metadata.
- **Preferred Connection** selects the connection that automatic refreshes
  use while one of its tabs has a live session. Otherwise, Qrow uses the
  first connection in the sidebar that has a live session. The default is
  **Any connected connection**.
- **Column Reads** belongs to each connection. A refresh uses the choice of
  the connection that runs it. Different clusters can use different choices.

Each refresh uses the session, the user, and the cluster of the connection
that asked for it. Qrow runs one refresh of shared metadata at a time. A
refresh that a running or waiting refresh includes does not wait again.
Only the connection that runs a refresh shows its progress and its errors.
This includes the errors of schemas, tables, and views. A connection whose
refresh waits shows **Waiting…**. **Stop refresh** stops only the refreshes of its
connection.

To stop sharing, select **Not shared** in **Shared Metadata**. The
connection then starts with an empty copy of the schemas. When the last
connection stops sharing, or you delete it, Qrow deletes the shared
metadata and its copy of the schemas.

### Search the tree

Type in **Search…** above the tree to find connections, schemas, tables, and
views. Use a name or part of a name. For a table or view, you can include the
schema, for example `integrations.bookings`. Before the first dot, use the end
of a name. After the last dot, use the start of a name. For example,
`tions.book` finds `integrations.bookings`. On Trino, you can also include the
catalog, for example `tpch.tiny.nation`. A search for the catalog shows all
the schemas of the connection.

The search also accepts names from **Copy qualified name** and names in
quotes, for example `` `integrations`.`bookings` ``. A name in quotes must be
the full name. If a name has a dot, put it in quotes when you include its
schema, for example `` sales.`events.v2` ``. The search ignores letter case
and spaces at the start and end of the search text.

During a search, the tree shows only the connections that match. If no
connection matches, the tree shows **No matches**.

- A connection that matches by name shows all its schemas when you expand it.
- Qrow expands a connection that matches only through its schemas or tables.
  It shows only the matching schemas and the schemas that contain matching
  tables. A schema that matches by name shows all its tables when you expand it.
- The search does not find columns.
- The search shows the first 500 matches. If the limit hides all matches in
  a connection, the connection shows **Search limit reached**.

To clear the search, press Escape in the search field, or click **Clear**
(×) at the end of the field. The full tree shows again.

To search only some connections, click the filter button to the right of the
search field, then select:

- **All connections** to search all connections. This is the default.
- **Current connection** to search only the connection of the current query.
  When you select a query tab of a different connection, the search follows it.
- A connection name to add the connection to the search, or to remove it.
  When you remove the last connection, the search goes back to all
  connections.

The filter button tooltip shows the connections that the search uses. The
button shows as selected when the search does not use all connections. The
choice applies only while the search field has text. Qrow saves the choice
in the workspace. If you delete a connection, Qrow removes it from the choice.

### Preview the rows of a table

To see the first rows of a table or a view, right-click it and select
**Run preview query**. Qrow opens a new query tab under the connection and
runs SQL like this at once:

```sql
SELECT *
FROM sales.orders
LIMIT 100
```

The tab has the name of the table. If a tab of the connection has this name
already, the new tab gets a copy suffix. The keywords use
**SQL Keyword Case** from the settings. To filter or sort the rows, add a
`WHERE` or `ORDER BY` clause to the SQL and run it again.

A click on a table expands or collapses it. A double-click does not run a
preview query.

### Use names in SQL

Right-click a schema, a table, a view, or a column, then select:

- **Copy name** or **Copy qualified name** to copy the name. A table name
  includes its schema, for example `sales.orders`.
- **Insert into editor** to put the name at the cursor of the SQL editor. The
  name replaces the selected text.

A double-click does not insert a name.

To use the keyboard, select a row in the tree, then:

- Press **⌘C** to copy its name.
- Press **Shift-Enter** to insert its name into the SQL editor.

**Copy qualified name**, **Insert into editor**, and **Run preview query**
put quotes only around a name that needs them, as in
[name completion](queries.md#complete-names). For example, the table `select`
in the schema `sales` becomes `` sales.`select` `` on Kyuubi. **Copy name**
copies a schema or column name without quotes.

### See refresh details

[Activity](activity.md) records each refresh of the connection: its start,
the session that it opens, each request with its duration and count, and its
result. For example, `List columns of all tables and views in sales: 769 columns` is
one request for the columns of all tables and views in the schema `sales`. If
some schemas or tables could not be read, the result tells how many. For
shared metadata, the entries go to the Activity of the connection that ran the
refresh.

Refreshes do not go to the Logs of the tabs. A failed refresh gives its
connection a red dot and counts as an unseen error in the status bar.

### Show or hide schemas

Use **Visible Schemas** and **Hidden Schemas** in the connection settings to select
which schemas the tree shows. For [shared metadata](#share-metadata), the
patterns apply to all connections that share it. Each field takes glob patterns separated by
commas. `*` matches any text, and `?` matches one character. Letter case does
not matter.

- If **Visible Schemas** is empty, the tree shows all schemas.
- **Hidden Schemas** hides a schema also when **Visible Schemas** matches it.

For example, `sales_*, ops` in **Visible Schemas** and `*_tmp` in **Hidden
Schemas** show `sales_eu` and `ops`, but not `sales_tmp`.

When you save new patterns, the tree hides schemas at once. A connection
refresh skips hidden schemas that it has not started to read. A schema that you
add to **Visible Schemas** shows after the next connection refresh. A connection
with many schemas refreshes faster when you hide the schemas that you do not
use.

### Metadata limitations

- With the Kyuubi share level `CONNECTION`, each refresh session starts its own
  Spark engine, also for an automatic refresh. The default share level,
  `USER`, uses the engine of your other sessions.
- The tree does not show temporary views, because they belong to the session
  of a tab.
- The tree does not show which columns are partition columns. HiveServer2 does
  not report this.
- Qrow does not save which rows are expanded.
- For Kyuubi, Qrow cannot stop a refresh while it opens its session or sends a request to
  the server. A wait for a server answer uses the connection's **Response
  Timeout**. Thus, a refresh can take longer than its **Refresh Timeout**.
- One Kyuubi metadata request can return at most 200,000 rows or 64 MB. If a schema
  exceeds this limit with **Whole schema**, use **One table at a time**.
  The limit still applies to each table request. These limits apply after
  the server creates its result. They do not limit Spark driver memory.
- A Postgres metadata request uses the [Postgres result limits](#postgres-limits).
  If a request exceeds a limit, the refresh fails and keeps the previous metadata.
- Per-relation reads reduce the column result size. For Kyuubi, the table list still reads a
  whole schema. Server patterns can also match extra names, for example when
  a name contains `_`. Thus, a refresh can still exhaust driver memory.
- The keyboard cannot reach **New shared metadata…** below the **Shared
  Metadata** list. Use the pointer. In the list, **Enter** selects an item
  and **Escape** closes the list.

## Sessions and idle behavior

Each tab has one session for its owning profile. Selecting a different profile
changes the visible tab set. It does not stop work in hidden tabs. Each tab keeps
its result cursor and connection status while hidden.

Tabs can execute SQL concurrently, including when they use the same profile.
Separate sessions do not necessarily use separate Spark engines. Engine sharing
depends on the Kyuubi configuration.

Use the **Idle Behavior** picker to control each session:

| Choice | Behavior |
| --- | --- |
| **Disconnect after** | Releases the session after the specified idle time. The default is 900 seconds. Running work is not interrupted. |
| **Keep connected** | Sends a keep-alive query after each interval without other session work. The form suggests 300 seconds and `SELECT 1`. Both values can be changed. This mode is off by default. |

The idle timer and the keep-alive interval start again when a query, a fetch
of more rows from the server, a policy update, or a keep-alive finishes.
Paging through downloaded rows and editing SQL do not reset them.

A metadata refresh uses a separate session. While a refresh runs, the tabs of
the connection that runs it do not disconnect because of idle time. The
refresh does not reset their idle timers. If the idle time has passed, the
tabs disconnect after the refresh finishes, fails, or stops. The **Refresh
timeout** still applies. A later refresh does not extend an idle time that
has already passed. Other connections that share the metadata keep their
own idle behavior.

Use a lightweight, read-only statement for keep-alive query. Qrow checks that the
text contains one statement, but does not enforce read-only behavior. Keep-alives
use the existing session and preserve its result cursor. A failed keep-alive
disconnects the session and stops background queries until the next explicit Run.
[Activity](activity.md) shows each keep-alive. The Logs of a tab show only a
failed keep-alive, with its SQL.

To release the active tab's session, select its connection and click **Disconnect**.
This action is disabled while a query or keep-alive runs. It is also disabled
when the active tab has no live session for its owning connection.

To release all tab sessions of a connection, right-click the connection and
select **Disconnect**. This command acts on that connection, also when another
connection is selected. It is disabled while one of its tab sessions is busy
or when none of its tabs has a live session. The next **Run** opens a new session.

Manual and idle disconnection preserve SQL and downloaded results. Unfetched
rows and session state, such as temporary views or settings applied with SQL,
are lost.

Qrow's session idle timeout is separate from the server's engine idle timeout.
Disconnecting a Qrow tab does not guarantee that its Spark engine stops. Other
tabs, clients, and server policies can keep the engine active.

## Manage tabs under a connection

Each connection always has at least one tab. Creating a connection creates a
blank tab. Closing or moving the last tab creates a blank replacement for the
source connection.

Right-click a tab to choose **Rename…**, **Duplicate**, **Copy to
Connection…**, or **Move to connection…**. When the assistant is on, the menu
also has [**Start conversation**](assistant.md#conversations-and-query-tabs). Duplicate copies the tab within its
connection. Copy and move show a submenu of destination connections. Choosing
a destination selects the resulting tab. Move is disabled while the tab is
busy or while its assistant conversation works or waits for approval. A move
keeps the [assistant conversation](assistant.md#conversations-and-query-tabs)
of the tab. Tab names must be unique within a connection. A duplicate or copied tab
uses the source name with **(Copy)**; later copies add a number when needed. A
move keeps the source name when it is available and adds a copy suffix if the
destination already uses that name.

These actions copy only the current SQL text and tab name. Duplicate and copy
update the name as described above. They do not copy
results, Logs history, session state, or execution status. They do not run SQL.

Deleting a connection requires confirmation. The confirmation states that all
owned tabs and SQL will be deleted. Deletion is disabled while any owned tab is
busy.

## Authentication and connection failures

Qrow supports HiveServer2 over TCP with SASL PLAIN authentication. The SASL
PLAIN password is an LDAP password or the access token of a
[sign-in](#sign-in-with-openid-connect). SASL PLAIN does not encrypt the
transport. Turn on **TLS** to encrypt it, or use a trusted network or VPN.
Qrow verifies the server
certificate and the host name against the system trust store. On macOS, add a
company certificate authority to Keychain and trust it. On Linux, add it to
the system certificate store. On Windows, add it to the Trusted Root
Certification Authorities store. Windows verifies the certificate chain
itself, so it can also get a trusted public root that the computer does not
have yet. Kerberos, HTTP
transport, and SSH tunneling are not implemented.

Passwords are stored in macOS Keychain, the desktop secret store on
Linux, or Windows Credential Manager. Linux needs an available Secret Service. Passwords are not part of the
[workspace file](workspace.md#saved-state). If Qrow cannot read a password,
edit the connection to save a password again.

For Kyuubi, each attempt to connect to one address of the host has a 10-second timeout.
If the host has more than one address, Qrow tries the next address after a
failure. Each network write has a 15-second timeout.

**Response Timeout** sets how long Qrow waits for one answer from Kyuubi. The
default is 300 seconds, and the range is 10 to 3600 seconds. The first query
of a session can wait while Kyuubi starts an engine. Kyuubi limits that wait
with `kyuubi.session.engine.initialize.timeout`. Set **Response Timeout**
higher than that limit, or a slow engine start fails with `Kyuubi did not
answer within 300 seconds`. A change applies to the sessions that open after
you save. The timeout does not limit the duration of a query, because Qrow
asks for the status of a running query again and again. See
[Cancel work](queries.md#cancel-work).

A new session opens and then selects the initial database. Kyuubi can hold
these steps while it starts a Spark engine. If Kyuubi does not answer within
the response timeout, the error names the step and tells that the engine can
still start. If the initial database does
not exist, the error names the database and includes the message of Spark.
The status of the tab is **Error: Connection failed** when a session could not
open, and **Error: Connection lost** when an open session failed.

Qrow discards a failed connection and reports the error. This includes recognized
Kyuubi errors that wrap an engine transport failure. The next explicit Run can
reconnect. Qrow never automatically resubmits failed SQL. An ordinary SQL error
can leave a healthy session available for the next query.

## Design

The [worker](../crates/qrow-core/src/worker.rs) owns session work for each tab. Credential access
and network calls run on background threads. The
[HiveServer2 connector](../crates/qrow-core/src/connector/hive.rs) sends profile parameters when
opening a session, then selects the initial database.
The [Postgres connector](../crates/qrow-core/src/connector/postgres.rs) opens the specified
database, then applies the session settings.

[Idle maintenance](../crates/qrow-core/src/worker/lifecycle.rs) waits for a command or the next
session deadline. A lifecycle update wakes the worker so it can recalculate the
next deadline. It does not require continuous UI polling. The keep-alive uses a
separate operation in the same session so it can preserve the result cursor.

The [catalog worker](../crates/qrow-core/src/catalog/worker.rs) of each connection owns its
schema copy. It loads the copy from disk, runs the queued refreshes in one
session, and saves the copy after each refresh. Qrow sends names to the server
as given. HiveServer2 reads `_` in a name as a pattern, so the worker removes
the rows of other names. Refresh requests that wait are merged: a schema
refresh includes the refreshes of its tables.

The [dbt worker](../crates/qrow-core/src/dbt/worker.rs) keeps one index for each manifest. It
parses one manifest at a time in the background, with typed structures that
skip the parts that Qrow does not use, like macros. The index keeps the
position of each SQL text in the manifest, not the SQL. For automatic refresh,
the worker watches the folder of the manifest with FSEvents, because dbt can
replace the file, and it does not poll. See the
[parser](../crates/qrow-core/src/dbt/manifest.rs) and the [saved form](../crates/qrow-core/src/dbt/saved.rs).

[Credential storage](../crates/qrow-core/src/storage.rs) uses the service identifier
`io.qrow.connection`, keyed by profile UUID. Keeping that identifier stable
preserves access to existing passwords. Direct OpenID Connect tokens use the separate
service `io.qrow.sign-in`, keyed by sign-in UUID. Each record holds the
issuer, client, subject, and token requirements of its tokens.

The [direct OpenID Connect service](../crates/qrow-core/src/oidc/service.rs) is shared by all tabs. It runs
one refresh at a time for each sign-in, and discards a result that arrives
after a sign-out or removal. The [browser flow](../crates/qrow-core/src/oidc/flow.rs) uses
discovery, PKCE with `S256`, a new `state` and `nonce` for each attempt, and a
callback listener bound to `127.0.0.1` that closes after the attempt. The
[ID token check](../crates/qrow-core/src/oidc/jwt.rs) verifies the signature (RS256, PS256, or
ES256), issuer, audience, expiry, and nonce. The worker asks for credentials
before each new session.

The [external authentication service](../crates/qrow-core/src/external_auth.rs) shares in-memory
tokens and authentication work for Trino connections. The
[Trino challenge adapter](../crates/qrow-core/src/connector/trino/external.rs) follows the
[upstream Trino client protocol](https://github.com/trinodb/trino/tree/483/client/trino-client/src/main/java/io/trino/client/auth/external).

## Windows credentials

Windows stores passwords and sign-in tokens in Windows Credential Manager.
Each generic credential has a target with the service name and profile UUID.
Passwords and tokens use separate services. Workspace files do not contain
these secrets. The Windows backend has a synthetic round-trip test in native CI.

A Windows generic credential holds at most 2560 bytes. A sign-in record with
large tokens can be larger. Thus Qrow divides a large secret into parts of
2048 bytes and saves each part as a different credential. The credential with
the profile target holds the first part and the number of parts. Qrow writes
this credential last, so a save that stops halfway keeps the previous secret.
