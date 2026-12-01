# The documentation

The pages of the documentation of typerule.com, kept next to the language they describe:

| Where | What |
|---|---|
| `guide/` | getting started: introduction, installation, editors, quick start, what TypeRule is not |
| `tutorial/` | the tutorial, step by step |
| `reference/` | the reference of the language, the engine and the tools |
| `projects/` | the projects of the tutorial, opened in the Sandbox (`tutorial-NN`, `quick-start`); each passes `typerule check` and `typerule test` |
| `public/` | the images of the pages |

They are Markdown for [VitePress](https://vitepress.dev). The website that publishes them
(homepage, theme, Sandbox) is built from them; a page can use the site's components, such as
`<SandboxLink project="tutorial-03" file="shop.tr" />`.

Every ```` ```typerule ```` block of these pages is checked by the core's tests: a block must
parse, and may be refused only for names it doesn't define. A block that shows an error is
followed by the error, which it must produce. Change a page together with the language when
the language changes.
