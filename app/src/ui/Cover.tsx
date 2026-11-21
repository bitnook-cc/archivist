import { memo } from "react";

function hash(s: string) {
  let h = 2166136261;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  // Final avalanche so similar strings land on very different hues.
  h ^= h >>> 16;
  h = Math.imul(h, 0x85ebca6b);
  h ^= h >>> 13;
  h = Math.imul(h, 0xc2b2ae35);
  h ^= h >>> 16;
  return h >>> 0;
}

export function initials(title: string) {
  const words = title
    .replace(/\bv\d+\b/gi, "")
    .replace(/[^\p{L}\p{N}\s]/gu, " ")
    .split(/\s+/)
    .filter((w) => w && !/^(the|a|an|of|and|vol)$/i.test(w));
  if (!words.length) return title.slice(0, 2).toUpperCase();
  return (words[0][0] + (words[1]?.[0] ?? "")).toUpperCase();
}

/** Cover image, or a generated placeholder from title initials with a deterministic color. */
export const Cover = memo(function Cover({
  title,
  seed,
  thumb,
  size = "md",
  badge,
}: {
  title: string;
  /** Color seed (e.g. series name) so related items share a hue. */
  seed?: string;
  thumb?: string | null;
  size?: "sm" | "md" | "lg";
  badge?: string;
}) {
  const h = hash(seed ?? title) % 360;
  return (
    <div className={`cover cover--${size}`} style={{ ["--cover-h" as string]: h }} aria-hidden>
      {thumb ? (
        <img src={thumb} alt="" loading="lazy" draggable={false} />
      ) : (
        <>
          <span className="cover__initials">{initials(title)}</span>
          {badge && <span className="cover__badge">{badge}</span>}
        </>
      )}
    </div>
  );
});
