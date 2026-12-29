#!/usr/bin/env python3
"""Regenerates the agent logos in apple/Shared/Resources/Icons.xcassets (image sets named provider.<id>).

Usage: uv run --no-project --with fonttools python3 tools/agent-logos.py     (macOS, for its fonts)

The same logos T3 Code shows: its own providers (MIT) and the agents of the ACP registry (Apache-2.0).
AgentProvider.swift holds the matching names. Everything is bundled, so the app never fetches a logo.
"""
import json, pathlib, re, shutil, urllib.request
from concurrent.futures import ThreadPoolExecutor

T3 = "https://raw.githubusercontent.com/pingdotgg/t3code/18c77a9dd15674b9812f2726a845a836eb825e2b/"
REGISTRY = "https://raw.githubusercontent.com/agentclientprotocol/registry/743cb18c423ffc8fc386e2314a01bf7a3c360efe/"
LOBE = "https://cdn.jsdelivr.net/npm/@lobehub/icons-static-svg@1.107.0/icons/"
OUT = pathlib.Path(__file__).resolve().parent.parent / "apple/Shared/Resources/Icons.xcassets"

# T3 Code's own marks, in their own colours, with a light and a dark version.
BUILT_IN = {"claude": "claudeAgent", "codex": "codex", "cursor": "cursor", "opencode": "opencode", "copilot": "githubCopilot", "fx": "fx",
            "kiro": "kiro", "muse": "muse", "pi": "pi", "grok": "grok", "openrouter": "openrouter", "acp": "acpRegistry"}
# One-colour marks T3 Code draws inline.
INLINE = {"ollama": "OllamaIcon", "anthropic": "AnthropicIcon"}
# Registry agents T3 Code has no mark of its own for.
AGENTS = """amp-acp auggie autohand bob cline codebuddy-code cortex-code corust-agent crow-cli deepagents devin dimcode dirac factory-droid
fast-agent gemini gitlab-duo glm-acp-agent goose harn junie kilo kimchi kimi-code minimax-code minion-code mistral-vibe nova poolside qoder
qwen-code sigit stakpak vtcode""".split()
# Model makers neither has.
MAKERS = {"deepseek": "deepseek", "mistral": "mistral"}


def get(url):
    with urllib.request.urlopen(url, timeout=30) as r:
        return r.read()


def write(name, files, template):
    folder = OUT / f"provider.{name}.imageset"
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir(parents=True)
    images = []
    for file, data, dark in files:
        (folder / file).write_bytes(data)
        images.append({**({"appearances": [{"appearance": "luminosity", "value": "dark"}]} if dark else {}), "filename": file, "idiom": "universal"})
    properties = {"template-rendering-intent": "template" if template else "original"}
    if files[0][0].endswith(".svg"):
        properties["preserves-vector-representation"] = True
    (folder / "Contents.json").write_text(json.dumps({"images": images, "info": {"author": "xcode", "version": 1}, "properties": properties}, indent=2) + "\n")


def outlined(svg):
    """Turns <text> into paths: asset catalogs draw no text."""
    from fontTools.pens.svgPathPen import SVGPathPen
    from fontTools.pens.transformPen import TransformPen
    from fontTools.ttLib import TTFont

    def path(m):
        at, text = dict(re.findall(r'([\w-]+)="([^"]*)"', m[1])), m[2].strip()
        serif = "Georgia" in at["font-family"]
        font = TTFont("/System/Library/Fonts/Supplemental/Georgia Italic.ttf") if serif else TTFont("/System/Library/Fonts/Menlo.ttc", fontNumber=1)
        glyphs, cmap, k = font.getGlyphSet(), font.getBestCmap(), float(at["font-size"]) / font["head"].unitsPerEm
        spacing = float(at.get("letter-spacing", 0))
        names = [cmap[ord(c)] for c in text]
        x = float(at["x"]) - (sum(glyphs[n].width * k + spacing for n in names) / 2 if at.get("text-anchor") == "middle" else 0)
        pen = SVGPathPen(glyphs, ntos=lambda v: f"{v:.3f}".rstrip("0").rstrip("."))
        for n in names:
            glyphs[n].draw(TransformPen(pen, (k, 0, 0, -k, x, float(at["y"]))))
            x += glyphs[n].width * k + spacing
        return f'<path d="{pen.getCommands()}" fill="currentColor"/>'

    return re.sub(r"<text([^>]*)>([^<]*)</text>", path, svg)


def one_colour(name, svg):
    svg = outlined(svg)
    assert not re.search(r"<(text|image|style|script|foreignObject|use)\b", svg), name
    write(name, [(f"{name}.svg", svg.replace("currentColor", "#000000").replace("\"1em\"", "\"24\"").encode(), False)], True)


def built_in(item):
    name, file = item
    base = T3 + f"apps/mobile-nitro/src/features/modelPicker/icons/{file}"
    light, dark = get(base + "-light.svg"), get(base + "-dark.svg")
    write(name, [(f"{name}.svg", light, False)] + ([(f"{name}-dark.svg", dark, True)] if dark != light else []), False)


def main():
    for old in OUT.glob("provider.*.imageset"):
        shutil.rmtree(old)
    icons = get(T3 + "apps/web/src/components/Icons.tsx").decode()
    for name, component in INLINE.items():
        body = re.search(rf'export const {component}: Icon.*?viewBox="([^"]+)".*?>\s*<path d="([^"]+)"', icons, re.S)
        one_colour(name, f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{body[1]}" width="24" height="24"><path d="{body[2]}" fill="currentColor"/></svg>\n')
    write("antigravity", [("antigravity.png", get(T3 + "apps/mobile/assets/antigravity.png"), False)], False)
    with ThreadPoolExecutor(12) as pool:
        list(pool.map(built_in, BUILT_IN.items()))
        list(pool.map(lambda a: one_colour(a, get(REGISTRY + f"{a}/icon.svg").decode()), AGENTS))
        list(pool.map(lambda m: one_colour(m[0], get(LOBE + f"{m[1]}.svg").decode()), MAKERS.items()))
    print(len(list(OUT.glob("provider.*.imageset"))), "logos")


main()
