// The files the editors take from this grammar and from the VS Code extension, made here so
// that there is one source for each:
//
// - queries/helix/: the queries in the names Helix gives its captures (constant.numeric for a
//   number, keyword.control.conditional for `if`);
// - ../zed/languages/typerule/: the highlights and the outline, as they are;
// - ../sublime/: the TextMate grammars of ../vscode/syntaxes as property lists;
// - ../vscode/themes/: the colours of the website's code (site/.vitepress/code-themes.ts) as
//   colour themes of VS Code and Cursor, with the language server's semantic tokens.
//
// node scripts/sync-editors.mjs      writes them
// node scripts/check-sources.mjs     fails when one is not up to date

import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';

const here = resolve(import.meta.dirname, '..');
const site = await import(resolve(here, '../../site/.vitepress/code-themes.ts'));
const editors = resolve(here, '..');
const read = (p) => readFileSync(resolve(here, p), 'utf8');

// the captures of queries/highlights.scm that Helix spells differently
const HELIX = {
  'number': 'constant.numeric',
  'boolean': 'constant.builtin.boolean',
  'string.escape': 'constant.character.escape',
  'keyword.conditional': 'keyword.control.conditional',
  'keyword.repeat': 'keyword.control.repeat',
  'keyword.return': 'keyword.control.return',
  'keyword.import': 'keyword.control.import',
  'keyword.modifier': 'keyword.storage.modifier',
  'function.call': 'function',
  'function.method.call': 'function.method',
  'type.definition': 'type',
  'property': 'variable.other.member',
};

const made = (from) => `; Made by editors/tree-sitter-typerule/scripts/sync-editors.mjs from ${from}: edit that one.\n\n`;

const HELIX_INDENTS = `[
  (block)
  (parenthesized)
  (arguments)
  (list)
  (braces)
] @indent

[
  ")"
  "]"
  "}"
] @outdent
`;

// a property list, the format of a Sublime Text .tmLanguage
function plist(value, depth = 1) {
  const pad = '\t'.repeat(depth);
  const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
  if (Array.isArray(value)) {
    return `<array>\n${value.map((v) => `${pad}${plist(v, depth + 1)}\n`).join('')}${'\t'.repeat(depth - 1)}</array>`;
  }
  if (typeof value === 'object' && value !== null) {
    const entries = Object.entries(value)
      .filter(([k]) => k !== '$schema')
      .map(([k, v]) => `${pad}<key>${esc(k)}</key>\n${pad}${plist(v, depth + 1)}\n`)
      .join('');
    return `<dict>\n${entries}${'\t'.repeat(depth - 1)}</dict>`;
  }
  if (typeof value === 'boolean') return value ? '<true/>' : '<false/>';
  if (typeof value === 'number') return `<integer>${value}</integer>`;
  return `<string>${esc(String(value))}</string>`;
}

function tmLanguage(json, fileTypes) {
  const grammar = JSON.parse(readFileSync(resolve(editors, 'vscode/syntaxes', json), 'utf8'));
  grammar.fileTypes = fileTypes;
  return `<?xml version="1.0" encoding="UTF-8"?>
<!-- Made by editors/tree-sitter-typerule/scripts/sync-editors.mjs from editors/vscode/syntaxes/${json}: edit that one. -->
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
${plist(grammar)}
</plist>
`;
}

// the website's colours, for the whole editor: its code as on the website, the rest of the
// window in the same tones
function vscodeTheme(label, type, p, ui) {
  const base = site.theme(label, type, p);
  const theme = {
    $schema: 'vscode://schemas/color-theme',
    name: label,
    type,
    semanticHighlighting: true,
    colors: { ...base.colors, ...ui },
    tokenColors: base.tokenColors,
    // the language server's tokens, coloured as the website colours the same words
    semanticTokenColors: {
      keyword: { foreground: p.kw, bold: true },
      type: p.type,
      class: p.type,
      interface: p.type,
      enum: p.type,
      enumMember: p.type,
      namespace: p.type,
      typeParameter: p.num,
      function: p.fn,
      method: p.fn,
      property: p.fg,
      variable: p.fg,
      string: p.str,
      number: p.num,
      comment: p.comment,
    },
  };
  return `${JSON.stringify(theme, null, 2)}\n`;
}

const DARK_UI = (p) => ({
  'editorCursor.foreground': p.kw,
  'editor.selectionBackground': '#fde04730',
  'editor.lineHighlightBackground': '#ffffff08',
  'editorLineNumber.foreground': '#4b4b4f',
  'editorLineNumber.activeForeground': p.punct,
  'editorIndentGuide.background1': '#2a2b2f',
  'editorWhitespace.foreground': '#2f3034',
  'sideBar.background': '#161719',
  'activityBar.background': '#161719',
  'titleBar.activeBackground': '#161719',
  'statusBar.background': '#161719',
  'statusBar.foreground': p.punct,
  'panel.background': '#161719',
  'editorGroupHeader.tabsBackground': '#161719',
  'tab.inactiveBackground': '#161719',
  'tab.activeBackground': p.bg,
  'focusBorder': '#fde04760',
});

const LIGHT_UI = (p) => ({
  'editorCursor.foreground': p.kw,
  'editor.selectionBackground': '#17171720',
  'editor.lineHighlightBackground': '#00000008',
  'editorLineNumber.foreground': '#b5b5b5',
  'editorLineNumber.activeForeground': p.punct,
  'sideBar.background': '#ececec',
  'activityBar.background': '#ececec',
  'titleBar.activeBackground': '#ececec',
  'statusBar.background': '#ececec',
  'statusBar.foreground': '#525252',
  'panel.background': '#ececec',
  'editorGroupHeader.tabsBackground': '#ececec',
  'tab.inactiveBackground': '#ececec',
  'tab.activeBackground': p.bg,
});

export function outputs() {
  const highlights = read('queries/highlights.scm');
  const helix = highlights.replace(/@([a-z][\w.]*)/g, (all, name) =>
    HELIX[name] ? `@${HELIX[name]}` : all,
  );
  return {
    [resolve(here, 'queries/helix/highlights.scm')]: made('queries/highlights.scm') + helix,
    [resolve(here, 'queries/helix/indents.scm')]: made('queries/indents.scm') + HELIX_INDENTS,
    [resolve(editors, 'zed/languages/typerule/highlights.scm')]: made('queries/highlights.scm') + highlights,
    [resolve(editors, 'zed/languages/typerule/outline.scm')]: made('queries/outline.scm') + read('queries/outline.scm'),
    [resolve(editors, 'vscode/themes/typerule-dark.json')]: vscodeTheme('TypeRule Dark', 'dark', site.darkPalette, DARK_UI(site.darkPalette)),
    [resolve(editors, 'vscode/themes/typerule-light.json')]: vscodeTheme('TypeRule Light', 'light', site.lightPalette, LIGHT_UI(site.lightPalette)),
    [resolve(editors, 'sublime/TypeRule.tmLanguage')]: tmLanguage('typerule.tmLanguage.json', ['tr', 'trp']),
    [resolve(editors, 'sublime/TypeRule Interface.tmLanguage')]: tmLanguage('tri.tmLanguage.json', ['tri']),
  };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  for (const [path, text] of Object.entries(outputs())) {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, text);
  }
}
