// TypeRule for VS Code / Cursor: starts `typerule lsp` and connects it to the editor.
const path = require("path");
const fs = require("fs");
const vscode = require("vscode");
const { LanguageClient } = require("vscode-languageclient/node");

let client;

function findServer() {
  const configured = vscode.workspace.getConfiguration("typerule").get("serverPath");
  if (configured) return configured;
  for (const folder of vscode.workspace.workspaceFolders || []) {
    // the workspace can be the repository or a folder inside it (e.g. examples/extended)
    let dir = folder.uri.fsPath;
    for (let i = 0; i < 4; i++) {
      for (const profile of ["release", "debug"]) {
        const candidate = path.join(dir, "target", profile, "typerule");
        if (fs.existsSync(candidate)) return candidate;
      }
      dir = path.dirname(dir);
    }
  }
  return "typerule";
}

function activate(context) {
  const command = findServer();
  const serverOptions = { command, args: ["lsp"] };
  const clientOptions = {
    documentSelector: [
      { scheme: "file", language: "typerule" },
      { scheme: "file", language: "tri" },
    ],
    // the interface files change with the code: tell the server when they change on disk
    synchronize: { fileEvents: vscode.workspace.createFileSystemWatcher("**/*.{tr,tri}") },
    outputChannelName: "TypeRule",
  };
  client = new LanguageClient("typerule", "TypeRule", serverOptions, clientOptions);
  client.start().catch((err) => {
    vscode.window.showErrorMessage(
      `TypeRule: cannot start the language server (${command}). Build it with \`cargo build\` ` +
        `or set "typerule.serverPath". ${err}`
    );
  });
  context.subscriptions.push({ dispose: () => client && client.stop() });
  context.subscriptions.push(
    vscode.commands.registerCommand("typerule.showDiagram", (uri, kind, subject) => showDiagram(context, uri, kind, subject))
  );
}

// A diagram of the code beside it (typerule_analysis::graphs, the image `typerule graph` draws):
// one panel, redrawn for each lens clicked and when a file is saved; a box goes to the code.
let panel;
let shown;

async function showDiagram(context, uri, kind, subject) {
  shown = { uri, kind, subject };
  if (!panel) {
    panel = vscode.window.createWebviewPanel("typeruleDiagram", "Diagram", vscode.ViewColumn.Beside, {
      enableScripts: true,
    });
    panel.onDidDispose(() => (panel = undefined), null, context.subscriptions);
    panel.webview.onDidReceiveMessage(async (m) => {
      if (m.type === "open" && m.root) {
        const i = m.at.lastIndexOf(":");
        const file = vscode.Uri.file(path.join(m.root, m.at.slice(0, i)));
        const line = Math.max(0, Number(m.at.slice(i + 1)) - 1);
        const doc = await vscode.workspace.openTextDocument(file);
        const pos = new vscode.Position(line, 0);
        await vscode.window.showTextDocument(doc, { viewColumn: vscode.ViewColumn.One, selection: new vscode.Range(pos, pos) });
      } else if (m.type === "copy") {
        await vscode.env.clipboard.writeText(m.text);
        vscode.window.setStatusBarMessage("TypeRule: Mermaid copied", 2000);
      }
    });
    context.subscriptions.push(vscode.workspace.onDidSaveTextDocument(() => panel && shown && draw()));
  }
  panel.title = `${subject}`;
  panel.reveal(vscode.ViewColumn.Beside, true);
  await draw();
}

async function draw() {
  const dark = [vscode.ColorThemeKind.Dark, vscode.ColorThemeKind.HighContrast].includes(vscode.window.activeColorTheme.kind);
  const r = await client.sendRequest("typerule/graph", { ...shown, theme: dark ? "dark" : "light" });
  const esc = (t) => String(t).replace(/&/g, "&amp;").replace(/</g, "&lt;");
  const body = r.error
    ? `<p class="error">${esc(r.error)}</p>`
    : `<div class="bar"><button id="copy">Copy Mermaid</button></div><div id="graph">${r.svg}</div>`;
  const nonce = Math.random().toString(36).slice(2);
  panel.webview.html = `<!doctype html><html><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-${nonce}';">
<style>body{padding:12px;font-family:var(--vscode-font-family)}.bar{margin-bottom:10px}button{background:var(--vscode-button-secondaryBackground);color:var(--vscode-button-secondaryForeground);border:0;padding:4px 10px;border-radius:3px;cursor:pointer}.error{color:var(--vscode-errorForeground)}</style>
</head><body>${body}
<script nonce="${nonce}">
const vscode = acquireVsCodeApi();
const mermaid = ${JSON.stringify(r.mermaid || "")};
const root = ${JSON.stringify(r.root || "")};
document.getElementById("copy")?.addEventListener("click", () => vscode.postMessage({ type: "copy", text: mermaid }));
document.getElementById("graph")?.addEventListener("click", (e) => {
  const g = e.target.closest("[data-at]");
  if (g) vscode.postMessage({ type: "open", at: g.getAttribute("data-at"), root });
});
</script></body></html>`;
}

function deactivate() {
  return client ? client.stop() : undefined;
}

module.exports = { activate, deactivate };
