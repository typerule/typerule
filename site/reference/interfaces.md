# Interface files (`.tri`)

An [app](/reference/apps-and-dashboards) or [saved views](/reference/views-and-boards) can be
written as a file of the project instead of being made in the web client: **`interfaces/**/*.tri`**.
A file is the same app as text, with the same lexer, comments, literals and expressions as the
code: reviewed and diffed with the code, checked with it, deployed with it.

- **Checked with the model.** Every field, action, entity and expression of a file is checked by
  `typerule check` with the code: rename or remove a field in a `.tr` file and every `.tri` that
  uses it is an error at its line — in `typerule check`, in `typerule dev`, before a deploy, and in
  the editor at once.
- **The path is the app.** `interfaces/sales/cockpit.tri` is the app `sales/cockpit`, in the
  folder `sales`: the folders of the sidebar are the directories.
- **Read-only in production**, **written back in `typerule dev`**: changing a file's app in the
  web client while developing rewrites its file (in the canonical form below).

## An example

`examples/stress/interfaces/sales/cockpit.tri` (the app of `examples/stress/apps/sales-cockpit.json`):

```python
app "Sales cockpit":
    description: "Filters (region, period, state), KPIs, monthly revenue, top customers, …"
    share: everyone use

    filter region "Region": multi Order.customer.region
    filter period "Period": date_range Order.date
    filter state "State": multi Order.state

    page cockpit "Cockpit":
        row height 2:
            filters filters width 24:
                show: region, period, state
                layout: row

        row height 3:
            kpi k_revenue "Revenue" width 8:
                source: Order.where(o => o.state in {Confirmed, Shipped}).sum(o => o.total)
                format: money
                decimals: 0
                compare: previous @period
            kpi k_orders "Orders" width 16:
                source: Order.count()

        row height 9:
            view v_board "Orders by state" width 16:
                of: Order
                type: kanban
                select: order
                edit: move
                by: state
                cards: customer, total, date
                sum: total
            column width 8:
                button b_confirm height 2:
                    label: "Confirm the selected order"
                    run: @order.confirm()
                    confirm: "Confirm this order? Its customer is told."
                form f_order "New order" height 7:
                    entity: Order
                    fields: number, customer, date, priority
                    submit_label: "Create the order"
```

and saved views, in `interfaces/sales/orders.tri`:

```python
view "To ship" of Order:
    description: "Confirmed orders with something left to ship."
    share: role Logistics use, role Admin change
    fields: number, customer, date, total, to_ship
    where: state is Confirmed and to_ship > 0 pcs
    sort: date, number
```

## The file

- `app "Name":` with `description`, `share` (`role <Role> use|change`, `everyone use|change`),
  `filter`s, `let`s and `page`s; or `view "Name" of Entity:` with the options of a view. A file
  holds at most one app and any number of views (different names).
- **Filters**: `filter <name> ["Label"]: <widget> <Entity>.<field path> [default <value>]`
  (widgets: `select`, `multi`, `date_range`, `number_range`, `toggle`, `text`), shown by
  `filters` components (`show: region, period`). Their values are `@region`, `@period` in every
  expression; a view's `select: order` publishes the clicked record as `@order`.
- **`let name = expression`**: a name for an expression, shared by the components (each uses it
  with its own filters applied).
- **Layout**: `row height N:` (grid rows of 40 px) holds components side by side, each with
  `width N` (24ths); `column width N:` stacks its children (`height N`); rows and columns nest;
  `space N` leaves room; `<component> at x, y size w x h` places one anywhere.
- **Components**: `sheet`, `markdown`, `chart`, `kpi`, `filters`, `view`, `button`, `form`,
  then a name and a title: `kpi revenue "Revenue" width 8:`. Each takes the options of its
  settings in the client, under the same names (`source`, `kind`, `label`, `format`, `compare`,
  `fields`, `confirm`…): docs/TRI.md in the repository lists them all, with the exact grammar.
- **A button** runs an action as code calls it: `run: @order.ship(carrier=Road)`,
  `run: Order[42].confirm()`.
- **Bindings**: `apply Pick: order -> line.order` filters a component's rows of `Pick` by the
  filter or selected record `@order` through the path `line.order` (the lines of the selected
  order); `apply Order: state -> none` turns a filter off for it; the path's type is checked
  against the filter's.
- **Sheets**: `tab s1 "Pivot" free 200 x 10:` and its cells: `A1 bold: "Region"`,
  `A2: = Order.count()`, `width A 160`, `merge A1:D1`, `freeze rows 1`.
- What the client stores and has no syntax is kept as `config <key>: <value>`: nothing is lost.

## Custom forms

A form with its own fields, whose submit runs statements, then clears itself:

```python
form quick "Quick order" width 10:
    field number "Number": Code
    field customer: Customer
    field product: Product
    field qty "Quantity": Qty<pcs> where > 0 default 1 pcs
    submit "Order and confirm":
        let o = Order(number=number, customer=customer, date=today())
        OrderLine(order=o, product=product, qty=qty)
        o.confirm()
        o
    after: select Order as placed
    message: f"Order {number}: {qty} of {product.name}"
```

- A field has a type of the language (`?`: optional), a `where` as a field of the code has, a
  `default` (an expression; `@parameters` allowed).
- The statements are checked like an action's body, with the fields and the app's parameters in
  scope. They run **on the server, as the person submitting, in one transaction**, with exactly
  their permissions: the app grants nothing. A `where` not met, a `require` or a `check` that
  fails, a write they may not make: nothing is written, the message shows (at its field when it
  names one).
- `after`: `clear` (when left out), `keep`, `open` (the record the statements give), or
  `select <Entity> as <name>` (published as `@name` for the other components). `message` is
  shown after a success; `confirm` asks before submitting.
- Made in the client too: a form's settings have the mode **Custom**.

## Record views

A **record view** says how a record of an entity is shown in the record pane of the web client
(the pane beside the grid): its sections, the fields left out, alerts, values and small tables
computed for it, the tables of its lines and their columns, where its actions go. It is a file's
item like an app or a view, `record of Order:` (the entity's default) or `record "Warehouse" of
Order:`, checked with the code; there is no copy of it in the database.

```python
record of Order:
    icon: shopping-cart
    top: confirm, ship
    bottom: cancel
    lists: lines
    alert warning when short_lines > 0: "{short_lines} lines are not fully picked"
    alert info when state is Draft and delivery <= today() + 1 day: "Delivered tomorrow: confirm it today"
    section "Order": number, customer, delivery, state
    section "Totals": total, cost, margin
    summary "By product": lines.group_by(l => l.product)
        .map(g => (product: g.key, lines: g.items.count(), amount: g.items.sum(l => l.amount)))
    list lines:
        fields: product, qty, price, amount, allocated, short
        sum: qty, amount
        open: "Picking"
    action cancel:
        confirm: "Cancel this order? Its picks free the stock."

record "Warehouse" of Order:
    for: Warehouse
    top: ship
    hide: cost, margin
    section "To ship": number, customer, delivery, state

record "Picking" of OrderLine:
    section "Line": product, qty, allocated, short
    list picks:
        fields: lot, qty, withdrawn
        sum: qty
        sort: qty desc
```

| Line | Meaning |
|---|---|
| `description: "…"` | what it is for, shown when it is picked |
| `icon: shopping-cart` | the entity's icon, in the menu, in ⌘K and above its records: a name of [lucide.dev/icons](https://lucide.dev/icons), as written there (`building-2`). Only in the view without a name, once per entity; without it, a table (a book for a ledger) |
| `for: Warehouse, Admin` | the roles whose users open the entity's records in it |
| `top: …` · `bottom: …` | the actions shown above and below the record (when allowed now); the others go to its `…` menu |
| `hide: cost, margin` | fields left out (a role that may not read a field never sees it anyway: `hide` of [Security](/reference/security#hidden-fields)) |
| `lists: lines, picks` | the tables of lines shown, in this order (every one when not said) |
| `section "Title" [when cond]: a, b` | fields together under a title; `when`: only while the condition holds. The fields no section names are under **More fields** |
| `alert info\|warning\|danger when cond: "text {expr}"` | a message while the condition holds; the text is an f-string of the record |
| `compute name: expr` | a value shown, computed when the record is read |
| `summary "Title": expr` | a small table: a list of tuples (each tuple a row, its names the columns) or of values |
| `list field:` + `fields`, `sum`, `sort`, `open`, `row`, `selection` | a table of lines: its columns, the columns with a total, the order of its rows (`sort: delivery desc, number`; without it the lines as entered, the records pointing to it the newest first), the record view its rows open in, actions on each row, actions on the rows selected |
| `action name:` + `label`, `confirm` | a button's text, and a question asked before it runs |

Which view a record opens in: the one picked in the pane's **View** menu (kept per entity in
the browser), else the one the list it was opened from names (`open: "Picking"`), else the one
`for` a role of the user, else the default; without any, every field and every table. The
conditions, alerts, values and summaries are computed by the server, as the user, when the
record is read: they may read the clock (`today()`), as a view's `where` may. Every name is
checked: a field, a table that is not a field of lines, an action, a role, a view named by
`open` that does not exist, an icon that is not one of Lucide (`shoping-cart`: did you mean
`shopping-cart`?) or two icons for one entity are errors at their line, in `typerule check` and
in the editor.

A record view can say only the icon: `record of Product:` and `icon: apple` under it change
nothing else of how a product is shown.

## Code apps and data apps

| | App of an interface file | App made in the client |
|---|---|---|
| Where it is | the file, in the repository | the database |
| In production | read-only: "Defined in interfaces/…" — **Duplicate** makes an app of your own | changed by whoever may |
| In `typerule dev` | a change in the client rewrites the file | as always |
| Sharing | roles and everyone in the file; users and teams added in the client | anyone |
| A field renamed | `typerule check` fails at the line (`--fix` applies the new name) | renamed in the database at deploy |

- [`typerule apps pull`](/reference/cli#typerule-apps) writes apps and views made in the client as
  files (then they are the files'), `typerule apps push` installs the files now, `typerule apps new`
  writes a starting file. **Export as .tri** in an app's ⋯ menu downloads its file.
- When the server starts (and at every version `typerule dev` applies) the files are installed: an
  app or a view added, changed (a new version in its history: `deploy: interfaces/…`), or removed
  when its file is gone. A version whose files do not check is not served.

## In the editor

The VS Code / Cursor extension (`editors/vscode`) colours `.tri` files and connects them to
`typerule lsp`: diagnostics as you type (a `.tr` change shows at once in the `.tri` files that it
breaks), completion of the options of a block, of entities, of the fields of the entity a block
is about or of a lambda's record (`Order.where(o => o.`), of `@parameters`; hover and go to
definition of what a file names; find references and rename of a field, an action or an entity
across `.tr` and `.tri` files.

## Limits

- A cell formula that refers to cells (`A1`, `Sales!B2`) is checked by the sheet when it is
  evaluated, not by `typerule check`.
- `@name` is not read inside an f-string: put it in a `let` or compute it outside.
- A folder made for a directory is renamed, moved or deleted on disk.
