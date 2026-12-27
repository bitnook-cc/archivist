// Sidebar "Browse by": tag groups with their most common values for what is listed now. A click
// filters the list (values of one group are ORed, groups ANDed).
import { ChevronRight } from "lucide-react";
import { useState } from "react";
import type { FacetCounts, ItemQuery } from "../../api";
import { useFacetCounts } from "../../api/queries";
import { isVideoLibrary, readingWords } from "../../lib/format";
import { useUI } from "../../state/store";
import { SidebarItem, SidebarSection } from "../../ui";
import { useViewQuery } from "./useItemList";

/** Values shown per group before "Show all". */
export const TOP_VALUES = 5;
/** Values fetched for "Show all". */
const ALL_VALUES = 200;

/** Groups that say the same as one of the built-in folder levels. */
const SAME_AS_LEVEL: Record<string, string> = { system: "game_system", edition: "game_edition" };

export function BrowseBy() {
  const query = useViewQuery();
  const counts = useFacetCounts(query, undefined, TOP_VALUES + 3);
  const library = useUI((s) => s.library);
  const filters = useUI((s) => s.filters);
  const words: Record<string, string> = readingWords(isVideoLibrary(library?.kind));
  const groups = (counts.data ?? [])
    // Folders made from these tags already list them.
    .filter((g) => !library?.organize || !library.levels.some((l) => l === g.id || SAME_AS_LEVEL[l] === g.id) || filters.some((f) => f.facet === g.id))
    // The core names the reading statuses by their ids: here they get their words.
    .map((g) => (g.id === "status" ? { ...g, values: g.values.map((v) => ({ ...v, name: words[v.name] ?? v.name })) } : g));
  if (!groups.length) return null;
  return (
    <SidebarSection title="Browse by">
      {groups.map((g) => (
        <BrowseGroup key={g.id} group={g} query={query} />
      ))}
    </SidebarSection>
  );
}

function BrowseGroup({ group, query }: { group: FacetCounts; query: ItemQuery }) {
  const collapsed = useUI((s) => !!s.browseCollapsed[group.id]);
  const toggleGroup = useUI((s) => s.toggleBrowseGroup);
  const filters = useUI((s) => s.filters);
  const toggleFilter = useUI((s) => s.toggleFilter);
  const [all, setAll] = useState(false);
  const full = useFacetCounts(query, group.id, ALL_VALUES, all && !collapsed);
  const source = all && group.id !== "status" ? (full.data?.[0] ?? group) : group;
  const active = filters.filter((f) => f.facet === group.id);
  let values = all ? source.values : source.values.slice(0, TOP_VALUES);
  // A value the list is filtered by always shows, even when it isn't among the top ones.
  for (const f of active) if (!values.some((v) => v.key === f.key)) values = [...values, source.values.find((v) => v.key === f.key) ?? { key: f.key, name: f.label, count: 0 }];
  const more = group.total > TOP_VALUES;
  return (
    <>
      <li className="sidebar__li">
        <button
          type="button"
          className={["browse-group", active.length > 0 && "has-filter"].filter(Boolean).join(" ")}
          aria-expanded={!collapsed}
          onClick={() => toggleGroup(group.id)}
        >
          <ChevronRight size={12} className="browse-group__chev" aria-hidden />
          <span className="browse-group__label">{group.label}</span>
          {active.length > 0 && <span className="browse-group__dot" aria-label={`${active.length} selected`} />}
        </button>
      </li>
      {!collapsed && (
        <>
          {values.map((v) => (
            <SidebarItem
              key={v.key}
              label={v.name}
              count={v.count}
              depth={1}
              active={active.some((f) => f.key === v.key)}
              onClick={() => toggleFilter({ key: v.key, label: v.name, facet: group.id, facetLabel: group.label })}
            />
          ))}
          {more && (
            <li className="sidebar__li">
              <button type="button" className="browse-more" onClick={() => setAll(!all)}>
                {all ? "Show fewer" : `Show all ${group.total.toLocaleString()}`}
              </button>
            </li>
          )}
        </>
      )}
    </>
  );
}
