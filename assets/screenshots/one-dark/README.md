# Qrow in One Dark

Select a filename to open the original Retina PNG. All images use
2× display resolution on macOS. The main window is 2560 × 1640 pixels.
Settings is 1568 × 1240 pixels.

The dbt details and assistant investigation images use 120% interface
scale and a local Postgres database with synthetic data. A local test
harness called the dbt tools and ran both queries through Qrow.

The other images show the demo. Images with a result grid and `chart.png` use
120% interface scale. The other demo images use 100%. The demo returns the
same sample rows for each query. A local test harness supplied the
assistant reply. For colors and type sizes, see [brand.json](../../brand.json).

![Route query with the schema tree and results](workbench.png)

## Write and run SQL

| File | What it shows |
| --- | --- |
| [workbench.png](workbench.png) | The Route overview query, schema tree, and first page of results. |
| [completion.png](completion.png) | Table suggestions after `avia.` and the description of the selected table. |
| [search.png](search.png) | A catalog filter, matches in SQL, and a pinned result next to a new result. |
| [commands.png](commands.png) | The command palette with actions and keyboard shortcuts. |
| [logs.png](logs.png) | The SQL that the tab sent, with connection and fetch events. |
| [activity.png](activity.png) | Connection activity for the Route overview tab. |

## Explore and export results

| File | What it shows |
| --- | --- |
| [transpose.png](transpose.png) | Result columns as rows, with data types beside the names. |
| [inspector.png](inspector.png) | The selected carrier, its type, and controls to move between rows. |
| [chart.png](chart.png) | A bar chart of total departures by carrier. |
| [histogram.png](histogram.png) | The distribution of departure counts in the result. |
| [export.png](export.png) | CSV export options for the result. |

## Connect and browse

| File | What it shows |
| --- | --- |
| [spark.png](spark.png) | A Spark connection with HiveServer2 and password authentication. |
| [postgres.png](postgres.png) | A Postgres connection with TLS and an initial database. |
| [trino.png](trino.png) | A Trino connection with host, port, and authentication settings. |
| [quick-jump.png](quick-jump.png) | Quick Jump results for bookings across connections. |
| [lineage.png](lineage.png) | The columns, parent, and child of the bookings model. |
| [dbt-details.png](dbt-details.png) | Revenue by route beside the bookings model, documented columns, tests, and lineage. |
| [dbt-sql.png](dbt-sql.png) | Compiled SQL and raw SQL with the dbt source reference. |

## Assistant and settings

| File | What it shows |
| --- | --- |
| [assistant-dbt.png](assistant-dbt.png) | The assistant reads two dbt models and their lineage, then runs two queries to explain the extra rows after a join. |
| [assistant.png](assistant.png) | A suggested SQL query beside the editor and results. |
| [conversation.png](conversation.png) | The same conversation in the full work area with the history sidebar. |
| [assistant-settings.png](assistant-settings.png) | Harness selection, SQL approval, and web search controls. |
| [appearance.png](appearance.png) | One Dark, interface scale, and conversation font settings. |
| [shortcuts.png](shortcuts.png) | Query shortcuts and filters for key assignments. |
