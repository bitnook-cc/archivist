import { ChevronRight, File, Folder } from "lucide-react";

/** "Image › Saga › Saga v01.cbz": a small, readable example of where a file ends up. */
export function ExamplePath({ parts, size = "md", className }: { parts: string[]; size?: "md" | "lg"; className?: string }) {
  const icon = size === "lg" ? 13 : 11;
  return (
    <span className={["example-path", size === "lg" && "example-path--lg", className].filter(Boolean).join(" ")} aria-label={`For example: ${parts.join(", then ")}`}>
      {parts.map((seg, i) => {
        const isFile = i === parts.length - 1;
        return (
          <span key={i} className={["example-path__seg", isFile && "is-file"].filter(Boolean).join(" ")} aria-hidden>
            {i > 0 && <ChevronRight size={icon} className="example-path__sep" />}
            {isFile ? <File size={icon} /> : <Folder size={icon} />}
            <span className="example-path__name">{seg}</span>
          </span>
        );
      })}
    </span>
  );
}
