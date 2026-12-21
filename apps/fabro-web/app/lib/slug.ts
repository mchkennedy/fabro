/** What a slug is made of. */
export const SLUG_PATTERN = /^[a-z0-9-]+$/;

const SLUG_MAX_LENGTH = 48;

/** A slug for `text`: lowercase words joined by dashes, cut at a word. */
export function suggestSlug(text: string): string {
  const words = text
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[\u0300-\u036f]/g, "")
    .split(/[^a-z0-9]+/)
    .filter(Boolean);
  let slug = "";
  for (const word of words) {
    const next = slug ? `${slug}-${word}` : word;
    if (next.length > SLUG_MAX_LENGTH) {
      if (!slug) slug = word.slice(0, SLUG_MAX_LENGTH);
      break;
    }
    slug = next;
  }
  return slug;
}
