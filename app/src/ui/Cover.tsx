import { Cloud } from "lucide-react";
import { memo, useState } from "react";
import { useCovers } from "../state/covers";
import { useDownloadFraction } from "../state/cloud";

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

/** What an item knows about its cover (an `ItemSummary` fits). */
export interface CoverSource {
  uid: string;
  thumb: string | null;
  thumbLarge: string | null;
  /** Online-only cloud file: shown greyed out with a cloud badge. */
  onlineOnly?: boolean;
}

/**
 * The item's cover image over a generated placeholder (title initials on a deterministic color).
 * The image fades in once loaded; until then, or if it can't be loaded, the placeholder shows.
 * The box has a fixed aspect ratio, so nothing shifts when the image arrives.
 */
export const Cover = memo(function Cover({
  title,
  seed,
  cover,
  size = "md",
  badge,
  format,
  progress,
}: {
  title: string;
  /** Color seed (e.g. series name) so related items share a hue. */
  seed?: string;
  cover?: CoverSource;
  size?: "sm" | "md" | "lg";
  badge?: string;
  /** File type ("CBZ · PDF") in the bottom-left corner; `title` explains a misnamed file. */
  format?: { label: string; title: string | null } | null;
  /** How far it was read (0..1): a thin bar along the bottom edge. */
  progress?: number | null;
}) {
  const h = hash(seed ?? title) % 360;
  // A cover generated after this row was fetched.
  const live = useCovers((s) => (cover ? s.byUid[cover.uid] : undefined));
  const small = cover?.thumb ?? live?.thumb ?? null;
  const large = cover?.thumbLarge ?? live?.thumbLarge ?? null;
  const src = size === "lg" ? (large ?? small) : small;
  const cloud = !!cover?.onlineOnly;
  // Being downloaded: a small ring around the cloud fills up.
  const downloading = useDownloadFraction(cloud ? cover?.uid : undefined);
  return (
    <div className={["cover", `cover--${size}`, cloud && "cover--online-only"].filter(Boolean).join(" ")} style={{ ["--cover-h" as string]: h }} aria-hidden>
      <span className="cover__initials">{initials(title)}</span>
      {src && <CoverImage key={src} src={src} />}
      {format && (
        <span className={["cover__format", format.title && "is-noted"].filter(Boolean).join(" ")} title={format.title ?? undefined}>
          {format.label}
        </span>
      )}
      {badge && <span className="cover__badge">{badge}</span>}
      {progress != null && progress > 0 && (
        <span className={["cover__progress", progress >= 1 && "is-done"].filter(Boolean).join(" ")}>
          <span style={{ width: `${Math.min(100, Math.max(4, progress * 100))}%` }} />
        </span>
      )}
      {cloud && (
        <span className={["cover__cloud", downloading != null && "is-downloading"].filter(Boolean).join(" ")} title={downloading != null ? "Downloading" : "Online only"}>
          {downloading != null && <Ring fraction={downloading} />}
          <Cloud size={size === "sm" ? 12 : 13} strokeWidth={size === "sm" ? 2.5 : 2.25} />
        </span>
      )}
    </div>
  );
});

/** A progress ring around the cloud badge (it waits as a faint full circle at 0). */
function Ring({ fraction }: { fraction: number }) {
  const r = 10;
  const c = 2 * Math.PI * r;
  return (
    <svg className="cover__ring" viewBox="0 0 24 24" aria-hidden>
      <circle cx="12" cy="12" r={r} className="cover__ring-track" />
      <circle cx="12" cy="12" r={r} className="cover__ring-fill" strokeDasharray={c} strokeDashoffset={c * (1 - Math.max(0, Math.min(1, fraction)))} />
    </svg>
  );
}

function CoverImage({ src }: { src: string }) {
  const [state, setState] = useState<"loading" | "loaded" | "failed">("loading");
  if (state === "failed") return null;
  return (
    <img
      src={src}
      alt=""
      loading="lazy"
      decoding="async"
      draggable={false}
      className={["cover__img", state === "loaded" && "is-loaded"].filter(Boolean).join(" ")}
      onLoad={() => setState("loaded")}
      onError={() => setState("failed")}
    />
  );
}
