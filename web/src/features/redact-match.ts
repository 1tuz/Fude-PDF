import type { Glyph, Rect } from "../engine/types";

export interface RedactionMatch { rect: Rect; text: string; context: string; }

/** Find literal text on individual visual lines, keeping the matching glyph bounds. */
export function findRedactionMatches(glyphs: Glyph[], query: string, matchCase: boolean): RedactionMatch[] {
  if (!query || !query.trim()) return [];
  const escaped = query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const pattern = new RegExp(escaped, matchCase ? "gu" : "giu");
  const results: RedactionMatch[] = [];
  for (const hidden of [false, true]) {
    const lines: Glyph[][] = [];
    for (const glyph of glyphs.filter((item) => item.hidden === hidden && item.ch && item.right > item.x && item.bottom > item.top).sort((a, b) => a.bottom - b.bottom || a.x - b.x)) {
      const line = lines.find((items) => Math.abs(items[0].bottom - glyph.bottom) <= Math.max(1, Math.min(items[0].size, glyph.size) * 0.3));
      if (line) line.push(glyph); else lines.push([glyph]);
    }
    for (const line of lines) {
      line.sort((a, b) => a.x - b.x);
      let text = "";
      let map: (Glyph | null)[] = [];
      const search = () => {
        pattern.lastIndex = 0;
        for (const match of text.matchAll(pattern)) {
          const items = map.slice(match.index, match.index + match[0].length).filter((glyph): glyph is Glyph => glyph !== null);
          if (!items.length) continue;
          const x = Math.min(...items.map((item) => item.x));
          const y = Math.min(...items.map((item) => item.top));
          const right = Math.max(...items.map((item) => item.right));
          const bottom = Math.max(...items.map((item) => item.bottom));
          const from = Math.max(0, match.index - 35), to = Math.min(text.length, match.index + match[0].length + 35);
          results.push({ rect: { x, y, w: right - x, h: bottom - y }, text: match[0], context: `${from ? "…" : ""}${text.slice(from, to)}${to < text.length ? "…" : ""}` });
        }
      };
      for (let i = 0; i < line.length; i++) {
        const glyph = line[i], previous = line[i - 1];
        const gap = previous ? glyph.x - previous.right : 0;
        if (previous && gap > Math.max(previous.size, glyph.size) * 2) { search(); text = ""; map = []; }
        else if (previous && gap > glyph.size * 0.25 && !/\s$/.test(text) && !/^\s/.test(glyph.ch)) { text += " "; map.push(null); }
        text += glyph.ch;
        for (let j = 0; j < glyph.ch.length; j++) map.push(glyph);
      }
      search();
    }
  }
  return results;
}
