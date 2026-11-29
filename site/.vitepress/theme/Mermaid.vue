<script setup lang="ts">
// A ```mermaid block of a page, drawn in the site's colours: ink, the highlighter yellow and the
// four tints of the code (teal, olive, amber, violet), for the light and the dark page. The
// blocks name roles (`class x engine`), never colours: the palette below gives each role its
// colours for the theme in use, and the drawing follows the theme when it changes.
import { onMounted, ref, watch } from "vue";
import { useData } from "vitepress";

const props = defineProps<{ code: string }>();
const { isDark } = useData();
const host = ref<HTMLElement | null>(null);
const failed = ref("");
const source = decodeURIComponent(props.code);

type Role = { fill: string; stroke: string; color: string; width?: string; dash?: string };
const roles: Record<string, [Role, Role]> = {
  // [light, dark]
  engine: [
    { fill: "#fef9c3", stroke: "#ca8a04", color: "#171717" },
    { fill: "#2e2b12", stroke: "#fde047", color: "#fef9c3" },
  ],
  key: [
    { fill: "#fde047", stroke: "#171717", color: "#171717", width: "1.5px" },
    { fill: "#fde047", stroke: "#fde047", color: "#141517", width: "1.5px" },
  ],
  lang: [
    { fill: "#e4f1f4", stroke: "#0e5a6b", color: "#0b3f4b" },
    { fill: "#10282f", stroke: "#67bfd3", color: "#d4eef4" },
  ],
  data: [
    { fill: "#ecf4e2", stroke: "#4d7c0f", color: "#2c4a07" },
    { fill: "#19260f", stroke: "#a3d977", color: "#e2f2cf" },
  ],
  world: [
    { fill: "#fcecdd", stroke: "#b45309", color: "#6b3206" },
    { fill: "#30200f", stroke: "#f4a964", color: "#fbe4cd" },
  ],
  docs: [
    { fill: "#efeafb", stroke: "#6d4fc2", color: "#38266f" },
    { fill: "#221c36", stroke: "#ad97f2", color: "#e8e1fc" },
  ],
  client: [
    { fill: "#ffffff", stroke: "#525252", color: "#171717" },
    { fill: "#1c1d20", stroke: "#a3a3a3", color: "#ededed" },
  ],
  fail: [
    { fill: "#fdecea", stroke: "#b42318", color: "#7a1a12" },
    { fill: "#361614", stroke: "#f87171", color: "#fde2e0" },
  ],
  ghost: [
    { fill: "transparent", stroke: "#a3a3a3", color: "#525252", dash: "4 3" },
    { fill: "transparent", stroke: "#5c5c5c", color: "#a3a3a3", dash: "4 3" },
  ],
};

// colours written in a block (`linkStyle`, `box`, `rect`) are the light ones: their dark twins
const darkOf: Record<string, string> = {
  "#ca8a04": "#fde047",
  "#eab308": "#fde047",
  "#0e5a6b": "#67bfd3",
  "#4d7c0f": "#a3d977",
  "#b45309": "#f4a964",
  "#6d4fc2": "#ad97f2",
  "#b42318": "#f87171",
  "#525252": "#a3a3a3",
  "#a3a3a3": "#5c5c5c",
  "#fef9c3": "#2e2b12",
  "#fefce8": "#201f12",
  "#e4f1f4": "#10282f",
  "#f2f8fa": "#122126",
  "#ecf4e2": "#19260f",
  "#f5f9ef": "#151d10",
  "#fcecdd": "#30200f",
  "#fdf6ee": "#241a10",
  "#efeafb": "#221c36",
  "#f7f4fd": "#1c1829",
  "#fafafa": "#18191c",
  "#f5f5f5": "#1c1d20",
};

const hex = (n: number) => n.toString(16).padStart(2, "0");
const rgb = (c: string) => `rgb(${parseInt(c.slice(1, 3), 16)}, ${parseInt(c.slice(3, 5), 16)}, ${parseInt(c.slice(5, 7), 16)})`;

function themed(dark: boolean): string {
  let text = source;
  if (dark) {
    // hex in styles, rgb(…) in the boxes and rects of sequences (Mermaid reads no hex there)
    text = text.replace(/#[0-9a-f]{6}\b/gi, (c) => darkOf[c.toLowerCase()] ?? c);
    text = text.replace(/rgb\(\s*(\d+),\s*(\d+),\s*(\d+)\s*\)/g, (all, r, g, b) => {
      const c = `#${hex(+r)}${hex(+g)}${hex(+b)}`;
      return darkOf[c] ? rgb(darkOf[c]) : all;
    });
  }
  if (/^\s*(flowchart|graph)\b/.test(text)) {
    const defs = Object.entries(roles).map(([name, pair]) => {
      const r = pair[dark ? 1 : 0];
      return `classDef ${name} fill:${r.fill},stroke:${r.stroke},color:${r.color},stroke-width:${r.width ?? "1px"}${r.dash ? `,stroke-dasharray:${r.dash}` : ""}`;
    });
    text += "\n" + defs.join("\n") + "\n";
  }
  return text;
}

function variables(dark: boolean) {
  const ink = dark ? "#ededed" : "#171717";
  const soft = dark ? "#a3a3a3" : "#525252";
  const line = dark ? "#6b6b6b" : "#9a9a9a";
  const bg = dark ? "#141517" : "#ffffff";
  return {
    darkMode: dark,
    background: bg,
    fontFamily: '"Geist", Inter, ui-sans-serif, system-ui, sans-serif',
    fontSize: "14px",
    primaryColor: dark ? "#1c1d20" : "#ffffff",
    primaryTextColor: ink,
    primaryBorderColor: soft,
    secondaryColor: dark ? "#1c1d20" : "#f5f5f5",
    tertiaryColor: dark ? "#18191c" : "#fafafa",
    lineColor: line,
    textColor: ink,
    titleColor: soft,
    clusterBkg: dark ? "#18191c" : "#fafafa",
    clusterBorder: dark ? "#2a2b2f" : "#e5e5e5",
    edgeLabelBackground: bg,
    // sequences
    actorBkg: dark ? "#1c1d20" : "#ffffff",
    actorBorder: dark ? "#ededed" : "#171717",
    actorTextColor: ink,
    actorLineColor: dark ? "#3a3b40" : "#d4d4d4",
    signalColor: soft,
    signalTextColor: ink,
    labelBoxBkgColor: dark ? "#ededed" : "#171717",
    labelBoxBorderColor: dark ? "#ededed" : "#171717",
    labelTextColor: dark ? "#141517" : "#ffffff",
    loopTextColor: soft,
    noteBkgColor: dark ? "#2e2b12" : "#fef9c3",
    noteBorderColor: dark ? "#fde047" : "#ca8a04",
    noteTextColor: ink,
    activationBkgColor: dark ? "#fde047" : "#fde047",
    activationBorderColor: dark ? "#fde047" : "#171717",
    sequenceNumberColor: dark ? "#141517" : "#171717",
  };
}

// inside the drawing: titles of the groups in small capitals, second lines softer, round corners
function css(dark: boolean): string {
  const muted = dark ? "#8a8a8a" : "#737373";
  return `
    .cluster-label, .cluster-label span, .cluster-label p { font-size: 11px !important; font-weight: 600 !important;
      letter-spacing: .08em; text-transform: uppercase; color: ${muted} !important; fill: ${muted} !important; }
    .node rect, .node polygon, .cluster rect { rx: 8px; ry: 8px; }
    .cluster rect { rx: 12px; ry: 12px; }
    .nodeLabel b { font-weight: 600; }
    .nodeLabel small { opacity: .72; font-weight: 400; }
    .edgeLabel, .edgeLabel p, .edgeLabel span { font-size: 12px !important; color: ${muted} !important; }
    .edgeLabel rect, .labelBkg { opacity: 1; }
    .messageText { font-size: 13px !important; }
    .noteText, .noteText > tspan { font-size: 13px !important; }
    .actor > tspan { font-weight: 600; }
    .loopText, .loopText > tspan { font-size: 12px !important; font-weight: 600; }
  `;
}

// Mermaid and its ELK layout (cleaner groups and edges than dagre), loaded once, on the pages
// that draw
let loading: Promise<typeof import("mermaid").default> | null = null;
function load() {
  loading ??= Promise.all([import("mermaid"), import("@mermaid-js/layout-elk")]).then(([m, elk]) => {
    m.default.registerLayoutLoaders(elk.default);
    return m.default;
  });
  return loading;
}

let drawn = 0;
const id = Math.random().toString(36).slice(2, 8);

async function draw() {
  if (!host.value) return;
  const dark = isDark.value;
  const mermaid = await load();
  mermaid.initialize({
    startOnLoad: false,
    securityLevel: "strict",
    theme: "base",
    themeVariables: variables(dark),
    themeCSS: css(dark),
    layout: "elk",
    elk: { mergeEdges: false, nodePlacementStrategy: "BRANDES_KOEPF" },
    flowchart: { curve: "basis", padding: 14, nodeSpacing: 36, rankSpacing: 52, htmlLabels: true, useMaxWidth: true, wrappingWidth: 260 },
    sequence: { useMaxWidth: true, width: 130, actorMargin: 44, boxMargin: 8, boxTextMargin: 6, noteMargin: 12, messageMargin: 38, mirrorActors: false, showSequenceNumbers: false },
  });
  try {
    const { svg } = await mermaid.render(`mmd-${id}-${drawn++}`, themed(dark));
    if (host.value) host.value.innerHTML = svg;
    failed.value = "";
  } catch (e) {
    failed.value = String((e as Error).message ?? e);
  }
}

onMounted(draw);
watch(isDark, draw);
</script>

<template>
  <figure class="q-mermaid">
    <div ref="host" class="q-mermaid-drawing" />
    <pre v-if="failed" class="q-mermaid-error">{{ failed }}</pre>
  </figure>
</template>

<style scoped>
.q-mermaid {
  margin: 24px 0;
  padding: 24px 16px;
  border: 1px solid var(--q-line);
  border-radius: 12px;
  background: var(--vp-c-bg);
  overflow-x: auto;
}
.q-mermaid-drawing {
  display: flex;
  justify-content: center;
  min-height: 120px;
}
.q-mermaid-drawing :deep(svg) {
  max-width: 100%;
  height: auto;
}
/* on a phone a diagram keeps a readable size and scrolls sideways */
@media (max-width: 640px) {
  .q-mermaid {
    margin: 16px -24px;
    padding: 16px 12px;
    border-radius: 0;
    border-left: 0;
    border-right: 0;
  }
  .q-mermaid-drawing {
    justify-content: flex-start;
  }
  .q-mermaid-drawing :deep(svg) {
    min-width: 560px;
  }
}
.q-mermaid-error {
  color: var(--q-err);
  font-size: 12px;
  white-space: pre-wrap;
}
</style>
