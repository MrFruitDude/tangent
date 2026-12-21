// The plugin's main thread, inside Figma: reads the selection, stores settings, and takes the
// designer to a linked page, frame or section. All network calls happen in the UI (ui.ts),
// which talks to Tangent; this side only knows the document.

import { linkable, type DesignNode } from "./core.ts";

declare const figma: any;
declare const __html__: string;

figma.showUI(__html__, { width: 360, height: 560, themeColors: true });

/** The file key: Figma gives it to private and organization plugins; a Community install asks
 *  for the file's link once and keeps the key in the document. */
function fileKey(): string | null {
  return figma.fileKey || figma.root.getPluginData("fileKey") || null;
}

function selection(): DesignNode[] {
  const picked = figma.currentPage.selection as any[];
  // Nothing picked: the page itself.
  return picked.length ? linkable(picked) : [{ id: figma.currentPage.id, name: figma.currentPage.name, type: "PAGE" }];
}

async function init() {
  figma.ui.postMessage({
    type: "init",
    fileKey: fileKey(),
    fileName: figma.root.name,
    settings: (await figma.clientStorage.getAsync("tangent")) ?? null,
    selection: selection(),
  });
}

figma.on("selectionchange", () => figma.ui.postMessage({ type: "selection", selection: selection() }));
figma.on("currentpagechange", () => figma.ui.postMessage({ type: "selection", selection: selection() }));

figma.ui.onmessage = async (msg: any) => {
  switch (msg.type) {
    case "save-settings":
      await figma.clientStorage.setAsync("tangent", msg.settings);
      break;
    case "set-file-key":
      figma.root.setPluginData("fileKey", String(msg.fileKey ?? ""));
      await init();
      break;
    case "go-to": {
      const node = await figma.getNodeByIdAsync(msg.nodeId);
      if (!node) { figma.notify("That layer is no longer in this file."); break; }
      if (node.type === "PAGE") { await figma.setCurrentPageAsync(node); break; }
      let page = node.parent;
      while (page && page.type !== "PAGE") page = page.parent;
      if (page && page !== figma.currentPage) await figma.setCurrentPageAsync(page);
      figma.currentPage.selection = [node];
      figma.viewport.scrollAndZoomIntoView([node]);
      break;
    }
    case "notify":
      figma.notify(String(msg.text ?? ""));
      break;
  }
};

init();
