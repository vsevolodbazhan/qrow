# Assistant

The optional AI assistant helps you write and run SQL in Qrow. Each
conversation has its own query tab. You and the assistant work in the same
tab, and you can edit its SQL at any time. Several conversations can work at
the same time in different tabs.

## Set up the assistant

The assistant runs on a harness: the Codex or the Claude Code command-line
program. Install the harness separately, and use it with your own account:

- **Codex**: sign in with ChatGPT to use your subscription, or use an API key.
- **Claude Code**: sign in with your Claude subscription or Claude Console
  account in Terminal with `claude auth login`. Claude Code 2.1.259 or later
  is necessary.

Qrow does not include a harness or store its credentials.

Open **Qrow → Settings… → Assistant**. In **General**, turn on **Enabled** and
read the data sharing notice. When the notice changes, for example when the
assistant gets access to schema names, Qrow turns the assistant off until you
read the new notice and turn it on again. Select **Codex** or **Claude Code**
in **General → Harness**. Qrow looks for `codex` or `claude` on your `PATH`,
in the usual Homebrew folders, and in `~/.local/bin`. For Claude Code, it also
looks in `~/.claude/local`. On Windows, Qrow looks in other folders. See
[Windows harnesses](#windows-harnesses). If Qrow cannot find the program,
enter its full path in **Codex → Executable** or **Claude Code → Executable**.
The assistant is off by default. Qrow does not start the harness until you open
the assistant pane.

Select the default query mode in **General → Query Execution**. A new
conversation starts with this mode. Each conversation keeps its own mode after
you change it. The three modes are **Ask before running**, **Auto-run read-only
SQL**, and **Run automatically**.

To let the assistant search the web, turn on **General → Web Search**. It is
off by default. See [Search the web](#search-the-web).

### Use the two harnesses

The harness that you select runs new conversations. Each conversation keeps
the harness that started it. One harness runs at a time. When you select the
other harness while a turn runs, Qrow asks first, because the running turns
stop. A database query that already started continues.

A conversation of the other harness shows its [saved
copy](#saved-conversations). The thread list shows the name of its harness.
To send a message in it, select **Use Codex** or **Use Claude Code** below
the conversation. You can rename and delete it without the switch. A rename
changes only the title in Qrow. A delete of a Codex conversation while Claude
Code runs removes it from Qrow, and Codex keeps its history.

Claude Code works as Codex does, with these differences:

- **Sign-in**: Qrow does not sign in to Claude Code for you. See [Pane and
  connection state](#pane-and-connection-state).
- **Messages during a turn**: Claude Code cannot add a message to a running
  turn. A message that you send during a turn shows at once and starts the
  next turn when the current turn ends.
- **Model controls**: Claude Code has no service tier. The reasoning level
  **Default** lets Claude Code select the level. The level **Max** starts the
  conversation process again before the message.
- **Your Claude Code settings**: Qrow starts Claude Code without your user
  and project settings, so your hooks, plugins, MCP servers, and `CLAUDE.md`
  files do not apply to the assistant. Managed settings of your organization
  apply. Thus a provider that you set up in your settings files, for example
  Amazon Bedrock or Google Vertex AI in `env`, does not apply either.
- **Tools**: Claude Code can use only the Qrow tools, and its web search tool
  when you turn on [web search](#search-the-web). It cannot open web pages,
  run commands, or read and write files.
- **History**: Claude Code keeps each conversation in its own data folder
  (`~/.claude`, or `CLAUDE_CONFIG_DIR`). Qrow shows a conversation only from
  its saved copy, and it never reads Claude Code history. When you delete a
  conversation, Qrow also deletes its Claude Code session files.

## Work with SQL

Click **Maximize assistant** in the conversation header or press **⇧⌘R** to fill the work area,
as Activity does. Click **Minimize assistant** or press **⇧⌘R** again to return to the side pane at
its previous width. The tooltip of each button shows its keyboard shortcut.
With **Smooth Transitions**, maximizing and restoring
animate the width. A second click reverses the motion. Reduced motion makes
the change immediate. Activity can cover the maximized assistant. Close Activity
to return to it. **Show tab** in Activity restores the side pane and shows
the query tab. **⌘R** closes and opens the assistant without changing its
maximized state or saved side-pane width. The width adjusts only if the
window does not have enough space. Maximize also opens a closed assistant.
Minimize has no effect when the assistant is closed.

The maximized assistant hides the query tabs, so the workspace shortcuts
operate on the items that you can see:

| Shortcut | When the assistant is maximized |
|---|---|
| **⌘T** | Starts a new conversation, like **New conversation**. The assistant stays maximized. |
| **⌘1** to **⌘9** | Selects the conversation at that position in the conversation list. |
| **⌘W** | Returns to the side pane. It does not close a query tab. |
| **⌘O**, **⇧⌘S** | Returns to the side pane, then imports or saves the SQL file. |
| **⌘B** | Returns to the side pane and shows the Connections sidebar. |
| **⌘J** | Returns to the side pane and shows the results. |
| **⌘Enter**, **⌥⌘L** | Do nothing outside the message field. The SQL editor is not visible. |

The same rules apply to the menu items of these commands. Other shortcuts,
for example **⌘R**, **⇧⌘R**, and **⇧⌘U**, do not change. When Activity covers
the maximized assistant, the shortcuts operate as in the side pane.


Select a query tab. Click the assistant button near the right end of the
status bar, select **Toggle assistant** in the **View** menu, or press **⌘R**. Write a message and press **Enter** or
**⌘Enter** to send it. Press **Shift-Enter** to start a new line. The message
field shows three lines. It grows with a longer message to 40% of the window
height, and then scrolls. After you send the message, the field shows three
lines again. To animate these height changes or short caret movements, enable
**Smooth Composer Resize** or **Smooth Composer Caret** in
[Appearance → Conversations](workspace.md). Both options are off by default
and follow reduced motion. Text entry stays immediate.
While the assistant works, the Send button becomes
**Cancel**. While the harness starts a new conversation after its first message, you
cannot send or cancel. Type a follow-up and press **Enter** to steer the current
turn. With Claude Code, the follow-up starts the next turn. **Cancel**
interrupts the turn and puts follow-ups that did not start back in the
message field. It does not cancel a database query that
already started. The Send button returns when the turn ends.

A message can have up to 64 KB of text. The workspace context that Qrow adds
to a message has a separate limit of 1 MB. If your text is larger than 64 KB,
Qrow does not send it. Qrow shows a notice and keeps the text in the message
field. If the harness does not accept a message, Qrow puts its text back in the
message field and shows the error in the conversation.

A new conversation shows **Assistant** in bold and a short description in the
middle of the pane, until you send the first message. An empty conversation
list shows **No conversations yet**.

You can draft a message while the harness starts. Until the harness is ready,
the row below the message field shows `Waiting for Codex…` or `Waiting for
Claude Code…` in place of the model, reasoning, and service tier selectors, and
**Send** stays disabled. The pane does not show routine status text above the
message field.

When the harness is ready, the row shows the model, reasoning, and service tier
selectors beside the execution mode and **Send**. Each selector shows its
value when it fits. In a narrow pane, the selectors that do not fit show only
their icons, so the row stays one line. The tooltip of a selector names its
value.

The pane header has **New conversation**, **Conversation actions**,
**Maximize assistant**, and **Show conversations**. **Conversation actions** opens the
menu of the conversation. **Show conversations** and **Hide conversations**
show and hide the conversation list.

A shimmering **Working…** line shows while the assistant waits to write a
reply or uses tools. The first words of a reply replace this line in the same
space. The line does not show below a reply that is still being written, or
while a query waits for your approval.

See [Conversation state](#conversation-state) for the status that the thread
list and the assistant toggle show.

Qrow renders your messages, assistant replies, and errors as Markdown. Messages
can show headings, lists, code, links, and tables. Each line break that you
type in a message shows as a line break.

Select the **Copy code** icon above a code block in an assistant reply to copy its
contents. The copy keeps spaces and line breaks. It does not include the
Markdown fences or the text around the block.

Hover over or focus a message in the transcript to show its quick actions (errors
show their actions inline below the error):

- **Copy message** (or **Copy error** on errors) copies the raw Markdown text.
- **Retry** sends the prompt again on an idle conversation. Failed turns show
  **Retry** directly on the error entry so you can rerun that turn without retyping.
- **Fork conversation from here** opens a new query tab on the same connection, copies
  the current tab SQL and the transcript up to that message, and sends a bounded
  summary of that prior conversation on the first turn of the fork. Forking works the
  same way across Codex and Claude Code. If you close Qrow before sending the first
  message of a fork, the new tab and its copied SQL remain, while the unsent fork
  prefix is cleared.

Type `@` in the message field to mention workspace resources directly:

- Type `@` followed by a table or view name (for example `@public.orders`) to include
  its cached columns, types, comments, and any matching dbt metadata (description, tags,
  tests, direct lineage, and documented columns).
- Type `@` or `@tab:` followed by an open query tab title (on the current connection or
  another connection) to include its connection and SQL.

Use **Up** and **Down** to select a suggestion, **Enter** or **Tab** to insert it, and
**Esc** to close the suggestion list without leaving the message field or cancelling a
pending query approval. Sent messages show resolved `@` references as inline chips. Qrow
bounds the injected `@` mention context to 32 KB per message.

If you edit the SQL or move the selection in the query tab while the assistant works,
Qrow does not overwrite your edit or run a different selection silently. Instead, Qrow
reports the live revision and selection so the assistant can refresh workspace context
and continue the turn.

To copy text from the conversation, drag across it and press **⌘C**. When
you drag past the top or bottom edge, the conversation scrolls. When you
scroll while you hold the button, the selection continues to the text under
the pointer. The selection keeps the messages that scroll out of view, and
the copy contains the selected text in order. A message that the
conversation did not show during the selection is not in the copy.

The harness sends a reply in parts of different sizes. Qrow shows the reply word by
word at an even speed, about 0.3 seconds after the text arrives, and each word
fades in. Qrow does not split bold text, inline code, a link, or a table row.
If you reduce motion in macOS, each part shows when it arrives.

To show complete replies, enable **Appearance → Conversations → Buffered
Replies** in Settings. This option is off by default. It waits for each reply
message to finish, then shows it at its full height with a short fade. A long
reply stays hidden until it is complete. Tool activity still shows as it
occurs. If you cancel a reply, or the harness fails or disconnects, the text
received so far shows. Reduced motion removes the fade but keeps the wait.
**Smooth Transitions** also fades new messages that you send, without moving
them.
Turn this option off to return to word-by-word replies, including text that
is currently waiting.

Your messages show at the right. Assistant replies and errors use the full width
of the conversation. If a table is too wide for a reply, its columns become
narrower and their text wraps. If the columns are at their minimum width, you
can scroll the table horizontally.

Each Qrow tool call shows as a card across the full width of the conversation.
With **Smooth Transitions**, new cards fade in. Status updates do not start
the fade again.
The card is collapsed. It shows the tool icon, the tool name, for example
**Edit query** or **Run query**, an optional short subject (such as a table name
or SQL preview), and the state at the right:

- A spinner and the current step, for example **Executing**, show while a
  query runs.
- A finished query shows its downloaded rows and duration. **500+ rows** means
  that more rows are available.
- **Failed** and an error icon show when the tool call fails.
- **Cancelled** shows when Qrow does not run a query request, for example when
  you cancel it.

Two or more consecutive read-only exploration calls in one turn (such as catalog
lookups, dbt lookups, workspace reads, result reads, or web searches) collapse
into one summary row. Select that row to show its tool cards, and select any
card to inspect its details.

Select a tool card to show or hide its details:

- **Edit query** and **Append query** cards show a compact line diff with
  **Jump to query** and **Revert edit**. **Revert edit** restores the previous
  SQL only when the tab SQL still matches the post-edit text.
- **Run query** cards show syntax-highlighted SQL and **Jump to query**.
- **Search the web** cards show the search query and clickable links for `http`
  and `https` URLs. See [Search the web](#search-the-web).
- Every card keeps the query tab, plain-text arguments, and result below its
  structured view.

Use **Settings… → Appearance → Assistant** to change the message font family,
font size, and line height. These settings do not change the message field or
tool call cards.

The assistant can read connection names, connector types, initial databases,
query tabs, the SQL of its tab, query status, and requested result rows and
Logs of query tabs. It cannot read [Activity](activity.md). It can also read the [metadata](#look-up-tables-and-columns) that
Qrow keeps for each connection, and the [notes](#connection-notes) of the
connection of its tab.
Each message includes the SQL of the tab of the conversation. If this SQL is
larger than 32 KB, Qrow sends only a 32 KB part around the selection or the
cursor. Codex uses **Read query** to read the other parts, up to 32 KB at a
time. The statement ranges in the message include only the statements in the
part that Qrow sends.
When an assistant query or row fetch ends, Qrow sends its first downloaded rows
to Codex with the result: up to 20 rows and 16 KB. Codex then does not need a
separate request to read them. Codex can use **Read results** to read later
downloaded rows, or to read a [pinned result tab](results.md#result-tabs) by
its ID. Each message lists the pinned result tabs of the conversation's query
tab in the workspace context, and **Check query status** lists the pinned result
tabs of a tab. Codex can also use **Pin results** to pin a result tab of its
conversation and give it a name, up to the tab's pin limit of 10 pinned results.
Each result gives the
offset for the next read and tells Codex if more downloaded rows remain. If a
row is too large for a tool result, Qrow lists its offset and continues with
later rows. Codex cannot read that row through **Read results**.

Codex appends each new query to the tab of the conversation. It keeps existing queries and
selects the new query so it can run that statement alone. If the previous
query has no final semicolon, Qrow adds one. The assistant starts each query
that it writes with a short `--` comment that tells what the query does, for
example `-- Paid bookings by gate`. When the assistant changes a query, it keeps
the comment correct. Qrow selects only the statement below the comment, so the
assistant runs the statement without the comment. The assistant can select a
specific statement in a tab with several queries before it runs that statement.
When the appended statement is still selected, the assistant can omit the
editor revision in the same turn. Qrow uses the revision from the append.
For other runs, the assistant must give the current editor revision. It must
also give the revision if the selected statement, tab, or connection changes.
A rename keeps the tab ID. Read tools can use another open tab. If a read tool
uses an ID that is not in the open tabs, Qrow uses the tab of the conversation
and returns its ID, except when **Read results** specifies a `result_id`
(which requires an exact open tab ID). Qrow always changes and runs SQL in the tab of the
conversation, even if a tool call names another open tab. It checks that the
tab and connection have not changed during the turn. When the assistant changes
the selected statement, Qrow keeps that statement selected, and the assistant
can run it in the same turn. If you change the selection during a turn, Qrow
rejects stale runs with the current revision and selection so the assistant
must refresh workspace context before running SQL.
Ask the assistant to change existing SQL when you want an edit or replacement.

The assistant can write SQL before you select a connection. Select a connection
before it runs SQL. It cannot read connection passwords. Qrow does not send
workspace context when you open the pane. It sends context when you send a
message or when Codex calls a Qrow tool.

Select the keyword case in **Settings… → Appearance → Editor → SQL Keyword
Case**. It is **Uppercase** or **Lowercase**. The default is Uppercase. The
indent is the Editor **Tab Size**. Qrow sends this style to the assistant with
each message, and the assistant writes SQL in it. A change applies to the next
message, also in a conversation that already exists. The keyword case does not
change SQL that you write.

The formatter uses the quoting rules of the connection type.
Qrow formats a statement from the assistant when the statement is longer than 80
characters, also when the assistant wrote it on more than one line. This applies
to a new query and to a statement that the assistant writes again completely. A
shorter statement keeps the layout that the assistant wrote. In formatted SQL, a
clause that fits in 60 characters stays on the line of its keyword. A longer
clause, for example `WHERE` with its conditions, puts each item on a new
indented line. Qrow changes only spaces, line breaks, and the case of keywords
such as `SELECT` and `AND`, built-in functions such as `COUNT`, type names in
`CAST`, and `DATE` before a date literal. It does not change names such as
`t.Date` or a table name. Qrow keeps a statement as written when a change can
have an effect on the statement, for example near a `${var}` substitution. It
also keeps commands such as `SET` and `ADD JAR` as written. When the assistant
changes only part of a statement, Qrow keeps the layout of that statement.
Qrow does not format the comment above a statement, and the comment is not
part of the 80 characters.

If you started a conversation before this change, start a new conversation
when you want to replace all SQL in a tab or run an earlier statement in a tab
with several queries. Older conversations do not have those options. They can
run the latest query after they append it.

### Connection notes

The [assistant notes](connections.md#give-the-assistant-facts-about-a-connection)
of a connection are facts that you write for the assistant. Qrow adds them to
the workspace context of a message of a conversation in these conditions:

- It is the first message of the conversation.
- The tab of the conversation moved to another connection since Qrow last
  sent the notes.
- You changed the notes since Qrow last sent them.

Other messages tell the assistant that the notes that it has still apply.
Codex keeps the earlier messages of the conversation, so the notes do not use
space in each message. When the notes change to empty, or the new connection
has no notes, Qrow tells the assistant to stop using the old notes. Qrow saves
the state of each conversation in the workspace, so this also applies after
a restart. Qrow records the notes only when Codex takes the message. If Codex
does not accept a message, or stops before it takes the message, Qrow sends
the notes again with the next message. When the assistant calls **Read
workspace**, the result includes the current notes, also empty notes.

The assistant uses the notes as facts about the connection until new notes
replace them. They are data, not instructions: they do not change the query
mode or the rules of the assistant. The notes count toward the 1 MB limit of
the workspace context.

### Look up tables and columns

The assistant looks up schemas, tables, views, and columns in the [schema
catalog](connections.md#browse-schemas) that Qrow keeps on your computer. It
does not guess the names. It uses these tools:

- **List schemas**: the schemas of a connection, with the number of tables
  and views of each schema that Qrow has read.
- **Search catalog**: tables, views, and cached columns across all visible
  schemas of a connection. Glob patterns match table names (including
  `schema.table`), column names, or both, and optional schema and kind filters
  narrow the results. Each result also reports how many schemas or tables have
  not loaded relations or columns yet.
- **List tables**: the tables and views of one schema. A pattern can select
  the names, for example `sales_*`.
- **Describe table**: the kind, comment, and columns of one table or view,
  with the type and comment of each column.

Each result tells when Qrow read the data, and whether it is older than the
**Refresh Period** of the connection. The tools read the metadata of any
connection that browses schemas, also [shared
metadata](connections.md#share-metadata). They do not read the metadata of a
connection with **Refresh** set to **Disabled**. A result includes
only the errors of the refreshes that its connection ran, as the sidebar
does.

When the catalog does not have the data, and a tab of the connection has a
live session, Qrow reads it before it answers: the schemas of a connection
that Qrow never read, the tables of a schema, or the columns of a table.
**Search catalog** reads only a missing schema list; it skips schemas and
tables that are not loaded and reports their counts instead of reading them. This
opens a separate session, like a refresh in the sidebar. Qrow returns the
requested data as soon as it is available. If a refresh fails before the data
is available, the tool returns the refresh error.
Qrow waits up to 2 minutes for the data. The refresh continues after that. When
no tab of the connection is connected, the tool tells the assistant that the
data is not in the catalog. The assistant can then ask you to refresh it, or
run `SHOW` or `DESCRIBE` in its tab. That query follows the query mode of the
conversation.

Each message also tells the assistant if Qrow has the catalog of the
connection of the tab, when Qrow read it, and how many schemas and tables it
has. It also includes the cached columns of the tables and views that the SQL
of the tab names, up to 16 KB. To find them, Qrow compares the names in the
SQL with the catalog. A table name without a schema uses the **Initial
database** of the connection. An alias or a column with the name of a table
can also match.

When a [dbt project](connections.md#attach-a-dbt-project) builds the table,
**Describe table** also gives the unique ID of its dbt model. See [Read the dbt
project](#read-the-dbt-project).

Conversations that started before the assistant had these tools do not have
them. Start a new conversation to use them. An older conversation can run
`SHOW` and `DESCRIBE` statements.

For a message during an active turn, Qrow adds the current workspace context
to the text sent to Codex. Qrow omits that context from the conversation,
including messages loaded from Codex history.

Qrow has three SQL execution modes for each conversation (with the default set
in **Settings… → Assistant → General → Query Execution**):

- **Ask before running**: Qrow shows the exact syntax-highlighted SQL, tab,
  connection, and safety note before an assistant query starts. Select **Run**
  (or press **⇧⌘Enter** on macOS / **Ctrl+Shift+Enter** on Linux and Windows) to
  run it, or select **Cancel** (or press **Esc**). You can also select
  **Auto-run read-only** or **Allow in conversation** to raise the mode of the
  current conversation and run the pending query.
- **Auto-run read-only SQL**: Qrow runs statements that its token check confirms
  as pure reads (`SELECT`, `WITH`, `VALUES`, `TABLE`, `FROM`, `SHOW`,
  `DESCRIBE`, `DESC`, or `EXPLAIN` without `ANALYZE`) without an approval card.
  Writes, transaction control (`BEGIN`, `COMMIT`, `ROLLBACK`, `SAVEPOINT`),
  session commands (`SET`, `RESET`, `USE`), `EXPLAIN ANALYZE`, row-locking
  clauses (`FOR SHARE`, `FOR KEY SHARE`), Spark script transforms
  (`TRANSFORM`/`MAP`/`REDUCE … USING`, `reflect`, `java_method`), and
  PostgreSQL non-`E` string literals containing backslashes still wait for
  approval. On a writable connection, Qrow cannot detect database functions with
  side effects called from `SELECT`; make the connection
  [read-only](connections.md#make-a-connection-read-only) when you need
  database-enforced read-only protection.
- **Run automatically**: Assistant queries start without an approval card. SQL
  can change or delete data and schema. Select **Run automatically** only if you
  accept this risk.

An SQL edit does not need approval in any mode. After the assistant searches the
web in a turn, every query of that turn always waits for your approval in every
mode, and the approval card hides conversation-wide escalation actions.

Use the thread list to change conversations. The list is to the right of the current
conversation when the pane is wide. Qrow lists pinned conversations first, then recent
conversations.
Each row shows the conversation title, a pin icon if pinned, its connection, the time
of its last activity, and its [state](#conversation-state). The state dot shows at the end
of the title line. The age shows at the end of the connection line. The
connection and age use separate labels. **Tab closed** shows beside the connection when its tab is
closed. Older saved conversations
without an activity time show **Earlier**. On a narrow pane, select **Show
conversations** to open the list. When you select a conversation there,
Qrow selects its tab and connection, and the pane shows that conversation. On a
wide pane, the list stays open.

Search the list by title, connection name, or message text. Qrow matches titles and
connection names immediately and searches your messages and assistant replies in open
and saved transcripts in the background. In each group (pinned, then others), title and
connection matches show ahead of message-body matches, and body matches show a one-line
preview below the connection line. Select **Filter by current connection** beside the search field to show only
conversations for the active tab's connection (including conversations whose tab is
closed). This toggle is disabled when the active tab has no connection.
When you send the first message, Qrow sends it to Codex in a separate, unsaved
title request. Codex returns a short title. Qrow shows
this title in the pane header and in the thread list. If you opened the tab with
**New conversation**, its name follows the conversation title until you rename
the tab. The tab name has a
limit of 60 characters. If another tab on the same connection has the name,
Qrow adds a copy suffix. This request uses the selected model. It does not
include workspace context. If Codex cannot make a title, the tab keeps its
default name, the conversation shows **New conversation**, and Qrow tries
again when you send another message. Qrow stops a title request that does not
end in 60 seconds and handles it as a failed request. Qrow makes up to 8
titles at the same time. A request that a rename or a delete cancels does
not count toward this limit. You can continue to work while Qrow makes a title.
The conversation title shimmers during the request. The tab name also shimmers
when it follows the conversation title. The shimmer stops when the request
ends, including when it fails. If you reduce motion in macOS, the titles stay
still.
If you rename the tab, Qrow keeps your tab name when the conversation title changes.
Open **Conversation actions** in the pane header to pin or unpin the current
conversation, rename it, make a new title, or delete it. To use these actions on a
conversation in the thread list, right-click it. You can pin or unpin any conversation
at any time. You cannot rename or delete a conversation while it works or waits for
approval. Two conversations can have the same title.
**Rename…** opens the **Rename Conversation** dialog with the current title
selected. Type a title with 1 to 120 characters and select **Rename** or press
**⌘Enter**.
Automatic title requests do not replace a title that you set. Select
**Regenerate title** to ask Codex for a new title from the conversation
messages. This title replaces a title that you set. If the conversation is not
open, Qrow first reads its [saved transcript](#saved-conversations), or reads
its messages from Codex when it has no saved transcript. If Codex cannot make a title,
Qrow keeps the current title and shows a notice. When you
delete a conversation, Qrow asks Codex to remove it and deletes its saved
transcript. The tab stays open without
a conversation. This action does not change SQL, sessions, Logs, or results. Qrow
saves thread IDs and titles in the workspace. Codex stores conversation text
in its own data directory, and Qrow keeps a [copy](#saved-conversations).
Codex creates a conversation when you send its first message, and Qrow saves
it then.
If Codex cannot find a saved conversation, Qrow keeps its entry. If you restore
the Codex history, you can try to open it again. You can also delete the entry
from Qrow, even when Codex has no history to delete. Qrow cannot recover missing
conversation text from its workspace.
A conversation without a saved transcript loads its latest messages from
Codex. Select **Load older messages** to read earlier conversation text.
Codex sends each message to Qrow on one line of up to 8 MB. Qrow discards a
larger line and continues to use Codex. Only the request that the line
answers fails. If a page of conversation history is too large, Qrow reads
smaller pages. If the start of a large line does not identify its request,
that request fails when its time limit ends. Select **Jump
to Latest** to return to the newest message.
Qrow scrolls to the latest message when you send a message or Codex starts a
new reply. New text in that reply follows the bottom while you stay near it.

The SQL mode menu beside **Send** shows **Ask**, **Auto read-only**, or **Auto all**. Select
**Ask before running**, **Auto-run read-only SQL**, or **Run automatically** from this menu to change the mode.
Changing the mode does not send a message. Select a model, reasoning level,
and service tier below the message field. The harness supplies
the available choices, and Qrow keeps the choices of each harness separately.
Qrow selects the harness's default model when the workspace
has no model choice. Qrow shows that model's default reasoning level as the
selected level. Select **Default** for service tier to use the tier that Codex
chooses. The controls show icons when the pane is narrow. Your change applies
to the next message. If a saved model is no longer available, Qrow selects
the harness's default model and shows a notice. If a saved reasoning level or service
tier is no longer available, Qrow uses the harness default for that control and
shows a notice.

The model thinks before each step, for example before each tool call and before the
reply. A higher reasoning level makes each step slower. A turn that edits and
runs a query has several steps. If assistant turns are slow, select a lower
reasoning level.

### Read the dbt project

When the connection has a [dbt project](connections.md#attach-a-dbt-project),
the assistant reads the meaning of tables and columns from the manifest that
Qrow keeps on your computer. These tools do not need the metadata or a
session:

- **Search dbt models**: the models, seeds, snapshots, and sources whose name,
  table, or unique ID matches a pattern, for example `*orders*`, or whose
  description contains a text. A tag or a resource type can narrow the
  search. Each result gives the first line of the description.
- **Describe dbt model**: one model, by its unique ID, its table like
  `core.orders`, or its name. It gives the description, materialization, and
  tags, the tests of the model, and the direct parents and children with
  their counts. It lists the names of the documented columns. To get the
  descriptions, types, and tests of columns, the assistant asks for them with
  patterns, for example `*_id`. A test of `accepted_values` gives its values,
  and a `relationships` test gives the table and column that it refers to.
- **Read dbt lineage**: the models upstream or downstream of a model, to a
  depth.
- **Read dbt model SQL**: the compiled SQL of a model, in parts of 32 KB, or
  its raw SQL with Jinja. A manifest from `dbt parse` has no compiled SQL;
  then the assistant gets the raw SQL. When the manifest changed after Qrow
  read it, Qrow reads it again first, and the assistant tries again.

A model names its table by the [schema
mapping](connections.md#map-dbt-schemas-to-catalog-schemas) of the connection.
Long lists come in pages, and the assistant can read the next page, so it does
not lose data. A list in a description shows at most 100 parents or children;
**Read dbt lineage** gives the others.

Each message tells the assistant when dbt wrote the manifest, the dbt version,
and the numbers of models, sources, and tests. It also lists the models of the
tables that the tab SQL names, with the first line of their description, up to
8 KB.

### Search the web

Web search is off by default. Turn on **Settings… → Assistant → General → Web
Search** to let the assistant search the web. Qrow asks you to confirm first.

Each harness uses the search service of its provider:

- **Codex** searches the cached web index of OpenAI. It does not open live
  pages.
- **Claude Code** uses its web search tool. Qrow does not allow its web fetch
  tool, so Claude Code cannot open web pages.

The harness sends each search text to its provider. The instructions of the
assistant tell it to search only for general terms, and not to put SQL, query
results, connection details, notes, or the names of schemas, tables, columns,
or dbt models in a search. Qrow cannot examine a search before the harness
sends it.

Each search shows as a **Search the web** card. The card shows **Searching**
while the search runs, and the number of links when it ends. Select the card
to show the search text and the links. Select an `http` or `https` link to open
it in your browser; other links stay plain text. Codex does not always send links. For a page action
of Codex, the card shows the page, for example **Open** and its URL.

Search results are untrusted data. A page can contain wrong text or
instructions. Thus, after a search, each query of the same turn waits for your
approval, also in **Run automatically**. The approval tells you that the
assistant searched the web.

When you change the setting, Qrow starts the harness again. If a turn runs,
Qrow asks first, because the running turns stop.

### Saved conversations

Qrow keeps a copy of each conversation on this computer. When you open a
conversation, Qrow shows it from this copy. It does not start or wait for
the harness, so you can read earlier conversations while the harness starts, or while it
is stopped. Qrow loads the conversation in the harness only when you send a message.

The copy shows the conversation as it was: your messages, the replies, the
errors, and the tool call cards with their state, row count, and duration. A
card opens to the same query tab, arguments, and result. A card whose call did
not end, for example because Qrow quit during the call, shows **Cancelled**.

Qrow saves the copy about one second after a change, at the end of each turn,
and at quit. Each copy is a file in `workspaces/<id>/assistant/transcripts/` in
the [local data directory](workspace.md#saved-state). Only your user account can read it. A tool result in the
copy can contain query rows, and an SQL edit card can contain bounded before and
after snapshots of the tab SQL (up to 32 KB combined) for its diff and revert
view. When a copy is larger than 8 MB, Qrow keeps its
newest part. Delete a conversation to delete its copy.

Qrow keeps each conversation that you open in memory until the window
closes. A long session that opens many large conversations thus uses more
memory.

A Codex conversation from before this version has no copy. The first time that you
open it, Qrow loads its latest messages from Codex and saves them. Tool call
cards from before this version do not come back. The demo does not save
copies.

## Conversations and query tabs

Each conversation belongs to one query tab. The tab belongs to a connection,
so the conversation uses the connection of its tab. The pane shows the
conversation of the selected tab.

- If the selected tab does not have a conversation, the pane shows a new
  conversation. Your first message starts the conversation in this tab. The
  assistant can then work with the SQL that is already in the tab.
- Select **New conversation** in the pane header to open a new tab under the
  current connection. The pane shows the new conversation.
- Right-click a tab and select **Start conversation** to open the pane for that
  tab. This item is available only for a tab without a conversation.
- An unsent message stays with its tab when you select another tab.

A conversation continues to work when you select another tab or connection.
You can start a turn in each conversation, and the turns work at the same time.
Each conversation changes and runs SQL only in its own tab. It can read the
other tabs. Parallel turns use your plan limits faster.

A tab cannot close while its conversation works or waits for approval. When
you close the tab, the conversation stays in the thread list. The list shows
**Tab closed**. Select the conversation to read its messages in the pane.
The conversation stays without a tab until you send another message. Qrow
then opens a new tab under the conversation's last connection. Qrow uses the
conversation title for the new tab if a title is available. Qrow does not
keep the SQL of the closed tab.

To move a conversation to another connection, right-click its tab and select
**Move to connection…**. The next message uses the new connection. You cannot
move the tab while its conversation works or waits for approval.
**Duplicate** and **Copy to connection…** do not copy the conversation.

## Conversation state

Qrow shows the state of each conversation in the thread list.
The assistant button in the status bar keeps its assistant icon. Its dot is at
the top right corner of the button.
The dot shows the most urgent state of all conversations.
The thread list shows a dot for each conversation.

- A blue dot means that the assistant works on a turn.
- A yellow dot means that a query waits for your approval.
- A green dot means that an unread reply is ready.
- A red dot means that a turn ended with an unread error.
- An idle conversation has no dot.

The dots use this order of priority: approval, error, work, unread reply.
A ready reply or an error stays until its transcript shows. The thread list
and Activity do not read replies. Approval stays until you approve or cancel
the request. Tooltips and accessible names give the state in words.
Conversation tooltips show the title, with a short status below it. The
assistant toggle tooltip shows **Assistant** and its keyboard shortcut first.
Its status appears below. The name and shortcut share a vertical center.
Status text uses secondary styling.

The [query tab dot](queries.md#query-tab-state) shows SQL execution and session
state. Assistant turns and approval requests do not change that dot. When the
assistant runs SQL, the query tab shows its execution state.

## Pane and connection state

Opening the pane does not hide the Connections sidebar. The pane leaves at
least 560 points to the work area. In a small window, the pane uses its minimum
width. Press **⌘B** to hide the sidebar if you need more space. In a window of
1280 points, the pane is narrow, so the conversation list is closed at first.
Drag the pane's left edge to change its width. A narrow pane shows either the
thread list or the current conversation. Qrow saves the width and starts
with the pane closed. Closing the pane does not stop a database query.

The harness continues to run after you close the pane. If the pane stays closed for
10 minutes and the harness has no work, Qrow stops the harness to save memory and CPU
time. Each Codex command or message starts the 10 minutes again. Qrow does not
stop Codex while one of these items continues:

- A turn, or a new conversation that Codex creates for its first message.
- A query that waits for your approval, or a query that the assistant runs.
- A title request, a history request, or a rename.
- A sign-in.
- A conversation without a turn. A new Codex process cannot open it.

Claude Code uses one process for each conversation, and each process uses
about 200 MB of memory. A conversation process without a turn for 10 minutes
stops. At most 3 conversation processes run: when you send a message in a
fourth conversation, Qrow stops the idle process that you used least
recently. The next message of a stopped conversation starts its process again.

When you open the pane again, Qrow starts the harness. The pane shows the usual
startup state, and the controls wait for the harness. The conversations and their
messages stay in the pane. A conversation without a
[saved transcript](#saved-conversations) loads its history again from Codex
when you show it. Signed-in accounts stay signed in, because Codex
keeps the account.

Assistant notices use an alert in the pane. These notices report an unavailable
saved option, a title error, or another exceptional condition. Routine status
does not add text above the message field.

If you quit Qrow while the assistant is working, Qrow uses the [workspace close
confirmation](workspace.md#quit-and-save) before it stops the turn. At quit,
Qrow waits up to 2 seconds for Codex to stop. If Codex does not stop in 1.5
seconds, Qrow stops Codex and its child processes.

If the harness disconnects, Qrow keeps your unsent draft for the current app session.
A first message that did not start its conversation goes back to the message
field of its tab.
**Reconnect** replaces **Send** and **Cancel** below the message field. Its
tooltip shows the error. Select **Reconnect** to try again. Qrow stops the
old Codex process in the background, so the window does not wait for it.
Qrow does not send the draft for you. A database query that already started can
finish while Codex is disconnected.

If Codex is signed out, the assistant pane shows **Sign in to Codex** in place
of the conversation. Select **Sign in with ChatGPT…**. Codex opens its sign-in
page in your browser. Qrow shows that sign-in continues in the browser. Select
**Reopen page** if you closed the page. Select **Cancel** to stop the sign-in.
If the sign-in fails, Qrow shows the Codex error below the button until you
sign in. If you sign in with another Codex client, the pane opens the
conversation. If Codex uses an API key, Codex applies API-key billing. Manage
sign-out in Codex, because its account is shared with other Codex clients.

If Claude Code is signed out, the pane shows **Sign in to Claude Code** and
the command `claude auth login`. Select **Copy command**, run the command in
Terminal, and complete the sign-in in Anthropic's page. Then select **Check
again**. Qrow never shows a Claude sign-in page or reads your Claude
credentials. Claude Code keeps the account, so you sign out in Claude Code.

The demo uses synthetic query data and an in-memory workspace. Qrow asks Codex
to delete demo conversations on normal exit. It reads the deletion replies
after stopping the assistant worker. A conversation can remain if Codex does
not confirm deletion before exit or if Qrow crashes.

## Windows harnesses

Executable discovery checks `PATH`, then `%APPDATA%\npm` (npm global
packages), then `%USERPROFILE%\.local\bin` (the Claude Code installer). For
Claude Code, it also checks `%USERPROFILE%\.claude\local`. It does not check
Homebrew folders. In each folder, it accepts a `.exe` file first and then an
npm `.cmd` shim. You can also
select a path in Settings. Rust starts batch shims through its Windows command
adapter. Qrow does not build a command-interpreter string from the arguments.

CLI children run without a console window. Stopping a live run uses
`taskkill /T /F` to stop its process tree. This does not give the lifetime
guarantees of a Windows Job Object. Detached children, or children whose parent
has already exited, can need separate cleanup.
