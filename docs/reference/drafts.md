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
draft in a new tab, already signed in, at the code. The first time, it is made: a copy of
production's data and code, at `edit-1--<app>.typerule.app` (the next person's is `edit-2--…`).
It takes a few seconds; the next times the same draft opens at once.

In the console, the project's **Environments** card has **Edit the code in the browser**: the
same, as the app's user with your email. A draft is listed there with the other environments,
with who edits it, and removed there like a fork.

Writes in a draft never reach production: it is a fork (its events go nowhere, its emails are
sent as a fork's are).

## Working in it

The editor is the one of `typerule serve --editors` ([the code of the project](/reference/http-api#the-code-of-the-project)):
files, the compiler's messages as you type, the tests, the diff. The changes and the diff are
measured against **production's** code.

**Apply to the draft** is a release on the draft's data: check, tests, a dry run on the copy of
the data, the database brought to the new model, the server reloaded. Every version applied is
kept (the draft's history), and the draft wakes on it on any node. What is saved and not applied
stays on the node that holds the draft: apply to keep it.

## Publishing

**Publish to production** sends what the draft runs, and only that (a change not applied yet is
refused: it has not run on the data):

| The project | Publishing |
|---|---|
| deploys from GitHub | a commit on the production branch, in the project's folder, with the message and its author; its push deploys production as any push (the GitHub App needs to write the repository's contents) |
| deploys from the command line | a deploy of production from the draft's files, through the pipeline: check, tests, the migration tried on a copy of production's data, then live |

Production's data has changed since the draft was made: the pipeline tries the migration on
it again, and refuses the deploy if it does not fit. A change to the production branch made
meanwhile refuses the commit: publish again after the draft is up to date with it.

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
| `POST /v1/dev/publish {message}` (draft) | `{version, published}`: `published.github {repository, branch, sha, url}` or `published.deploy {number, url}` |
