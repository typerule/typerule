# TypeRule for VS Code and Cursor

- Syntax highlighting (TextMate grammar) for `.tr` files
- Language server (`typerule lsp`): diagnostics while typing, go to definition, hover with the
  unified view of an entity (own members, `extend`s from other modules, traits), outline,
  semantic colouring (entities, variants, stored fields, formulas, actions, units)
- Interface files (`interfaces/**/*.tri`: apps and saved views): highlighting, and the same
  language server: they are checked with the code (a field renamed in a `.tr` file is an
  error in the `.tri` files that use it, at once), completion of options, entities, fields
  and `@parameters`, hover, go to definition, find references and rename across `.tr` and
  `.tri`
- Indentation after `:` and folding by indentation
- The colours of typerule.com: the themes **TypeRule Dark** and **TypeRule Light**
  (`themes/`, made from `site/.vitepress/code-themes.ts` by
  `editors/tree-sitter-typerule/scripts/sync-editors.mjs`)

## Build and install

```bash
cargo build --release
```

```bash
cd editors/vscode && npm install && npx @vscode/vsce package --skip-license --allow-missing-repository
```

```bash
cursor --install-extension editors/vscode/typerule-0.5.0.vsix --force
```

(`code --install-extension …` for VS Code.)

## Finding the server

The extension looks for the `typerule` binary in this order:
1. the `typerule.serverPath` setting;
2. `target/release/typerule` or `target/debug/typerule` in the open workspace folder or up to
   three folders above it (so opening the repository or `examples/extended` both work);
3. `typerule` on `PATH`.

After `cargo build`, run **Developer: Reload Window** to restart the server with the new binary.
