# AI agents

Every project is an [MCP](https://modelcontextprotocol.io) server: Claude, ChatGPT, Cursor, VS
Code or any assistant that speaks MCP connects to it, signs in **as one of its users**, and works
in the app with that user's permissions. The address is the project's own, followed by `/mcp`:
`https://acme.typerule.app/mcp` in the cloud, `http://localhost:8080/mcp` with `typerule dev`.

## Connecting one

In the app, **your account → AI agents** shows the address and a way for each agent:

| Agent | How |
|---|---|
| Claude (claude.ai, the desktop app) | copy the address; in Claude, **Settings → Connectors → Add custom connector**, paste it, **Connect** |
| Claude Code | `claude mcp add --transport http acme https://acme.typerule.app/mcp`, then `/mcp` to sign in |
| Any coding agent | `npx add-mcp https://acme.typerule.app/mcp -g`: it asks which agents of the computer to add it to |
| Cursor, VS Code | the **Add to Cursor**, **Add to VS Code** buttons |
| Another | the address: it finds how to sign in by itself |

Nobody edits a configuration file: the agent opens the project's page in the browser, the user
signs in as always (the email code), and chooses what the agent may do. claude.ai reaches only
addresses on the internet; on your computer use the desktop apps or Claude Code.

## What the user allows

| | The agent may |
|---|---|
| always | **read** what the user may read: the model, the records, their history, search, diagrams |
| **Make changes to the data** | create and change records, run actions, as the user |
| **Work on the code** | read and change the project's files, check them, run the tests, deploy (shown only to who may edit the code) |

Leaving both unticked connects it to read only. The agent acts as the user: the rules of the
project hold for it as for them, and what it writes is in the history with its name (the cause
reads `agent Claude, as user 7: API request …`; [Explaining a transaction](/reference/testing#explaining-a-transaction)).
Each user sees the agents they connected under **AI agents**, and disconnects one with a click:
its tokens stop at once.

## The project's policy

An admin (who may edit `User.roles`) sets, on the same page, what agents may do: a level for
everyone — no agents, read, read and change the data, also the code — and a ceiling for some
roles. A user with several roles gets the lowest ceiling among them: a role kept out stays out.
The policy holds at every request, also for the agents connected before it changed.

Finer limits go in the code. `current.agent` is the name of the agent acting for the user, or
`none` for a person, so the [rules](/reference/security) can tell them apart:

```typerule
role Clerk:
    read, create, edit Order
    run Order.confirm, Order.cancel

# a person cancels an order, an agent does not
deny run Order.cancel where o => current.agent != none

# nor does it touch the prices
deny edit Product.price where p => current.agent != none
```

## The tools

| Tool | Does |
|---|---|
| `describe_model` | the entities with their fields, actions, flows and rules |
| `query`, `get_record`, `record_history`, `search` | reads, as the [HTTP API](/reference/http-api) does |
| `diagram` | a [diagram](/reference/diagrams): the states of a flow, the sequence of an action, the rules, a formula |
| `preview_transaction` | what a transaction would do, step by step, **without saving it** |
| `transact` | a transaction, with `base` and an idempotency key as `/v1/tx` |
| `explain_transaction` | who asked what in a transaction and who wrote each field; why a rule of a record has not run |
| `integration_messages`, `replay_message` | what came in, went out and would have gone out (captured), each with its log; a message run by the code of now, nothing written (admins) |
| `receive_message`, `handle_again`, `set_stub` | a message as if it came, a message handled again, what the other side answers a captured event: where nothing is sent ([Trying integrations](/reference/connections#trying-integrations); with permission to change the data) |
| `list_files`, `read_file`, `write_file`, `delete_file`, `check_code`, `run_tests`, `deploy_code` | the code, for an agent allowed it; in a [draft](/reference/drafts), `deploy_code` applies to the draft, and publishing is a person's |

The reference of the language is a resource of the server (`typerule://docs/expressions`, …), so
that an agent writes queries and code in it.

## How it signs in

The project is an OAuth 2.1 server of its own, as MCP asks:

| | |
|---|---|
| `/.well-known/oauth-protected-resource` | the MCP endpoint and its authorization server; a request to `/mcp` without a token answers 401 pointing to it |
| `/.well-known/oauth-authorization-server` | the endpoints, PKCE S256, public clients |
| `POST /oauth/register` | an agent registers itself (dynamic client registration): its name and the addresses it may be sent back to (https, or http on localhost, or an app's scheme) |
| `GET /oauth/authorize` | the user signs in and allows the agent; the page cannot be framed by another site |
| `POST /oauth/token` | the code with its PKCE verifier, or a refresh token, for tokens: an hour for access, 60 days for refresh, each good once |
| `POST /v1/ai-agents` | `{"op": "list"}`, `{"op": "disconnect", "client_id"}`, `{"op": "allow", "default", "roles"}` (admins) |

An [API token](/reference/cli#api-tokens-typerule-token) works at `/mcp` too, as its user, within the
same policy.
