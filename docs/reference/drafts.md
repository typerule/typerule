# Drafts: editing the code in the browser

In TypeRule Cloud, an admin of an app changes its code from the browser, without git or a
computer of their own, and without touching production until the change is ready. They work in
a **draft**: a copy of the app with production's data as it was when the draft was made, and
production's code.

## Starting a project in the browser

Nothing to install: in the console, **Start in the browser** takes a name, makes the project and
deploys the app `typerule init` makes (customers, products, orders, with its tests), through the
pipeline as any deploy. When it is online, its code opens in a new tab: your draft, signed in as
the app's user with your email (added for it, without an invitation). From there it is the
editor below; **Publish to production** makes the next version of the app. A project made from
the command line, with nothing deployed yet, has the same button on its page.

The sources are the same as on a computer: `typerule init` there and the console's project are
the same project, and `typerule cloud deploy` from a folder replaces what the browser published.

## Opening a draft

In the app, **your account → Edit the code** (shown to who may edit `User.roles`) opens your
last draft in a new tab, already signed in, at the code. The first time, it is made: a copy of
production's data and code, at `edit-1--<app>.typerule.app` (the next one is `edit-2--…`). It
takes a few seconds; the next times the same draft opens at once.

A person can have several drafts, one for each change they work on in parallel. In the console,
the project's **Environments** card has:

- **New draft to edit the code**: a new draft from production as it is now;
- **Edit the code** on each fork and draft: its code, signed in. A plain fork becomes a draft
  (its base is the version of production it runs), and you one of its editors.

Drafts count among the previews and forks of the plan (`max_environments`). A draft is listed
with the other environments, with who edits it, and removed there like a fork.

Each environment has its own [variables](#variables): a draft or a fork does not take
production's values.

Writes in a draft never reach production: it is a fork (its events go nowhere, its emails are
sent as a fork's are).

## Working in it

The editor is the one of `typerule serve --editors` ([the code of the project](/reference/http-api#the-code-of-the-project)):
files, the compiler's messages as you type, the tests, the diff. The changes and the diff are
measured against the draft's **base**: production's code as it was when the draft was made,
or when it last pulled.

**Apply to the draft** is a release on the draft's data: check, tests, a dry run on the copy of
the data, the database brought to the new model, the server reloaded. Every version applied is
kept (the draft's history), and the draft wakes on it on any node. What is saved and not applied
stays on the node that holds the draft: apply to keep it.

## When production moves on

Several people work at once, each in their draft (or on a computer, pushing to GitHub). When
production gets a version the draft does not have, the column on the right says so: which
deploys, by whom, when. **Pull from production** merges them into the draft's files, three ways,
as git does:

- a file only production changed is taken;
- a file only the draft changed stays;
- a file both changed is merged line by line; where both changed the same lines, the file gets
  the two between markers, and the file is listed as a conflict:

```text
<<<<<<< this draft
    finished: Bool default false
=======
    done: Bool default true
>>>>>>> production (deploy 10)
```

Keep the lines you want, remove the markers, then apply: a file with markers is not applied.
After the pull the draft's base is production's new version. With GitHub, the pull takes the
production branch as it is, also the commits pushed from a computer.

**Other drafts** lists the project's other drafts: who edits them, what they applied last,
whether they are behind production. **Pull** merges what one of them applied into yours (the
same three ways), **Open** opens it.

## The draft's data

The column says when the draft's data was copied from production. **Refresh data** replaces it
with a copy of production's data now (what was written in the draft goes, the code stays): the
draft restarts on it, migrated to the version it applied last. In the console, the
**Environments** card has the same for forks and drafts (**Copy data again**), and **Erase data**
starts one again empty, with the seeds.

## Publishing

**Publish to production** sends what the draft runs, and only that (a change not applied yet is
refused: it has not run on the data). A draft behind production is refused too: pull first, so
that nobody's work is overwritten.

| The project | Publishing |
|---|---|
| deploys from GitHub | a commit on the production branch, in the project's folder, with the message and its author; its push deploys production as any push (the GitHub App needs to write the repository's contents) |
| deploys from the command line | a deploy of production from the draft's files, through the pipeline: check, tests, the migration tried on a copy of production's data, then live |

Production's data is not the draft's: the pipeline tries the migration on a copy of it again,
and refuses the deploy if it does not fit (a required field without a `default`, for records
production has and the draft had not). The column follows the deploy: in the queue, deploying,
online, or failed with its error and its log. Production keeps the version before; correct the
draft, apply, publish again.

## Variables

The values of the variables (`[vars]` of `typerule.toml`) are per environment: a draft or a fork
starts with none of production's, so that its copy of the data does not reach the services
production talks to with production's keys. Set them on the console's **Environment Variables**
page, choosing the environment (a `.env` pasted there adds them all). **Copy from
production…** lists production's variables to tick one by one: the ones the draft may use (a
read-only key, say) take production's value, copied on the server and never shown; the others
stay unset. Copying is for the team's owners, and goes to the audit log by name.

## AI agents in a draft

An agent connected to the draft and allowed to work on the code ([AI agents](/reference/agents))
changes the files, runs the tests and applies them to the draft; publishing to production is
left to a person, from the editor.

## The calls

| Call | What it does |
|---|---|
| `GET /v1/dev/draft` (production) | `{can}`: whether this user may open a draft |
| `POST /v1/dev/draft` (production) | `{host, url, signed_in}`: their draft, made if they have none; `url` signs them in there |
| `GET /v1/dev/status` (draft) | also `draft: {production, publishes_to, versions}`; `commits` are the versions applied |
| `POST /v1/dev/commit {message}` (draft) | applies the files to the draft: steps `check`, `tests`, `dry run`, `apply`, `save` |
| `POST /v1/dev/publish {message}` (draft) | `{version, published}`: `published.github {repository, branch, sha, url}` or `published.deploy {number, url}`; `409` when behind production |
| `GET /v1/dev/draft/status` (draft) | `{base, behind, github, data_copied_at, published, drafts}`: what the column shows; `published.deploy` with `status`, `error`, `log` |
| `POST /v1/dev/pull {from?}` (draft) | production's changes (or the draft `from`'s) merged: `{from, result: {taken, merged, conflicts, added, deleted}, changes}` |
| `POST /v1/dev/draft/refresh` (draft) | `202`: the data copied from production again, the draft restarting |
