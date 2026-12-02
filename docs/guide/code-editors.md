# Code editors

Everything an editor knows about TypeRule comes from two pieces, and any editor can use them:

- **the language server**, `typerule lsp`, in the `typerule` binary you
  [installed](/guide/installation). It speaks the standard Language Server Protocol on its
  standard input and output, and gives errors while you type, go to definition, hover with
  types and units, references, rename, completion, the outline, and semantic colours (entities,
  stored fields, formulas, actions, units);
- **a grammar**, for the colours, folding and indentation before the language server has
  answered, and where it does not run: a [TextMate grammar](https://github.com/typerule/typerule/tree/main/editors/vscode/syntaxes)
  (VS Code, Cursor, JetBrains, Sublime Text) or a
  [tree-sitter grammar](https://github.com/typerule/typerule/tree/main/editors/tree-sitter-typerule)
  (Zed, Neovim, Helix).

| Editor | Colours | Language server | What you install |
|---|---|---|---|
| [VS Code, Cursor, Windsurf, VSCodium](#vs-code-and-cursor) | TextMate | built in | the extension in `editors/vscode` |
| [Zed](#zed) | tree-sitter | built in | the extension in `editors/zed` |
| [Neovim](#neovim) | tree-sitter | built in (0.11 and later) | a few lines of configuration |
| [Helix](#helix) | tree-sitter | built in | a few lines of `languages.toml` |
| [JetBrains IDEs](#jetbrains-ides) | TextMate | the LSP4IJ plugin | a plugin and two settings |
| [Sublime Text](#sublime-text) | TextMate | the LSP package | a package and two files |
| [Emacs](#emacs) | basic | Eglot (built in) | a few lines of Emacs Lisp |

Every editor needs the `typerule` binary on the `PATH`: check with `typerule --version`. The
files are `.tr` (the model), `.trp` and `.tri` (interfaces); a project is the folder with a
`typerule.toml`.

The files of `editors/` are in the repository, [github.com/typerule/typerule](https://github.com/typerule/typerule):
clone it once to install from it.

```bash
git clone https://github.com/typerule/typerule
```

## VS Code and Cursor

The extension in `editors/vscode` gives highlighting for `.tr` and `.tri` files, the language
server, indentation after `:` and folding by indentation. Build and install it:

```bash
cd typerule/editors/vscode
npm install
npx @vscode/vsce package --skip-license --allow-missing-repository
```

```bash
code --install-extension typerule-*.vsix --force       # VS Code
cursor --install-extension typerule-*.vsix --force     # Cursor
windsurf --install-extension typerule-*.vsix --force   # Windsurf
codium --install-extension typerule-*.vsix --force     # VSCodium
```

The extension looks for the `typerule` binary in this order:

1. the `typerule.serverPath` setting;
2. `target/release/typerule` or `target/debug/typerule` in the open folder or up to three folders
   above it;
3. `typerule` on your `PATH`.

After rebuilding `typerule`, run **Developer: Reload Window** to restart the language server.

Above every entity, flow and action the extension shows a link, **Rules**, **Diagram: the
states**, **Diagram: what happens**: it opens the [diagram](/reference/diagrams) beside the code,
redrawn when a file is saved (the state and sequence diagrams drawn by Mermaid, which comes with
the extension; the rules as a table whose places go to the code). **Copy Mermaid** copies it as
text. Other editors get the same through the language server's request `typerule/graph`
(`{uri, kind, subject}` → `{text, diagram}`) and its code lenses.

The extension also has the colours of this website: **Preferences: Color Theme**
(<kbd>⌘K</kbd> <kbd>⌘T</kbd>, or <kbd>Ctrl+K</kbd> <kbd>Ctrl+T</kbd>) and choose **TypeRule Dark**
or **TypeRule Light**. They colour the language server's tokens too (entities, fields,
formulas, units) the way the website colours the same words.

## Zed

The extension in `editors/zed` gives the tree-sitter grammar (highlighting, the outline,
brackets, indentation) and starts `typerule lsp`. Zed builds an extension from its sources, so
it needs Rust installed with [rustup](https://rustup.rs).

1. In Zed, open the command palette and run **zed: install dev extension**.
2. Choose the folder `typerule/editors/zed`.

Open a `.tr` file: the status bar shows **TypeRule**, and the language server starts on its
own. Its messages are in **dev: open language server logs**.

## Neovim

Neovim 0.11 starts language servers by itself; the colours come from the tree-sitter grammar,
built by [nvim-treesitter](https://github.com/nvim-treesitter/nvim-treesitter), and from the
language server's semantic colours even without it.

The language server, in `init.lua`:

```lua
vim.filetype.add({ extension = { tr = "typerule", trp = "typerule", tri = "typerule" } })

vim.lsp.config("typerule", {
  cmd = { "typerule", "lsp" },
  filetypes = { "typerule" },
  root_markers = { "typerule.toml", ".git" },
})
vim.lsp.enable("typerule")
```

The grammar, with nvim-treesitter (its `main` branch):

```lua
vim.api.nvim_create_autocmd("User", {
  pattern = "TSUpdate",
  callback = function()
    require("nvim-treesitter.parsers").typerule = {
      install_info = {
        url = "https://github.com/typerule/typerule",
        branch = "main",
        location = "editors/tree-sitter-typerule",
      },
    }
  end,
})

vim.api.nvim_create_autocmd("FileType", {
  pattern = "typerule",
  callback = function()
    vim.treesitter.start()
    vim.wo.foldexpr = "v:lua.vim.treesitter.foldexpr()"
    vim.bo.indentexpr = "v:lua.require'nvim-treesitter'.indentexpr()"
  end,
})
```

Then the queries (what to colour, fold and indent), and the parser:

```bash
mkdir -p ~/.config/nvim/queries/typerule
for q in highlights folds indents; do
  curl -fsSL -o ~/.config/nvim/queries/typerule/$q.scm \
    https://raw.githubusercontent.com/typerule/typerule/main/editors/tree-sitter-typerule/queries/$q.scm
done
nvim -c "TSInstall typerule"
```

## Helix

In `~/.config/helix/languages.toml`:

```toml
[[language]]
name = "typerule"
scope = "source.typerule"
file-types = ["tr", "trp", "tri"]
roots = ["typerule.toml"]
comment-token = "#"
indent = { tab-width = 4, unit = "    " }
language-servers = ["typerule"]

[language-server.typerule]
command = "typerule"
args = ["lsp"]

[[grammar]]
name = "typerule"
source = { path = "/path/to/typerule/editors/tree-sitter-typerule" }
```

with the path of your clone of the repository. Then build the grammar, and copy the queries
written in Helix's names:

```bash
hx --grammar build
mkdir -p ~/.config/helix/runtime/queries/typerule
cp typerule/editors/tree-sitter-typerule/queries/helix/*.scm ~/.config/helix/runtime/queries/typerule/
hx --health typerule
```

`hx --health typerule` should show the language server found, and highlights and indents
available.

## JetBrains IDEs

IntelliJ IDEA, WebStorm, PyCharm, RustRover and the other JetBrains IDEs use the language server
through the free [LSP4IJ](https://plugins.jetbrains.com/plugin/23257-lsp4ij) plugin, and the
colours of the VS Code extension through their TextMate support.

1. **Settings → Plugins**: install **LSP4IJ**, and restart.
2. **Settings → Languages & Frameworks → Language Servers**, **+**:
   - *Server*: name `TypeRule`, command `typerule lsp`;
   - *Mappings → File name patterns*: `*.tr`, `*.trp` and `*.tri`, each with the language id
     `typerule`.
3. **Settings → Editor → TextMate Bundles**, **+**: choose the folder `typerule/editors/vscode`.

## Sublime Text

1. With Package Control, install the **LSP** package.
2. **Preferences → Browse Packages…**, then copy into the `User` folder the two grammars of
   `typerule/editors/sublime`: `TypeRule.tmLanguage` and `TypeRule Interface.tmLanguage`.
3. **Preferences → Package Settings → LSP → Settings**:

```json
{
  "clients": {
    "typerule": {
      "enabled": true,
      "command": ["typerule", "lsp"],
      "selector": "source.typerule | source.tri"
    }
  }
}
```

## Emacs

Emacs 29 and later have [Eglot](https://www.gnu.org/software/emacs/manual/html_mono/eglot.html)
built in. A small mode for the files, with the comments, the keywords and the strings, and the
language server, in `init.el`:

```elisp
(defvar typerule-font-lock-keywords
  `((,(regexp-opt '("and" "as" "const" "else" "entity" "enum" "extend" "fn" "for" "from"
                    "if" "import" "in" "is" "ledger" "let" "match" "not" "or" "record"
                    "return" "trait" "when" "where")
                  'symbols)
     . font-lock-keyword-face)
    (,(regexp-opt '("true" "false" "none" "self") 'symbols) . font-lock-constant-face)
    ("\\_<[A-Z][A-Za-z0-9_]*\\_>" . font-lock-type-face)))

(define-derived-mode typerule-mode prog-mode "TypeRule"
  "Major mode for TypeRule sources."
  (modify-syntax-entry ?# "<" typerule-mode-syntax-table)
  (modify-syntax-entry ?\n ">" typerule-mode-syntax-table)
  (modify-syntax-entry ?_ "_" typerule-mode-syntax-table)
  (setq-local comment-start "# ")
  (setq-local indent-tabs-mode nil)
  (setq-local tab-width 4)
  (setq-local font-lock-defaults '(typerule-font-lock-keywords)))

(add-to-list 'auto-mode-alist '("\\.tr[ip]?\\'" . typerule-mode))

(with-eval-after-load 'eglot
  (add-to-list 'eglot-server-programs '(typerule-mode "typerule" "lsp")))
(add-hook 'typerule-mode-hook #'eglot-ensure)
```

## Any other editor

An editor that speaks the Language Server Protocol needs four things:

| | |
|---|---|
| the command | `typerule lsp` (standard input and output) |
| the files | `*.tr`, `*.trp`, `*.tri`, with the language id `typerule` |
| the root of a project | the folder with `typerule.toml` |
| the colours | the TextMate grammars of `editors/vscode/syntaxes`, or the tree-sitter grammar of `editors/tree-sitter-typerule` with its `queries/` |

The tree-sitter grammar reads lines and blocks the way the compiler does: every TypeRule file of
the repository is checked against the compiler's own layout, statement by statement.
