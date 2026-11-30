# Fresh food wholesaler

A wholesaler of fish, dairy, fruit and vegetables, where what matters is not how much is in
stock but **which lot**, **until when**, and **who got it**:

```text
Supplier ← Receipt ← Lot → Stock (ledger, by lot) ← Pick → OrderLine → Order → Customer
                      ↑                                        Recall → RecallNotice
                   WriteOff (expired, recalled, damaged)
```

| Rule | Where |
|---|---|
| A lot arriving warmer than its storage allows (4 °C chilled, −18 °C frozen) is rejected at the door and never enters the stock | `Lot.temp_ok`, `Lot.check_in`, `max_temp` in `catalog.tr` |
| A chilled product goes to a chilled room | `Lot.room` (`where`) |
| Stock is a reading of the `Stock` ledger by lot, and never goes negative; a row rule (`check product == lot.product`) is what lets a lot's rows, in its product's unit, be summed by lot | `ledger Stock`, `Lot.on_hand`, `Product.on_hand` |
| **First expired, first out**, among the lots that keep the shelf life the customer wants at delivery (a supermarket 4 days, a restaurant 1, an outlet 0): `min` of what is missing and what the lot has, `break` when nothing is missing | `Order.allocate`, `Order.accepts_from`, `Customer.min_shelf` |
| A confirmed order cannot be moved to a date its lots would be too old for | `check` on `Pick` |
| A lot **expires by itself** the day after its date: no job to schedule, the server sweeps when the time comes; it leaves the open orders, which are picked again from other lots, and what is left is written off | `on Lot becomes … today() > expiry` in `recalls.tr`, `Lot.withdraw` |
| A **recall** blocks the lot, traces it one step back (the supplier) and one step forward (every customer it was shipped to, with the quantity and the numbers of their orders), and closes only when every customer has confirmed, and not by who opened it | `Recall`, `RecallNotice`, `RecallNotified`, `deny run Recall.close` |
| Costs and margins are hidden from the sales desk and the warehouse | `security.tr` |

```bash
typerule check examples/fresh        # the model and the app
typerule test examples/fresh         # the scenarios, on the demo world
typerule dev examples/fresh          # a database loaded with the demo fixture, the web app
```

From the workspace, `./q dev app core/examples/fresh` starts it with the studio live.

The `demo` fixture (`tests/fixtures.tr`) counts its dates from today (the tests run it on 30
November 2026, a database loads it on the day it is made): three rooms, three suppliers, six
products, three customers, five receipts over the last three days (one crate of strawberries
came in warm), an order shipped to the restaurant yesterday, one confirmed for the supermarket
tomorrow, a draft for the outlet. Users: `admin`, `marco` (buyer), `giulia` (sales), `luca` (warehouse), `elena` and
`paolo` (quality).

`interfaces/fresh/desk.tri` is the app: stock value, lots on sale, write-offs and short orders;
the board of lots by state with a form recalling a lot; stock by expiry date and waste by
product; the board of orders with buttons confirming (picking), picking again, shipping and
cancelling, a form writing an order, and the picks of the order selected on the board
(`apply Pick: order -> line.order`). `interfaces/fresh/views.tri` has the saved views, among
them the lots that expire in the next three days (`expiry <= today() + 3 days`).
`interfaces/fresh/records.tri` lays out the records in the pane beside the grid: an order with
its alerts, sections and lines, the warehouse's way of seeing it, a line with its picks, a lot.
`locales/it.po` has every name and text in Italian (`typerule locales update it` keeps it in
step with the code): a browser in Italian shows the app in Italian.

Things to try in the app: confirm the outlet's draft `O-503` and look at which lots it took;
recall the lot `ADR-4471` and watch the outlet's salmon picked again from another lot and the
restaurant get a notice; the strawberries expire on their own the day after tomorrow (in the
tests: `clock 2026-12-02`).
