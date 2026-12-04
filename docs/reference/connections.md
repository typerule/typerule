# Variables and connections

A project talks to the outside through what it declares in `typerule.toml`: **variables**,
whose values depend on where the app runs (an address, a rate, a token), and **connections**,
the systems it sends to (an HTTP endpoint, an SMTP server). The code names them; it never
holds a value that belongs to an environment, and it never reads a secret.

```toml
[vars]
SHOP_NAME = { default = "Acme" }
MAX_LINES = { type = "Integer", default = "50", test = "5" }
SHOP_TOKEN = { secret = true, description = "the API token of the shop" }
HOOK_SECRET = { secret = true }
SMTP_PASSWORD = { secret = true }

[connections.shop]
kind = "http"
url = "https://shop.example.com/api"
bearer = { var = "SHOP_TOKEN" }
signing_secret = { var = "HOOK_SECRET" }

[connections.mail]
kind = "smtp"
url = "smtps://smtp.example.com:465"
user = "noreply@example.com"
password = { var = "SMTP_PASSWORD" }
from = "Acme <noreply@example.com>"
```

```typerule
entity Order:
    number: Text
    customer_email: Email
    note: Text?

    action ship():
        note = f"shipped by {env.SHOP_NAME}"
        emit OrderShipped(number=number)
        emit SendEmail(to=customer_email, subject=f"Order {number}", body="On its way")

event OrderShipped(number: Text)
event SendEmail(to: Email, subject: Text, body: Text)

outbound OrderShipped via shop path "/hooks/orders"
outbound SendEmail via mail
```

## How an event goes out

Three declarations, each with one job:

| Declaration | Where | What it decides |
|---|---|---|
| `event OrderShipped(number: Text)` | the code | the **shape**: the fields every event of this kind carries, with their types |
| `emit OrderShipped(number=number)` | an action or a reaction | the **content**: the values of those fields, computed from the data in the transaction that emits it |
| `outbound OrderShipped via shop path "/hooks/orders"` | the code, naming a connection of `typerule.toml` | the **delivery**: where it goes and how (the url, the credentials, the signature), after the commit |

The content is made once, at `emit`, and written to the outbox with the commit: what goes out
is exactly what the transaction decided, even if the data changes before the delivery or an
attempt is repeated a day later. `outbound` does not compute anything: it turns the event's
fields into the message the connection sends. Through HTTP, the fields become the `data` of
the JSON body ([Webhooks](#webhooks)); through SMTP, the event's `to`, `subject` and `body`
become the email ([Emails](#emails)). To send something different, emit different values:

```typerule
entity Shipment:
    order: Text
    carrier: Text
    weight: Decimal

    action dispatch():
        emit ShipmentReady(order=order, carrier=carrier, weight_kg=weight, label=f"{order}/{carrier}")

event ShipmentReady(order: Text, carrier: Text, weight_kg: Decimal, label: Text)
```

```json
{"id": 12, "event": "ShipmentReady", "tx": 88, "created_at": "2026-11-27T10:14:03Z", "data": {"order": "A-1042", "carrier": "DHL", "weight_kg": "2.5", "label": "A-1042/DHL"}}
```

The envelope (`id`, `event`, `tx`, `created_at`) and the field names are fixed today. A body in
the format a third party imposes (its own field names, nesting, a different path per event)
will come with `outbound … as e:`, a block that builds the message from the event, still
without reading the database.

## Variables

Each key of `[vars]` is a variable, in capitals, digits and `_` (`SHOP_TOKEN`):

| Key | Meaning |
|---|---|
| `type` | `Text` (when not given), `Integer`, `Decimal` or `Boolean`: the values are checked against it, and `env.NAME` has that type |
| `default` | the value where the environment gives none. A variable without a default must have a value wherever the app runs |
| `secret` | `true`: a credential. The code cannot read it; only a connection uses it. It has no default, since `typerule.toml` is in the repository |
| `test` | the value in the project's tests (see [Testing](#in-tests)); without it, the default |
| `description` | shown by the editor next to `env.NAME` |

### `env.NAME`

The code reads a variable that is not secret as `env.NAME`:

```typerule
action ship():
    note = f"shipped by {env.SHOP_NAME}"
```

| Error | Why |
|---|---|
| `` `env.NOPE`: typerule.toml declares no variable NOPE ([vars]) `` | every variable is declared |
| `SHOP_TOKEN is a secret: the code cannot read it (a connection of typerule.toml uses it for its credentials)` | a secret goes only to a connection: it cannot end up in a field, an event or a log |
| `` `env.SHOP_NAME` is not allowed here: its value depends on where the app runs, … `` | formulas, checks, functions and constants must give the same result in every environment and when the history is replayed. Read variables in actions, reactions and scripts, where what they produce is written to the history |

### Where the values come from

| Where the app runs | Values |
|---|---|
| `typerule serve` | the process's environment, then a `.env` file at the project root for what the environment does not have. A variable without a default and without a value stops it from starting: `error: a variable is not set: SHOP_TOKEN (declared in typerule.toml, [vars], without a default)` |
| `typerule dev` | the same; a missing value is a warning, and the events with an `outbound` wait in the outbox |
| `typerule test` | the `test` values, else the defaults: never the environment |
| TypeRule Cloud | the values of the environment ([`typerule cloud env`](#on-typerule-cloud)); previews and forks do not inherit production's |

A `.env` file holds `NAME=value` lines (`#` starts a comment, quotes are removed). Keep it out
of the repository.

## Connections

`[connections.<name>]`, the name in lower case letters, digits and `_`. Each setting is
written as text or taken from a variable with `{ var = "NAME" }`; a credential (`bearer`,
`api_key`, `password`, `client_secret`, `signing_secret`, `signing_key`, `client_certificate`,
and the other keys of a secret below) must come from a **secret** variable:

```text
typerule.toml, [connections.shop]: bearer is a credential: not written in typerule.toml (it is in the repository) but `{ var = "NAME" }`, a secret variable
```

A setting that is not a credential may also be text with variables in it, each in braces:
`url = { template = "https://{SHOP_STORE}.myshopify.com/admin/api/2026-10" }` (never a secret
one: a secret goes only where a credential goes). A credential of an HTTP connection may be a
template too, with at least one secret variable in it: Qonto's raw `Authorization:
login:secret` is `api_key = { template = "{QONTO_LOGIN}:{QONTO_SECRET}" }` with
`api_key_header = "Authorization"`. Text written in typerule.toml is never a credential.

A connection of a [connector](/reference/connectors) (`connector = "stripe"`) takes its keys
from the connector: here go only its settings that are not secret and the limits of the other
side; the others are variables `<NAME>__<SETTING>`.

### `kind = "http"`

| Key | Meaning |
|---|---|
| `url` | the base address, `https://` (plain `http://` only with `insecure = true`); it may start with a value of the sign-in, `"{oauth2.instance_url}/services/data/v60.0"` ([below](#values-that-come-with-a-sign-in)) |
| `bearer` | sends `Authorization: Bearer <value>` |
| `api_key`, `api_key_header`, `api_key_prefix`, `api_key_query` | sends the key in a header (`X-Api-Key` when not given), after a prefix (`api_key_prefix = "apikey "`: `Authorization: apikey <key>`), or as a query parameter of every request (`api_key_query = "token"`) |
| `user`, `password` | HTTP basic authentication; with a secret `user`, the password may be written here when it is no secret (`password = ""`: Stripe's and Pleo's key as the user, Freshdesk's `"X"`) |
| `login_url`, `login_…` | a login that returns a token ([below](#a-login-that-returns-a-token)) |
| `oauth2_token_url`, `client_id`, `client_secret`, `scope`, `client_auth` | OAuth2 client credentials (below) |
| `oauth2_grant` | `"password"`, `"jwt_bearer"` ([below](#more-grants-of-oauth2)), or `"authorization_code"` with `oauth2_authorize_url`: the consent of a user ([below](#oauth2-with-the-users-consent)) |
| `oauth2_token_header`, `oauth2_token_prefix`, `oauth2_token_params`, `oauth2_values`, `oauth2_userinfo_url`, `oauth2_userinfo_values` | for any grant: where the token goes, the fields added to the token url's form, the values kept with the token ([below](#more-grants-of-oauth2)) |
| `oauth1_…` | OAuth 1.0a ([below](#oauth-10a)) |
| `aws_…` | AWS Signature Version 4 ([below](#aws-signature-version-4)) |
| `azure_sas_…` | an Azure shared access signature ([below](#azure-shared-access-signature)) |
| `signing_secret`, `signing_key` | signs every request (see [Webhooks](#webhooks)); `signature_…` say how ([below](#signing-each-request)) |
| `request_signature`, `request_signing_…`, `request_signed_…` | a signature of the whole request: HTTP Message Signatures (draft cavage, RFC 9421) or Soldo's fingerprint ([below](#http-message-signatures)) |
| `inbound_signature`, `inbound_…` | how the messages it sends in prove who sent them, its handshake, what they are answered ([`inbound`](#who-sent-it-inbound_signature)) |
| `client_certificate` | the client's certificate and its private key, PEM, for servers that ask for one (mutual TLS) |
| `server_ca` | the certificate (PEM) of the authority that signed the server's, when it is a private one (an ERP of the company's network): then only it is trusted |
| `timeout` | from `"1s"` to `"120s"`; `"10s"` when not given |
| `insecure` | `true` allows `http://`: for a test receiver on your machine |
| `headers` | headers sent with every request: `headers = { "Stripe-Version" = "2025-09-30.clover" }`, the version of an API pinned; a value may be a variable, secret ones too (`{ var = "FABRICK_KEY" }`), a template (`{ template = "dev:{DEV_TOKEN}" }`) or use a value of the sign-in (`"{oauth2.account_id}"`). Not the authentication, the type of the body, the idempotency key nor `TypeRule-…`, which are TypeRule's |
| `idempotency_header` | the header the idempotency key goes in: `Idempotency-Key` when not given, `"PayPal-Request-Id"`, or `false` to send none ([below](#idempotency)) |
| `body_credentials`, `query_credentials`, `request_id_header`, `oauth2_appsecret_proof` | credentials added to each body or query as it goes out, a new id per attempt, Meta's proof of the token ([below](#credentials-in-the-body-and-the-query)) |
| `soap_version`, `soap_user`, `soap_password`, `soap_password_type` | SOAP's envelope and WS-Security ([below](#soap)) |
| `hold_on` | statuses of an answer that wait for a person instead of failing: `[428]` ([below](#answers-that-wait-for-a-person)) |
| `sca`, `sca_key` | `sca = "wise"`: a request refused for Wise's strong authentication is sent again, signed by `sca_key` ([below](#answers-that-wait-for-a-person)) |
| `allow_urls` | addresses a request may go to besides the connection's url: `["https://hooks.zapier.com/"]` ([below](#addresses-besides-the-connections)) |
| `queue` | `"sqs"`, `"service-bus"`, `"pubsub"` or `"cometd"`: its pulls consume a queue or a stream of that kind ([below](#queues-and-streams)) |
| `auth_from` | the name of another HTTP connection whose sign-in it uses (below) |

One authentication at most: `bearer`, `api_key`, `user` and `password`, OAuth2 (any grant), a
login, OAuth 1.0a, AWS or Azure; two are refused (`one authentication only: bearer, login_url`).
A signature (`signing_secret`, `signing_key`, `request_signature`), a certificate and `headers`
go with any of them.

**Another connection's sign-in.** `auth_from = "salesforce"` instead of an authentication of its
own: the connection signs in as `salesforce` does, with its credentials, its tokens (one token,
asked once for both), its consent (given once, for both; tokens given by the host too) and the
values of its sign-in (`{oauth2.instance_url}` in the url). Its url, headers, timeout and
signatures stay its own. A REST API and its stream, or its queue, are then one sign-in. It names
an HTTP connection with an authentication of its own (not another `auth_from`), and is not run
by an agent.

**OAuth2.** With `oauth2_token_url`, TypeRule asks the token itself (the *client credentials*
grant: `grant_type=client_credentials`, with `scope` when given), keeps it until a minute
before it expires (`expires_in`, an hour when not said), and sends it as
`Authorization: Bearer <token>`. The client's id and secret go as basic authentication, or in
the form with `client_auth = "body"`. A request refused with 401 gets a new token and is sent
again once, in the same attempt; refused again, it is a failed attempt like any other. One
token is asked at a time per connection: the requests that need it meanwhile wait for it.

```toml
[connections.erp]
kind = "http"
url = "https://erp.example.com/api"
oauth2_token_url = "https://login.example.com/oauth2/token"
client_id = { var = "ERP_CLIENT_ID" }
client_secret = { var = "ERP_CLIENT_SECRET" }
scope = "orders.write"
client_certificate = { var = "ERP_CLIENT_PEM" }    # if the ERP asks for one
```

### API keys and headers

```toml
[connections.axerve]
kind = "http"
url = "https://ecomms2s.sella.it/api/v1"
api_key = { var = "AXERVE_KEY" }
api_key_prefix = "apikey "                   # Authorization: apikey <key>

[connections.atoka]
kind = "http"
url = "https://api.atoka.io/v2"
api_key = { var = "ATOKA_TOKEN" }
api_key_query = "token"                      # ?token=<key> on every request and pull

[connections.fabrick]
kind = "http"
url = "https://api.fabrick.com"
headers = { "Auth-Schema" = "S2S", "Api-Key" = { var = "FABRICK_KEY" }, "X-Time-Zone" = "Europe/Rome" }
```

A key in the query is added as the request goes out: it is never in the log, an error or a
captured request, which show the host only. A header whose value is a secret is hidden in a
captured request like the authentication.

### Credentials in the body and the query

Some APIs want their key where no header goes: in each body (Fattura24's `apiKey`), as several
parameters of the query (WooCommerce's `consumer_key` and `consumer_secret`), with a new id per
request (Nexi's `Correlation-Id`), or with a proof of the token (Meta's `appsecret_proof`):

```toml
[connections.fattura24]
kind = "http"
url = "https://www.app.fattura24.com/api/v0.3"
body_credentials = { apiKey = { var = "F24_KEY" } }

[connections.woo]
kind = "http"
url = "https://shop.example.com/wp-json/wc/v3"
query_credentials = { consumer_key = { var = "WC_KEY" }, consumer_secret = { var = "WC_SECRET" } }

[connections.nexi]
kind = "http"
url = "https://xpay.nexigroup.com/api/phoenix-0.0/psp/api/v1"
api_key = { var = "NEXI_KEY" }
api_key_header = "X-Api-Key"
request_id_header = "Correlation-Id"

[connections.meta]
kind = "http"
url = "https://graph.facebook.com/v21.0"
bearer = { var = "META_TOKEN" }
oauth2_appsecret_proof = { var = "META_APP_SECRET" }
```

| Key | Meaning |
|---|---|
| `body_credentials` | fields added to every body that is a JSON object or a form, each a secret variable (or a template of one) |
| `query_credentials` | parameters of the query of every request and pull, each a secret variable |
| `request_id_header` | a header with a new UUID at every attempt |
| `oauth2_appsecret_proof` | `appsecret_proof`, the hex HMAC-SHA256 of the access token with this secret, in the query of every request: with `bearer`, OAuth2 or a login |

All of them are added as the request goes out, before its signatures: never in a plan, a
captured request, the log or an error.

### A login that returns a token

Some APIs give a token to whoever logs in with a user and a password, or with a key: Aruba
Fatturazione Elettronica (`/auth/signin`), Creditsafe (`/authenticate`), Cassa in Cloud (an API
key exchanged for a token). TypeRule logs in, keeps the token until a minute before it
expires, sends it with each request, and logs in again once when a request is refused with
401. One login at a time per connection.

```toml
[connections.creditsafe]
kind = "http"
url = "https://connect.creditsafe.com/v1"
login_url = "https://connect.creditsafe.com/v1/authenticate"
login_body = { template = "{\"username\": \"{CS_USER}\", \"password\": \"{CS_PASSWORD}\"}" }
login_token = "token"
login_lasts = "55m"

[connections.cassa]
kind = "http"
url = "https://api.cassanova.com"
login_url = "https://api.cassanova.com/apikey/token"
login_body = { template = "{\"apiKey\": \"{CASSA_KEY}\"}" }
login_expires = "expires_in"
headers = { "X-Requested-With" = "*" }
```

| Key | Meaning |
|---|---|
| `login_url` | where it logs in |
| `login_method` | `"POST"` (the default), `"GET"` or `"PUT"` |
| `login_body` | the body, text or a template whose variables may be secret; each value is written escaped for the body's type |
| `login_content_type` | `"json"` (the default) or `"form"` |
| `login_user`, `login_password` | basic authentication on the login request, if it wants one (Openapi.it's token API: the account's email and API key) |
| `login_token` | where the token is in the answer, a path (`data.token`, `items[0].value`); `access_token` when not given. An answer that is a JSON string is the token itself (Magento's admin token) |
| `login_expires` | where its expiry is: seconds to live (`expires_in`) or a time (unix seconds or milliseconds, or ISO 8601) |
| `login_lasts` | how long a token lasts when the answer does not say: from `"1m"` to `"30d"`, `"1h"` when not given |
| `login_header`, `login_prefix` | where the token goes: `Authorization` with `Bearer ` when not given; another header with no prefix |

An answer of the login that is not a 2xx is said by its status only (it may echo the
credentials); the event is tried again.

### More grants of OAuth2

`oauth2_grant` says how the token is asked of `oauth2_token_url`:

| `oauth2_grant` | The token is asked with |
|---|---|
| `"client_credentials"` (the default) | the client's id and secret |
| `"password"` | a user's `username` and `password` (a secret), with the client's: `grant_type=password&username=…&password=…` (Aruba's `/auth/signin`) |
| `"jwt_bearer"` | a JWT signed with `oauth2_assertion_key` (RFC 7523): `grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer&assertion=…`. A Google service account, DocuSign's JWT grant, Salesforce's |
| `"authorization_code"` | the consent of a user ([below](#oauth2-with-the-users-consent)) |

The JWT of `jwt_bearer`: `iss` is `oauth2_assertion_issuer` (or `client_id`), `sub`
`oauth2_assertion_subject` when given (the user impersonated, DocuSign's user id, a Workspace
user), `aud` `oauth2_assertion_audience` (the token url when not given), `scope` the
connection's `scope` (Google and DocuSign read it in the JWT, not in the form), `iat`, `exp` an
hour later and a `jti`; signed RS256 (`oauth2_assertion_algorithm = "ES256"` for a P-256 key),
with `kid` = `oauth2_assertion_key_id` when given. The client may be left out (a Google
service account has none).

```toml
[connections.docusign]
kind = "http"
url = "{oauth2.base_uri}/restapi/v2.1/accounts/{oauth2.account_id}"
oauth2_grant = "jwt_bearer"
oauth2_token_url = "https://account-d.docusign.com/oauth/token"
oauth2_assertion_key = { var = "DOCUSIGN_RSA_KEY" }       # PEM, a secret
oauth2_assertion_issuer = { var = "DOCUSIGN_INTEGRATION_KEY" }
oauth2_assertion_subject = { var = "DOCUSIGN_USER_ID" }
oauth2_assertion_audience = "account-d.docusign.com"      # account.docusign.com in production
scope = "signature impersonation"
oauth2_userinfo_url = "https://account-d.docusign.com/oauth/userinfo"
oauth2_userinfo_values = { base_uri = "accounts[0].base_uri", account_id = "accounts[0].account_id" }

[connections.analytics]
kind = "http"
url = "https://analyticsdata.googleapis.com/v1beta"
oauth2_grant = "jwt_bearer"
oauth2_token_url = "https://oauth2.googleapis.com/token"
oauth2_assertion_key = { var = "GA_SERVICE_ACCOUNT_KEY" }
oauth2_assertion_issuer = "reports@acme.iam.gserviceaccount.com"
scope = "https://www.googleapis.com/auth/analytics.readonly"
```

| Key | Meaning |
|---|---|
| `client_auth` | `"basic"` (the default), `"body"`, or `"private_key_jwt"`: the client proves itself with a JWT signed with `oauth2_assertion_key` (`client_assertion`, RFC 7523 section 2.2: `iss` and `sub` the client's id, `aud` the token url), for open banking and Microsoft's certificates; no `client_secret` then |
| `oauth2_assertion_key` | the private key, PEM (PKCS#8, `BEGIN RSA PRIVATE KEY` or `BEGIN EC PRIVATE KEY`), a secret |
| `oauth2_assertion_algorithm` | `"RS256"` (the default) or `"ES256"` |
| `oauth2_assertion_issuer`, `oauth2_assertion_subject`, `oauth2_assertion_audience`, `oauth2_assertion_key_id` | the JWT's `iss`, `sub`, `aud` and `kid` |
| `oauth2_assertion_certificate` | the key's certificate (PEM): its thumbprints as `x5t` and `x5t#S256` in the JWT's header, as Microsoft Entra ID wants |
| `oauth2_token_params` | fields added to the token url's form: `{ resource = "https://org.crm4.dynamics.com" }` (Azure AD v1), `{ audience = "https://api.example.com" }` (Auth0), `{ "scope[]" = "product_read" }` (PrestaShop); not the grant's own fields |
| `oauth2_token_header` | the header the token goes in (`X-Shopify-Access-Token`, `x-amz-access-token`); `Authorization` when not given |
| `oauth2_token_prefix` | before the token: `Bearer ` in `Authorization` when not given, nothing in another header; `"Zoho-oauthtoken "` |

These keys (but `client_auth = "private_key_jwt"` and the assertion) are those of a consent too.

### Values that come with a sign-in

Some providers say with the token where the tenant's API is: Salesforce's `instance_url`,
Pipedrive's `api_domain`, Concur's `geolocation`; others say it at another url, asked with the
token (DocuSign's `base_uri` at `/oauth/userinfo`). The connection names them:

| Key | Meaning |
|---|---|
| `oauth2_values` | fields of the token's answer kept with the token: `["instance_url"]` |
| `oauth2_userinfo_url`, `oauth2_userinfo_values` | a url asked with the token once it is got (in the token's header, with its prefix), and the values read from its answer by name and path: `{ base_uri = "accounts[0].base_uri" }`; an answer that is a list starts with its index (Xero's `https://api.xero.com/connections`: `{ tenant = "[0].tenantId" }`) |
| `oauth2_callback_values` | with the user's consent: parameters the provider adds to the redirect of the consent, kept with the tokens: `["realmId"]` (QuickBooks' company), `["domain_prefix"]` (Lightspeed's store) |

`url` and `headers` use them as `{oauth2.<name>}`: `url = "{oauth2.instance_url}/services/data/v60.0"`,
`headers = { "xero-tenant-id" = "{oauth2.tenant}" }`. A url made of them is checked when it is
known: `https://` (or `http://` with `insecure = true`). With the user's consent they are
asked after the consent and kept sealed with the tokens; a refresh keeps them, and asks the
userinfo again only when a value is missing. For the other grants they are kept with the token
in memory. They are never shown in the log, the API or the studio. A request whose sign-in
did not give a value waits, saying which one.

```toml
[connections.quickbooks]
kind = "http"
url = "https://quickbooks.api.intuit.com/v3/company/{oauth2.realmId}"
oauth2_grant = "authorization_code"
oauth2_authorize_url = "https://appcenter.intuit.com/connect/oauth2"
oauth2_token_url = "https://oauth.platform.intuit.com/oauth2/v1/tokens/bearer"
client_id = { var = "QBO_CLIENT_ID" }
client_secret = { var = "QBO_CLIENT_SECRET" }
scope = "com.intuit.quickbooks.accounting"
oauth2_callback_values = ["realmId"]
```

Where the host keeps the tokens ([below](#tokens-given-by-the-host)), it gives the values of the
redirect in its `values` like the others, by the names of `oauth2_callback_values`
(`{"realmId": "9130…"}`).

### Signing each request

Without `signature_header`, `signing_secret` writes TypeRule's own `TypeRule-Signature`
([Webhooks](#webhooks)). A receiver that checks a signature of its own says how it wants it:

| Key | Meaning |
|---|---|
| `signature_header` | the header with the signature (`X-Signature`) |
| `signature_algorithm` | `"hmac-sha256"` (the default) or `"hmac-sha512"` with `signing_secret`; `"rsa-sha256"`, `"rsa-sha512"`, `"rsa-pss-sha256"`, `"ecdsa-p256-sha256"` or `"ed25519"` with `signing_key`, a private key in PEM |
| `signature_encoding` | `"hex"` (when not given) or `"base64"` |
| `signature_prefix` | text before it (`"sha256="`) |
| `signature_timestamp_header` | a header with the time of the signature |
| `signature_timestamp_format` | `"seconds"` (unix, the default), `"millis"` or `"iso"` (`2026-12-03T10:00:00Z`) |
| `signature_signed` | what is signed: a template of `{body}`, `{body_sha256}` (its hex SHA-256), `{timestamp}`, `{method}`, `{path}` (the url's path, as sent), `{query}` (without `?`), `{url}`, `{header:Name}`. Without it: `"{timestamp}.{body}"` with a timestamp header, else the body |

Revolut Business signs each request with Ed25519 over the time in milliseconds, the method,
the path from `/api`, the query and the body, nothing between them:

```toml
[connections.revolut]
kind = "http"
url = "https://b2b.revolut.com/api/1.0"
bearer = { var = "REVOLUT_API_KEY" }
signing_key = { var = "REVOLUT_SIGNING_KEY" }       # PEM, Ed25519
signature_algorithm = "ed25519"
signature_encoding = "base64"
signature_header = "Revolut-Api-Signature"
signature_timestamp_header = "Revolut-Api-Timestamp"
signature_timestamp_format = "millis"
signature_signed = "{timestamp}{method}{path}{query}{body}"
```

### HTTP Message Signatures

`request_signature` signs the whole request in a standard of its own, with
`request_signing_key` (a private key in PEM, a secret; the secret itself for an HMAC):

| `request_signature` | Writes |
|---|---|
| `"cavage"` | draft-cavage-http-signatures-12: `Signature: keyId="…",algorithm="…",headers="…",signature="…"` (or `Authorization: Signature …` with `request_signature_header = "Authorization"`) over the headers of `request_signed_headers`, `["(request-target)", "host", "date", "digest"]` when not given. Satispay's GBusiness API; Berlin Group and CBI Globe with their certificate |
| `"rfc9421"` | RFC 9421: `Signature-Input: sig1=(…);created=…;keyid="…"` and `Signature: sig1=:…:` over `request_signed_components`, `["@method", "@authority", "@path", "content-digest"]` when not given (`@target-uri`, `@scheme`, `@request-target`, `@query` and headers too) |
| `"soldo"` | Soldo's advanced authentication: `X-Soldo-Fingerprint`, the hex SHA-512 of the request's values in the order of the endpoint, and `X-Soldo-Fingerprint-Signature`, its RSA-SHA512 in base64 |

| Key | Meaning |
|---|---|
| `request_signing_key_id` | the key's id (`keyId`, `keyid`): Satispay's from the activation of the key |
| `request_signing_algorithm` | cavage: `"rsa-sha256"` (the default), `"rsa-sha512"`, `"hmac-sha256"`, `"ecdsa-sha256"`, `"ed25519"`, `"hs2019"` (by the key), `"SHA-256"`, `"SHA-512"` (Berlin Group's names, RSA); RFC 9421: `"ed25519"` (the default), `"rsa-pss-sha512"`, `"rsa-v1_5-sha256"`, `"hmac-sha256"` (the secret in base64), `"ecdsa-p256-sha256"` |
| `request_signing_certificate`, `request_signing_certificate_header` | the key's certificate (PEM), sent in base64 in a header: `TPP-Signature-Certificate` when not given |
| `request_signing_token`, `request_signed_fields` | Soldo: the fingerprint token (a secret), and for each request its values in order: `{ "PUT /wallets/internal/{fromWalletId}/{toWalletId}" = ["amount", "currencyCode", "fromWalletId", "toWalletId", "token"] }` |

What is signed and missing is added: `Date`, `Digest: SHA-256=<base64>` (cavage),
`Content-Digest: sha-256=:<base64>:` (RFC 9421), `X-Request-ID` (a new UUID, Berlin Group).
Soldo's values are taken by name from the path (`{name}` in the entry, which matches the end
of the request's path), the query, then the body (a form, or JSON with a path such as
`owner.id`); one not sent is empty, and `token` is the fingerprint token, last when not
named. A request no entry names is sent without the fingerprint (only Soldo's sensitive calls
want one).

```toml
[connections.satispay]
kind = "http"
url = "https://authservices.satispay.com/g_business/v1"
request_signature = "cavage"
request_signature_header = "Authorization"
request_signing_key = { var = "SATISPAY_PRIVATE_KEY" }
request_signing_key_id = { var = "SATISPAY_KEY_ID" }

[connections.cbi]
kind = "http"
url = "https://cbiglobe.example.it/psd2"
client_certificate = { var = "QWAC_PEM" }
request_signature = "cavage"
request_signing_algorithm = "SHA-256"
request_signed_headers = ["digest", "x-request-id", "date"]
request_signing_key = { var = "QSEAL_KEY" }
request_signing_key_id = { var = "QSEAL_KEY_ID" }
request_signing_certificate = { var = "QSEAL_CERT" }
```

### OAuth 1.0a

| Key | Meaning |
|---|---|
| `oauth1_consumer_key`, `oauth1_consumer_secret` | the consumer (the secret a secret) |
| `oauth1_token`, `oauth1_token_secret` | the access token and its secret, when there is one (secrets) |
| `oauth1_signature_method` | `"HMAC-SHA1"` (the default), `"HMAC-SHA256"` or `"PLAINTEXT"` |

Each request is signed as RFC 5849 says (the method, the url, its query and a form body's
parameters, sorted) and carries `Authorization: OAuth oauth_consumer_key="…", …`: WooCommerce
over plain HTTP, Magento's integrations.

### AWS Signature Version 4

| Key | Meaning |
|---|---|
| `aws_region`, `aws_service` | `"eu-west-1"`, `"sqs"`, `"s3"`, `"execute-api"` |
| `aws_access_key_id`, `aws_secret_access_key` | the key (the secret a secret) |
| `aws_session_token` | a temporary credential's token, when there is one (a secret) |

Each request carries `X-Amz-Date`, `X-Amz-Security-Token` with a session token,
`X-Amz-Content-Sha256` for S3, and `Authorization: AWS4-HMAC-SHA256 Credential=…,
SignedHeaders=…, Signature=…`; signed: the host, the type of the body and the `x-amz-…`
headers.

### Azure shared access signature

| Key | Meaning |
|---|---|
| `azure_sas_key_name`, `azure_sas_key` | the policy's name and its key (a secret, used as Azure gives it) |
| `azure_sas_resource` | the resource signed; the connection's url when not given |
| `azure_sas_lasts` | how long each signature holds, from `"1m"` to `"7d"`; `"1h"` when not given |

Each request carries `Authorization: SharedAccessSignature sr=…&sig=…&se=…&skn=…`, made for it
(Service Bus, Event Hubs).

### Idempotency

Every request of an event carries its idempotency key: `Idempotency-Key` when not said, the
header a receiver wants with `idempotency_header = "PayPal-Request-Id"`, none with
`idempotency_header = false`. In an `outbound … as e:` block, `e.idempotency_key` is that key
(the outbound's `key` when it has one) and `e.idempotency_uuid` a UUID made from it (version 5,
the same for the same key), for an API that wants it in the body: SumUp's
`checkout_reference`, Revolut's `request_id`, Wise's `customerTransactionId`. Without `key`,
`e.idempotency_key` is `typerule-<16 hex digits>-<number of the event>`: at most 46 characters.

### Limits of the other side

Both kinds take what the system on the other side accepts, per tenant:

| Key | Meaning |
|---|---|
| `rate` | at most so many requests: `"2/s"`, `"100/min"`, `"1000/h"` (none when not given) |
| `concurrency` | requests at once, from 1 to 64 (4 when not given) |
| `pause_after` | failures of transport in a row (no answer, a 5xx) before the connection is paused (5 when not given); a 401 or 403 (credentials refused) pauses it at once |

While a connection is paused its events wait, without costing attempts, for 30 seconds, then
twice as long each time up to an hour; then one event goes alone, as a probe, and the first
answer resumes the others. (The pause is kept in memory: a restart starts afresh.)

### `kind = "smtp"`

| Key | Meaning |
|---|---|
| `url` | `smtps://host:465` (TLS from the start) or `smtp://host:587` (STARTTLS, required) |
| `user`, `password` | the SMTP login |
| `from` | the sender, `Name <address>` or an address |
| `insecure` | `true` allows `smtp://` without TLS: for a local test server such as Mailpit |

### `kind = "imap"`: mailboxes and PEC

A mailbox read over IMAP: an ordinary one, or a PEC mailbox (*posta elettronica
certificata*), whose certified messages and receipts arrive as mails. Each mail is a message
of an [`inbound`](#inbound-messages-in) that pulls it:

```toml
[vars]
PEC_PASSWORD = { secret = true }

[connections.pec]
kind = "imap"
url = "imaps://imaps.pec.aruba.it"
user = "amministrazione@pec.acme.it"
password = { var = "PEC_PASSWORD" }
```

| Key | Meaning |
|---|---|
| `url` | `imaps://host` (TLS, port 993 when not given); plain `imap://host:143` only with `insecure = true` |
| `user` | the login of the mailbox |
| `password` | its password, a secret variable |
| `oauth2_grant = "authorization_code"`, `oauth2_authorize_url`, `oauth2_token_url`, `client_id`, `client_secret`, `scope` | instead of a password, OAuth2 with the user's consent (`AUTHENTICATE XOAUTH2`): Gmail, Microsoft 365 ([below](#oauth2-with-the-users-consent)) |
| `timeout` | from `"1s"` to `"600s"`; `"30s"` when not given |
| `insecure` | `true` allows `imap://` without TLS: for a local test server such as GreenMail |
| `location` | `"agent:<name>"`: read by an on-premise agent, in the network of the mail server (with a password only) |

```typerule
entity Invoice:
    number: Text
    supplier: Text
    total: Decimal
    pec_id: Text
    file_name: Text

entity SentPec:
    message_id: Text
    subject: Text
    accepted_at: DateTime?
    delivered_at: DateTime?

entity PecReceipt:
    kind: Text
    pec_message_id: Text
    at: DateTime
    sent: SentPec?

record MailAddress from json:
    name: Text?
    address: Text?

record MailAttachment from json:
    name: Text
    content_type: Text
    size: Int
    sha256: Text
    content: Text?
    text: Text?

record OriginalMail from json:
    message_id: Text?
    subject: Text?
    sender: MailAddress? at "from"
    attachments: [MailAttachment]

record PecRecipient from json:
    address: Text
    kind: Text? at "type"

record PecData from json:
    kind: Text at "type"
    message_id: Text?
    id: Text?
    sender: Text?
    date: DateTime?
    recipients: [PecRecipient]
    original: OriginalMail?

record PecMail from json:
    message_id: Text?
    subject: Text?
    sender: MailAddress? at "from"
    date: DateTime?
    text: Text?
    attachments: [MailAttachment]
    pec: PecData?

record FatturaPA from xml(root="p:FatturaElettronica"):
    ns p "http://ivaservizi.agenziaentrate.gov.it/docs/xsd/fatture/v1.2"
    number: Text at "FatturaElettronicaBody/DatiGenerali/DatiGeneraliDocumento/Numero"
    total: Decimal at "FatturaElettronicaBody/DatiGenerali/DatiGeneraliDocumento/ImportoTotaleDocumento"
    supplier: Text at "FatturaElettronicaHeader/CedentePrestatore/DatiAnagrafici/Anagrafica/Denominazione"

inbound PecIn via pec as m: PecMail:
    pull "INBOX" every 2 minutes
    key m.message_id
    let p = m.pec ?? fail "not a PEC"
    if p.kind == "posta-certificata":
        let o = p.original ?? fail "a PEC without its message"
        for a in o.attachments:
            if a.name.ends_with(".xml"):
                let f = FatturaPA.parse(a.text ?? fail "an invoice that is not text")
                let i = Invoice(number=f.number, supplier=f.supplier, total=f.total, pec_id=p.id ?? "", file_name=a.name)
    else:
        let id = p.message_id ?? fail "a receipt without the id of its message"
        let at = p.date ?? fail "a receipt without a date"
        let s = SentPec.where(x => x.message_id == id).first()
        let r = PecReceipt(kind=p.kind, pec_message_id=id, at=at, sent=s)
        if let sent = s:
            if p.kind == "accettazione":
                sent.accepted_at = at
            if p.kind == "avvenuta-consegna":
                sent.delivered_at = at
```

`pull "INBOX"` names the mailbox (`"INBOX"`, `"Fatture/2026"`), `every` how often it is read
(a minute at least). Each mail is kept, read as the inbound's record and handled like any
message: the same states, duplicates, log and commands. Use `key m.message_id`: the mail's
own id is what tells it apart.

**The document of a mail.** An inbound reads each mail as this JSON document, with a record
`from json` that declares what it uses (the rest is ignored):

```json
{
  "message_id": "20261127.4711@shop.example.com",
  "from": {"name": "Shop Orders", "address": "orders@shop.example.com"},
  "to": [{"name": null, "address": "acme@example.com"}],
  "cc": [],
  "reply_to": [],
  "subject": "Order 1042",
  "date": "2026-11-27T09:14:03Z",
  "text": "Thank you for your order 1042.",
  "html": "<p><b>Thank you</b> for your order 1042.</p>",
  "attachments": [
    {"name": "order-1042.csv", "content_type": "text/csv", "size": 14,
     "sha256": "6f1c…", "content": "c2t1O3F0eQpBLTE7Mgo=", "text": "sku;qty\nA-1;2\n",
     "truncated": false}
  ],
  "pec": null
}
```

| Key | Value |
|---|---|
| `message_id` | the `Message-ID` header, without `<` `>` (`null` when the mail has none) |
| `from`, `to`, `cc`, `reply_to` | `{"name", "address"}`: `from` one, the others lists |
| `subject` | the subject, decoded |
| `date` | the `Date` header as an instant in UTC, `2026-11-27T09:14:03Z` |
| `text`, `html` | the first plain-text and HTML bodies, decoded to UTF-8 (`null` when there is none) |
| `attachments` | every other part, in order (below) |
| `pec` | for a PEC, what its `daticert.xml` certifies (below); `null` for any other mail |
| `truncated`, `size` | only on a mail larger than 32 MiB: taken with its headers alone, no bodies or attachments, `size` its size in bytes |

**Attachments.**

| Key | Value |
|---|---|
| `name` | its file name (`attachment-2`, `message-3.eml` when it has none) |
| `content_type` | `application/pdf`, `text/csv`, `message/rfc822` (an attached mail)… |
| `size`, `sha256` | its size in bytes and the hex SHA-256 of its content, decoded |
| `content` | the content, base64 |
| `text` | the content as text, when it is text (`text/*`, XML, JSON, `.csv`, `.txt`, `.eml`) in UTF-8: what `Invoice.parse(a.text)` reads; `null` otherwise |
| `truncated` | `true` when the content is left out: an attachment larger than 16 MiB, or past 24 MiB of attachments in one mail; `size` and `sha256` are still given |

**PEC.** A PEC is a transport envelope (`X-Trasporto`) or a receipt (`X-Ricevuta`) with a
`daticert.xml`, signed by the provider (`smime.p7s`). Its `pec` says what the provider
certifies; the envelope's own parts (`daticert.xml`, `postacert.eml`, `smime.p7s`) are read
into it and not listed among the attachments.

```json
"pec": {
  "type": "posta-certificata",
  "error": "nessuno",
  "error_detail": null,
  "id": "opec21031.20261127101403.04711.06.1.1@pec.example.it",
  "message_id": "FAT2026118.20261127@mail.fornitore.example.it",
  "sender": "fatture@pec.fornitore.example.it",
  "recipients": [{"address": "amministrazione@pec.acme.it", "type": "certificato"}],
  "reply_to": "fatture@pec.fornitore.example.it",
  "subject": "Fattura 2026/118",
  "provider": "Example PEC S.p.A.",
  "date": "2026-11-27T09:14:03Z",
  "receipt": null,
  "delivered_to": null,
  "original": {"message_id": "FAT2026118.20261127@mail.fornitore.example.it", "subject": "Fattura 2026/118", "from": {…}, "attachments": [{"name": "IT01234567890_00118.xml", …}], …}
}
```

| Key | Value (from `daticert.xml`) |
|---|---|
| `type` | `posta-certificata` (a certified message), `accettazione`, `non-accettazione`, `presa-in-carico`, `avvenuta-consegna`, `errore-consegna`, `preavviso-errore-consegna`, `rilevazione-virus` |
| `error`, `error_detail` | `nessuno`, `no-dest`, `no-dominio`, `virus`, `altro`; and the provider's explanation (`errore-esteso`) |
| `id` | the provider's identifier of the message (`identificativo`): the same on the message and on all its receipts |
| `message_id` | the `Message-ID` of the message certified, without `<` `>` (`msgid`): on a receipt, the id of the PEC it is about |
| `sender`, `recipients`, `reply_to`, `subject` | as certified; each recipient with its `type`, `certificato` or `esterno` |
| `provider` | the provider that certifies it (`gestore-emittente`) |
| `date` | when, as an instant in UTC (the provider writes the day, the time and the zone) |
| `receipt`, `delivered_to` | on an `avvenuta-consegna`: `completa`, `breve` or `sintetica`, and the mailbox it was delivered to |
| `original` | the message carried (`postacert.eml`: a `posta-certificata`, a complete receipt), as the same document without `pec` |

A receipt links to the PEC it is about by `pec.message_id`: the `Message-ID` the app gave the
PEC it sent (keep it on the record that sent it, as `SentPec` above). The signature
`smime.p7s` is not verified: the mailbox is the provider's, read over TLS, and the provider is
who signs; keep the mailbox's `TypeRule/processed` folder (or the provider's archive) where the
law asks for the messages as received.

**Where the mails go.** A mail is never deleted, and taking it does not mark it read
(`BODY.PEEK`). Once handled for good, it is marked read and moved at the next pull:

| State of the message | Moved to |
|---|---|
| `done`, `skipped`, `superseded` | `TypeRule/processed` |
| `rejected` | `TypeRule/rejected` (the error stays in its log, `typerule inbox log`) |

The folders are created when missing, with the server's separator (`TypeRule.processed` where
it is `.`). The move is `UID MOVE` where the server has it, else a copy, the original flagged
`\Deleted` and expunged (`UID EXPUNGE` with UIDPLUS; a server without it expunges every mail
flagged `\Deleted` in that mailbox). A mail someone moved meanwhile counts as settled.

| Rule | Detail |
|---|---|
| Taken once | each pull takes the mails after its cursor, the mailbox's `UIDVALIDITY` and the last UID taken, kept with the mails in one write: a restart neither loses nor takes again what it took |
| The first pull | takes every mail already in the mailbox, oldest first: point the inbound at a mailbox or folder of its own |
| Per pull | at most 100 mails and about 64 MiB; the rest at the next one |
| Renumbered | a server that changes `UIDVALIDITY` hands out its mails again: with `key m.message_id` they are duplicates, and settling finds them by their `Message-ID` |
| Errors | no answer, a dropped connection: the pull is tried again (within five minutes); a login refused: in the log of message 0, until the password is fixed |
| Not done | sending through PEC (use an `smtp` connection to the PEC provider), IDLE (mails come at the next pull), S/MIME and `.p7m` signatures (read as attachments, not verified or opened) |

### OAuth2 with the user's consent

Some systems are reached only with the consent of one of their users: an app of a shop
(Shopify), a mailbox of Gmail or Microsoft 365. The connection says where to ask
(`oauth2_grant = "authorization_code"`); an admin of the app gives the consent once, in the
provider's page, and TypeRule keeps the tokens and refreshes them.

```toml
[vars]
SHOPIFY_CLIENT_ID = {}
SHOPIFY_CLIENT_SECRET = { secret = true }
GOOGLE_CLIENT_SECRET = { secret = true }

[connections.shop]
kind = "http"
url = "https://acme.myshopify.com/admin/api/2026-10"
oauth2_grant = "authorization_code"
oauth2_authorize_url = "https://acme.myshopify.com/admin/oauth/authorize"
oauth2_token_url = "https://acme.myshopify.com/admin/oauth/access_token"
client_id = { var = "SHOPIFY_CLIENT_ID" }
client_secret = { var = "SHOPIFY_CLIENT_SECRET" }
client_auth = "body"
scope = "read_orders,write_fulfillments"

[connections.inbox]
kind = "imap"
url = "imaps://imap.gmail.com"
user = "ordini@acme.it"
oauth2_grant = "authorization_code"
oauth2_authorize_url = "https://accounts.google.com/o/oauth2/v2/auth?access_type=offline&prompt=consent"
oauth2_token_url = "https://oauth2.googleapis.com/token"
client_id = "123456789.apps.googleusercontent.com"
client_secret = { var = "GOOGLE_CLIENT_SECRET" }
scope = "https://mail.google.com/"
```

| Key | Meaning |
|---|---|
| `oauth2_grant` | `"authorization_code"`: the user's consent. `"client_credentials"` (the default, HTTP only) is the [client's own token](#kind-http) |
| `oauth2_authorize_url` | the provider's page that asks the user; parameters of the provider's own may be written in it (`access_type=offline&prompt=consent`, which Google needs to give a refresh token) |
| `oauth2_token_url` | where the code is exchanged and the tokens refreshed |
| `client_id`, `client_secret` | the app registered with the provider; the secret a secret variable |
| `client_auth` | `"basic"` (the default) or `"body"`: how the client's id and secret go to the token url |
| `scope` | what the consent covers, in the provider's words: `https://mail.google.com/` for Gmail, `https://outlook.office.com/IMAP.AccessAsUser.All offline_access` for Microsoft 365 (`offline_access` gives the refresh token) |
| `oauth2_token_header` | HTTP: the header the access token goes in, as it is (`"X-Shopify-Access-Token"`); without it, `Authorization: Bearer <token>` |
| `oauth2_token_prefix`, `oauth2_token_params`, `oauth2_values`, `oauth2_userinfo_url`, `oauth2_userinfo_values` | HTTP: as for [the other grants](#more-grants-of-oauth2): the token's prefix, fields added to the token url's form, the [values of the sign-in](#values-that-come-with-a-sign-in) |

A consent given elsewhere may reach the app as two optional secret variables the connection
declares itself: `<NAME>__OAUTH2_REFRESH_TOKEN`, refreshed at the first request, and
`<NAME>__OAUTH2_ACCESS_TOKEN`, used as it is and never expiring (a provider that gives no
refresh token). The tokens are then kept as those of a consent given in the app.

### Tokens given by the host

Where the app is managed (TypeRule Cloud's [Connections](/reference/connectors#in-the-cloud-connections-beta)),
the host may keep the tokens of a connection itself: the engine then asks it for each access
token when it needs one (and again when the other side refuses it with 401), keeps it in memory
while it holds, and never refreshes it, writes it to the database or needs the client's
secret. The connection shows as connected and managed in the studio, and
`/v1/connections/<name>/authorize` answers 409: it is signed in where the app is managed.

The host is asked with `POST <its url>`, `Authorization: Bearer <its key>` and
`{"connection": "shop", "refused": "<fingerprint>"?}` (the fingerprint of a token the other side
refused), and answers `{"access_token": "…", "expires_at": <unix seconds>?, "values": {…}?}`:
`values` are those of the sign-in, by the names of `oauth2_values` and `oauth2_userinfo_values`
(`{"instance_url": "https://acme.my.salesforce.com"}`), kept with the access token. An error
is `{"error": "…"}`: 409 when only a person can solve it (sign in again), any other status to
try again later.

The host may also give the engine values only for checking the signatures of the messages
received (`inbound_secret`): a webhook signed with the secret of the host's own app of a
provider. Such a value is not a variable: no setting of typerule.toml and no code can read or
send it, so it counts as set for the variables a project must have, and is used for nothing
else. A variable of the same name wins.

Both come from the host, outside typerule.toml (`Outside::held` of the server); `typerule
serve` has neither.

Register `https://<app>/oauth/<connection>/callback` with the provider as the redirect URL
(`https://shop.typerule.app/oauth/shop/callback`).

| Step | What happens |
|---|---|
| Consent | an admin (who may edit `User.roles`) opens `https://<app>/v1/connections/<name>/authorize`: a redirect to the provider's page, with a `state` and a PKCE challenge (S256). The state is sealed by the server and holds ten minutes: it carries the connection, the PKCE verifier and who asked, so no one else can complete it |
| Callback | the provider sends the admin back to `/oauth/<name>/callback?code=…&state=…`; the server checks the state, exchanges the code with the verifier, keeps the tokens and shows `` `shop` is connected `` |
| Use | requests (`outbound`, `pull`) send `Authorization: Bearer <access token>`; a mailbox logs in with `AUTHENTICATE XOAUTH2` |
| Refresh | a minute before the access token expires (`expires_in`; one without it does not expire), and once when the other side answers 401 (or refuses the mailbox's login), the refresh token gets a new one, kept at once. A provider that rotates refresh tokens gets one refresh at a time |
| Revoked | a refresh refused (`invalid_grant`): events and pulls wait, without a time limit, with ``the provider refused to refresh the token of `shop` (…): the consent was revoked or expired; an admin connects it again at /v1/connections/shop/authorize``; connecting again resumes them |
| Not connected | the same wait, with `` `shop` is not connected: an admin gives the consent at /v1/connections/shop/authorize `` |
| Disconnect | `POST /v1/connections/<name>/disconnect` forgets the tokens (revoke the app at the provider too) |

**Where the tokens are.** In the app's database (`_typerule_oauth`, one row per connection),
encrypted with AES-256-GCM under the key `TYPERULE_TOKEN_KEY` of the server's environment, bound
to the connection's name. They go with the database (backups, its log) and never in the clear;
they never appear in the logs, the API or the studio. Without the key a connection with consent
waits, saying so, and nothing is kept:

```bash
export TYPERULE_TOKEN_KEY=$(openssl rand -base64 32)    # 32 bytes, base64 or hex; typerule serve reads it
```

| Where | The key |
|---|---|
| `typerule serve`, `typerule dev` | the process's environment (keep it with the server's other secrets: a lost key means connecting again) |
| TypeRule Cloud | the platform's servers have it: nothing to set |

**What is shown.** `GET /v1/integrations` (the studio's page "Integrations") and
`GET /v1/connections` list each connection, and for one with consent:

```json
{"name": "shop", "kind": "http", "location": null,
 "oauth2": {"grant": "authorization_code", "connected": true, "scope": "read_orders,write_fulfillments",
            "expires_at": "2026-11-27T11:14:03Z", "connected_at": "2026-11-27T10:14:03Z",
            "connected_by": "user:1", "refreshed_at": null, "error": null,
            "authorize": "/v1/connections/shop/authorize"}}
```

A connection with consent runs on the server only: `location = "agent:<name>"` is refused
(`OAuth2 with the user's consent runs on the server only: its tokens are not handed to an
on-premise agent`). Tests never ask for tokens: they send and receive nothing.

## `outbound`

```typerule
outbound OrderShipped via shop path "/hooks/orders"
outbound SendEmail via mail
```

`outbound Event via connection` sends every event of that kind through the connection,
**after its transaction has committed** and the commit is confirmed where it is kept (on
TypeRule Cloud, as the plan's durability says): an event emitted by a transaction that is undone,
or whose commit could still be lost, never leaves. An event has at most one `outbound`.

| Error | Why |
|---|---|
| `` no event `Nope` (declare it with `event Nope(…)`) `` | |
| `` no connection `ftp` in typerule.toml ([connections.ftp]) `` | |
| `` `OrderShipped` already has an outbound: an event goes out by one connection `` | |
| ``an email event has `to`, `subject` and `body`: `Bad` has no `subject` `` | an SMTP connection sends the event's `to`, `subject` and `body` (Text or Email) |
| ``the path `x` is a path of the connection's url: from `/`, no spaces, no `..` `` | |

### The request: `outbound … as e:`

Without a block, an event goes out as the webhook below (or, by SMTP, as the email of its `to`,
`subject` and `body`). With a block, the code builds the request in the shape the receiver
wants, from the event and the data:

```typerule
record ErpShipment from json:
    order: Text at "order.number"
    weight: Decimal at "parcel.weight_kg"

record ErpAck from json:
    tracking: Text

event OrderPlaced(order: Order)

outbound OrderPlaced via erp as e:
    reply ErpAck
    let o = e.order
    put(f"/shipments/{o.number}", ErpShipment(order=o.number, weight=o.weight))

on OrderPlaced delivered as d:
    d.event.order.note = d.reply?.tracking ?? "no tracking"
```

| Rule | Detail |
|---|---|
| `e` | the event: its fields, as they were emitted |
| The data | read **as it was when the event was emitted**: every attempt builds the same request, even a day later and after the order changed. The content is decided at `emit`; the block decides its shape |
| No writes | the block builds the request and nothing else: an assignment of a field, an `emit`, a record created (`Lookup(…)`, not a value of a `record`), an action run, a `delete` there is an error (write in the transaction that emits, or in `on … delivered`) |
| The request | the block ends with it. HTTP: `post(path, body)`, `put(path, body)`, `patch(path, body)`, `delete(path)`, `get(path)`, `head(path)`, [`soap(…)`](#soap), [`graphql(…)`](#graphql) and [`upload(…)`](#uploads-in-pieces); the path is appended to the connection's url (and to the outbound's `path`), or is an address its [`allow_urls`](#addresses-besides-the-connections) allow; the body is a record `from json` (sent as `application/json`), `from form`, `from xml` (sent as `application/xml`) or `from multipart`, text, a `File` or a document rendered ([Files and forms](#files-and-forms)). Every request takes `headers = {"Dropbox-API-Arg": json(args)}`: pairs of a name and a text, a pair whose value is none not sent; not the authentication, the type and length of the body, the idempotency key nor `TypeRule-…`, which are TypeRule's. A body of text written by the code says its type with `content_type = "text/csv"` (Salesforce Bulk's CSV, `application/vnd.api+json`). SMTP: `email(to=…, subject=…, body=…, html=…, attachments=[…])`, by name, `to` always (`to`, `subject`, `body` and `html` are text; with `html`, the email has both versions; `attachments`, the [documents](/reference/documents) rendered) |
| `reply T` | the first line of the block: the answer of a 2xx, read as a record `from json` or `from xml`, is `d.reply` in `on … delivered` (none when it does not fit, said in the log); `reply File` keeps the answer as it is, as a file ([Files and forms](#files-and-forms)) |
| `reply T at "data.orderCreate.order"` | the reply is the value at that path of a JSON answer (a SOAP answer's Body is read without it) |
| `reply T else E` | an answer that is not a 2xx is read as `E`: `d.error_reply` in `on … failed` and `on … held` (none when it does not fit) |
| `errors at "data.orderCreate.userErrors"` | a GraphQL answer whose list at that path is not empty fails for good, with their messages ([GraphQL](#graphql)) |
| A block that fails | (a bug, a record that no longer exists) the event waits, without a time limit, for a deploy that fixes it; the error is in its log |

The headers, the authentication, the signature and the idempotency key are the connection's,
as for a webhook. The block reads `e.idempotency_key`, the key the request is sent with, and
`e.idempotency_uuid`, a UUID made from it, for a receiver that wants it in the body
([Idempotency](#idempotency)); a field of the event with one of those names wins.

```typerule
outbound OrderAsked via shop as e:
    reply ShopStatus else ShopError
    get(f"/orders/{e.order.number}", headers = {"X-Trace": e.idempotency_key})

on OrderAsked delivered as d:
    d.event.order.note = d.header("Location") ?? d.reply?.status

on OrderAsked failed as f:
    f.event.order.note = f.error_reply?.message ?? f.error
```

### Answers that wait for a person

Some answers say that a person must act before the request can go: Qonto answers a transfer
with `428` and the session of a strong authentication, Wise with `403` and `x-2fa-approval`.
The connection names those statuses; such an answer leaves the event **held**, not failed, and
runs `on E held as h:` with the answer (`h.status`, `h.header(…)`, `h.body`, `h.error`):

```toml
[connections.qonto]
kind = "http"
url = "https://thirdparty.qonto.com/v2"
api_key = { template = "{QONTO_LOGIN}:{QONTO_SECRET}" }
api_key_header = "Authorization"
idempotency_header = "X-Qonto-Idempotency-Key"
hold_on = [428]
```

```typerule
entity Transfer:
    reference: Text unique
    iban: Text
    amount: Decimal
    sca_session: Text?

    action approved():
        emit TransferOut(transfer=self, sca=sca_session)

event TransferOut(transfer: Transfer, sca: Text?)

outbound TransferOut via qonto as e:
    key f"transfer-{e.transfer.reference}"         # the same key when it goes again
    post("/sepa/transfers", QontoTransfer(reference=e.transfer.reference, iban=e.transfer.iban, amount=e.transfer.amount), headers = {"X-Qonto-Sca-Session-Token": e.sca})

on TransferOut held as h:
    h.event.transfer.sca_session = h.header("X-Qonto-Sca-Session-Token")
```

The person approves in their app; the app learns it (polling the session with a `get` on a
timed rule, or a webhook) and emits the event again with what the provider wants, here the
session's header: a new event, with the same `key`, so the provider sees the same request.
A held event stays in the outbox, `held`, until it is skipped (or retried as it was:
`typerule outbox retry`); one of an `ordered by` holds back the next of its value. A connection
whose statuses only sometimes need a person gets a connection of its own for those requests.
The whole flow, tested: `examples/integrations`.

Wise asks a strong authentication its own way, which needs no person: a `403` with
`x-2fa-approval-result: REJECTED` and a one-time token in `x-2fa-approval`, to be signed with
the private key registered with Wise. `sca = "wise"` does it: the request goes again at once,
with `x-2fa-approval` and `X-Signature` (the token's RSA-SHA256 signature by `sca_key`, in
base64), once:

```toml
[connections.wise]
kind = "http"
url = "https://api.transferwise.com"
bearer = { var = "WISE_TOKEN" }
sca = "wise"
sca_key = { var = "WISE_PRIVATE_KEY" }    # PEM, a secret
```

### Files and forms

| Request | Sent as |
|---|---|
| `put(path, f)`, `post(path, f)`, `f` a `File` | its bytes, with the type of the file kept (Dropbox's and Drive's uploads, Graph's `PUT …/content`) |
| `post(path, render(Doc(…)))` | the bytes of the document rendered, with its type |
| `post(path, Upload(…))`, a record `from multipart` | `multipart/form-data`: each field a part, a `File` field a part with its name and type (DocuSign, Yousign, Sendcloud) |
| a record `from json` or `from xml` with a `File` field | the document, the file's bytes in base64 where the field is (DocuSign's `documentBase64`) |
| `post(path, f, metadata = Meta(…))` | `multipart/related`: the record `from json`, then the file (Drive's metadata and content) |
| `upload(address, f, chunk = "5MB")` | the file in pieces ([below](#uploads-in-pieces)) |

A file is a file by its type: the body, or the field of a record, is a field declared `File`
(of a record, or of the event: `e.contract.pdf`, `e.contract.pdf ?? …`). Text is sent as text,
whatever it holds; a `File` held in a variable of the block is refused (`a file is sent from
where it is kept`).

```typerule
record SignatureUpload from multipart:
    nature: Text
    file: File                                   # the part `file`, its name and type kept

outbound ContractToSign via yousign as e:
    post(f"/signature_requests/{e.request}/documents", SignatureUpload(nature="signable_document", file=e.contract.pdf ?? ""))

outbound LabelAsked via carrier as e:
    reply File                                   # a label in PDF or ZPL, as it is
    get(f"/shipments/{e.shipment.number}/label")

on LabelAsked delivered as d:
    d.event.shipment.label = d.reply
```

A file of an answer (`reply File`) or of a message is kept in the store of files, named by
its hash, with its name (`Content-Disposition`) and its type (told from its bytes when it is
not said), before the code that names it runs. A `File` field of a record `from json` or
`from xml` is read from base64 text (the labels inside DHL's and UPS's answers):
`pdf: File at "label.data"`.

### Uploads in pieces

Large files go in pieces to an upload session, whose address an earlier request gets:
Microsoft Graph's `createUploadSession`, Google Drive's resumable uploads, Dropbox's upload
session. `upload(address, f, chunk = "5MB")` ends the block:

```typerule
outbound ReportSession via graph as e:
    reply UploadSession                                  # uploadUrl: Text at "uploadUrl"
    post(f"/me/drive/root:/reports/{e.report.name}:/createUploadSession", "{}")

on ReportSession delivered as d:
    d.event.report.upload_url = d.reply?.uploadUrl
    emit ReportUpload(report=d.event.report)

outbound ReportUpload via graph as e:
    reply DriveItem
    upload(e.report.upload_url ?? "", e.report.file ?? "", chunk = "5MB")

outbound BackupToDropbox via dropbox as e:
    upload("/files/upload_session", e.backup.file ?? "", chunk = "8MB", style = "dropbox", commit = DropboxCommit(path=e.backup.path, mode="add").json())
```

| Style | The pieces |
|---|---|
| `"ranges"` (the default) | `PUT`s of the address, each with `Content-Range: bytes a-b/total`, without the connection's credentials (the address is the session's: Graph refuses them); a piece taken is answered `202` (Graph) or `308` (Drive), the last `200` or `201`, the delivery's answer (`reply`) |
| `"dropbox"` | `POST`s of the path and `/start`, `/append_v2`, `/finish` with the connection's credentials, each with its `Dropbox-API-Arg` (`session_id` and `offset`), the last with `commit` (JSON: where the file goes) |

`chunk` is from 256 KB to 100 MB; Graph wants multiples of 320 KB and Drive of 256 KB, so 5 MB
fits both. The pieces go one after the other in one attempt; a piece refused fails the attempt,
and the next one starts again from the first piece. The session's address is an address of the
connection or of its `allow_urls` (Graph's are on SharePoint's hosts). A file up to 150 MB goes
to Dropbox whole: `post("/files/upload", f, headers = {"Dropbox-API-Arg": …})` on its content
API.

### Addresses besides the connection's

A request goes to the connection's url, unless its path is an address one of the
connection's `allow_urls` starts: Zapier's REST hooks give the address to post to when they
subscribe, the app keeps it and posts there.

```toml
[connections.zapier]
kind = "http"
url = "https://hooks.zapier.com"
allow_urls = ["https://hooks.zapier.com/"]
```

```typerule
outbound OrderToZap via zapier as e:
    post(e.subscription.target_url, ZapOrder(number=e.order.number))
```

Each address ends with `/` and is matched from its start; an address under the connection's
own url is allowed too; any other is refused, the event waiting (`not under the connection's
url nor one of its allow_urls`). The connection's
authentication goes with these requests too, and on TypeRule Cloud they reach public
addresses only, like the others.

### SOAP

`soap(path, body, action = "…")` sends the record `from xml` in a SOAP envelope; `reply T`
reads the element in the Body of the answer; a Fault fails it, for good when it is the
sender's (`soap:Client`, `env:Sender`), tried again when it is the receiver's.

```toml
[connections.sdi]
kind = "http"
url = "https://servizi.fatturapa.it/ricevi_file"
soap_version = "1.1"                      # the default; "1.2" puts the action in the type
soap_user = "acme"
soap_password = { var = "SDI_PASSWORD" }  # a WS-Security UsernameToken in each envelope
```

```typerule
record SdiFile from xml(root="fileSdI"):
    ns "http://www.fatturapa.gov.it/sdi/ws/trasmissione/v1.0/types"
    name: Text at "NomeFile"
    file: Text at "File"

outbound EInvoiceSent via sdi as e:
    reply SdiReceipt
    soap("", SdiFile(name=e.invoice.file_name, file=e.invoice.content), action="http://www.fatturapa.it/SdIRiceviFile/RiceviFile")
```

| Key | Meaning |
|---|---|
| `soap_version` | `"1.1"`: `text/xml` with the header `SOAPAction`; `"1.2"`: `application/soap+xml; action="…"` |
| `soap_user`, `soap_password` | a WS-Security `UsernameToken` in the envelope's Header, added as it goes out (never in a capture) |
| `soap_password_type` | `"text"` (PasswordText, the default) or `"digest"` (PasswordDigest: base64 of the SHA-1 of a nonce, the time and the password) |

Attachments in MTOM/XOP (`multipart/related` SOAP) are not written: a service that wants
them, as the SdI's web service does for intermediaries, is reached through an intermediary's
REST API (Aruba, Fatture in Cloud, Openapi), which signs and sends the FatturaPA itself.

### GraphQL

`graphql(query, variables)` posts `{"query", "variables"}` (a record `from json`, or none) to
the connection's url and the outbound's `path`. `reply T at "…"` reads the reply in `data`;
`errors` in the answer fail it (for good, but a cost limit, `THROTTLED`, is tried again), and
so do the errors of the mutation's own payload with `errors at`:

```typerule
outbound OrderToShop via shop as e:
    reply ShopOrder at "data.orderCreate.order"
    errors at "data.orderCreate.userErrors"
    graphql("mutation($order: OrderCreateOrderInput!) { orderCreate(order: $order) { order { id name } userErrors { field message } } }", OrderVars(order=OrderInput(name=e.order.number, total=e.order.total)))
```

A GraphQL pull: [Pages](#pages).

### A job that takes a while

Bulk exports and reports (Shopify's bulk operations, Amazon's reports, Salesforce Bulk) are
asked, polled, then downloaded: three outbounds and a timed rule, each step a record's state.

```typerule
on Report created as r:
    r.asked_at = now()
    emit ReportWanted(report=r)

outbound ReportWanted via reports as e:
    reply ReportJob
    post("/reports", f"{{\"period\": \"{e.report.period}\"}}")

on ReportWanted delivered as d:
    d.event.report.job = d.reply?.id
    d.event.report.state = Running

on Report becomes state is Running and now() >= (asked_at ?? now()) + 1 minutes as r converges:
    r.asked_at = now()
    emit ReportPolled(report=r)

outbound ReportPolled via reports as e:
    reply ReportJob
    let job = e.report.job ?? ""
    get(f"/reports/{job}")

on ReportPolled delivered as d:
    if d.reply?.status == "done":
        d.event.report.url = d.reply?.url
        d.event.report.state = Ready
        emit ReportFetched(report=d.event.report)

outbound ReportFetched via reports as e:
    reply File
    get(e.report.url ?? "")                     # the address of its allow_urls

on ReportFetched delivered as d:
    d.event.report.file = d.reply
    d.event.report.state = Kept
```

### The policy: how long, when, in what order

The first lines of an `outbound … as e:` block say how it is delivered. They are all optional;
a block may have only them (then the request is the usual webhook or email):

```typerule
outbound ShippedEmail via mail as e:
    expires after 1 days                          # an email a day late is not worth sending
    unless e.order.state is Cancelled             # nor one about an order cancelled meanwhile
    window "08:00" .. "20:00"                     # and not at night (the project's zone)
    email(to=e.order.customer.email, subject=f"Order {e.order.number} shipped", body="On its way")

outbound StockChanged via shop as e:
    latest by e.product                           # only the newest stock of a product goes
    retry for 3 days
    backoff 10 seconds .. 10 minutes
    put(f"/inventory/{e.product.code}", ShopStock(available=e.available))

outbound LedgerPosted via erp as e:
    ordered by e.company                          # one at a time per company, in order
    key f"posting-{e.posting.number}"
    post("/postings", ErpPosting(number=e.posting.number, amount=e.posting.amount))
```

| Line | Effect |
|---|---|
| `retry for D` | tried again for `D` after the emit (a day when not said), then failed for good |
| `retry N times` | at most `N` attempts |
| `backoff A .. B` | the wait after a failed attempt: `A`, doubled each time up to `B` (30 seconds .. 1 hour when not said) |
| `expires after D` | not sent once `D` has passed since the emit: `expired` |
| `unless C` | read before each attempt **on the data as it is now**; true: not sent, `skipped`, with the condition as the reason |
| `delay D` | not sent before `D` after the emit |
| `window "HH:MM" .. "HH:MM"` | sent only between those times of day, in the project's zone (across midnight when the first is later) |
| `key K` | the `Idempotency-Key`: text of your own (`f"ship-{e.order.number}"`), the same for the same thing even if emitted twice |
| `ordered by K` | one at a time per value of `K`, in the order emitted: the next waits for the outcome of the one before. One that failed for good holds its value back (not the others) until it is retried or skipped, since skipping it silently would break the sequence |
| `latest by K` | an event still waiting is `superseded` by a newer one with the same value: only the newest goes (a stock level, a price) |

Without `ordered by`, events are sent in parallel and their order is not guaranteed. The
durations are fixed (`3 days`); `unless`, `key`, `ordered by` and `latest by` are read for each
event, the last three on the data as it was at the emit. Every decision (`expired`, `skipped`,
`superseded`, a wait) is in the event's log.

### Batches

An API that takes many items in one call gets them in batches:

```typerule
outbound StockChanged via shop path "/inventory/bulk" batch 50 within 30 seconds as e:
    latest by e.product
    post("", ShopBulk(levels=e.map(x => ShopLevel(sku=x.product.code, available=x.available))))
```

| Rule | Detail |
|---|---|
| When | a batch goes once it has `50` events, or once its oldest has waited `30 seconds` (without `within`, at once with what is there) |
| `e` | in the lines of policy, each event (they decide which events wait, expire or are superseded); in the code, the list of the batch's events, oldest first |
| The data | read as it was at the last of the batch's emits |
| The outcome | the same for each of its events: each is delivered or failed, with its own reactions; the `Idempotency-Key` is the batch's (`typerule-batch-…`), the same at every attempt |
| Not with | `ordered by`, `key`, `reply`: a batch's events go together |

### `publish`: keeping a record in step with another system

When another system must always have the current state of a kind of record (the products of a
shop, the customers of a CRM), there is no event to write: `publish` says which records go and
how, and TypeRule sends a record each time it is created or changes.

```typerule
publish Product to shop as p:
    when p.sellable                               # only these records
    on price, stock, name                         # only a change of these fields sends it again
    debounce 30 seconds                           # many changes in a row: only the last state goes
    put(f"/products/{p.sku}", ShopProduct(sku=p.sku, price=p.price, available=p.stock))
```

| Line | Effect |
|---|---|
| `when C` | the record is sent only when `C` holds after the change (without it, every record) |
| `on f1, f2` | a change sends it only when one of these fields changed (without it, any change); a new record always |
| `debounce D` | it waits `D` after the change; a newer change of the same record in the meantime supersedes it |
| the code | builds the request from `p`, the record as it was at the change, like the block of an `outbound` |

What it means is an `outbound`: TypeRule makes an event per record (`PublishProductToShop`, with
the field `record`), emits it when the record is created or changes, and delivers it with
`latest by` the record and `delay` the debounce. So everything about an outbound holds:
attempts, the log, retry and skip, the policy lines of [above](#the-policy-how-long-when-in-what-order)
(`retry for`, `window`, `expires after`), and the reactions (`on PublishProductToShop failed as
d:`).

In the lines of policy and the code, `p` is the record (and the event's other name is not
needed). The event is named after the record and the connection, in capitals:
`publish Product to erp_eu` makes `PublishProductToErpEu`.

A change that came from the same connection is not sent back: when an `inbound` of `shop`
changes a product's stock, or a reaction to the outcome of a delivery to `shop` writes the
product, the product is not published to `shop` again (no echo between two systems that keep
each other in step). A change made by anyone else, or through another connection, is.

### Who owns a field

When both systems change a record (the shop and TypeRule each edit products), say which side
owns each field, and let each side send only what it owns: `publish … on` lists the fields
TypeRule owns, and the `inbound` writes only the fields the other system owns. A change of the
shop's fields that comes in is then never sent back, and the shop never overwrites TypeRule's:

```typerule
publish Product to shop as p:
    on price, name                      # TypeRule owns price and name
    put(f"/products/{p.sku}", ShopProduct(sku=p.sku, price=p.price, name=p.name))

inbound StockIn via shop path "/inventory" as m: ShopStock:
    latest by m.sku using m.updated_at
    let p = Product.where(x => x.sku == m.sku).first() ?? fail "unknown sku"
    p.stock = m.available               # the shop owns the stock
```

### The other system's ids

Another system has its own id for each record. Keep it in a field of the record, one per
system, set from its answer:

```typerule
entity Product:
    sku: Text unique
    price: Decimal
    shop_id: Text?                                # the id the shop gave it

record ShopProduct from json:
    sku: Text
    price: Decimal

record ShopCreated from json:
    id: Text

publish Product to shop as p:
    reply ShopCreated
    if let id = p.shop_id:
        put(f"/products/{id}", ShopProduct(sku=p.sku, price=p.price))
    else:
        post("/products", ShopProduct(sku=p.sku, price=p.price))

on PublishProductToShop delivered as d:
    d.event.record.shop_id = d.event.record.shop_id ?? d.reply?.id
```

The first delivery creates the product there and keeps its id; the next ones update it. What
the shop sends in is matched the same way (`Product.where(x => x.shop_id == m.id).first()`),
and writing the id is not sent back to the shop. To create a product only once even if the first
answer is lost, give the shop a key of your own (`key f"product-{p.sku}"`) when it accepts one.

### Webhooks

Without a block, through an HTTP connection an event is a `POST` of JSON to the connection's
`url` followed by the `path`:

```json
{"id": 41, "event": "OrderShipped", "tx": 1207, "created_at": "2026-11-27T10:14:03Z", "data": {"number": "A-1042"}}
```

`data` holds the event's fields as plain JSON:

| Value | In `data` |
|---|---|
| `Text`, `Email`, … | a string |
| `Int`, `Bool` | a number, `true` / `false` |
| `Decimal`, a percentage | a string, exact: `"2.50"`, `"0.22"` |
| `Date`, `DateTime` | `"2026-11-27"`, `"2026-11-27T10:14:03Z"` (UTC) |
| an amount, a quantity | `{"amount": "12.50", "currency": "EUR"}`, `{"quantity": "2", "unit": "kg"}` |
| a record | `{"entity": "Order", "id": 71}` |
| a list, a set | an array |
| an enum value | its name: `"Shipped"` |
| none | `null` |

The headers:

| Header | Value |
|---|---|
| `TypeRule-Event` | the event's name |
| `TypeRule-Delivery` | its `id` |
| `Idempotency-Key` | `typerule-<commit>-<id>` (the first 16 characters of the hash of the commit that emitted it, and its `id`): the same on every attempt of the same event, never the same for two events |
| `TypeRule-Signature` | with a `signing_secret`: `t=<unix seconds>,v1=<hex HMAC-SHA256 of "<t>.<body>">` |

A receiver checks the signature by computing the HMAC of the timestamp, a dot and the raw
body with the shared secret, comparing it in constant time, and refusing a timestamp more than
a few minutes old:

```python
import hmac, hashlib, time

def verify(secret: bytes, body: bytes, header: str) -> bool:
    parts = dict(p.split("=", 1) for p in header.split(","))
    t = parts["t"]
    if abs(time.time() - int(t)) > 300:
        return False
    expected = hmac.new(secret, f"{t}.".encode() + body, hashlib.sha256).hexdigest()
    return hmac.compare_digest(expected, parts["v1"])
```

### Emails

Through an SMTP connection an event is a plain-text email from the connection's `from` to the
event's `to`, with its `subject` and `body`.

### Reacting to the outcome

When a delivery ends, delivered or failed for good, the code can react to it in a transaction
of its own, as the system, with the cause `outbound:Event#id delivered` (or `failed`): the
outcome is then in the history like any other write.

```typerule
entity Order:
    number: Text
    note: Text?

event OrderPlaced(order: Order, number: Text)

on Order created as o:
    emit OrderPlaced(order=o, number=o.number)

outbound OrderPlaced via shop path "/orders"

on OrderPlaced delivered as d:
    d.event.order.note = f"sent: {d.status ?? 0} after {d.attempts} attempt(s)"

on OrderPlaced failed as f:
    f.event.order.note = f"not sent: {f.error}"
```

| In the reaction | Value |
|---|---|
| `d.event` | the event's fields, as they were emitted (`d.event.order`, `d.event.number`) |
| `d.reply` | with `reply T` on the outbound: the answer, read as a `T` (optional) |
| `d.at` | when the outcome came |
| `d.attempts` | the attempts made, this one included |
| `d.status` | the HTTP status or the SMTP reply code (optional) |
| `d.response` | the beginning of the answer (optional) |
| `d.body` | the answer, its first 64 KB as text (optional) |
| `d.header("Location")` | a header of the answer, by its name in any case (optional); `d.headers`, all of them as pairs |
| `d.idempotency_key` | the key it was sent with |
| `d.error_reply` | with `reply T else E`: an answer that is not a 2xx, read as an `E` (optional) |
| `f.error` | for `failed` and `held` only: why |

The event must have an `outbound`: `` `Orphan` has no `outbound`: nothing delivers it, so it is
never delivered or failed ``. A reaction that fails does not change the outcome (the receiver
got the event, or not): the error goes to the event's log (`typerule outbox log`), as a step
`reaction`.

An answer that waits for a person runs `on OrderPlaced held as h:`, with what `failed` has
([Answers that wait for a person](#answers-that-wait-for-a-person)).

An event that is not sent has reactions too: `on OrderPlaced expired as x:` (its `expires
after` passed) and `on OrderPlaced skipped as x:` (its `unless` held), with `x.event`, `x.at`,
`x.attempts` and `x.reason` (`expired: not sent within 1 day of its emit`, `unless
e.order.cancelled`), in a transaction with the cause `outbound:OrderPlaced#41 expired`.

A message rejected for good, as it came (not its record) or by its code (once `retry for` has
passed), runs `on OrderIn rejected as r:`: the place to tell someone, or to open a task for the
person who fixes it.

```typerule
on OrderIn rejected as r:
    let t = Task(title=f"Shop order not taken: {r.error}", detail=r.message, team=sales)
```

| In `r` | Value |
|---|---|
| `r.message` | the body, as it came |
| `r.key` | its key (else its hash) |
| `r.at` | when it came |
| `r.attempts` | the times its code ran |
| `r.error` | why it was rejected |

### Attempts and failures

| Answer | What happens |
|---|---|
| HTTP 2xx, SMTP accepted | delivered |
| HTTP 408, 429 or 5xx, a timeout, no connection, SMTP 4xx | tried again: after 30 s, then twice as long each time up to an hour, for a day; a 429 or 503 with `Retry-After` (in seconds) waits at least that long, up to an hour |
| HTTP 401 or 403 | tried again in the same way: the connection's credentials were refused, and a renewed token should not cost the events |
| a status of the connection's `hold_on` | held: it waits for a person, `on … held` runs |
| GraphQL `errors` (or those `errors at` names) in a 2xx, a SOAP Fault of the sender | failed for good (a cost limit, `THROTTLED`, or the receiver's Fault: tried again) |
| any other HTTP answer (a 4xx, a redirect: redirects are not followed), SMTP 5xx | failed for good |
| a day of failed attempts | failed for good |
| a value missing where the app runs (a variable the connection needs) | waits, without a time limit, until the configuration is fixed |

Each event has a state: `pending` (waiting for its next attempt), `delivered`, `failed` (for
good), `held` (for a person), `skipped` (by `unless`, or by hand with a reason), `expired` (`expires after`) or
`superseded` (`latest by`). Every attempt is written to the event's **log**
with the date and time, the connection, how long it took, the HTTP status or SMTP reply, the
error and the beginning of the answer; so is every `retry` and `skip`, with who asked and why.
The log is kept with the data (on TypeRule Cloud, in the bucket like any write) and never
changed:

```bash
typerule outbox list --state failed
typerule outbox log 41
typerule outbox retry 41                                  # failed or skipped: pending again
typerule outbox skip 42 --reason "the order was cancelled"
```

```text
#41  2026-11-27T10:14:05  attempt  pending     via shop  503  412 ms  shop.example.com answered 503: busy
#41  2026-11-27T10:14:36  attempt  pending     via shop  503  388 ms  shop.example.com answered 503: busy
#41  2026-11-27T10:15:41  attempt  delivered   via shop  200  97 ms
        {"ok":true}
```

([CLI](/reference/cli#events-typerule-outbox)). Delivery is **at least once**: if the
server stops between sending and recording the answer, the event is sent again with the same
`Idempotency-Key`, which the receiver should use to ignore what it has already seen.

The log of every step, of the events going out and of the messages coming in, is kept 90
days, then pruned. Another period:

```toml
[integrations]
log_days = 365
```

The events and messages themselves are kept for a term once they are closed: a message
received 90 days after it was handled (or skipped), an event 30 days after it was delivered.
What is pending, failed or rejected stays, until a person settles it; so does the latest of
each `latest by`. A message keeps a thin row (its key, hash and state) for another term, so
that the same message sent again is still known and not handled twice. Another term, for the
whole project or for one `inbound` or `outbound`:

```toml
[data]
inbox = "1 year"
outbox = "30 days, then archive"   # written to an archive in the store of files first
```

```typerule
inbound OrderIn via shop path "/orders" as m: ShopOrder:
    keep 10 years                   # or `keep forever`, `keep 30 days, then archive`
    …
```

An archive is a file of JSON lines, compressed, in the project's store of files
(`archive/messages-<when>.jsonl.gz`); the pruning waits while it cannot be written.

On TypeRule Cloud connections only reach public addresses: a name that resolves to a private,
loopback or link-local address (the clouds' metadata, `169.254.169.254`) is refused, and so
is a redirect. Previews and forks deliver nothing ([On TypeRule Cloud](#on-typerule-cloud)).

## `inbound`: messages in

A system that sends messages (a shop's webhooks, a cash register, a carrier's status updates)
reaches an `inbound`. Each message is kept raw, then handled by code in a transaction of its
own:

```toml
[vars]
SHOP_WEBHOOK_SECRET = { secret = true }

[connections.shop]
kind = "http"
url = "https://acme.myshopify.com/admin/api"
inbound_signature = "shopify"
inbound_secret = { var = "SHOP_WEBHOOK_SECRET" }
```

```typerule
record ShopOrder from json:
    id: Text
    number: Text at "name"
    total: Decimal at "total_price"

inbound OrderIn via shop path "/orders" as m: ShopOrder:
    key m.id
    if m.total < 0:
        fail "a negative total"
    let o = Order(number=m.number, total=m.total)
```

The shop sends to `POST https://<app>/in/shop/orders` (`/in/<connection>` and the inbound's
`path`). What happens to a message:

| Step | Rule |
|---|---|
| Who sent it | checked first, by the connection's `inbound_signature`; a message refused (a wrong signature, too large, no inbound at that path) never touches the data and is in the log |
| Kept | raw, with its hash, **before** it is handled; the sender gets its `202` only once it is kept where the durability rule wants it |
| Duplicates | a message whose `key` was received before is not kept again (`200` with `"duplicate": true`); the same key with another body is a conflict (`409`), in the log. Without `key`, the hash of the body tells two messages apart |
| Read | as its record (`ShopOrder`); one that does not fit is kept `rejected`, with the error, to be handled again by a deploy that reads it |
| Handled | the code after the policy lines, as in an action, in a transaction with the cause `inbound:OrderIn#12 handled`; one that fails (`fail`, a rule broken) is `rejected` with the error, and the next messages go on |
| Once | a message is handled once, even if the server stops between its transaction and writing it |

### Who sent it: `inbound_signature`

A message is taken only when it proves who sent it, the way its sender proves it. Most senders
are a **preset**: the connection names it, and the secret the sender gave (`inbound_secret`,
a secret variable):

| `inbound_signature` | What the sender adds |
|---|---|
| `typerule` | `TypeRule-Signature: t=…,v1=…` (TypeRule's own webhooks: [Webhooks](#webhooks)) |
| `stripe`, `qonto`, `tink`, `mailchimp` | `Stripe-Signature`, `X-Qonto-Signature`, `X-Tink-Signature`, `X-Mailchimp-Signature`: `t=<seconds>,v1=<hex HMAC-SHA256 of "<t>.<body>">` |
| `hmac` | `X-Signature: <hex HMAC-SHA256 of the body>` (`sha256=` in front is accepted); the generic HMAC, shaped by the keys below |
| `shopify` | `X-Shopify-Hmac-Sha256: <base64 HMAC-SHA256 of the body>`; the delivery's id `X-Shopify-Webhook-Id` |
| `github`, `meta` | `X-Hub-Signature-256: sha256=<hex>` (`meta`: also WhatsApp; with `inbound_verify_token`, its handshake) |
| `standard-webhooks` | `webhook-signature: v1,<base64>` of `"<webhook-id>.<webhook-timestamp>.<body>"`, the secret `whsec_…` (Svix: Etsy, Pleo, Make) |
| `slack` | `X-Slack-Signature: v0=<hex>` of `"v0:<X-Slack-Request-Timestamp>:<body>"`; its handshake |
| `hubspot` | `X-HubSpot-Signature-v3: <base64>` of method, url, body and `X-HubSpot-Request-Timestamp` (milliseconds) |
| `zendesk` | `X-Zendesk-Webhook-Signature: <base64>` of `X-Zendesk-Webhook-Signature-Timestamp` and the body |
| `revolut` | `Revolut-Signature: v1=<hex>` of `"v1.<Revolut-Request-Timestamp>.<body>"` |
| `personio` | `X-Personio-Webhook-Signature: <hex>,<hex>` of `"<X-Personio-Webhook-Timestamp>.<body>"` (ISO 8601), any of them |
| `klaviyo` | `Klaviyo-Signature: <hex>` of the body followed by `Klaviyo-Timestamp` |
| `deel` | `x-deel-signature: <hex>` of `"POST<body>"` |
| `woocommerce` | `X-WC-Webhook-Signature: <base64>`; its ping; the delivery's id `X-WC-Webhook-Delivery-ID` |
| `docusign` | `X-DocuSign-Signature-1`, `-2`, …: `<base64>`, any of them |
| `xero`, `quickbooks`, `fedex`, `inpost` | `x-xero-signature`, `intuit-signature`, `fdx-signature`, `x-inpost-signature`: `<base64 HMAC-SHA256 of the body>` (`xero` answers with empty bodies, and its "intent to receive" with 200 or 401) |
| `gocardless`, `klarna`, `sendcloud`, `dropbox` | `Webhook-Signature`, `Klarna-Signature`, `Sendcloud-Signature`, `X-Dropbox-Signature`: `<hex HMAC-SHA256 of the body>` (`gocardless` refuses with `498`; `dropbox` answers its challenge) |
| `mollie`, `yousign` | `X-Mollie-Signature`, `x-yousign-signature-256`: `sha256=<hex>` |
| `intercom` | `X-Hub-Signature: sha1=<hex HMAC-SHA1>`; its `HEAD` |
| `cassa-in-cloud` | `X-CN-Signature: <hex HMAC-SHA1 of the body>` |
| `lightspeed` | `X-Signature: signature=<hex>,algorithm=HMAC-SHA256` |
| `scalapay` | `x-scalapay-hmac-v1: <hex>` of `"v1:<x-scalapay-timestamp>:<the body as JSON.stringify writes it>"` |
| `twilio` | `X-Twilio-Signature: <base64 HMAC-SHA1>` of the url and the form's parameters sorted by name (a JSON body: through `bodySHA256` of the url); the secret is the Auth Token |
| `adyen` | each item of the batch signed in `additionalData.hmacSignature` (its fields joined by `:`, HMAC-SHA256 with the hex key); every item must be; answered `[accepted]` |
| `wise` | `X-Signature-SHA256: <base64 RSA-SHA256 of the body>`, with `inbound_public_key` |
| `paypal` | PayPal's certificate signs `"<transmission id>\|<time>\|<inbound_webhook_id>\|<CRC-32 of the body>"`; the certificate is fetched from `paypal-cert-url` only when it is an `https://` address of `paypal.com`, and kept a day |
| `ebay` | `X-EBAY-SIGNATURE`: ECDSA of the body; the key of its `kid` is asked of eBay's API (`/commerce/notification/v1/public_key/<kid>` on the host of the connection's `url`) with the connection's credentials, and kept |
| `soldo` | `X-Soldo-Fingerprint-Signature`: RSA-SHA512 of `X-Soldo-Fingerprint`, the hex SHA-512 of the body's fields named by `X-Soldo-Fingerprint-Order` and of the fingerprint token (`inbound_secret`); with `inbound_public_key` |

`inbound_secret_previous` is also accepted while the sender switches to a new secret;
`inbound_max_kb` is the largest body (1024 when not given). A timestamp signed more than five
minutes from now is refused: a message recorded and sent again later is not taken.

**A signature of one's own.** A preset, `hmac` above all, is completed or changed by these keys:

| Key | Meaning |
|---|---|
| `inbound_signature_header` | the header (`X-Signature`); a `*` at its end, headers numbered from 1, any of which may match (`X-DocuSign-Signature-*`) |
| `inbound_signature_algorithm` | `"sha256"` (when not given), `"sha1"`, `"sha512"` |
| `inbound_signature_encoding` | `"hex"` or `"base64"` |
| `inbound_signature_prefix` | text before the value (`"sha256="`, `"v0="`), taken off when there |
| `inbound_signature_format` | `"plain"` (the header is the signature), `"pairs"` (`t=…,v1=…` or `v1,<sig> v1,<sig>`: the signatures are the parts named `inbound_signature_key`, `v1` when not given; `t` is the time), `"list"` (signatures separated by `,` or spaces). A header sent twice is two signatures; any one that matches is enough |
| `inbound_signed` | what is signed, `"{body}"` when not given: `{body}` (the raw bytes), `{json}` (the body as `JSON.stringify` writes it), `{timestamp}` (as it came), `{method}`, `{url}` (the address the sender used, query included), `{decoded_url}` (HubSpot's: `:/?@!$'()*,;` decoded), `{path}`, `{header:Name}`, `{id}` (the delivery's id). `"v0:{timestamp}:{body}"`, `"{timestamp}.{body}"`, `"{method}{url}{body}{timestamp}"` |
| `inbound_timestamp_header` | the header with the time signed (else `t=` of the pairs): seconds, milliseconds, ISO 8601 or an HTTP date |
| `inbound_tolerance` | how far from now that time may be: `"5m"` when not given (`"10m"`, `"300s"`) |
| `inbound_secret_encoding` | how the secret is written: `"text"` (when not given), `"hex"` (Adyen's key), `"base64"`, `"whsec"` (`whsec_` and base64) |
| `inbound_id_header` | the header with the delivery's unique id (`X-Shopify-Webhook-Id`, `webhook-id`): `{id}`, and the key of an inbound that writes none ([below](#headers-and-the-deliverys-id)) |
| `inbound_url` | the address the sender was given for the connection (`"https://acme.example.com/in/shop"`), when a proxy in between changes it: what `{url}` is (else this server's address as the request reached it, `X-Forwarded-Proto` and `Host`) |

```toml
[connections.cash]
kind = "http"
url = "https://cash.example.com/api"
inbound_signature = "hmac"
inbound_signature_header = "X-Cash-Signature"
inbound_signature_encoding = "base64"
inbound_signed = "{timestamp}.{body}"
inbound_timestamp_header = "X-Cash-Timestamp"
inbound_secret = { var = "CASH_HOOK_SECRET" }
```

**A private key's signature.** `inbound_signature = "rsa-sha256"`, `"rsa-pss-sha256"`,
`"ecdsa-p256-sha256"` or `"ed25519"`: the same keys say where the signature is and what is
signed (base64 in `X-Signature`, of the body, when not said), and `inbound_public_key` is the
sender's public key, PEM (a public key or a certificate), written here or in a variable: it is
not a secret.

**A JSON Web Token.** `inbound_signature = "jwt"`: `Authorization: Bearer <token>` (another
header with `inbound_signature_header`), signed RS256, PS256, ES256, ES384 or EdDSA by
`inbound_public_key`, or by the sender's keys at `inbound_jwks_url` (an `https://` address
written here: fetched, kept a day, fetched again for a key it does not hold, at most once a
minute). Its `exp` must be there and not past, its `nbf` reached; `inbound_jwt_issuer` and
`inbound_jwt_audience`, when given, are its `iss` and one of its `aud`; `inbound_jwt_claims`, other
claims it must have, each with its text (`{ email = "push@acme.iam.gserviceaccount.com" }`).
Fatture in Cloud (ES256, its public key), Microsoft's Bot Framework, Google Pub/Sub's push
(OIDC: [below](#google-pubsub-gmail-merchant-center)).

**A token it asked first.** `inbound_signature = "oauth2"`: the sender asks this app for a
token, with the client id and secret it was given, then sends it with each message
([below](#a-token-asked-first-oauth2)).

**The secret as it is.** Some senders send the secret itself:

| `inbound_signature` | Where, with `inbound_secret` |
|---|---|
| `token` | `Authorization: Bearer <the secret>` |
| `header` | the header `inbound_secret_header` (`"X-Api-Key"` when not given) is the secret (Packlink, Factorial, UPS…) |
| `query` | the query parameter `inbound_secret_param` (`"token"`) is the secret (a secret in the url: Dynamics' `?code=`); it is taken out of what is kept |
| `basic` | HTTP basic authentication: `inbound_user` and the secret as password (Pipedrive, ShippyPro) |
| `field` | a field of the JSON body, `inbound_secret_field`: a path (`"apiKey"`, `"meta.token"`), `[]` for each item of a list, all of which must have it (`"value[].clientState"`: Microsoft Graph's notifications) |
| `none` | nothing |

`none` takes any message: the code must check each one with the sender (fetch the payment by
its id: Satispay's callbacks, Mollie's classic `id=tr_…`, SumUp's). Where events go out (in
production) it is refused unless the connection says `inbound_unsigned = true`, so that it is a
choice written down.

**What cannot be checked here.** Some senders prove themselves where TypeRule does not see it:
Salesforce's Outbound Messages and the SdI by a client certificate (mutual TLS, on the proxy
in front) and by what they carry (the `OrganizationId`: check it in the code); SAP Concur by
mutual TLS; Satispay's callbacks not at all (a `GET` with the payment's id: `none`, then the
code reads the payment from Satispay). Otherwise, a secret in the address given to the sender
(`query`) and a call back to the sender in the code.

### Handshakes

Some senders ask something before they send messages. A handshake is answered at once and never
kept; the preset gives its own (`slack`, `meta` with `inbound_verify_token`, `dropbox`,
`intercom`, `mailchimp`, `woocommerce`, `xero`), `inbound_handshake` another:

| `inbound_handshake` | The request, and the answer |
|---|---|
| `meta` | `GET ?hub.mode=subscribe&hub.verify_token=…&hub.challenge=…`: the challenge, as text, when the token is `inbound_verify_token` (else `403`) |
| `slack` | a signed `{"type": "url_verification", "challenge": …}`: `{"challenge": …}` |
| `graph` | `?validationToken=…` (Microsoft Graph): the token, decoded, as text |
| `dropbox`, `adobe` | `GET ?challenge=…`: the challenge, as text |
| `ebay` | `GET ?challenge_code=…`: `{"challengeResponse": <hex SHA-256 of the code, inbound_verify_token and the url>}` |
| `intercom` | `HEAD`: `200` |
| `mailchimp` | a `GET` without query: `200` |
| `woocommerce` | the ping, `webhook_id=…`: `200` |
| `google` | `X-Goog-Resource-State: sync`: `200` |
| `fatture-in-cloud` | a signed request with `x-fic-verification-challenge` (a header or the query): `{"verification": …}` |
| `xero` | a signed batch without events ("intent to receive"): `200`, empty (a wrong signature: `401`) |
| `echo:<parameter>` | a request with that query parameter: its value, as text |

What is echoed is sent as `text/plain` with `X-Content-Type-Options: nosniff`.

### A token asked first: `oauth2`

Some senders do not sign what they send: they ask the receiver for a token, as an OAuth2 client
with the id and secret the receiver gave them (the *client credentials* grant), and send it as
`Authorization: Bearer <token>` with each message. UPS's Track Alert, Amazon Shipping, and
EventBridge's API destinations (any AWS event to an address) do so. The app is then the
token's server:

```toml
[vars]
UPS_HOOK_SECRET = { secret = true }

[connections.ups_alerts]
kind = "http"
url = "https://onlinetools.ups.com"
inbound_signature = "oauth2"
inbound_client_id = "typerule-ups"            # not a secret: the client's name
inbound_secret = { var = "UPS_HOOK_SECRET" }  # its secret, given to UPS
```

```typerule
record TrackAlert from json:
    number: Text at "trackingNumber"
    status: Text at "activityStatus.code"
    date: Text at "gmtActivityDate"
    time: Text at "gmtActivityTime"

inbound TrackingFromUps via ups_alerts path "/track" as m: TrackAlert:
    key f"{m.number} {m.date} {m.time} {m.status}"
    let s = Shipment.where(x => x.tracking == m.number).first() ?? fail "unknown tracking number"
    s.status = m.status
```

| The sender is told | Here |
|---|---|
| the token url | `https://<app>/in/ups_alerts/oauth/token` |
| the client id, the client secret | `inbound_client_id`, the value of `inbound_secret` |
| the grant, how it proves itself | `client_credentials`; basic authentication or the form, both taken |
| where the messages go | `https://<app>/in/ups_alerts/track` (`/in/<connection>` and the inbound's `path`) |

| Rule | Detail |
|---|---|
| The token url | `POST` with `grant_type=client_credentials`, the client's id and secret as basic authentication (as written, or encoded as RFC 6749 asks) or as `client_id` and `client_secret` in the form; answered `{"access_token": …, "token_type": "Bearer", "expires_in": 300}`, `Cache-Control: no-store` |
| Refused | a wrong id or secret `401 {"error": "invalid_client"}`, another grant `400 {"error": "unsupported_grant_type"}`; in the log, never the secret |
| The token | holds five minutes, for this connection's client; signed with the secret (HMAC-SHA256), so nothing is kept and a new secret ends the tokens of the old one (`inbound_secret_previous` is accepted meanwhile) |
| A message | taken with a token issued here and not expired, refused like any unproved sender (`401`) otherwise |

### What comes in, what is answered

A message is read as its record: a body `from json`, `from xml`, `from form`
(`application/x-www-form-urlencoded`: Twilio, Mollie's `id=…`, Mailchimp) or `from multipart`
(`multipart/form-data`: a program that uploads a file, Danea Easyfatt's catalogue; its files
kept in the store of files, the fields naming them). A `GET` with a query to an inbound's path
is a message too (a sender that calls back with a `GET`): its query is read as the record,
`from form` as it is, `from json` as an object of texts.

A SOAP message (Salesforce's Outbound Messages, the SdI calling an intermediary) is read in its
Body: the record `from xml` is the element inside it (unless its `root` is the `Envelope`
itself), and `inbound_reply` answers with the envelope the sender wants:

```toml
[connections.salesforce]
kind = "http"
url = "https://acme.my.salesforce.com"
inbound_signature = "query"                    # a secret in the address given to Salesforce
inbound_secret_param = "key"
inbound_secret = { var = "SF_OUTBOUND_KEY" }
inbound_reply = "<soapenv:Envelope xmlns:soapenv=\"http://schemas.xmlsoap.org/soap/envelope/\"><soapenv:Body><notificationsResponse xmlns=\"http://soap.sforce.com/2005/09/outbound\"><Ack>true</Ack></notificationsResponse></soapenv:Body></soapenv:Envelope>"
inbound_reply_type = "text/xml"
```

```typerule
record SfAccount from xml:
    ns sf "urn:sobject.enterprise.soap.sforce.com"
    id: Text at "sf:Id"
    name: Text at "sf:Name"

record SfNotifications from xml(root="o:notifications"):
    ns o "http://soap.sforce.com/2005/09/outbound"
    organization: Text at "o:OrganizationId"
    accounts: [SfAccount] at "o:Notification/o:sObject"

inbound AccountsFromSalesforce via salesforce path "/accounts" as m: SfNotifications:
    if m.organization != env.SF_ORGANIZATION_ID:
        fail "another organization"
    for a in m.accounts:
        let c = Customer.where(x => x.salesforce_id == a.id).first() ?? Customer(salesforce_id=a.id, name=a.name)
        c.name = a.name
```

The sender gets `202` and `{"id": …}` (`200` for a duplicate). A sender that wants another
answer has it with `inbound_reply`, sent with `200` for every message kept: `"[accepted]"`
(Adyen), a SOAP `Ack` (Salesforce); `inbound_reply_type` is its media type (`text/xml` for a body
that starts with `<`, else `text/plain`, when not given). A sender that is not proved gets `401`,
or `inbound_refused_status` (GoCardless wants `498`, Tink `412`); with `inbound_reply`, its
refusals have an empty body.

### Headers and the delivery's id

In an `inbound` and in an `endpoint`, `header("Name")` is a header of the request, a `Text?`
(none when it was not sent), in `key`, `ordered by`, `latest by` and in the code:

```typerule
inbound OrderIn via shop path "/orders" as m: ShopOrder:
    key header("X-Shopify-Webhook-Id") ?? m.id
    let o = Order(number=m.number, total=m.total, shop=header("X-Shopify-Shop-Domain"))
```

A key made of a header is the id of a delivery: the same key with another body is the message
sent again (a new timestamp in it), a duplicate, not a conflict. With `inbound_id_header` (or a
preset that has one: `shopify`, `github`, `standard-webhooks`, `woocommerce`, `klaviyo`,
`inpost`, `wise`) and no `key` written, that header is the key.

A message is kept with its headers, so that it is handled again as it came (`typerule inbox
retry`, a replay): all of them but its credentials, never kept: `Authorization`, cookies, the
signature's header and any header whose name says signature, secret, token, password or API
key.

### Asked back: `fetch`

Some senders say only what changed, not what it is: Mollie's classic webhook is `id=tr_…`,
SumUp's, Satispay's, BigCommerce's, Dropbox's and Microsoft Graph's notifications name the
object. `fetch` lines, after `key`, ask the sender for it through the inbound's connection
(its url, its authentication) before the code runs:

```toml
[connections.mollie]
kind = "http"
url = "https://api.mollie.com"
bearer = { var = "MOLLIE_KEY" }
inbound_signature = "none"                # the payment is asked of Mollie: what it says is true
inbound_unsigned = true
```

```typerule
record MollieHook from form:
    id: Text

record MolliePayment from json:
    id: Text
    status: Text
    order: Text? at "metadata.order"

inbound PaymentFromMollie via mollie path "/payments" as m: MollieHook:
    key m.id
    fetch f"/v2/payments/{m.id}" as p: MolliePayment?
    if let pay = p:
        let n = Payment(mollie_id=pay.id, status=pay.status)
```

| Rule | Detail |
|---|---|
| The request | a `GET` of the path (text, made of the message and the lines before it) on the connection's url, or an address under it or under its `allow_urls` (Etsy's `resource_url`), with its authentication |
| Another connection | `fetch via gmail "/users/me/history?…" as h: History` asks that connection (an HTTP one) instead, with its url and sign-in: a message that says only what changed, fetched from the API that knows (a queue's message, a webhook of one system about another's data) |
| In order | several lines ask one after the other: a later path may use what an earlier one got |
| The answer | read as the line's record (`from json` or `from xml`, its files kept), bound for the lines after it and the code; with `T?`, a `404` is none, else it fails the message |
| A failure | (no answer, a `5xx`, a `404` of a `T`) fails the message as its code would: tried again as `retry for` says, else `rejected` |
| Kept | what each line got is kept with the message: `typerule inbox retry`, a replay and a test handle it with the same answers, without asking again |
| Where | asked only where the app delivers its events (production on TypeRule Cloud, `typerule dev` with its values); elsewhere the message waits |

A test gives what each line gets back: `receive PaymentFromMollie "id=tr_1" with p = file
"tests/payloads/tr_1.json"` ([Testing](/reference/testing#integrations)).

### The policy of an inbound

Lines after `key`, before the code, say how its messages are handled when they do not come
as the code expects:

```typerule
inbound StockIn via shop path "/inventory" as m: ShopStock:
    latest by m.sku using m.updated_at       # an older update arriving late is dropped
    retry for 1 hour                         # a product not here yet: tried again meanwhile
    backoff 30 seconds .. 5 minutes
    let p = Product.where(x => x.sku == m.sku).first() ?? fail "unknown sku"
    p.stock = m.available

inbound MovesIn via pos path "/moves" as m: PosMove:
    key m.id
    ordered by m.register                    # each register's moves one at a time, in order
    let r = Register.where(x => x.code == m.register).first() ?? fail "unknown register"
    r.record(m.amount)
```

| Line | Effect |
|---|---|
| `retry for D` | a message whose code fails is tried again, until `D` after it came; then `rejected` (`… (tried for 1 hour)`). It stays `received` meanwhile, each try in its log |
| `backoff A .. B` | the waits between those tries: `A`, doubled each time up to `B` (30 seconds .. 1 hour when not said) |
| `ordered by K` | one at a time per value of `K`, in the order received: a message waiting to be tried again, or rejected, holds back the next ones of its value (not the others) until it is done, retried or skipped |
| `latest by K using T` | a message whose `T` is not newer than that of one of the same `K` already handled is `superseded`, not handled: a stock, a price, a status sent out of order. `T` is an instant, a date, a number or a text that sorts |

Without `ordered by`, the messages are handled in the order received, and one that fails does
not hold back the others. `ordered by` and `latest by` are read when the message comes, from
its record; an inbound has one or the other.

The messages, their states (`received`, `done`, `rejected`, `skipped`, `superseded`) and the
log of each, with the same commands as the outbox:

```bash
typerule inbox list --state rejected
typerule inbox log 12
typerule inbox retry 12                     # handled again by the code deployed now
typerule inbox replay 12 --dry-run          # what the code of now would do with it, nothing written
typerule inbox skip 13 --reason "a test order from the shop"
```

### Pulled instead of sent

An API that sends nothing is asked, at intervals, for what changed since the last time:

```typerule
record ShopOrders from json:
    orders: [ShopOrder]

inbound OrderPulled via shop as m: ShopOrder:
    pull "/orders.json?updated_at_min={cursor}" every 5 minutes
    items ShopOrders.orders
    cursor m.updated_at
    key m.id
    let o = Order(number=m.number, total=m.total)
```

| Line | Effect |
|---|---|
| `pull "path" every D` | a `GET` of the connection's url and `path` every `D` (a minute at least), with the connection's authentication; `{cursor}` in the path is replaced by the cursor (empty the first time), encoded for a url |
| `items Page.field` | the answer is a `Page` and its `field` (a list of the inbound's record) holds the messages; without it the answer is that list |
| `cursor m.field` | of each message; the largest becomes the cursor, kept with the messages in one write, so that the next pull starts there. Ask for `>=` rather than `>`: what is seen twice is a duplicate of its `key`, what falls between two pulls is not lost |

### Pages

An answer that holds one page of what changed says where the next is; `next` follows the
pages until there are none, one after the other, in the same pull:

| Line | The next page | The last |
|---|---|---|
| `next link` | the address of the answer's `Link: <…>; rel="next"` (GitHub, Shopify's REST) | no `rel="next"` |
| `next page` | `{page}` in the path, from 1 (`next page 0`: from 0) | a page without messages |
| `next offset 100` | `{offset}` in the path, from 0, by 100; `{limit}` is 100 | a page with fewer than 100 |
| `next Page.next_cursor` | the value of the answer at that field (`Text?` or `Int?`, by its `at`): `{page}` in the path, empty the first time, or the address of the next page itself when it is one (`@odata.nextLink`, HubSpot's `paging.next.link`, Salesforce's `nextRecordsUrl` from `/`) | none or empty |
| `next m.id` | the value of the last message of the page, in `{page}` (Stripe's `starting_after`, Lightspeed's `after`) | a page without messages |
| `next offset 100 from 1` | the same as `next offset 100`, the first position 1 (QuickBooks' `STARTPOSITION`) | |
| `… while Page.has_more` | (with any of them) | a page whose `Bool` field is not true (Stripe's `has_more`, `pageInfo.hasNextPage`) |

A field of a page may be found by what an item of a list says: `next: Text? at
"links[rel=next].href"` is the `href` of the item of `links` whose `rel` is `next` (PayPal's and
HAL's links). A key with dots of its own is found whole: `at "@odata.nextLink"`.

**The cursor of the page.** `cursor Page.field` (`Text?` or `Int?`) takes the cursor from the
answer, not from its messages: what the last page says is where the next pull starts, its first
page asked with it in `{page}`, or at it when it is an address. Microsoft Graph's delta
(`@odata.deltaLink`), Drive's changes (`newStartPageToken`), Dropbox's folders (`cursor`):

```typerule
record DriveChanges from json:
    changes: [DriveChange]
    next: Text? at "nextPageToken"
    start: Text? at "newStartPageToken"

inbound ChangesFromDrive via drive as m: DriveChange:
    pull "/changes?pageToken={page}" every 5 minutes
    items DriveChanges.changes
    next DriveChanges.next
    cursor DriveChanges.start
    key m.id
    let c = Change(file=m.file_id)
```

**A body.** `pull post "/search" with "{…}" every D` posts the JSON, its `{cursor}`, `{page}`,
`{offset}` and `{limit}` filled (written as JSON text inside their quotes; a place quoted whole
and empty is `null`): HubSpot's searches, Google Ads' `search`. `else "/first" with "{…}"` is
the request when there is no cursor nor page yet: Dropbox's `list_folder` before
`list_folder/continue`.

```typerule
inbound FilesFromDropbox via dropbox as m: DropboxEntry:
    pull post "/files/list_folder/continue" with "{\"cursor\": \"{page}\"}" else "/files/list_folder" with "{\"path\": \"\", \"recursive\": true}" every 5 minutes
    items DropboxFolder.entries
    next DropboxFolder.cursor while DropboxFolder.has_more
    cursor DropboxFolder.cursor
    key m.id
    let f = StoredFile(path=m.path)
```

```typerule
record Invoices from json:
    data: [XeroInvoice] at "Invoices"

inbound InvoicesFromXero via xero as m: XeroInvoice:
    pull "/Invoices?where=UpdatedDateUTC>={cursor}&page={page}" every 15 minutes
    items Invoices.data
    next page
    cursor m.updated
    key m.id
    let i = Bill(number=m.number)
```

Every page of a pull asks from the same `{cursor}`: the cursor moves once the last page is
read. A pull reads at most 50 pages; one with more keeps where it stopped and goes on at once,
from there. A page that fails fails the pull, which starts again from its cursor (what was read
twice is a duplicate of its `key`). An address of a next page must be on the connection's
host. Through an agent, only the pages of a path (`page`, `offset`, a token in `{page}`).

**GraphQL.** `pull graphql "query(…) { … }" every 15 minutes` posts the query to the
connection's url with the variables `cursor` (the cursor) and `page` (the page: the token of
`next Page.field`, the number of `next page`; `offset` and `limit` for `next offset`); the
messages are in `data` (`items Page.field`, with its `at`), and `errors` fail the pull:

```typerule
record ShopOrders from json:
    orders: [ShopOrder] at "data.orders.nodes"
    end: Text? at "data.orders.pageInfo.endCursor"
    more: Bool at "data.orders.pageInfo.hasNextPage"

inbound OrdersFromShop via shop as m: ShopOrder:
    pull graphql "query($page: String) { orders(first: 100, after: $page) { nodes { id name } pageInfo { hasNextPage endCursor } } }" every 15 minutes
    items ShopOrders.orders
    next ShopOrders.end while ShopOrders.more
    key m.id
    let o = Order(number=m.name)
```

Each message pulled is kept and handled as one sent in: the same states, duplicates, log
and commands. A pull that fails (no answer, not a 2xx, not JSON) is tried again within five
minutes, or after its `Retry-After`; the error is in the log of message 0 of the inbound. Pulls
run only where the app delivers its events (production on TypeRule Cloud), and a sleeping app is
woken for the one due. A pull can sit next to webhooks on the same inbound (`path`), to catch
what a webhook missed.

A connection is pulled by as many inbounds as it has things to pull, each its own path, table,
files or mailbox. Two inbounds that pull the same one of a connection, or take the messages
sent to the same path, are an error.

### Queues and streams

Some providers call no address: they put their events in a queue or a stream of a cloud
(Amazon's, Azure's, Google's, Salesforce's own), and the app takes them from there. The
connection says which kind (`queue`), with the credentials of that cloud; the inbound's `pull`
names the queue:

| `queue` | What | `pull "…"` names | The connection's credentials |
|---|---|---|---|
| `"sqs"` | Amazon SQS (its JSON protocol) | the path of the queue's url, `/<account>/<queue>` | `aws_…`, `aws_service = "sqs"` |
| `"service-bus"` | Azure Service Bus (REST) | a queue, `/<queue>`, or a topic's subscription, `/<topic>/subscriptions/<name>` | `azure_sas_…` (a policy that may listen), or OAuth2 |
| `"pubsub"` | Google Cloud Pub/Sub, a subscription pulled | `/projects/<project>/subscriptions/<name>` | OAuth2 `jwt_bearer`: a service account |
| `"cometd"` | Salesforce's Streaming API (CometD) | a channel: `/event/<Event>__e`, `/data/<Object>ChangeEvent`, `/data/ChangeEvents`; `?replay=-2` after it: the first time, every event the stream keeps | OAuth2, the url `{oauth2.instance_url}/cometd/<version>` |

Each message is kept and handled like one sent in: the same key, duplicates, policy, states,
log, commands, replays and tests.

| Rule | Detail |
|---|---|
| A round | at each `every` (a minute at least): a batch at a time (SQS 10, Service Bus 10 one by one, Pub/Sub 100, a stream the events of each connect) until the queue has no more, up to 100 messages; a round that took 100 lets the next one start at once |
| Kept, then removed | each batch is kept in the inbox, where the durability rule wants it, and only then deleted (SQS's `DeleteMessageBatch`), completed (Service Bus: taken with peek-lock, its lock deleted) or acknowledged (Pub/Sub's `:acknowledge`). A stream is not acknowledged: the replay id of its last event is the cursor, kept with the events in the same write, and the next round subscribes from it, after a restart too |
| At least once | a message the queue gives again (its deletion lost, its lock or deadline expired, a stop between keeping and deleting it) is a duplicate of its key, not handled again. Without `key`, the key is the queue's id of the message |
| Waiting | a receive waits a few seconds for messages when there are none (SQS's `WaitTimeSeconds`, Service Bus's `timeout`, a connect's `advice.timeout`), never longer: no connection stays open between rounds, so an app with nothing to do sleeps, and is woken for its next round like a pull. Choose `every` for how soon an event must be handled |
| Failures | a round that fails (no answer, a refusal) is in the log of message 0 and made again within five minutes; messages kept but not deleted are said there too, and come again as duplicates. A replay id older than what the stream keeps (three days) is said, and the round goes on from what it keeps |
| Where | only where the app delivers its events (production on TypeRule Cloud), by the server: not through an agent. A connection with `queue` is only pulled: the messages of a provider that also pushes come through another connection. `fetch` asks another connection: `fetch via <connection>` |

**The document of a message.** Every queue's message is read as the same JSON document, with
a record `from json` that declares what it uses:

```json
{
  "id": "6f1c2a9e-…",
  "body": {"NotificationType": "ORDER_CHANGE", "Payload": {"OrderChangeNotification": {"AmazonOrderId": "402-…"}}},
  "attributes": {"marketplace": "IT"},
  "sent_at": "2026-12-03T10:00:00Z"
}
```

| Key | Value |
|---|---|
| `id` | the queue's id of the message: SQS's `MessageId`, Service Bus's `MessageId`, Pub/Sub's `messageId`, a stream's replay id |
| `body` | the message: JSON when it is an object or a list, else text (base64 when it is not UTF-8). Pub/Sub's `data` is decoded from base64 first; an SNS notification's `Message` that is JSON is read as JSON too (`body.Message.…`), so a queue fed by SNS reads like one fed directly. A stream's event is its `payload` |
| `attributes` | texts: SQS's message attributes; Service Bus's `Label`, `CorrelationId`, `SessionId`, `To`, `ReplyTo`, `SequenceNumber` and its custom properties (their names in lower case); Pub/Sub's attributes; a stream's `channel`, `replay_id` and `event_uuid` |
| `sent_at` | when the queue got it, an instant in UTC (SQS's `SentTimestamp`, Service Bus's `EnqueuedTimeUtc`, Pub/Sub's `publishTime`, an event's `CreatedDate` or its change's `commitTimestamp`) |

Nothing that changes when the queue gives a message again (a receipt, a lock, a count of
deliveries) is in it: the same message is the same document.

#### Amazon SQS: SP-API notifications, EventBridge

```toml
[vars]
AWS_KEY_ID = { secret = true }
AWS_SECRET = { secret = true }

[connections.amazon_events]
kind = "http"
url = "https://sqs.eu-west-1.amazonaws.com"
queue = "sqs"
aws_region = "eu-west-1"
aws_service = "sqs"
aws_access_key_id = { var = "AWS_KEY_ID" }
aws_secret_access_key = { var = "AWS_SECRET" }
```

```typerule
record SpNotification from json:
    id: Text
    kind: Text at "body.NotificationType"
    order: Text? at "body.Payload.OrderChangeNotification.AmazonOrderId"
    status: Text? at "body.Payload.OrderChangeNotification.Summary.OrderStatus"

inbound OrdersFromAmazon via amazon_events as m: SpNotification:
    pull "/123456789012/sp-notifications" every 1 minute
    if m.kind == "ORDER_CHANGE":
        let id = m.order ?? fail "an order change without its order"
        let o = AmazonOrder.where(x => x.amazon_id == id).first() ?? AmazonOrder(amazon_id=id)
        o.status = m.status ?? o.status
```

The Selling Partner API sends its notifications to a queue of yours: create the queue, allow
SP-API's account to send to it (`sqs:SendMessage`, as Amazon's guide says), then
`createDestination` with the queue's ARN and `createSubscription` for each type of notification.
An EventBridge rule whose target is a queue puts the event itself in the body (`body.detail.…`).
The key of `aws_access_key_id` needs `sqs:ReceiveMessage` and `sqs:DeleteMessage` on the queue,
nothing else.

#### Azure Service Bus: Dynamics 365

```toml
[vars]
SERVICE_BUS_KEY = { secret = true }

[connections.dynamics_events]
kind = "http"
url = "https://acme.servicebus.windows.net"
queue = "service-bus"
azure_sas_key_name = "typerule-listen"
azure_sas_key = { var = "SERVICE_BUS_KEY" }
```

```typerule
record DataverseEvent from json:
    id: Text
    message: Text at "body.MessageName"
    table: Text at "body.PrimaryEntityName"
    row: Text at "body.PrimaryEntityId"

inbound ChangesFromDynamics via dynamics_events as m: DataverseEvent:
    pull "/dataverse/subscriptions/typerule" every 1 minute
    ordered by m.row
    if m.table == "account":
        let c = Customer.where(x => x.dynamics_id == m.row).first() ?? Customer(dynamics_id=m.row)
        c.last_change = m.message
```

Dynamics 365 sends to Service Bus through a *service endpoint* (registered with the Plug-in
Registration Tool, a step for each message and table): a queue or a topic, with the message
format **JSON** (its `RemoteExecutionContext`). The policy of `azure_sas_key_name` needs only
*Listen*, on the queue or the topic. A message is taken with peek-lock and completed once
kept; one whose lock expires meanwhile is given again, a duplicate.

#### Google Pub/Sub: Gmail, Merchant Center

```toml
[vars]
GOOGLE_SA_KEY = { secret = true }

[connections.gmail]
kind = "http"
url = "https://gmail.googleapis.com/gmail/v1"
oauth2_grant = "jwt_bearer"
oauth2_token_url = "https://oauth2.googleapis.com/token"
oauth2_assertion_key = { var = "GOOGLE_SA_KEY" }
oauth2_assertion_issuer = "typerule@acme.iam.gserviceaccount.com"
oauth2_assertion_subject = "orders@acme.example"
scope = "https://www.googleapis.com/auth/gmail.readonly"

[connections.google_events]
kind = "http"
url = "https://pubsub.googleapis.com/v1"
queue = "pubsub"
oauth2_grant = "jwt_bearer"
oauth2_token_url = "https://oauth2.googleapis.com/token"
oauth2_assertion_key = { var = "GOOGLE_SA_KEY" }
oauth2_assertion_issuer = "typerule@acme.iam.gserviceaccount.com"
scope = "https://www.googleapis.com/auth/pubsub"
```

```typerule
record GmailChange from json:
    id: Text
    address: Text at "body.emailAddress"
    history: Int at "body.historyId"

record GmailMessageRef from json:
    id: Text

record GmailRecent from json:
    messages: [GmailMessageRef]

inbound MailboxChanged via google_events as m: GmailChange:
    pull "/projects/acme/subscriptions/gmail-changes" every 1 minute
    latest by m.address using m.history
    fetch via gmail "/users/me/messages?q=in:inbox%20newer_than:1d&maxResults=50" as recent: GmailRecent
    for r in recent.messages:
        if MailSeen.where(x => x.gmail_id == r.id).count() == 0:
            let n = MailSeen(gmail_id=r.id, address=m.address)
```

The service account (its key in `GOOGLE_SA_KEY`, the JSON's `private_key`) needs the role
*Pub/Sub Subscriber* on the subscription. Gmail publishes to a topic once
`gmail-api-push@system.gserviceaccount.com` may publish to it and the mailbox is watched
(`users.watch`); its message says only the mailbox and its new `historyId`: what changed is read
from Gmail with `fetch via gmail` (the messages of the last day here; `history.list` from the
last `historyId` kept, by an outbound, to follow each change). The Content API for
Shopping publishes Merchant Center's notifications to a topic as well
(`pubsubnotificationsettings`).

**Pushed instead of pulled.** A push subscription sends each message to an address, with a
token of Google's (OIDC) when it is given a service account. Point it at an inbound's path,
turn on *payload unwrapping* (no wrapper, with metadata): the body is the message's data as
it was published, its id in a header. Check the token's issuer, its audience (the push
address, or the audience given) and the service account, so that no other project's
subscription can push to it:

```toml
[connections.gmail_push]
kind = "http"
url = "https://gmail.googleapis.com"
inbound_signature = "jwt"
inbound_jwks_url = "https://www.googleapis.com/oauth2/v3/certs"
inbound_jwt_issuer = "https://accounts.google.com"
inbound_jwt_audience = "https://acme.typerule.app/in/gmail_push/changes"
inbound_jwt_claims = { email = "push@acme.iam.gserviceaccount.com", email_verified = "true" }
```

```typerule
record GmailPush from json:
    address: Text at "emailAddress"
    history: Int at "historyId"

inbound MailboxPushed via gmail_push path "/changes" as m: GmailPush:
    key header("x-goog-pubsub-message-id") ?? f"{m.address} {m.history}"
    latest by m.address using m.history
    let s = MailboxSync.where(x => x.address == m.address).first() ?? MailboxSync(address=m.address)
    s.history_id = m.history
```

The Merchant API's own notifications call a `callBackUri` with Pub/Sub's wrapping,
`{"message": {"data": "<base64 of JSON>", …}}`: a field `format "base64"` reads the JSON inside
([JSON](#json)):

```typerule
record MerchantNotification from json:
    resource: Text at "resourceId"
    attribute: Text? at "attribute"
    new_value: Text? at "newValue"

record MerchantPush from json:
    id: Text at "message.messageId"
    note: MerchantNotification at "message.data" format "base64"

inbound ProductStatusFromMerchant via merchant path "/notifications" as m: MerchantPush:
    key m.id
    let p = Product.where(x => x.merchant_id == m.note.resource).first() ?? fail "unknown product"
    p.merchant_status = m.note.new_value
```

#### Salesforce: Platform Events and Change Data Capture

```toml
[vars]
SF_KEY = { secret = true }
SF_CONSUMER_KEY = { description = "the consumer key of the connected app" }

[connections.salesforce]
kind = "http"
url = "{oauth2.instance_url}/services/data/v62.0"
oauth2_grant = "jwt_bearer"
oauth2_token_url = "https://login.salesforce.com/services/oauth2/token"
oauth2_assertion_key = { var = "SF_KEY" }
oauth2_assertion_issuer = { var = "SF_CONSUMER_KEY" }
oauth2_assertion_subject = "integration@acme.example"
oauth2_assertion_audience = "https://login.salesforce.com"
oauth2_values = ["instance_url"]

[connections.salesforce_events]
kind = "http"
url = "{oauth2.instance_url}/cometd/62.0"
queue = "cometd"
auth_from = "salesforce"          # the same sign-in, token and consent as the REST API
```

```typerule
record OrderShipped from json:
    id: Text
    number: Text at "body.Order_Number__c"
    carrier: Text? at "body.Carrier__c"

record AccountChange from json:
    id: Text
    change: Text at "body.ChangeEventHeader.changeType"
    ids: [Text] at "body.ChangeEventHeader.recordIds"
    name: Text? at "body.Name"

record SfOrder from json:
    status: Text at "Status__c"

inbound ShippedFromSalesforce via salesforce_events as m: OrderShipped:
    pull "/event/Order_Shipped__e?replay=-2" every 1 minute
    fetch via salesforce f"/sobjects/Order__c/{m.number}" as sf: SfOrder
    let o = Order.where(x => x.number == m.number).first() ?? fail "unknown order"
    o.carrier = m.carrier
    o.status = sf.status

inbound AccountsFromSalesforce via salesforce_events as m: AccountChange:
    pull "/data/AccountChangeEvent" every 1 minute
    for id in m.ids:
        let c = Customer.where(x => x.salesforce_id == id).first() ?? Customer(salesforce_id=id)
        if m.change != "DELETE":
            c.name = m.name ?? c.name
```

Each round makes the handshake (`ext.replay`), subscribes to its channel from the replay id
kept (`-1` the first time: only new events; `-2` with `?replay=-2`: every event the stream
keeps, three days), connects until a connect brings no events, and disconnects; the cookies the
server sets are sent back within the round. The key is the event's replay id. With `auth_from`,
the stream and the REST API share one sign-in (with the user's consent too: given once). A Change Data
Capture event of several records names them all (`recordIds`). The Pub/Sub API (gRPC) is not
supported; Outbound Messages (SOAP, pushed) are an `inbound` with `inbound_reply` ([above](#what-comes-in-what-is-answered)).

### How each provider's events arrive

| Provider | Its events | Here |
|---|---|---|
| Amazon Selling Partner API (Seller Central) | notifications to an SQS queue of yours (`createDestination`, `createSubscription`), or to EventBridge | `queue = "sqs"` ([above](#amazon-sqs-sp-api-notifications-eventbridge)) |
| Amazon EventBridge (any AWS source) | a rule targeting an SQS queue; or an API destination that calls an address, with an API key, basic authentication or OAuth2 client credentials it asks of you | `queue = "sqs"`; or an `inbound` with `inbound_signature = "oauth2"`, `"header"` or `"basic"` |
| Amazon Shipping | calls an address of yours (onboarded by Amazon), authenticated as you choose: an API key, basic, or OAuth2 client credentials it asks of you | `inbound_signature = "oauth2"` ([above](#a-token-asked-first-oauth2)), `"header"` or `"basic"` |
| Salesforce | Platform Events and Change Data Capture on the Streaming API (CometD, kept three days); Outbound Messages (SOAP) to an address | `queue = "cometd"` ([above](#salesforce-platform-events-and-change-data-capture)); `inbound_reply` for Outbound Messages. Not the Pub/Sub API (gRPC) |
| Microsoft Dynamics 365 (Dataverse) | a service endpoint to Azure Service Bus (a queue or a topic, JSON); or a webhook with a key in the address | `queue = "service-bus"` ([above](#azure-service-bus-dynamics-365)); `inbound_signature = "query"` |
| Gmail | `users.watch` publishes to a Cloud Pub/Sub topic: the mailbox and its `historyId` | `queue = "pubsub"`, or a push subscription to an `inbound` with `inbound_signature = "jwt"` ([above](#google-pubsub-gmail-merchant-center)) |
| Google Merchant Center | the Content API publishes to Cloud Pub/Sub; the Merchant API calls a `callBackUri` with base64 data | `queue = "pubsub"`; the Merchant API's callback an `inbound` with a field `format "base64"` ([above](#google-pubsub-gmail-merchant-center)) |
| UPS (Track Alert) | calls an address of yours, after asking a token with the client id and secret you gave it | `inbound_signature = "oauth2"` ([above](#a-token-asked-first-oauth2)) |

## Files: `kind = "sftp"` and `kind = "ftp"`

A cash register that drops its closing in a folder, a bank that exchanges files, an AS/400
that exports fixed-width records: their files are pulled from an SFTP or FTP server, each a
message of an `inbound`, and an `outbound` writes files there.

```toml
[vars]
POS_SFTP_PASSWORD = { secret = true }
BANK_FTP_PASSWORD = { secret = true }

[connections.pos]
kind = "sftp"
url = "sftp://files.example.com"            # sftp://host:2222/data: another port, a base folder
user = "typerule"
password = { var = "POS_SFTP_PASSWORD" }    # or private_key = { var = "POS_SFTP_KEY" }
known_host = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl"

[connections.bank]
kind = "ftp"
url = "ftps://ftp.bank.example.com"
user = "acme"
password = { var = "BANK_FTP_PASSWORD" }
```

| Key | Meaning |
|---|---|
| `url` | `sftp://host[:port][/folder]`, `ftps://host[:port][/folder]` (FTP with explicit TLS, `AUTH TLS`); plain `ftp://` only with `insecure = true`. The folder, when given, is where the paths start; else the folder the user logs in to |
| `user`, `password` | the login; `password` a secret variable |
| `private_key` | SFTP: a secret variable with the private key (OpenSSH or PEM), instead of the password |
| `known_host` | SFTP, required: the server's public key as a line of `known_hosts` (`ssh-keyscan -t ed25519 host`). A server that shows another key is refused, as someone posing as it: `files.example.com:22 showed the key ssh-ed25519 SHA256:…, not the one of known_host: refused` |
| `timeout` | of each command, from `"1s"` to `"600s"` (`"30s"` when not given); reading or writing a whole file has ten times as long |
| `insecure` | `true` allows `ftp://` without TLS: a test server, or one reached through an agent in its own network |
| `location` | `"agent:<name>"`: the files are reached by the on-premise agent of that name |

FTP goes in passive mode, binary, and its data connections go to the address of the server
it logged in to. A refused login or key is in the log of the pull and does not get better by
trying again; a server down or slow is tried again at the next pull.

### Pulled: a folder, then `processed/` and `rejected/`

```typerule
entity Sale:
    store: Code
    sku: Code
    qty: Int
    amount: Decimal

record PosRow from csv(sep=";", decimal=","):
    store: Code at "NEGOZIO"
    sku: Code at "SKU"
    qty: Int at "QTA"
    amount: Decimal at "IMPORTO" decimals 2

inbound Closing via pos as r: PosRow:
    pull "in/chiusure/*.csv" every 5 minutes
    atomic per file
    if r.qty == 0:
        fail "a quantity of zero"
    let s = Sale(store=r.store, sku=r.sku, qty=r.qty, amount=r.amount)
```

| Step | Rule |
|---|---|
| Which files | `pull "in/chiusure/*.csv"`: the folder `in/chiusure` and, in it, the files whose name matches the last part (`*` any characters, `?` one). Not the folders, not the names that start with `.`. Oldest first by their time of change, up to 100 per pull |
| Still being written | a file changed in the last minute is looked at twice, two seconds apart, and taken only if its size and time did not change; else at the next pull. A sender that can should upload under a name starting with `.` (or another extension) and rename it when done |
| A message | each file is a message of the inbound, read in the encoding of its record (a file that is not UTF-8 is kept as its bytes); its key is its path and the hash of its content, so a file listed again before it is moved is a duplicate, never handled twice |
| Handled | a file of rows (`from csv`, `from fixed`) runs the code once per row, as `atomic` says (below); a document (`from json`, `from xml`) once |
| Moved | once handled, at the next pull (brought forward to a few seconds after the last file waiting is handled): to `processed/` beside it (done, the rows refused reported) or `rejected/` (rejected); the folders are made when missing |
| The report | when rows were refused or the file was rejected, `<file>.report.txt` is written beside it there, before the file is moved: a line that says what happened, then a line per row (up to 1,000) with its line and why |
| Again | a file of the same name and content put in the folder again is not handled again: it is moved, beside the first (`a.csv.20261127-101403`). Another content under the same name is a new message |
| Once | the server may stop at any point: a file kept but not handled is handled after the start, one handled is not handled again, one handled but not moved is moved at the next pull |

```text
in/chiusure/processed/2026-11-27.csv
in/chiusure/processed/2026-11-27.csv.report.txt

PosRow: 2 rows of 1200 refused, the others are in
line 43, column `QTA`: an integer was expected, not `many`
line 701: a quantity of zero
```

### `atomic per file`, `atomic per row`

How the rows of a file are committed, a line of an inbound whose record is `from csv` or
`from fixed`:

| | `atomic per file` (when not said) | `atomic per row` |
|---|---|---|
| A row that cannot be read | the file is `rejected` and nothing is written; the report lists every such line, with its column | refused, in the report; the others go on |
| A row whose code fails | the file is `rejected` and nothing is written; the report says that row | refused, in the report; the others go on |
| Committed | all the rows in one transaction, `inbound:Closing#12 handled` | by chunks of 500 rows, each a transaction (`inbound:Closing#12/lines 2-501 handled`); a chunk where a row fails is committed without it, one that fails at its commit (a rule over its rows) row by row |
| The file | `processed/`, or `rejected/` with its report | `processed/` with the report of the rows refused, or `rejected/` when every row was refused |
| Stopped halfway | nothing was written: handled again | the chunks committed are not run again |

Per file is right when the file is one thing (a closing, a bank statement: half of it is
wrong). Per row when each row stands alone (a price list, a stock count), and a few bad rows
should not hold back the others. A file of 100,000 rows comes in, either way, in a few
seconds.

### `write`: files out

```typerule
event SaleExported(store: Code, sku: Code, qty: Int, amount: Decimal)

record HostRow from fixed(encoding="ibm-1144"):
    store: Code at "1..4"
    sku: Text at "5..12"
    qty: Int at "13..15" zoned
    amount: Decimal at "16..19" packed decimals 2

outbound SaleExported via pos as e:
    write(f"out/{e.store}/{e.sku}.dat", [HostRow(store=e.store, sku=e.sku, qty=e.qty, amount=e.amount)])
```

`write(path, content)` ends the block of an outbound to a file connection. `path` is in the
connection's folder (no `..`, not from `/`); its folders are made when missing. The content
is text (written as UTF-8), a [document](/reference/documents) rendered (its bytes), a record `from json` or `from xml` (its document), or a list of
rows of a record `from csv` or `from fixed`, written in the record's encoding: latin1, or
EBCDIC with its packed numbers, byte for byte. The file is written under a hidden name in
the same folder (`.a.dat.typerule-….part`) and renamed into place once complete: whoever
reads the folder never sees half a file. A file already there is replaced.

## Databases of other systems

An ERP, a warehouse system, an AS/400 that publishes nothing over HTTP can still be read and
written where its data is: its database. TypeRule reads a table a piece at a time, from where it
stopped, and writes rows into tables agreed for the exchange; it never runs other SQL there.

```toml
[vars]
ERP_DB_PASSWORD = { secret = true }
WMS_DB_PASSWORD = { secret = true }
AS400_PASSWORD = { secret = true }

[connections.erp_db]
kind = "postgres"
url = "postgres://erp-db.example.com:5432/erp"
user = "typerule"
password = { var = "ERP_DB_PASSWORD" }

[connections.wms_db]
kind = "mysql"                                   # or "sqlserver": sqlserver://host:1433/database
url = "mysql://wms.example.com:3306/wms"
user = "typerule"
password = { var = "WMS_DB_PASSWORD" }
timeout = "60s"

[connections.as400]
kind = "odbc"
url = "DSN=AS400;CommitMode=0"                  # the DSN of the agent's machine, or a whole connection string
user = "TYPERULE"
password = { var = "AS400_PASSWORD" }
location = "agent:milano"                       # ODBC runs only in an agent
insecure = true                                 # the agent is in the same network
```

| Key | Meaning |
|---|---|
| `kind` | `postgres`, `mysql`, `sqlserver`, `odbc` |
| `url` | `postgres://host:5432/database`, `mysql://host:3306/database`, `sqlserver://host:1433/database`, without credentials; for `odbc` the DSN (`DSN=AS400`) or a connection string (`Driver={IBM i Access ODBC Driver};System=as400.local`) |
| `user`, `password` | the login; the password from a secret variable. For `odbc` they are added to the connection string as `UID` and `PWD` |
| `timeout` | of connecting and of each query, from `"1s"` to `"600s"`; `"30s"` when not given |
| `insecure` | `true`: no TLS, for a database in the same network as the agent that reaches it. Without it the connection is TLS, the server's certificate checked against the authorities the system trusts |
| `location` | `"agent:<name>"`: reached by that on-premise agent, in the database's own network, which holds the credentials |

Give TypeRule a user of its own on the database, allowed to read the tables it pulls and to
insert into the exchange tables, and nothing else.

### Reading a table: `pull "TABLE"`

```typerule
record ErpOrder from json:
    id: Int at "ORDER_ID"
    number: Text at "ORDER_NO"
    customer: Text at "CUSTOMER_CODE"
    total: Decimal at "TOTAL"
    changed: DateTime at "UPDATED_AT"

inbound OrderIn via erp_db as m: ErpOrder:
    pull "erp.orders" every 5 minutes
    cursor m.changed
    let o = Order(number=m.number, total=m.total)
```

| Rule | Detail |
|---|---|
| `pull "TABLE"` | a table or a view, with its schema (`erp.orders`, `ERPLIB.ORDERS`): letters, digits, `_` and `$`. The name is quoted as written, so it is case-sensitive: on PostgreSQL a table created without quotes has a lower-case name (`orders`, not `ORDERS`) |
| `cursor m.field` | needed: the column the rows are read in the order of (the field's `at`, else its name). Each pull reads `SELECT * FROM table WHERE column >= <cursor> ORDER BY column`, 1000 rows at most, the cursor bound as a parameter and compared in the column's type; the first pull reads the rows whose column is not null |
| The cursor | after a pull, the value of the last row's column, kept with the messages in one write: a server that stops starts again from there, never from the start, and loses nothing |
| `>=` | the rows of the last value are read again and are duplicates, dropped quietly; a row written later with that same value is not lost, as it would be with `>`. A whole page of one value (a batch written in one instant) is read with all the rows of that value, up to 100,000 |
| Which column | one that grows with each new or changed row: a time of change set by the database (`UPDATED_AT`, with fractions of a second) or a growing id. A row changed without changing that column is not read again |
| More rows | a pull that brings a full page pulls again at once, held back while two pages of the table wait in the inbox: a table of a million rows comes in at the speed the inbound handles it, a page at a time, without filling the inbox |
| A row | is a message: its key is the table, its cursor and the hash of its columns, unless the inbound has `key`. A row changed later (a new cursor, other values) is a new message |

Each row is a JSON object of its columns, read as the inbound's record `from json`: a field
reads the column of its `at`, else of its name, exactly as the database names it. A field whose
column is not in the table stops the pull, with the reason in the log of the inbound
(`typerule inbox log 0`), before any row is kept:

```text
the table erp.orders has no column `CUSTOMER_CODE` (the field `customer` of ErpOrder); its columns: ORDER_ID, ORDER_NO, CUSTOMER, TOTAL, UPDATED_AT
```

| In the database | In the row |
|---|---|
| integers | a number; one beyond ±2^53 (9007199254740991) as a string, read the same by an `Int` field |
| `NUMERIC`, `DECIMAL` | a string with the exact digits (`"1234567890.10"`), read by a `Decimal` field without rounding |
| floating point, and SQL Server's `MONEY` | a number (for `MONEY` exact to the cent below about 10^11; cast it to `DECIMAL` in a view for more) |
| boolean, `BIT` | `true` or `false` (MySQL's `BOOLEAN` is a `TINYINT`: `0` or `1`) |
| text | a string |
| `DATE`, `TIME` | `"2026-11-27"`, `"10:14:03.5"` |
| a time without zone (`TIMESTAMP`, `DATETIME`, `DATETIME2`) | `"2026-11-27T10:14:03.123456"`, read as UTC by a `DateTime` field |
| a time with zone (`TIMESTAMPTZ`, `DATETIMEOFFSET`, MySQL's `TIMESTAMP`) | `"2026-11-27T09:14:03Z"`, `"2026-11-27T10:14:03+01:00"` |
| binary | base64 |
| `JSON`, `JSONB` | the JSON itself: a field can be a record `from json` |
| `UUID`, `UNIQUEIDENTIFIER` | a string |
| `NULL` | `null`: an optional field is none, any other fails the message (`rejected`) |
| others (intervals, arrays, geometry) | refused with the column's name: read them through a view that casts them to text |

On ODBC every value comes as the driver writes it, typed by the column (`DECIMAL` as its exact
text, a timestamp `"2026-11-27T10:14:03.123456"`).

### Writing: `insert(table, record)`

```typerule
record ErpOrderRow from json:
    number: Text at "ORDER_NO"
    customer: Text at "CUSTOMER_CODE"
    total: Decimal at "TOTAL"
    placed: DateTime at "PLACED_AT"

event OrderPlaced(order: Order)

outbound OrderPlaced via erp_db as e:
    let o = e.order
    insert("erp.exchange_orders", ErpOrderRow(number=o.number, customer=o.customer.code, total=o.total, placed=o.placed_at))
```

```sql
CREATE TABLE erp.exchange_orders (
    "ORDER_NO" VARCHAR(20) NOT NULL,
    "CUSTOMER_CODE" VARCHAR(20) NOT NULL,
    "TOTAL" NUMERIC(14, 2) NOT NULL,
    "PLACED_AT" TIMESTAMP NOT NULL,
    typerule_key VARCHAR(100) UNIQUE,        -- each event once
    taken_at TIMESTAMP                     -- set by the other system when it takes the row
);
```

| Rule | Detail |
|---|---|
| One row | the block ends with `insert`: one `INSERT` of the record's columns (its fields' `at`, else their names) into the table named in the code, its values bound as parameters and read by the database in each column's type (a `Decimal` exactly, a `DateTime` in UTC). The record is `from json`, flat |
| Each event once | a table with a column `typerule_key` gets the event's idempotency key there. An event sent again (the answer lost, a restart) whose key is already in the table is delivered and not written again; with `UNIQUE` on the column, two attempts at once cannot both write it either. Without the column, an event sent again is a second row |
| Refused | a column the table does not have (with the table's columns in the error), a table that is not there, a value the column does not take: the event fails for good, the reason in its log. A database that does not answer, a timeout, a deadlock: tried again |
| Credentials refused | for good, like a malformed row: correct them and `typerule outbox retry` |

**Only exchange tables.** Write only into tables made for the exchange and agreed with the
other system, which reads them with its own programs, checks them and takes them in; never into
its application tables. A row written there directly skips the rules, the numbering and the
side effects of the system that owns them. On an AS/400 this is the rule without exception:
writing into the files of the application bypasses its RPG programs, so the system's own
checks and updates never happen. Ask for an exchange file (with its library, its columns and
who clears it), and give TypeRule's user the right to insert there only.

### ODBC and the AS/400

`kind = "odbc"` reaches any database with an ODBC driver: DB2 for i on the AS/400 above all.
The driver is installed where the connection runs, so an ODBC connection has
`location = "agent:<name>"`: the agent on a machine of the company's network, with unixODBC and
the IBM i Access ODBC Driver, runs its pulls and its inserts. A server built without ODBC
(TypeRule Cloud) leaves them waiting, saying so. On ODBC a page is read with `FETCH FIRST n ROWS ONLY`.
A file that is not journaled takes inserts only without commitment control: `CommitMode=0` in
the connection string of the IBM i Access driver.

### Where a database is reached

On TypeRule Cloud a connection reaches public addresses only: a database name that resolves to a
private, loopback or link-local address is refused (`… is not a public address`), so is one in
the url. A database inside a company's network, which is where they nearly always are, is
reached through an agent there (`location = "agent:<name>"`), with `insecure = true` when the
database has no TLS: the agent reaches it in its own network, with the credentials it holds.
Connections are kept open between pulls for two minutes.

## Printers: `kind = "printer"`

A label printer in the warehouse, the office printer for invoices: an `outbound` prints on
them, with what `zpl(…)` gives for a label or `render(…)` for a document. A printer is in
the company's network, so it is reached by an [agent](#on-premise-agents) there.

```toml
[connections.zebra]
kind = "printer"
url = "tcp://192.168.1.50:9100"      # raw printing: ZPL, or PDF for a printer that takes it
location = "agent:backoffice"
timeout = "30s"

[connections.office]
kind = "printer"
url = "lp://Brother_HL_L2350DW"       # a printer of the machine the agent runs on (CUPS)
location = "agent:backoffice"
copies = 2
```

| Key | Meaning |
|---|---|
| `url` | `tcp://host[:port]`: the printer's raw port ("JetDirect"), 9100 when not given. `lp://NAME`: a printer of the system where the connection runs, its name as `lpstat -p` shows it, printed with CUPS (`lp -d NAME`) |
| `timeout` | of connecting and of sending the job, from `"1s"` to `"600s"`; `"30s"` when not given |
| `copies` | each job printed this many times, from 1 to 99; 1 when not given |
| `location` | `"agent:<name>"`: printed by that on-premise agent, in the printer's network |
| `rate`, `concurrency`, `pause_after` | as for any connection ([Limits](#limits-of-the-other-side)); `concurrency` is 1 when not given: a printer takes one job at a time |

```typerule
event ParcelReady(order: Order)

outbound ParcelReady via zebra as e:
    print(zpl(ParcelLabel(e.order)))

outbound InvoicePosted via office as e:
    print(render(InvoicePdf(e.invoice)))
```

| Rule | Detail |
|---|---|
| `print(content)` | ends the block of an outbound to a printer, and only there. The content is text (ZPL from `zpl(…)`, or any raw text the printer takes, sent as UTF-8) or a document (`render(…)`, `sign(…)`), its bytes as they are |
| `tcp://` | the bytes go to the port as they are, then the connection is closed. Each copy is a job of its own, on a connection of its own. The printer reads them in its own language: ZPL on a Zebra, PDF only on a printer that prints PDF directly; send PDF to an office printer with `lp://` |
| `lp://` | the bytes go to `lp -d NAME -n COPIES`. Text and ZPL with `-o raw`, so that a raw queue passes them to the printer unchanged; a PDF without it, printed by the queue's driver |
| Nothing comes in | an `inbound` on a printer is an error: `` `zebra` is a printer: nothing comes in from it `` |
| Windows | `lp://` is not supported on Windows yet (the job waits, saying so): use `tcp://` to the printer's port |

| Outcome | What happens |
|---|---|
| Printed | the job is sent and the printer has closed the connection, or kept it open for 2 seconds: the event is delivered. A printer does not say whether the paper came out: one out of paper or with its cover open usually takes the job and prints it later |
| The printer is off, refuses the connection, does not answer in `timeout` | tried again, like a server down: the event stays pending, each attempt in its log (`the printer 192.168.1.50:9100: Connection refused`) |
| `lp` not installed, or it fails (an unknown queue) | tried again, with what `lp` said: `` `lp` is not installed where it runs: lp://Office prints with CUPS `` |
| A url that is not a printer's (from a variable) | fails for good: `` `http://printer.lan`: a printer's url is tcp://host:port (raw printing, port 9100) or lp://NAME `` |
| Without an agent, on TypeRule Cloud | a printer at a private address is refused for good: `` 192.168.1.50 is not a public address … a printer of the company's network is reached by an on-premise agent `` |

A failed attempt after part of the copies were sent sends them all again at the next one: with
`copies` above 1, a printer that goes off in the middle of a job may print a copy more.

## `endpoint`: answered at once

Some systems ask and wait for the answer: a cash register asks for a price, a checkout for the
stock. An `endpoint` answers them from the data, at `/in/<connection><path>`:

```typerule
record PriceQuery from json:
    sku: Text

record PosPrice from json:
    sku: Text
    price: Decimal

endpoint GET "/price" via pos as q: PriceQuery -> PosPrice:
    let p = Product.where(x => x.sku == q.sku).first() ?? fail "unknown sku"
    PosPrice(sku=p.sku, price=p.price)

record PosSale from json:
    uuid: Text
    sku: Text

record PosAck from json:
    sales: Int

endpoint POST "/sales" via pos as s: PosSale -> PosAck:
    key s.uuid
    let sale = Sale(uuid=s.uuid, sku=s.sku)
    PosAck(sales=Sale.where(x => x.sku == s.sku).count())
```

| Rule | Detail |
|---|---|
| Who | the caller is checked by the connection's `inbound_signature`, as for an `inbound` (for a cash register, `token`), after its handshake if it has one |
| The request | `GET`: its query (`?sku=A-1`) read as the record (`from json`: an object of texts; `from form`: as it is); `POST`: its body, `from json`, `from xml` or `from form`; `header("Name")` reads its headers, in `key` too |
| The answer | the block's last expression, a record `from json` sent as JSON with `200`, or `from xml` sent as `application/xml` (Danea Easyfatt's download of orders); a `fail` (or a broken rule) answers `422` with the message |
| `GET` | reads only: a write there (a field assigned, a record created, an action run, an `emit`) is refused by the compiler, and at run time too |
| `POST` | a transaction of its own (cause `inbound:POST /sales#id handled`), kept in the inbox like a message; with `key`, the same request sent again (a register that did not hear the answer) gets the same answer and is not handled twice |
| No I/O | nothing goes out from the block; to tell another system, `emit` |

## Formats: `record … from`

The documents and files of another system (a shop's order, an e-invoice, a point of sale's
export, a bank's file) are described as records `from` their format: what a field is called
there, where it is, what type it has. Five formats are read and written:

| Format | Declared | Read | Written |
|---|---|---|---|
| JSON | `record ShopOrder from json:` | `ShopOrder.parse(text)` | `order.json()` |
| XML | `record Invoice from xml:` | `Invoice.parse(text)` | `invoice.xml()` |
| CSV | `record PosRow from csv(sep=";"):` | `PosRow.parse_rows(text)`, a `[PosRow]` | `rows.csv()` |
| Fixed-width | `record CbiRow from fixed:` | `CbiRow.parse_rows(text)`, a `[CbiRow]` | `rows.fixed()` |
| Form | `record StripeCharge from form:` | `StripeCharge.parse(text)` | `charge.form()` |
| Multipart form | `record Upload from multipart:` | a message of an `inbound` | the body of a request |

Reading and writing are pure functions, the same text always giving the same records: they
can be used in functions and tests, and to build what an [`outbound`](#outbound) sends (a
record `from json` is sent as `application/json`, one `from xml` as `application/xml`; `reply`
reads either). A text that does not fit fails with where and why: the path in a document, the
line and the column in a file. Nothing is read from or written to disk: the text comes from
the code, and what is written is text.

### JSON

```typerule
record ShopLine from json:
    sku: Text
    quantity: Int
    price: Decimal

record ShopOrder from json:
    id: Text                                # a number too large for one: read as its text
    number: Text at "name"
    email: Email?
    total: Decimal at "total_price"         # "129.90" or 129.90
    placed: DateTime at "created_at"
    lines: [ShopLine] at "line_items"
    zip: Text at "shipping_address.zip"     # a path in nested objects

record ErpShipment from json:
    order: Text at "order.number"
    weight: Decimal at "parcel.weight_kg"
    note: Text?
```

```typerule
let o = ShopOrder.parse(text)             # fails with where and why: `ShopOrder.lines[0].quantity: an integer was expected, not "two"`
let s = ErpShipment(order=o.number, weight=2.5)
s.json()                                  # {"order":{"number":"#1001"},"parcel":{"weight_kg":2.5}}
```

| Rule | Detail |
|---|---|
| Keys | a field is under its name, or under `at "a.b.c"`; keys the record does not declare are ignored when reading. Read, a key with dots of its own is found whole (`at "@odata.nextLink"`), and `links[rel=next]` is the item of the list `links` whose `rel` is `next` |
| Base64 | `format "base64"` on a field: its value is a string in base64 holding the field's value, JSON for a record or a list (`note: Note at "message.data" format "base64"`: Pub/Sub's push, the Merchant API's notifications), text for a `Text`; written the same way. Base64 standard or url-safe, padded or not |
| Types | `Text` (and `Code`, `Email`, `Phone`, `VatNumber`, `Barcode`): a string, or a number read as its text. `Int`, `Decimal` (written exactly; read from a number or a string), `Bool`, `Date` (`"2026-11-27"`), `DateTime` (`"2026-11-27T10:14:03Z"`; an instant without a zone is UTC), an enum (the variant's text, `= "past_due"`, or its name), another record `from json`, `[T]`, `T?` (missing or `null`; left out when written), a map `{Text: T}` (an object of any keys), `Json` (any value, as it is), an enum `from json` (below) |
| Numbers as text | `format "text"` on an `Int` or a `Decimal`: written as a string, `"10.00"` (Mollie's amounts, Shopify's `Money` in variables); read from a string or a number. With `decimals 2`, exactly that many; without, the decimals the value has (`10.00` read is written `"10.00"`) |
| An id or its object | `key "id"` on two fields at the same place (Stripe's expandable fields, `"cus_123"` or `{"id": "cus_123", …}`): a `Text` (or `[Text]`) reads the id from either, the object's under the key; an optional record (or enum `from json`) reads the object, `none` when only the id came. Written: the object when the record has it, else the id |
| A record without fields | `record Deleted from json`, no block: it reads any object, and is written `{}` |

```typerule
record StripeCustomer from json:
    id: Text
    email: Text?

record StripeCharge from json:
    id: Text
    customer: Text? key "id"                                    # "cus_123", or the object's id
    customer_object: StripeCustomer? at "customer" key "id"     # the object, when expanded
    metadata: {Text: Text}
    amount: Decimal at "amount.value" format "text" decimals 2   # "10.00"
```

One of several records, told apart by a field of theirs (OpenAPI's `oneOf` with a
`discriminator`, GraphQL's unions by `__typename`), is an enum `from json by "<path>"`: each
variant holds a record `from json`, read from the whole object, and says the text that names
it; the variant without a text, if any, takes the others, as a `Json` (or a record of what they
have in common). Written, the record's object with the variant's text at `by`. In the code, a
`match`:

```typerule
record StripeCard from json:
    brand: Text
    last4: Text

record StripeBankAccount from json:
    bank_name: Text?

enum StripeSource from json by "object":
    SourceCard(value: StripeCard) = "card"
    SourceBank(value: StripeBankAccount) = "bank_account"
    SourceOther(json: Json)

record StripePayment from json:
    id: Text
    source: StripeSource?

fn shown(p: StripePayment) -> Text:
    return match p.source:
        SourceCard(c) => f"{c.brand} ··{c.last4}"
        SourceBank(b) => b.bank_name ?? "a bank account"
        SourceOther(j) => j.text("object") ?? "?"
        none => "no source"
```

An object without its field (`.object: missing: it says which StripeSource the object is`), or
with a text no variant has and no variant for the others, fails with where. `by` is a path of
keys (`by "source.type"`).

### XML

```typerule
record InvoiceLine from xml:
    ns cbc "urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2"
    ns cac "urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2"
    id: Int at "cbc:ID"
    quantity: Decimal at "cbc:InvoicedQuantity"
    unit: Code at "cbc:InvoicedQuantity/@unitCode"     # an attribute
    amount: Decimal at "cbc:LineExtensionAmount" decimals 2
    name: Text at "cac:Item/cbc:Name"

record Invoice from xml(root="Invoice"):
    ns "urn:oasis:names:specification:ubl:schema:xsd:Invoice-2"   # the default namespace
    ns cbc "urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2"
    ns cac "urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2"
    number: Text at "cbc:ID"
    issued: Date at "cbc:IssueDate"
    supplier: Text at "cac:AccountingSupplierParty/cac:Party/cac:PartyName/cbc:Name"
    note: Text? at "cbc:Note"
    total: Decimal at "cac:LegalMonetaryTotal/cbc:PayableAmount" decimals 2
    currency: Code at "cac:LegalMonetaryTotal/cbc:PayableAmount/@currencyID"
    lines: [InvoiceLine] at "cac:InvoiceLine"            # every such element, in order
```

```typerule
let inv = Invoice.parse(text)       # `Invoice/cac:InvoiceLine[2]/cbc:InvoicedQuantity: a number was expected, not `two``
inv.lines.sum(l => l.amount)
inv.xml()                           # <?xml version="1.0" encoding="UTF-8"?>\n<Invoice xmlns="urn:…" xmlns:cbc="urn:…" …><cbc:ID>…
```

| Rule | Detail |
|---|---|
| Paths | `at "a/b"`: elements separated by `/`; `at "a/@id"`: an attribute (the last step); `at "."`: the text of the record's own element; without `at`, the child element of the field's name |
| Namespaces | `ns prefix "uri"` lines at the top of the record bind the prefixes of its paths, `ns "uri"` the namespace of its unprefixed elements (an unprefixed attribute is in none). Each record declares the prefixes of its own paths, also one used inside another. Elements are matched by namespace and name, not by prefix: a document may use other prefixes |
| `root` | the name of the root element (`root="p:FatturaElettronica"`); when given, a document with another root is refused. Without it, any root is read and the record's name is written |
| Values | the text of an element (its text and CDATA, not its children) or an attribute; the types are those of JSON, written as text (`12.50`, `true`, `2026-11-27`). A record `from xml` is an element, `[T]` the repeated elements of the path, `T?` an element or attribute that may be missing (an empty element is none, except for text) |
| Writing | in the order of the fields (declare them in the order of the schema); fields share the steps of their paths (`a/b` and `a/c` are in one `a`), each item of a list repeats the last element, an optional without a value is left out; the namespaces are declared on the root, or where an element needs another |
| Safety | a DTD (`<!DOCTYPE …>`) is refused, so no entity is defined or expanded (no external entities, no "billion laughs"): only `&amp;` `&lt;` `&gt;` `&quot;` `&apos;` and character references. At most 10 MiB, 64 levels of elements, 200,000 elements |

### CSV

```typerule
enum Payment:
    Cash, Card, Voucher

record PosRow from csv(sep=";", decimal=",", header=true, encoding="latin1"):
    store: Code at "NEGOZIO"
    day: Date at "DATA" format "%d/%m/%Y"
    description: Text at "DESCRIZIONE"
    quantity: Int at "QTA"
    amount: Decimal at "IMPORTO" decimals 2
    payment: Payment at "PAGAMENTO"
    refund: Bool at "RESO" format "S/N"
    note: Text? at "NOTE"

record Movement from csv(header=false):
    account: Code at "1"            # without a header: the position, from 1
    amount: Decimal at "3"
    reference: Text? at "2"
```

```typerule
let rows = PosRow.parse_rows(text)  # `line 14, column `IMPORTO`: a number with `,` before the decimals was expected, not `3.50``
rows.where(r => not r.refund).sum(r => r.amount)
rows.csv()                          # NEGOZIO;DATA;DESCRIZIONE;…\r\nMI01;27/11/2026;"Penna; blu";…\r\n
```

| Rule | Detail |
|---|---|
| Options | `sep` (`","`; `"\t"` for tabs), `decimal` (the decimal separator, `"."`), `header` (`true`), `encoding` (`"utf-8"` or `"latin1"`, ISO-8859-1) |
| Columns | with a header, a field is the column of its name or of `at "NAME"`: in any order, the columns the record does not declare ignored, a column missing from the header an error (none for an optional field). Without a header, `at "3"` is the position, from 1; a field without `at` is at its place among the fields |
| Quoting | RFC 4180: a cell that holds the separator, a quote or a new line is between quotes, a quote inside doubled (`"say ""hi"""`). Rows end with `\r\n` when written (`\n` is read too); empty lines are skipped |
| Values | one per cell: the types of JSON but lists and records. Numbers use `decimal` (`3,50`, refused as `3.50`); an empty cell is none for an optional, the empty text for a `Text`, an error for the others; a row too short for a field is an error with its line and column |
| Formulas | a text cell that starts with `=`, `+`, `-`, `@` (or a tab or a carriage return) is written after a `'`, so that a spreadsheet shows it instead of running it; reading removes that `'` again. Numbers are never changed: `-3` stays `-3` |
| Encoding | the text a program reads has already been decoded; `encoding="latin1"` makes writing refuse a character latin1 cannot hold (`row 3, column `DESCRIZIONE`: `€` cannot be written in latin1`), and a host that receives the file as bytes decodes it with it (invalid UTF-8 says its line) |
| Empty | `rows.csv()` of no rows is the header alone |

### Forms

A form (`application/x-www-form-urlencoded`) is what some APIs take instead of JSON (Stripe's)
and what some send (a form posted by a page). A record `from form` has the keys of JSON, in
brackets: `at "metadata.order"` is the key `metadata[order]`, the items of a list
`lines[0][price]`, `lines[1][price]`. It is sent as `application/x-www-form-urlencoded`.

```typerule
record StripeLine from form:
    quantity: Int
    name: Text at "price_data.product_data.name"
    unit_amount: Decimal at "price_data.unit_amount" decimals 0

record StripeSession from form:
    mode: Text
    reference: Text? at "metadata.reference"
    lines: [StripeLine] at "line_items"
```

```typerule
StripeSession(mode="payment", reference="A-1", lines=[StripeLine(quantity=2, name="Mug", unit_amount=800)]).form()
# mode=payment&metadata%5Breference%5D=A-1&line_items%5B0%5D%5Bquantity%5D=2&line_items%5B0%5D%5Bprice_data%5D%5Bproduct_data%5D%5Bname%5D=Mug&line_items%5B0%5D%5Bprice_data%5D%5Bunit_amount%5D=800
```

The values are text: an optional without a value is left out, `true` and `false` are read as
such (and `1`, `0`), a list may also come as `tags[]=a&tags[]=b`. A map `{Text: T}` is its keys
in brackets, `metadata[reference]=A-1` (Stripe's `metadata`).

### Multipart forms

A multipart form (`multipart/form-data`) is how files are uploaded with their fields: a field
is the part of its name, or of `at "name"`; a value as text (the types of a form), or a `File`
(its bytes, its name and its type); a list of files is the parts of one name.

```typerule
record CatalogueUpload from multipart:
    shop: Text at "shopname"
    catalogue: File at "file"
    pictures: [File] at "picture"
```

An `inbound` of such a record keeps its files in the store of files before the code runs (the
field names each by its hash); a request with one sends each file's bytes with its name and
type ([Files and forms](#files-and-forms)). A part may not be a record.

### Fixed-width

The files of banks (CBI), of legacy systems and of AS/400: each field has its columns, from 1,
both included.

```typerule
record CbiRow from fixed:
    kind: Code at "1..2"
    account: Code at "3..14"
    value_date: Date at "15..20" format "%d%m%y"
    amount: Decimal at "21..33" decimals 2      # 0000000001250 is 12.50
    sign: Code at "34"                          # one column
    description: Text at "35..64"
    cro: Int? at "65..74"
```

```typerule
let rows = CbiRow.parse_rows(text)  # `line 3, columns 21..33 (`amount`): digits were expected, not `0000000012,50``
rows.fixed()                        # 611234567     2711260000000001250CFattura 118 …\r\n
```

| Rule | Detail |
|---|---|
| Columns | `at "11..20"` or `at "7"`, counted in characters; every field has them, and two fields may not overlap. The columns no field declares are spaces when written; a line shorter than the record reads as if it went on with spaces |
| Text | left-aligned, padded with spaces (the spaces after it are not part of it when read); a text longer than its columns is an error, never cut. Enums, dates (`format "%d%m%y"`, else ISO 8601) and booleans (`1` / `0`, or `format "S/N"`) are written the same way |
| Numbers | right-aligned, padded with zeros, the sign first (`-0042`). A `Decimal` says how many of its last digits are decimals, `decimals 2`, and no separator is written; a number that does not fit is an error |
| Empty | columns of spaces are none for an optional field, the empty text for a `Text`, an error for the others |
| Options | `encoding` (`"utf-8"`, `"latin1"`, or an EBCDIC code page, below); `length`, the length of a record when it goes on after its last field (else the end of its last field). Lines end with `\r\n` when written |
| Not yet | a file mixing records of several layouts is read one layout at a time; binary numbers (COMP) and the zoned numbers of ASCII files are not read |

**EBCDIC.** The files of mainframes and AS/400, sent as they are (a binary transfer), are in
EBCDIC: `encoding="ibm-280"` (Italy), `"ibm-1144"` (Italy, with `€`), `"ibm-037"` and
`"ibm-1140"` (United States), `"ibm-273"` and `"ibm-1141"` (Germany, Austria), `"ibm-285"`
and `"ibm-1146"` (United Kingdom), `"ibm-297"` and `"ibm-1147"` (France), `"ibm-500"` and
`"ibm-1148"` (international). Then the file is records of bytes back to back, without new
lines, each `length` bytes; columns count bytes. A number may be held in two ways besides
its digits:

| Field | Bytes | Example |
|---|---|---|
| `qty: Int at "13..15" zoned` | a digit a byte, the sign in the first half of the last byte (`C` positive, `D` negative; `F` read as positive) | `-3` in 3 bytes: `F0 F0 D3` |
| `amount: Decimal at "16..19" packed decimals 2` | packed decimal (COMP-3): two digits a byte, the sign in the last half-byte; `n` bytes hold `2n - 1` digits | `1234.56` in 4 bytes: `01 23 45 6C` |

A packed or zoned field of spaces (or of zeros, `low-values`) is none for an optional field.
`rows.fixed()` and `parse_rows(text)` of such a record give and take the text of the bytes,
a character each, so that `CbiRow.parse_rows(rows.fixed()) == rows` holds; to write the file
itself, `write(path, rows)` in an outbound.

```text
record 3, bytes 16..19 (`amount`): not a packed decimal: its last half-byte (0x7) is not a sign (C, D or F)
```

### In every format

| Rule | Detail |
|---|---|
| `format "…"` | how a date or an instant is written (`format "%d/%m/%Y"`, chrono's patterns), or the text of true and false (`format "S/N"`); in JSON, `format "base64"`: a text, a record or a list written in base64, and `format "text"`: a number written as a string ([JSON](#json)). Refused on other types |
| `decimals N` | a `Decimal` is written with exactly `N` decimals (`12.50`); one with more is refused, not rounded (round it first). Refused on other types |
| Not in a format | a record of the database (`Customer`): send its id, or a record `from` the format made of its fields; amounts with a currency: a `Decimal` and a `Code`. A record inside one is `from` the same format |
| `File` | in a record `from json` or `from xml`: base64 text, read as a file kept in the store of files (a label inside an answer); sent in a request, the file's bytes in base64 (`.json()` and `.xml()` in the code keep its reference, `sha256:…`); a part of its own in one `from multipart` |
| Refused | what the format cannot hold (a list in a CSV cell, a list of lists in XML, a map or a `Json` but in JSON and forms), an `at` that is not in the syntax of the format, an unknown option, a prefix not declared, `parse` on a file of rows (`parse_rows`), and `at`, `format`, `decimals`, `key`, `ns` outside a record `from` a format |
| Only records | `entity X from json` is refused: what comes from outside has no identity until the code makes a record of it |
| Equality | a record read equals the same record built in code (`PosRow.parse_rows(rows.csv()) == rows`) |

## Without `outbound`: an integration takes them

The events no `outbound` delivers can be delivered by a program of your own, anywhere, which
takes them through the [HTTP API](/reference/http-api) and says what came of each. It is the
way out for whatever a connection does not cover yet (a protocol, a conversation of several
calls, a system behind a firewall):

```bash
# up to 50 events, each leased to you for 60 seconds: no one else gets them meanwhile
curl -H "Authorization: Bearer $TOKEN" "https://shop.typerule.app/v1/outbox?events=OrderShipped&limit=50&lease=60"
```

```json
{"events": [{"id": 41, "key": "typerule-3f9a0c1d2b4e5f60-41", "event": "OrderShipped", "tx": 1207,
  "created_at": "2026-11-27T10:14:03Z", "attempts": 0, "data": {"number": "A-1042"}}],
 "lease_until": "2026-11-27T10:15:03Z"}
```

```bash
curl -X POST -H "Authorization: Bearer $TOKEN" -d '{"ids": [41]}' https://shop.typerule.app/v1/outbox/ack
curl -X POST -H "Authorization: Bearer $TOKEN" -d '{"id": 42, "error": "the ERP is down", "retry_after": 300}' https://shop.typerule.app/v1/outbox/nack
```

| Call | Effect |
|---|---|
| `GET /v1/outbox` | pending events whose commit is confirmed, oldest first, that no `outbound` delivers and no one else holds: `events` (a list of kinds), `limit` (1 to 500, 50), `lease` (10 to 3600 seconds, 60). Each is leased to the caller until `lease_until`; one neither acknowledged nor refused by then is handed out again |
| `POST /v1/outbox/ack` | `{"ids": […]}`: delivered. Answers the ids that were pending |
| `POST /v1/outbox/nack` | `{"id", "error", "retry_after"?, "final"?}`: not delivered; handed out again after `retry_after` seconds (30 when not given), or failed for good with `"final": true` |

The same rules as the server's deliveries: at least once (use `key` to ignore what you have
seen), the same states and the same log, with `pull:<user>` as the connection. Only a token
of a user who may edit `User.roles` takes the outbox: its events may carry anything the app
sends out.

## On TypeRule Cloud

Each environment of a project (production, a preview, a fork) has values of its own, set
with the CLI:

```bash
typerule cloud env set SHOP_NAME Acme
typerule cloud env set SHOP_TOKEN                     # asks for the value without showing it
typerule cloud env set SHOP_TOKEN --environment feat-x--shop
typerule cloud env list                               # names only, and what typerule.toml declares and is not set
typerule cloud env unset SHOP_NAME
typerule cloud env pull > .env                        # the values themselves: an owner of the team only
```

| Rule | Detail |
|---|---|
| Encrypted | each value is encrypted in the platform's database; `list` never shows one, `pull` (owners only) writes them out for local development |
| Applied | at the app's next start: a running app restarts within seconds |
| Production | a deploy fails while a variable without a default has no value: `✗ a variable is not set: SHOP_TOKEN (declared in typerule.toml, [vars], without a default)` |
| Previews, forks and drafts | they copy production's data but never its values (picked ones can be copied from the console), and send no event: their events are captured, not sent ([Trying integrations](#trying-integrations)), so a copy of production never sends with production's connections |
| Egress | connections reach public addresses only: what is in another network goes through an [agent](#on-premise-agents) |
| Who | people change and read values; a project's token (CI) cannot |

## On-premise agents

A database, an SFTP server, a printer or a cash register in a company's network is behind
its firewall: TypeRule cannot reach it, and the company does not want to open a port. An
**agent** is a program installed in that network (`typerule agent`, the same binary as
`typerule`, on Linux, Windows or macOS) that opens connections **only outwards**, to the app,
takes the jobs of the connections it runs, and sends back what came of them.

```toml
[connections.erp]
kind = "postgres"
url = "postgres://erp.lan:5432/gestionale"   # an address of that network
user = "typerule"
password = { var = "ERP_PASSWORD" }
location = "agent:milano"                    # the agent `milano` runs it
```

A connection of any kind runs on an agent with `location = "agent:<name>"`: a database, files
over SFTP or FTP, a mailbox, a printer, an HTTP service of the network. The app plans the jobs
(a pull due, an event to deliver) as for any connection; the agent runs them.

**Its credentials stay with the agent.** The job carries the connection as declared in
typerule.toml, never the values of its variables: the agent reads them from its own environment
(and the `.env` next to its config). A variable used only by connections that agents run is not
needed where the app runs (`typerule cloud env set` is not asked for it).

### Install and register

In the studio, **Integrations → Agents → Add an agent** (an admin) gives a one-time code, valid
for an hour. On a machine of that network:

```bash
typerule agent run --server https://shop.typerule.app --code K7QD-9XMP-2RTA
```

The agent registers with the code and keeps its key in `typerule-agent.toml` in the folder it
runs in, readable by its user only; the code cannot be used again. Then `typerule agent run` in
that folder, as a service of the system (systemd, a Windows service, launchd), whenever the
machine starts. Several agents for one project (one per site), each with its name.

| Rule | Detail |
|---|---|
| Connections | only outwards, HTTPS to the app: it asks for its jobs (`GET /v1/agent/jobs`, held open up to 20 s) and sends back what came of them |
| Kept | only the SHA-256 of the code and of the key, never them |
| Status | the studio shows each agent connected or not, its version and when it was last seen |
| Not connected | a job waits a little for it (45 s), then fails as a connection that does not answer would: tried again later |
| Revoked | **Revoke** in the studio (or `typerule agent revoke <name>`): it receives nothing more within 5 s, its key no longer valid; registering the name again needs a new code |
| TypeRule Cloud | an app asleep is not woken by its agent asking for jobs: it wakes when a pull or a delivery falls due, and the agent gets the job at its next request (within 20 s) |
| Upgrade | `typerule agent upgrade` (the latest release of `typerule`) |
| ODBC | the drivers of ODBC (DB2 for i, the AS/400) are installed where the agent runs, not in the cloud |

## Trying integrations

Where nothing must reach the other systems — a preview, a fork or a draft of TypeRule Cloud,
and `typerule dev` — an admin tries the integrations with the data of the app, in Studio's page
**Integrations** (and with the same calls over HTTP and to AI agents):

| What | How |
|---|---|
| A message, as if it came | the body as the other system sends it, for an inbound: kept and handled in a transaction of its own, as a message that came (a webhook, a pulled row, an email) |
| Replay | a message of the inbox (done or not) run by the code of now on the data as it is: what it would create, change and emit, or why it would be rejected; nothing written. Also in production |
| Handle again | a message done, rejected or skipped, handled again by the code of now, for real |
| What would have gone out | each event is run up to its request and kept instead of sent: the HTTP request (method, address, headers with the credentials hidden, body), the email (as it reads, with its attachments), the file, the row of the other database, the label for the printer. A variable not set where it runs shows as `‹NAME not set›` |
| What the other side answers | the outbound's **stub**: delivered with no reply (by default), delivered with the reply you write (read by its `reply`), or failed with an error; the `on … delivered` and `on … failed` reactions run as they would |
| Save as test | a message and what its handling emitted become a test of the project: the body in `tests/inbox/<inbound>-<id>.json`, and a test that receives it and expects those events (who may edit the code) |

Each connection's events go one of three ways, chosen on the same page:

| Mode | Its events |
|---|---|
| capture | run up to the request, kept, given the stub's outcome: the default where events are not sent |
| hold | left in the outbox, nothing tried; when the connection sends again (or in production), they go out at once |
| send | sent for real, with the environment's variables: point them at the other system's test environment, where it has one |

In production every connection sends and messages are only handled as they come; replaying
a message is the only one of these allowed there. `typerule dev` with its variables sends, as
before; a connection set to capture there captures. The choices are the app's data (kept in its
database), copied with it to a fork and changed there.

## In tests

Tests do not read the environment, so that they give the same result everywhere: `env.NAME`
is the variable's `test` value, else its default; reading a variable that has neither fails
the test. Tests send nothing and receive nothing: `receive` plays a message coming in,
`expect sent` checks what was emitted, and `deliver` plays the other side's answer
([Testing](/reference/testing#integrations)).

```toml
[vars]
MAX_LINES = { type = "Integer", default = "50", test = "5" }
```

```typerule
test "shipping names the shop":
    let o = Order(number="A1", customer_email="a@example.com")
    o.ship()
    expect o.note == "shipped by Acme"
```
