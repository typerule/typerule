# Connectors (beta)

A **connector** is a package of TypeRule code for one other system — Stripe, Shopify, DHL — written once and used by many projects: the connection it needs (its address, how it signs
in, how its webhooks are signed), the settings a user fills in, and the typed records, events and
functions of its API. A **connection** is one use of it with its credentials: the live account,
the test one. A project names the connectors it uses and the connections it needs; each
environment gets its connections, from the cloud's **Connections** page or from variables.

## In a project

```toml
[connectors]
stripe  = "1.0"                                                        # the official registry: >= 1.0, < 2
shopify = { version = "1.2" }
payments_eu = { name = "stripe", version = "1.0" }                     # another alias for a connector of the registry
dhl     = { git = "https://github.com/acme/typerule-dhl", tag = "v1.4.0" }  # or rev = "<commit>"; subdir = "dhl"
mine    = { path = "../connectors/my-erp" }                            # a connector being written

[connections.payments]
connector = "stripe"       # its kind, address, sign-in and webhooks come from the connector

[connections.shop]
connector = "shopify"
store = "acme"             # a setting that is not secret may be written here; the others are variables
rate = "1/s"               # and the limits of the other side, as for any connection
```

The key (`stripe`) is the **alias**, in lower case letters, digits and `_`: the code imports by
it, whatever the source. A requirement of versions is semver's (`"1.0"` is `>= 1.0, < 2`,
`"=1.0.2"` that one only, `">=1.2, <1.5"`).

```typerule
from connectors.stripe.events import StripePaymentSucceeded

inbound PaymentIn via payments path "/succeeded" as m: StripePaymentSucceeded:
    key m.id
    let o = Order.where(x => x.payment_ref == m.intent.id).first() ?? fail "unknown payment"
    o.paid()
```

A name is declared once in a project, the connectors' included: a connector names what it
declares after itself (`StripePaymentIntent`, `ShopifyOrder`, `stripe_amount`), so that it
never meets the project's own `Order` or `Customer`.

| Error | Why |
|---|---|
| `` typerule.toml, [connections.shop]: `shop` is not a connector of [connectors] (stripe) `` | `connector` names an alias of `[connectors]` |
| `` typerule.toml, [connections.shop]: the connector `shop` is not in connectors/shop/: run `typerule connectors update` `` | declared, never vendored |
| `` typerule.toml, [connections.payments]: api_key is a secret: not written in typerule.toml (it is in the repository) but given in the environment as PAYMENTS__API_KEY `` | |
| `` typerule.toml, [connections.payments]: `url` is neither a setting of the connector `stripe` (api_key, webhook_secret) nor one of rate, concurrency, pause_after, timeout, location, inbound_max_kb: the other keys of the connection are the connector's `` | |
| `` typerule.toml, [vars] PAYMENTS__API_KEY: it is a setting of the connection payments, declared by its connector `stripe` `` | the connector declares its variables |
| `` a connector depends on the standard library only: `connectors.stripe.events` cannot import `orders` `` | |

### Vendored, locked

`typerule connectors update` (or `add`) downloads each connector into the project's folder
`connectors/<alias>/`, committed with the project like its own code, and writes
`typerule.lock`:

```toml
[[connector]]
alias = "stripe"
name = "stripe"
version = "1.0.2"
source = "registry+https://api.typerule.com/v1/connectors"   # git+<url>?tag=v1.4.0#<commit>, path+<path>
hash = "sha256:…"                                            # of connectors/stripe/, its files and their contents
package = "sha256:…"                                         # of the registry: the .tar.gz it came as
```

The hash is SHA-256 over the files of the folder in the order of their paths, each its path,
its length and its bytes; names that start with `.` (`.git`, `.DS_Store`) are not part of
it. A package of the registry is checked against the hash the registry lists before it is
used.

A deploy carries the vendored code: it is reproducible, it can be read, and it needs neither the
registry nor GitHub. `typerule check`, `dev`, `test`, `serve` and `typerule cloud deploy`
refuse a `connectors/<alias>/` whose hash is not the lock's, or a lock that does not satisfy
`[connectors]`:

```text
error: connectors/stripe/ is not what typerule.lock has (its files changed since it was vendored): run `typerule connectors update`
error: typerule.lock has `stripe` 1.0.2 from registry+https://api.typerule.com/v1/connectors, not what [connectors] asks (stripe 2.0 from the registry): run `typerule connectors update`
```

The connector's files are modules `connectors.<alias>.<file>`; inside the connector they import
each other relatively (`from .objects import StripePaymentIntent`, see
[Imports](/reference/projects-and-modules#imports)). Its tests (`connectors/<alias>/tests/`)
are not the project's: `typerule connectors test <alias>` runs them. `typerule fmt` leaves the
vendored folders as they are. In a project that declares `[connectors]`, the folder
`connectors/` holds only them: a folder there of no alias is not part of the project.

### Settings and variables

Each setting of the connection `payments` is a variable `PAYMENTS__<SETTING>`
(`PAYMENTS__API_KEY`, `PAYMENTS__WEBHOOK_SECRET`), declared by the connector with its type, whether it
is secret, its default and its test value: set like any variable (`.env`, `typerule cloud env
set`), or given by a connection of the cloud bound to the environment. A deploy to production
fails while one without a default has no value, as a variable's does:

```text
error: variables are not set: PAYMENTS__API_KEY, PAYMENTS__WEBHOOK_SECRET (settings of connections, declared by their connectors without a default: PAYMENTS__API_KEY is `api_key` of `payments`, PAYMENTS__WEBHOOK_SECRET is `webhook_secret` of `payments`)
```

A setting written in `[connections.<name>]` is that value (never a secret one), and has no
variable. A setting in the text of a value (`https://{store}.myshopify.com`) is written in it,
or read from its variable where the app runs.

A connection with `oauth2_grant = "authorization_code"` whose consent was given elsewhere starts
from the tokens of two optional variables:

| Variable | Used |
|---|---|
| `<NAME>__OAUTH2_REFRESH_TOKEN` | refreshed at the first request; the app refreshes it as with a consent given in it |
| `<NAME>__OAUTH2_ACCESS_TOKEN` | as it is, never expiring: a provider that gives no refresh token (Shopify's offline token) |

The tokens are kept, sealed, as those of a consent given in the app (`connected_by` is
`variable:<VAR>#…`, never a token); new values start it again from them. A consent given in
the app afterwards is not replaced by the variables.

The cloud's Connections do not use them: there the tokens stay with the platform, which gives
the app each access token when it needs one ([Tokens given by the host](/reference/connections#tokens-given-by-the-host)).

## The command line

```bash
typerule add connector stripe [--as stripe] [--version 1.0]
typerule add connector github.com/acme/typerule-dhl@v1.4.0 --as dhl
typerule add connector ../connectors/my-erp --as mine
typerule connectors list                 # alias, name, version, source, newer versions
typerule connectors outdated
typerule connectors update [alias]       # within what [connectors] allows; vendors and locks again
typerule connectors remove <alias>
typerule connectors test <alias>
typerule connectors check <folder> [--against <folder>]   # a connector before publishing it: compiles, tests, semver
```

They run in the project's folder. `add` without `--version` asks for the newest major and
minor of the registry (`"1.2"` when its newest is 1.2.3); without `--as` the alias is the
connector's name (`-` becomes `_`). A repository is cloned once into the user's cache
(`~/.cache/typerule/git`), with git. See [CLI](/reference/cli#connectors-typerule-connectors).

## Writing a connector

```text
shopify/
  connector.toml
  orders.tr, products.tr, …   (modules; relative imports between them)
  tests/app.tr                (a small model the tests run on)
  tests/*.test.tr
  tests/payloads/*.json       (what the provider sends, as it sends it)
  README.md
```

```toml
[connector]
name = "shopify"               # lower case, digits, `-`
version = "1.2.0"              # semver: MAJOR.MINOR.PATCH
title = "Shopify"
description = "Orders, products and customers of a Shopify store, and its webhooks."
api = "2026-10"                # the version of the provider's API it speaks
docs = "https://shopify.dev/docs/api/admin-rest"

[connection]                   # what [connections.<name>] becomes: the keys of a connection
kind = "http"
url = "https://{store}.myshopify.com/admin/api/2026-10"
oauth2_grant = "authorization_code"
oauth2_authorize_url = "https://{store}.myshopify.com/admin/oauth/authorize"
oauth2_token_url = "https://{store}.myshopify.com/admin/oauth/access_token"
oauth2_token_header = "X-Shopify-Access-Token"
client_id = { setting = "client_id" }
client_secret = { setting = "client_secret" }
client_auth = "body"
scope = "read_orders,write_fulfillments,read_products"
inbound_signature = "shopify"
inbound_secret = { setting = "client_secret" }

[settings.store]
type = "Text"
title = "Store"
description = "The name of the store: `acme` for acme.myshopify.com."
test = "acme"

[settings.client_id]
type = "Text"

[settings.client_secret]
type = "Text"
secret = true

[oauth2]
provider = "shopify"           # the cloud signs in with TypeRule's own app of this provider
```

A value of `[connection]` is written, or `{ setting = "<name>" }`: one of `[settings]`; in a
written value, `{<setting>}` is replaced by that setting (`https://{store}.myshopify.com`). Its
keys are those of a connection of its kind ([Variables and connections](/reference/connections#connections)):
a credential is a setting that is `secret`, the API's version goes in `headers` (`headers = {
"Stripe-Version" = "2025-09-30.clover" }`) or in the url. Every way a connection authenticates
what it sends is a key of `[connection]` like the others ([`kind = "http"`](/reference/connections#kind-http)):
`api_key_query`, a `login_…`, an `oauth2_grant` and its `oauth2_assertion_…`, `oauth1_…`, `aws_…`,
`azure_sas_…`, `request_signature`. A credential made of two settings is written with both
(`api_key = "{login}:{secret}"`, Qonto's raw `login:secret`). The tables `headers`,
`oauth2_token_params`, `oauth2_userinfo_values` and `request_signed_fields` take, for each of
their values, text (its `{<setting>}` replaced), a list of text, or `{ setting = "<name>" }`: a
header with a secret (`headers = { "Api-Key" = { setting = "api_key" } }`); `oauth2_values` is
a list. A setting has `type` (`Text` when not said), `title`, `description`, `secret`,
`default` and `test` (its value in tests).
How the provider's webhooks prove who sent them is in `[connection]` too: `inbound_signature`
(its preset, `"shopify"`, `"stripe"`, `"slack"`…) and the `inbound_…` keys that complete it
([Who sent it](/reference/connections#who-sent-it-inbound_signature)); its secret,
`inbound_verify_token` included, is a `secret` setting, its public key (`inbound_public_key`) a
setting that is not.

### Its tests

`typerule connectors test <alias>` and `check` run the tests in a project made for them: the
connector in `connectors/<alias>/`, its `tests/` as the project's, and a connection named as
the alias (`stripe`, `my_erp` for `my-erp`), so that the tests can declare what a project
would — an `inbound` of each webhook, an `outbound` of each request — and play the provider
with its real payloads:

```typerule
# tests/app.tr
from connectors.stripe.events import StripePaymentSucceeded

entity Order:
    number: Text
    paid: Bool default false

inbound PaymentIn via stripe path "/payments/succeeded" as m: StripePaymentSucceeded:
    key m.id
    let o = Order.where(x => x.number == (m.intent.reference ?? "")).first() ?? fail "no order"
    o.paid = true
```

```typerule
# tests/stripe.test.tr
from tests.app import Order

test "a payment that succeeded pays its order":
    let o = Order(number="A-1042")
    receive PaymentIn file "tests/payloads/payment_intent.succeeded.json"
    expect o.paid
```

### Versions

The version is semver over what the connector **exports** — its records, events, enums and
functions, with their fields and types:

| Change | Version |
|---|---|
| something exported removed, renamed, of another kind; a field's or a parameter's type changed (`Text` to `Text?` too); a field made required, a required field added; a parameter without a default added; a value of an enum added or removed (a `match` must cover every value) | major |
| something added (a record, a field that is optional, a function, a parameter with a default) | minor |
| a fix that exports the same | patch |

Before 1.0 the minor is the major: a breaking change of 0.3.1 is 0.4.0.

`typerule connectors check <folder>` checks the connector alone, runs its tests, and compares
what it exports with the version before it (the latest published, or `--against <folder>`):

```text
mini 1.2.0: 1 records, 0 events, 0 enums, 1 functions
✓ a thing comes in

1 passed, 0 failed

compared with /home/me/mini-1.1 (1.1.0):
  breaking: `MiniThing.id` is a Text, it was a Int
  added:    `MiniThing.note` is added (Text?)
error: 1.1.0 → 1.2.0 is not a major version, and what changed needs one
```

It refuses a minor or a patch that breaks. The provider's own API version is pinned in the
connector (`api`, the headers it sends): a breaking change of the provider is a new major of
the connector, the old one still usable. A connector depends on the standard library only.

## The official registry

The registry is TypeRule Cloud's (`https://api.typerule.com/v1/connectors`, or the API of
`TYPERULE_CLOUD_API`), signed in with `typerule cloud login` (or `TYPERULE_TOKEN`):

| Call | What it gives |
|---|---|
| `GET /v1/connectors` | each connector: `name`, `title`, `description`, `latest`, `versions`, `oauth2_provider` |
| `GET /v1/connectors/{name}` | its `versions`, each with `version`, `api`, `oauth2_provider`, `settings`, `published_at` and `hash` (`sha256:` of its package) |
| `GET /v1/connectors/{name}/{version}.tar.gz` | the package: its files at the root of the archive |

TypeRule publishes to it (`POST /admin/connectors`, the package as a `.tar.gz`). A connector from
GitHub or a folder is used the same way, shown as **not verified**; it signs in with its own OAuth
app (the client id and secret are its settings).

## In the cloud: Connections (beta)

A project's **Connections** page holds its connections, each of one connector (and its major
version):

- **Add**: the connector, then its settings in a form made from them, or **Sign in with …** for
  one with an OAuth provider: the provider's page, back with the connection made;
- **Bind**: to environments, as one of the connections the code declares
  (`[connections.payments]`): production with the live account, the forks and drafts with the
  test one;
- what it gives the environment is its settings as variables (`PAYMENTS__…`), applied at the
  app's next start, as variables are; the tokens of a sign-in stay with the platform, which
  gives the app each access token when it needs one and refreshes them, with TypeRule's app of
  the provider or the connection's own. The secret of TypeRule's app is never a variable: the
  app only checks with it the signatures of what the provider sends.

```bash
typerule cloud connections list
typerule cloud connections add stripe --label "ACME live"
typerule cloud connections bind "ACME live" --as payments --environment production
typerule cloud connections unbind "ACME test" --environment feat-x--shop
```
