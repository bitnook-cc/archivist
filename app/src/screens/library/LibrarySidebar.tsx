import { ChevronsUpDown, Copy, FileQuestion, FolderX, History, Inbox, Layers, LogOut, RefreshCw, Settings, Sparkles, Tag } from "lucide-react";
import { Fragment, useMemo } from "react";
import { api, type OntologyNode } from "../../api";
import { useStats, useTree } from "../../api/queries";
import { levelLabel } from "../../lib/format";
import { mod, useUI } from "../../state/store";
import logo from "../../../app-icon.svg";
import { DropdownMenu, IconButton, Sidebar, SidebarItem, SidebarSection, toast, Truncate } from "../../ui";
import { UpdateNotice } from "../UpdateNotice";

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
  const closeLibrary = useUI((s) => s.closeLibrary);
  const scanning = useUI((s) => s.scan && !["done", "cancelled", "error"].includes(s.scan.phase));
  const stats = useStats();
  const tree = useTree();

  const { roots, children, tags, hierTypes } = useMemo(() => {
    const nodes = tree.data?.nodes ?? [];
    const types = tree.data?.types ?? [];
    const levels = types.filter((t) => t.hierarchical).map((t) => t.id);
    const hier = new Set(levels);
    // In deep hierarchies (e.g. TTRPG) the last level is usually the item itself; keep the tree short.
    const hidden = levels.length > 2 ? levels[levels.length - 1] : null;
    const children = new Map<number, OntologyNode[]>();
    const roots: OntologyNode[] = [];
    const tags: OntologyNode[] = [];
    const byName = (a: OntologyNode, b: OntologyNode) => a.name.localeCompare(b.name, undefined, { numeric: true });
    for (const n of nodes) {
      if (n.status !== "confirmed" || n.count === 0 || n.type === hidden) continue;
      if (!hier.has(n.type)) tags.push(n);
      else if (n.parentId == null) roots.push(n);
      else {
        if (!children.has(n.parentId)) children.set(n.parentId, []);
        children.get(n.parentId)!.push(n);
      }
    }
    roots.sort(byName);
    tags.sort(byName);
    children.forEach((l) => l.sort(byName));
    return { roots, children, tags, hierTypes: types.filter((t) => t.hierarchical) };
  }, [tree.data]);

  const s = stats.data;
  const isList = (l: string) => view.kind === "list" && view.list === l;

  const renderNode = (n: OntologyNode, depth: number): JSX.Element => {
    const kids = children.get(n.id);
    const open = !!expanded[n.id];
    return (
      <Fragment key={n.id}>
        <SidebarItem
          label={n.name}
          count={n.count}
          depth={depth}
          active={view.kind === "node" && view.id === n.id}
          onClick={() => go({ kind: "node", id: n.id })}
          expanded={kids ? open : undefined}
          onToggle={() => toggleExpanded(n.id)}
        />
        {kids && open && kids.map((k) => renderNode(k, depth + 1))}
      </Fragment>
    );
  };

  async function scan() {
    try {
      await api.scanStart();
    } catch (e) {
      toast({ tone: "error", title: "Couldn't start a scan", description: String(e) });
    }
  }

  return (
    <Sidebar
      header={
        <DropdownMenu
          align="start"
          trigger={
            <button type="button" className="lib-switch" aria-label={`Library: ${library.name}. Open library menu`}>
              <img src={logo} alt="" className="lib-switch__logo" width={24} height={24} />
              <Truncate className="lib-switch__name">{library.name}</Truncate>
              <ChevronsUpDown size={14} className="lib-switch__chev" />
            </button>
          }
          items={[
            { label: "Scan for changes", icon: <RefreshCw size={15} />, onSelect: scan, disabled: !!scanning },
            { label: "Library settings…", icon: <Settings size={15} />, shortcut: `${mod},`, onSelect: () => openSheet("settings") },
            "separator",
            {
              label: "Close library",
              icon: <LogOut size={15} />,
              onSelect: () => {
                api
                  .libraryClose()
                  .then(closeLibrary)
                  .catch((e) => toast({ title: "Not right now", description: String(e) }));
              },
            },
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
        <SidebarItem label="All items" icon={<Layers size={16} />} count={s?.all} active={isList("all")} onClick={() => go({ kind: "list", list: "all" })} />
        <SidebarItem
          label="Needs review"
          icon={<Sparkles size={16} />}
          count={s?.review}
          countTone="accent"
          active={isList("review")}
          onClick={() => go({ kind: "list", list: "review" })}
        />
        <SidebarItem label="Unsorted" icon={<Inbox size={16} />} count={s?.unsorted} active={isList("unsorted")} onClick={() => go({ kind: "list", list: "unsorted" })} />
        {!!s?.duplicates && (
          <SidebarItem label="Duplicates" icon={<Copy size={16} />} count={s.duplicates} active={isList("duplicates")} onClick={() => go({ kind: "list", list: "duplicates" })} />
        )}
        {!!s?.missing && (
          <SidebarItem label="Missing" icon={<FileQuestion size={16} />} count={s.missing} active={isList("missing")} onClick={() => go({ kind: "list", list: "missing" })} />
        )}
      </SidebarSection>

      {roots.length > 0 ? (
        <SidebarSection title={hierTypes[0] ? pluralLevel(hierTypes[0].id) : "Folders"}>
          {roots.map((n) => renderNode(n, 0))}
        </SidebarSection>
      ) : (
        tree.isSuccess && (
          <div className="sidebar-hint">
            <FolderX size={16} />
            <p>Folders appear here once items are organized.</p>
          </div>
        )
      )}

      {tags.length > 0 && (
        <SidebarSection title="Tags">
          {tags.map((t) => (
            <SidebarItem
              key={t.id}
              label={t.name}
              icon={<Tag size={14} />}
              count={t.count}
              muted
              active={view.kind === "node" && view.id === t.id}
              onClick={() => go({ kind: "node", id: t.id })}
            />
          ))}
        </SidebarSection>
      )}
    </Sidebar>
  );
}
