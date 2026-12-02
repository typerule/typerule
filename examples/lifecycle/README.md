# examples/lifecycle

An order from the cart to its end: approval over a threshold, a payment by an external provider
(its webhook, the outcome of the request, three attempts, a deadline of 48 hours), picking by an
external warehouse, the carrier's updates, refunds, closing after the return period.

The example of the diagrams (docs/reference/diagrams.md):

```bash
typerule graph state Order.state examples/lifecycle
typerule graph sequence Order.submit examples/lifecycle
typerule graph sequence --test "from the cart" examples/lifecycle
typerule graph rules Order examples/lifecycle
```
