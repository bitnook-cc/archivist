import { useQueryClient } from "@tanstack/react-query";
import { BadgeCheck, Check, ChevronsUpDown, Clock, Copy, FileQuestion, FolderOpen, FolderTree, FolderX, History, Inbox, Layers, Plus, Settings, Sparkles, Tv, Unplug } from "lucide-react";
import { Fragment, useMemo } from "react";
import { type OntologyNode, type Show } from "../../api";
import { keys, useRecent, useShows, useStats, useTree } from "../../api/queries";
import { presetMeta } from "../../lib/presets";
import { openLibraryAt } from "../../state/openFlow";
import { handleMenu } from "../../state/useMenuEvents";
import { isVideoLibrary, levelLabel } from "../../lib/format";
import { mod, useUI } from "../../state/store";
import logo from "../../../app-icon.svg";
import { DropdownMenu, IconButton, Sidebar, SidebarItem, SidebarSection, Truncate, type MenuEntry } from "../../ui";
import { UpdateNotice } from "../UpdateNotice";
import { BrowseBy } from "./BrowseBy";
import { LibraryFolders } from "./LibraryFolders";
import { showName } from "./ShowsView";

/** A tree row's key: its path of values. */
const rowKey = (path: number[]) => path.join("/");

function pluralLevel(id: string) {
  const l = levelLabel(id);
  if (l.endsWith("s")) return l;
  if (l.endsWith("y")) return `${l.slice(0, -1)}ies`;
  return `${l}s`;
}

export function LibrarySidebar() {
  const library = useUI((s) => s.library)!;
  const view = useUI((s) => s.view);
  const go = useUI((s) => s.go);
  const expanded = useUI((s) => s.expanded);
  const toggleExpanded = useUI((s) => s.toggleExpanded);
  const openSheet = useUI((s) => s.openSheet);
  const openSettings = useUI((s) => s.openSettings);
  const qc = useQueryClient();
  const recent = useRecent();
  // This library first if the recent list does not have it (it always should).
  const recentLibraries = useMemo(() => {
    const list = recent.data ?? [];
    return list.some((r) => r.root === library.root)
      ? list
      : [{ root: library.root, name: library.name, kind: library.kind, openedAt: "", available: true }, ...list];
  }, [recent.data, library]);
  const stats = useStats();
  const tree = useTree();
  const video = isVideoLibrary(library.kind);
  // The shows of a TV library, also while its files stay where they are. Folders by something else first
  // (Genre › Show) stay a tree of places.
  const byShow = library.kind === "tv" && (!library.organize || library.levels[0] === "show");
  const shows = useShows(byShow);

  const { roots, children, hierTypes } = useMemo(() => {
    const nodes = tree.data?.nodes ?? [];
    const types = tree.data?.types ?? [];
    const levels = types.filter((t) => t.hierarchical).map((t) => t.id);
    const hier = new Set(levels);
    // In deep hierarchies (e.g. TTRPG) the last level is usually the item itself; keep the tree short.
    // So it is in a movie library, where every movie has its own folder.
    const hidden = levels.length > 2 || levels[levels.length - 1] === "movie" ? levels[levels.length - 1] : null;
    // Rows are keyed by their path: a value can sit under several parents.
    const children = new Map<string, OntologyNode[]>();
    const roots: OntologyNode[] = [];
    const byName = (a: OntologyNode, b: OntologyNode) => a.name.localeCompare(b.name, undefined, { numeric: true });
    for (const n of nodes) {
      if (n.status !== "confirmed" || n.count === 0 || n.type === hidden) continue;
      // Tags are browsed below ("Browse by"), not as folders.
      if (!hier.has(n.type)) continue;
      if (n.path.length === 1) roots.push(n);
      else {
        const parent = rowKey(n.path.slice(0, -1));
        if (!children.has(parent)) children.set(parent, []);
        children.get(parent)!.push(n);
      }
    }
    roots.sort(byName);
    children.forEach((l) => l.sort(byName));
    return { roots, children, hierTypes: types.filter((t) => t.hierarchical) };
  }, [tree.data]);

  const s = stats.data;
  const isList = (l: string) => view.kind === "list" && view.list === l;

  const renderNode = (n: OntologyNode, depth: number): JSX.Element => {
    const key = rowKey(n.path);
    const kids = children.get(key);
    const open = !!expanded[key];
    return (
      <Fragment key={key}>
        <SidebarItem
          label={n.name}
          count={n.count}
          depth={depth}
          active={view.kind === "node" && rowKey(view.path) === key}
          onClick={() => go({ kind: "node", path: n.path })}
          expanded={kids ? open : undefined}
          onToggle={() => toggleExpanded(key)}
        />
        {kids && open && kids.map((k) => renderNode(k, depth + 1))}
      </Fragment>
    );
  };

  const renderShow = (s: Show): JSX.Element => {
    const key = `show:${s.key}`;
    const name = showName(s);
    const seasons = s.key && s.seasons.length > 1 ? s.seasons : [];
    const open = !!expanded[key];
    const here = view.kind === "show" && view.key === s.key;
    return (
      <Fragment key={key}>
        <SidebarItem
          label={name}
          count={s.episodes}
          alignLeaf
          active={here && view.season == null}
          onClick={() => go({ kind: "show", key: s.key, name })}
          expanded={seasons.length ? open : undefined}
          onToggle={() => toggleExpanded(key)}
        />
        {open &&
          seasons.map((x) => (
            <SidebarItem
              key={x.name}
              label={x.name || "Episodes"}
              count={x.episodes}
              depth={1}
              active={here && view.season === x.name}
              onClick={() => go({ kind: "show", key: s.key, name, season: x.name })}
            />
          ))}
      </Fragment>
    );
  };

  // The library switcher: the recent libraries (this one ticked), then Open and New. Scan,
  // Settings and Close live elsewhere (the toolbar's refresh button, the File menu).
  const libraries: MenuEntry[] = recentLibraries.map((r) => {
    const here = r.root === library.root;
    const Icon = presetMeta(r.kind).icon;
    return {
      label: r.name,
      icon: here ? <Check size={15} /> : r.available ? <Icon size={15} /> : <Unplug size={15} />,
      shortcut: r.available ? undefined : "Not connected",
      disabled: !here && !r.available,
      onSelect: () => {
        if (!here) void openLibraryAt(r.root).finally(() => qc.invalidateQueries({ queryKey: keys.recent }));
      },
    };
  });

  return (
    <Sidebar
      header={
        <DropdownMenu
          align="start"
          trigger={
            <button type="button" className="lib-switch" aria-label={`Library: ${library.name}. Switch library`}>
              <img src={logo} alt="" className="lib-switch__logo" width={24} height={24} />
              <Truncate className="lib-switch__name">{library.name}</Truncate>
              <ChevronsUpDown size={14} className="lib-switch__chev" />
            </button>
          }
          items={[
            { heading: "Libraries" },
            ...libraries,
            "separator",
            { label: "Open Library…", icon: <FolderOpen size={15} />, shortcut: `${mod}O`, onSelect: () => void handleMenu("open-library") },
            { label: "New Library…", icon: <Plus size={15} />, shortcut: `${mod}N`, onSelect: () => void handleMenu("new-library") },
          ]}
        />
      }
      footer={
        <>
          <UpdateNotice />
          <div className="sidebar-foot">
            <button
              type="button"
              className={["sidebar-foot__btn", view.kind === "history" && "is-active"].filter(Boolean).join(" ")}
              onClick={() => go({ kind: "history" })}
              aria-current={view.kind === "history" ? "page" : undefined}
            >
              <History size={15} /> History
            </button>
            <IconButton label="Library settings" shortcut={`${mod},`} icon={<Settings size={16} />} size="sm" onClick={() => openSheet("settings")} />
          </div>
        </>
      }
    >
      <SidebarSection>
        {library.kind === "tv" && <SidebarItem label="Shows" icon={<Tv size={16} />} count={shows.data?.filter((x) => x.key).length} active={view.kind === "shows"} onClick={() => go({ kind: "shows" })} />}
        <SidebarItem label={library.kind === "tv" ? "All episodes" : "All items"} icon={<Layers size={16} />} count={s?.all} active={isList("all")} onClick={() => go({ kind: "list", list: "all" })} />
        {/* What the reader opened: videos play in another app. */}
        {!video && (
          <SidebarItem label="Recent" icon={<Clock size={16} />} active={isList("recent")} onClick={() => go({ kind: "list", list: "recent" })} />
        )}
        <SidebarItem
          label="Needs review"
          icon={<Sparkles size={16} />}
          count={s?.review}
          countTone={library.organize ? "accent" : undefined}
          active={isList("review")}
          onClick={() => go({ kind: "list", list: "review" })}
        />
        <SidebarItem label="Unsorted" icon={<Inbox size={16} />} count={s?.unsorted} active={isList("unsorted")} onClick={() => go({ kind: "list", list: "unsorted" })} />
        {!!s?.matched && (
          <SidebarItem label="Matched automatically" icon={<BadgeCheck size={16} />} count={s.matched} active={isList("matched")} onClick={() => go({ kind: "list", list: "matched" })} />
        )}
        {!!s?.duplicates && (
          <SidebarItem label="Duplicates" icon={<Copy size={16} />} count={s.duplicates} active={isList("duplicates")} onClick={() => go({ kind: "list", list: "duplicates" })} />
        )}
        {!!s?.missing && (
          <SidebarItem label="Missing" icon={<FileQuestion size={16} />} count={s.missing} active={isList("missing")} onClick={() => go({ kind: "list", list: "missing" })} />
        )}
      </SidebarSection>

      {byShow ? (
        !!shows.data?.length && <SidebarSection title="Shows">{shows.data.map(renderShow)}</SidebarSection>
      ) : roots.length > 0 ? (
        <SidebarSection title={hierTypes[0] ? pluralLevel(hierTypes[0].id) : "Folders"}>
          {roots.map((n) => renderNode(n, 0))}
        </SidebarSection>
      ) : (
        // A folder per movie would only repeat the list of items: none are shown.
        tree.isSuccess &&
        hierTypes[hierTypes.length - 1]?.id !== "movie" && (
          <div className="sidebar-hint">
            <FolderX size={16} />
            <p>{pluralLevel(hierTypes[0]?.id ?? "Folder")} appear here once Archivist or you have sorted some items.</p>
          </div>
        )
      )}

      {/* Movies and shows are found by their tags; their folders say little more. */}
      {video && <BrowseBy />}
      <LibraryFolders key={library.root} />
      {!video && <BrowseBy />}

      {/* The files stay where they are; moving them is there when wanted. */}
      {!library.organize && (
        <div className="sidebar-hint">
          <FolderTree size={16} />
          <p>
            Your files stay where they are.{" "}
            <button type="button" className="link" onClick={() => openSettings("general")}>
              Move them into folders…
            </button>
          </p>
        </div>
      )}
    </Sidebar>
  );
}
