<img src="assets/icon.svg" width="64" height="64" alt="">

# Bitop Kanban

Kanban boards for teams, with an MCP server so AI agents can work the boards too. It is one
Rust program that keeps its data in PostgreSQL or in one SQLite file. People sign in with a
password, through your identity provider (OpenID Connect), or either. The interface is rendered on the server with
[Topcoat](https://crates.io/crates/topcoat) and updates live for everyone looking at a board.

Inspired by [OpenBoard](https://github.com/igorsyrbu/openboard).

## What it does

- **Teams and boards**: a team has several boards, usually one per service plus one for the
  team itself. Everyone on a team can open all of its boards, and nobody else can. A person
  can be on several teams.
- **Overview**: the start page shows every board you can open, team by team, with how much
  work is in each status and what is overdue. It is the page for someone who follows several
  teams.
  Click a number, such as In progress, to list that work across all boards, person by person.
  Pick one team to see only its numbers, work, and boards.
- **Board**: drag cards between lanes; add a work item by typing under a lane. Each board has
  its own lanes, labels, icon, and colors. A list view and an archive sit beside it.
- **Light or dark**: each person picks System, Light, or Dark under Settings, and it holds on
  every board and page. System follows the device.
- **List**: sort by priority, due date, assignee, or last change, and tick several rows to
  move, assign, re-prioritize, label, date, or archive them together. Each such change
  offers Undo.
- **Activity**: what changed lately, day by day, on one board or on every board you can open,
  where it can be narrowed to one team or one person. A work item deleted for good leaves a
  line saying who deleted it.
- **Filters** let you narrow a board by labels, people, priorities, types, due date or blocked work.
  Choose Parked or Not parked to filter by waiting status, and For each person or Not shared
  to filter by assignment mode. Bookmark or share the address to keep the same filters.
- **Saved views**: filters that are on can be saved under a name in the Filter menu, for
  everyone on the team, such as "Open bugs" or "Due this week".
- **Lane limits**: a lane can say how many work items it should hold at most (its "..."
  menu). Its count then reads "3 / 2" and turns red when it holds more. Nothing is refused.
- **Templates**: an open work item's "Save as template" button keeps its title,
  description with any checklist, type, priority and labels. The template button beside
  "New work item" under a lane starts a new work item from one.
- **Work items**: a work item opens in the middle of the window, over the page. It has
  priority, type, assignee, due date, labels, a Markdown description with
  checklists you can tick (cards show the progress), and comments you can edit or delete. Each has a key such as
  `NC-12`. A work item can move to another board; its old key still finds it.
- **Types**: not all work is software. Beside Task, Bug, Feature and Improvement a work item can be a Request
  (someone asked for it), an Incident (something broke and needs handling now), a Decision, a Purchase, a
  Document, or an Event. Each has its own icon, and boards and Team work filter by type.
- **Parked work**: park a work item that waits on something outside the team, with the day to look at it
  again and what it waits for. Until that day it does not count as needing attention, unless it is overdue:
  a date that has passed always shows. It stays visible: its card has a Parked chip, and Team work lists
  parked work apart. Finishing it unparks it.
- **Work for each person**: some work is everyone's own to do, like a yearly training or a policy to
  sign. Pick "Each person on the team" as the assignee (or name the people) and the one work item has a
  part for each of them. Everyone marks their own part done from the open work item; a team admin can
  mark for someone. The card shows how many are done, the open work item and Team work say who is not,
  it is on each person's My work until their part is done, and it moves to Done when the last part is.
  People who join the team later are not added to work that exists already.
  Unfinished parts keep the item out of Done. Undoing a part or adding someone after completion
  reopens it in To Do, or the first open lane if the board has no To Do lane. A board needs a Done
  lane for automatic completion. Adding a Done lane also finishes any open items whose parts
  are already complete. Moving work to another team removes parts for people outside that team.
  The confirmation names those people and tells you if the move will finish the item.
- **Mentions**: type `@` in a comment to pick a teammate. My work lists recent comments that
  mention you or are on your work. Comments take several lines: Enter sends, Shift+Enter
  starts a new line.
- **Links**: say that one work item blocks, is blocked by, or relates to another, on the same
  board or another one. Both show the link, and a blocker that is still open stands out.
  The field lists work items as soon as you click into it and narrows the list as you type a title
  or a key.
- **Following**: follow a work item to see what other people change on it, under My work.
- **Search** with `Ctrl/Cmd+K` or `/` across titles, descriptions, comments and keys.
  The words can appear in any order, so `retry backoff` matches “Add retry with backoff”.
  Search accepts `WEB-12`, `web12` and `WEB 12`, including previous keys after a move.
- **History**: every change to a work item is recorded with who made it and when.
- **Live**: a change shows up at once in every open browser.
- **Team work**: the open work of all your teams' boards on one page, so that nothing is forgotten on a board
  few people visit. It opens on what needs attention: work that is overdue, work in To Do or in progress with
  nobody on it, work that has gone quiet (in progress with no change for 14 days, or in To Do for 30), work
  blocked for 7 days or more, high or urgent work with no due date, and parked work whose day to look again
  has come (or that was parked with no day 30 days ago). The other half lists all open work,
  grouped by status, board, or person, with filters. The sidebar and the start page show how much needs
  attention.
- **My work**: everything assigned to you across your boards, most pressing first, with
  recent mentions and the latest changes to work you follow.
- **Members**: each team has an invite link. New people create an account through it, and
  people who already have one confirm that they want to join. Team admins manage members,
  the link, the team's name, and deleting boards or the team.
- **Single sign-on**: with an identity provider configured, people sign in through it. A
  team's admin can name one of the provider's groups on the team page: people in the group
  join the team when they sign in, and leave it when they are no longer in the group.
- **Passwords**: change yours under Settings. If someone forgets theirs, a team admin makes
  them a reset link on the team page, or run `bitop-kanban reset-password EMAIL` on the
  server. There is no email yet.
- **Import and export**: bring a board over from a Trello export, and save any board as JSON. An exported board
  keeps its lane limits, saved views and templates when it is imported again.
  Importing such a file elsewhere keeps the board's key and the numbers of its work items
  when the key is free. Imported comments keep their dates on their work items; Activity
  shows the import itself.
- **Agents**: an MCP server at `/mcp` lets agents read and change the boards with the access
  of the member whose token they use. Their changes are marked in history.

## Addresses

| Address | What is there |
| --- | --- |
| `/` | Every board you can open, team by team |
| `/work` | Team work, including what needs attention and all open work |
| `/home` | Work assigned to you, and comments that mention you |
| `/activity` | What changed lately on every board you can open |
| `/t/{team}` | A team: its boards, members, and invite link |
| `/t/{team}/{board}` | A board. `/list`, `/archive`, and `/activity` below it are its other views |
| `/new`, `/teams/new` | Create a board (or import one), create a team |
| `/settings` | Your name, light or dark, password, and API tokens for agents |

## Run it

### Docker

From the repository root, build the image and start a single server with a persistent SQLite volume.

```sh
docker build -t bitop-kanban:latest .
docker run -d --name bitop-kanban --restart unless-stopped \
  -p 127.0.0.1:3400:3400 -v bitop-kanban-data:/data bitop-kanban:latest
```

Open [http://127.0.0.1:3400](http://127.0.0.1:3400) and create the first account and team
before allowing other people to connect. For team access, put an HTTPS reverse proxy in
front of the server and set `PUBLIC_URL` to the external address.

The container listens on port 3400 and runs as UID and GID 10001. Back up the
`bitop-kanban-data` volume and reuse it when replacing the container. If you bind-mount
a directory at `/data`, make sure that user can write to it. To use PostgreSQL or
single sign-on, pass the settings below with `--env-file /path/to/kanban.env` before
the image name. Keep that file private.

The image includes the [Inter](notices/Inter.txt) and [Lucide](notices/Lucide.txt)
license notices under `/usr/share/doc/bitop-kanban`.

### From source

You need Rust and the Topcoat CLI (`cargo install topcoat-cli`).

```sh
# Development, with rebuild on change
topcoat dev

# Production
cargo build --release
topcoat asset bundle --release
HOST=0.0.0.0 PORT=3400 DATA_DIR=/var/lib/bitop-kanban ./target/release/bitop-kanban
```

Open the address in a browser. The first visit creates the first account and its team. Other
people join through a team's invite link.

| Variable | Default | Meaning |
| --- | --- | --- |
| `HOST` | `127.0.0.1` | Address to listen on. Use `0.0.0.0` to reach it from other machines. |
| `PORT` | `3000` | Port to listen on. |
| `DATA_DIR` | `data` | Folder that holds `bitop-kanban.sqlite`, when `DATABASE_URL` is not set. Back this folder up. |
| `DATABASE_URL` | unset | `postgres://user:password@host:5432/database` keeps the data in PostgreSQL instead. The tables are created at the first start. |
| `PUBLIC_URL` | from the request | The address people open, like `https://kanban.example.com`. Set it behind a proxy that does not pass the host on. |
| `BITOP_SECURE_COOKIES` | unset | Set to `1` when serving over HTTPS without an `X-Forwarded-Proto` header. |

### PostgreSQL

Set `DATABASE_URL` and start the program: it creates its tables in an empty database. To move
an installation from SQLite, stop it, then run this once against the empty database, and
start it with `DATABASE_URL` set:

```sh
DATABASE_URL=postgres://... ./bitop-kanban import-sqlite /var/lib/bitop-kanban/bitop-kanban.sqlite
```

Accounts, sessions, tokens, boards, and history come over with their numbers unchanged.

Two limits to know: the connection to the database is not encrypted, so keep the two on a
private network; and run one copy of the program, because it passes live updates between
people inside the one process.

### Single sign-on (OpenID Connect)

Register the application with your identity provider as a confidential client with the
authorization code flow, and the redirect address `<PUBLIC_URL>/oidc/callback`. Then set:

| Variable | Default | Meaning |
| --- | --- | --- |
| `OIDC_ISSUER` | unset | The provider's issuer address. Setting it turns single sign-on on. |
| `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | unset | The client registered for this application. |
| `OIDC_NAME` | `single sign-on` | The provider's name on the button: "Sign in with ...". |
| `OIDC_SCOPES` | `email profile` | Scopes to ask for besides `openid`. Add the one that carries groups if your provider needs it. |
| `OIDC_GROUPS_CLAIM` | `groups` | The claim that lists a person's groups. A path such as `realm_access.roles` works too. |
| `OIDC_CLIENT_AUTH` | basic | Set to `post` if the provider wants the client secret in the form body. |
| `PASSWORD_LOGIN` | on | Set to `off` to take sign-ins only through the provider. |

The first time someone signs in through the provider, they get the account that already has
their email address, or a new one. An address the provider marks as not verified is refused.
The very first person to sign in to an empty installation becomes its owner and creates the
first team.

People get onto teams in two ways, which work side by side. The invite link works as before.
And a team admin can name a group under **Sign-in group** on the team page: at each sign-in,
people in that group are added to the team, and people who were added through the group and
have left it are removed. Group names are compared without regard to case or a leading `/`.
Team admins are still chosen in the application.

### On the Spark test cluster

The sample manifests in `deploy/spark/` use the Spark k3s test cluster with `kspark`.
Replace `kanban.example.com` in both `app.yaml` and `idp.yaml` with the test host.
Use your own namespace in place of `kanban-demo`. The example uses PostgreSQL from CloudNativePG
(`postgres.yaml`), a Keycloak for trying single sign-on (`idp.yaml`), and the application
with its Ingress (`app.yaml`). The Spark has no image registry, so the arm64 binary and its
`assets` folder are copied onto a volume through the helper pod in `loader.yaml`:

```sh
kspark -n kanban-demo apply -f deploy/spark/postgres.yaml -f deploy/spark/idp.yaml
kspark -n kanban-demo get svc idp
# Replace 192.0.2.10 in app.yaml with the ClusterIP shown above.
kspark -n kanban-demo apply -f deploy/spark/app.yaml -f deploy/spark/loader.yaml
kspark -n kanban-demo patch deploy kanban -p '{"spec":{"replicas":0}}'
kspark -n kanban-demo cp target/aarch64-unknown-linux-gnu/release/bitop-kanban kanban-loader:/app/bitop-kanban
kspark -n kanban-demo cp target/release/assets kanban-loader:/app/assets
kspark -n kanban-demo delete pod kanban-loader
kspark -n kanban-demo patch deploy kanban -p '{"spec":{"replicas":1}}'
```

`app.yaml` names the ClusterIP of the `idp` Service under `hostAliases`; set it to what
`kspark -n kanban-demo get svc idp` shows. The secrets `kanban-oidc` (client secret) and
`idp-realm` (the Keycloak realm with its test people) are made by hand and are not in this
folder.

## Connect an agent

Create a token under **Settings, AI agents**, then point an MCP client at `/mcp` with the
token as a bearer header. For Claude Code:

```sh
claude mcp add --transport http bitop-kanban http://YOUR-HOST:3400/mcp \
  --header "Authorization: Bearer bk_..."
```

The agent sees the boards of the token owner's teams and no others.

| Tool | What it does |
| --- | --- |
| `list_boards` | Teams, members, boards, lanes with their limits and counts, labels, saved views, templates, and counts per status |
| `list_tasks` | Work items of one board, one team, or every board, filtered by status, lane, assignee, label, priority, type, overdue, blocked, parked, or due date, or by a saved view of the board. Use `labels`, `assignees`, `priorities` or `types` to match any of several values. Long lists come in pages (`next_cursor`) |
| `my_tasks` | Open work that is the token's owner's: assigned to them, or each person's own with their part still open |
| `overdue_tasks` | Unfinished work past its due date, on every board or one |
| `list_attention` | Unfinished work likely to be forgotten (overdue, nobody on it, gone quiet, blocked for long, pressing with no date, parked too long), each with why, on every board, one team's boards, or one board. Parked work that is not due a look comes apart, under `parked`, unless it is overdue, which always stays in the list |
| `get_task` | One work item with description, checklist, links, comments, history, and whether the owner follows it |
| `list_mentions` | Recent comments that mention the token's owner or are on their work |
| `list_activity` | What changed lately, on every board or one, by everyone or one person, on one team's boards, or only on followed work, optionally since a date, `today`, or `yesterday`, in pages |
| `search_tasks` | Match words in any order across the title, description and comments, or look up a key. Tools that take a work item key also accept compact keys such as `web12` when unambiguous |
| `link_tasks`, `unlink_tasks` | Say that one work item blocks, is blocked by, or relates to another, or remove that |
| `follow_task` | Follow a work item, or stop |
| `create_task`, `update_task` | Create (from a template if wanted), change, assign, and move work items; add or remove single labels; park work until a day (`parked`, `parked_until`, `waiting_for`) or unpark it; give work to each of several people (`people`, `add_people`, `remove_people`) |
| `save_template`, `delete_template` | Keep a work item as a template of its board, or delete a template |
| `save_view`, `delete_view` | Save filters as a named view of a board for the team, or delete one |
| `move_task_to_board` | Move a work item to another board. Use `preview: true` to check for removed participants and automatic completion before moving |
| `add_comment`, `edit_comment`, `delete_comment` | Comment on a work item, and change or delete your comments |
| `mark_part` | For work that is each person's own to do: mark the user's part done or not done (a team admin may mark someone else's) |
| `check_item` | Tick or untick one item of a description's checklist |
| `archive_task`, `restore_task` | Take a work item off the board, or bring it back |
| `create_board` | Add a board to a team |
| `rename_board` | Give a board a new name; its key stays |
| `create_lane`, `update_lane`, `delete_lane` | Add, rename, re-purpose, reorder, limit, and delete lanes |
| `create_label`, `update_label`, `delete_label` | Add, rename, recolor, and delete labels |

Arguments are checked against each tool's schema, and a mistake comes back as a message that
says what to send instead. `labels` on a work item must name labels the board has, unless
`create_labels` is true.

## Keyboard

| Keys | Action |
| --- | --- |
| `?` | Show the shortcuts |
| `Ctrl/Cmd+K` or `/` | Search your boards |
| `[` | Show or hide the sidebar |
| `Up`, `Down`, `Enter` | Walk the search results and open one |
| `Alt+1` … `Alt+9` | Switch board (or swipe sideways over the sidebar) |
| `C` | New work item in To Do |
| `Alt+Shift+Left/Right` | Move the focused card to an adjacent lane |
| `Alt+Shift+Up/Down` | Reorder the focused card in its lane |
| `Esc` | Close the open work item |

## Layout

| Path | What is there |
| --- | --- |
| `src/store.rs`, `src/db.rs` | All data rules, access checks, history, and change notices |
| `src/sql.rs` | One way to talk to SQLite and PostgreSQL |
| `src/oidc.rs`, `src/app/oidc.rs` | Signing in through an identity provider |
| `src/app/` | Pages and routes; the folder tree is the URL tree |
| `src/ui/` | The workspace: sidebar, overview, board, the open work item, and the actions they call |
| `src/mcp.rs` | The MCP server |
| `src/import.rs` | Reading Trello exports and exported boards |
| `assets/` | Stylesheet, font, and the browser script (drag and drop, shortcuts) |
| `deploy/spark/` | Running it on the Spark test cluster |
