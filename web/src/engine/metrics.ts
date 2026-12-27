// Ascent, descent and units per em of the embedded fonts, in em units. The table holds
// the values of the font files; the engine's own measurements replace them when the
// first document opens, so the page is drawn with the numbers the saved file gets.
import type { FontMetrics } from "./types";

export const fontMetrics: Record<string, FontMetrics> = {
  "Manrope-Regular": { ascent: 1.068, descent: -0.29, unitsPerEm: 2000 },
  "Manrope-Bold": { ascent: 1.068, descent: -0.29, unitsPerEm: 2000 },
  "Prata-Regular": { ascent: 1.056, descent: -0.386, unitsPerEm: 1000 },
};

/** Takes the measurements of the engine; on failure the table keeps what it has. */
export async function adoptFontMetrics(client: { metrics(): Promise<Record<string, FontMetrics>> }): Promise<void> {
  try {
    Object.assign(fontMetrics, await client.metrics());
  } catch {
    // The built-in values stay until the next document opens.
  }
}
