# Changelog

What's new in each Boa release, for people who use Boa. The app embeds this
file and shows a release's section once after updating to it (Help → What's
New shows it again).

- One `## X.Y.Z` section per release (optionally `## X.Y.Z - YYYY-MM-DD`),
  newest first, with `### New` and `### Fixed` bullet lists. A heading that
  isn't a version, such as `## Unreleased`, is not shown.
- User-facing changes only: no CI, refactors or docs. Write a bullet as a
  plain sentence; the app shows it as text (backticks and `**` are dropped).
- A release can't be cut without a section for its version
  (`scripts/check-changelog.sh`).

## Unreleased

### New

- The Database Explorer shows more of a PostgreSQL database: materialized views in their own folder, functions and procedures (with their signatures), sequences, types (enums with their labels, domains and composite types), each table's triggers and the database's extensions. Double-click one, or use Show DDL from its menu, to see its definition in a new console.
- Explain a PostgreSQL console's statement with ⌘⇧E (Explain Plan) or ⌘⌥⇧E (Explain Analyze), from the console's Explain menu or the ⌘K palette: the plan opens in the result tab as a tree with the costly steps highlighted, estimated against actual rows, time, loops and buffers, details of the selected step, and the text plan to copy. Explain Analyze runs the statement in a transaction that is rolled back, and asks first for destructive statements. Running an `EXPLAIN` or `EXPLAIN ANALYZE` you typed with ⌘↵ opens the same view, rolled back the same way (add your own `FORMAT` to get the server's output as rows instead).
- Reformat SQL (⌥⌘L, the console toolbar, the right-click menu or ⌘K) lays out the selection, or the whole console, one clause per line with indented subqueries, as a single edit that ⌘Z undoes. Strings, quoted names, comments and function bodies are left exactly as they are. Settings → SQL formatting picks the keyword case and the indent.
- The console's right-click menu shows each item's shortcut and adds Execute and Reformat SQL to Cut, Copy, Paste and Select All.
- Consoles have find and replace: Cmd+F finds, Cmd+R (or Cmd+Option+F) replaces, Cmd+G and Cmd+Shift+G go to the next and previous match, with match case, whole words and regular expressions; Replace All is a single undo.
- Cmd+B or Cmd+click on a name in a SQL console goes to its declaration: an alias or CTE jumps to where the statement defines it, and a table, view or column is shown in the Database Explorer and its table opens.
- Hovering a column in a SQL console shows its type (and whether it's a primary key, not null or has a default) and its table; hovering a table shows its column and row counts.
- SQL consoles underline tables and columns that the loaded catalog doesn't have, with the reason on hover, highlight the other uses of the name under the caret, and rename an alias or CTE in place with Shift+F6.

### Fixed

- The outline around the statement under the caret is one box, as in DataGrip, instead of stepping in and out with every line, so long queries stay easy to read.
- Highlighting and statement splitting read a backslash inside a Postgres E'…' string as an escape, so E'it\'s' no longer runs on past its closing quote.
- Dollar-quoted strings whose tag has a digit, such as $fn1$, are highlighted as strings and no longer split into statements at a semicolon inside them.
- In PostgreSQL consoles, a block comment nested inside another (/* a /* b */ c */) is read as one comment, so quotes inside it no longer start a string, and numbers with _ between digits (1_000e-2) are highlighted as one number.
- Scrolling a table sideways past its last column no longer pulls the column headers away from the data.

## 0.13.0 - 2026-12-11

### New

- Adding a data source starts by picking its type (PostgreSQL, Redis or Snowflake) from a searchable list, then shows only that type's form, with Back to change it. Pasting a postgresql:// or redis:// URL on the first step picks the type and fills in the form.
- Error messages and the Output log's statements and details can be selected and copied with ⌘C, and error messages have a Copy button.
- Tabs slide in when they open and shrink away when they close.
- Click the top-left corner of a result to select all of its rows (the loaded page, as ⌘A does), then copy them with ⌘C.

### Fixed

- A new console (⌥N, New query) opens on the connection's database, not on the server's first one (often postgres), when no database is selected yet.
- A console no longer stays on a database its connection doesn't show: after you change a connection's database, or at launch, Boa selects the database set on the connection.
- The console's schema menu lists the connection's databases, so you can switch database from it.
- A connection that failed or is reconnecting (for example after switching VPNs) can be disconnected from the sidebar and the connection menu.

## 0.12.0 - 2026-12-09

### New

- Snowflake connections: sign in with a key pair, browser SSO or a password, browse databases, schemas and tables, and run queries and export results to CSV. Snowflake connections are read-only for now.

## 0.11.0 - 2026-12-08

### New

- Easier to read: column types, row counts, result timings, the status bar and other details use a lighter grey with more contrast.
- The editor toolbar's buttons are bigger, so they are easier to click.
- Query History shows its SQL and details in larger text.

## 0.10.0 - 2026-12-08

### New

- Colour themes: Dark Modern, Dark+, Monokai, One Dark, Dracula, Nord, Solarized, GitHub and more, in dark and light. Pick one with ⌘⌥T, Boa → Color Theme…, the ⌘K palette or Settings → General; the arrows preview it live.
- Refresh re-reads a connection's databases, so ones created or dropped since you connected show up without reconnecting.

### Fixed

- Environment badges (PROD, DEV, …) on yellow and orange connection colours use dark text, so they are readable.

## 0.9.0 - 2026-12-03

### New

- The Database Output log is compact: one line per run with its status, time, first line and row count. Click a line to see the whole statement and the error details.
- A connection's colour now tints its database logo in the explorer and the status bar, instead of a dot that looked like a connection state.

## 0.8.1 - 2026-12-01

### Fixed

- Accepting a keyword completion leaves the caret after a space, so you can keep typing ("sel" + Enter gives "select ").

## 0.8.0 - 2026-11-28

### New

- Redis connections: browse databases and keys grouped by prefix, open a key with the right command for its type, and run redis-cli commands in a console with results as grids. SSH tunnels work too.
- The explorer shows each connection's database logo (PostgreSQL or Redis).
- Table tabs give the data more room: pending edits get their own Review / Apply / Discard bar, and the toolbar wraps on narrow windows.
- New workspaces start with the side panels closed.

### Fixed

- BEGIN, COMMIT, ROLLBACK and other transaction control statements no longer fill up Query History.

## 0.7.0 - 2026-11-26

### New

- Boa is now a native app drawn on the GPU, with no web view: faster to start and lighter on memory. Your connections, query history, settings and open tabs carry over.

## 0.6.2 - 2026-11-25

### Fixed

- A connection that stays unreachable shows one status toast, not a new one for every retry.

## 0.6.1 - 2026-11-20

### New

- The right panel's History tab shows the connection's saved query history, with syntax highlighting and search.

## 0.6.0 - 2026-11-20

### New

- Query history keeps one entry per query, with its latest values, for 30 days. Change the period in Settings → Queries.

## 0.5.0 - 2026-11-20

### New

- A running statement shows a progress bar, a spinner on its tab and the elapsed time.
- A failed statement shows its error under the editor, not only in the Output log.

## 0.4.1 - 2026-11-18

### Fixed

- The right panel's Info tab no longer shows the connection URL, which could include the password.

## 0.4.0 - 2026-11-17

### New

- Dropped connections reconnect by themselves, and the connections open when you quit are restored at launch.
- A transaction lost with a dropped connection is reported, instead of statements quietly running on a new session.
- Connection state shows as a badge on the explorer icon.

## 0.3.0 - 2026-11-16

### New

- Filter and sort table data with a WHERE / ORDER BY bar, or by clicking column headers.
- The explorer shows indexes, keys, foreign keys and checks, and Boa builds real DDL from the server's definitions.
- SSH tunnels for connections, through the system ssh and your ~/.ssh/config.
- Copy as: TSV, CSV, Markdown, JSON, SQL INSERT / UPDATE and IN lists from a grid selection.
- Boa checks for updates and installs them in the app.
